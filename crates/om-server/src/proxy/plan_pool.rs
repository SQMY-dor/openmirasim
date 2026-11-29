//! One upstream endpoint backed by independently provisioned API plans.

use super::{ProviderConfig, credit_meter::WireApi};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use bytes::Bytes;
use futures::StreamExt;
use futures::stream::{self, BoxStream};
use om_core::proxy::ProviderKind;
use om_core::usage_dashboard::{PlanAvailability, PlanSlot};
use om_core::{CoreError, CoreResult};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const MAX_PLANS: usize = 32;
const MAX_ERROR_BYTES: usize = 64 * 1024;
const ERROR_READ_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_COOLDOWN_SECONDS: u64 = u32::MAX as u64;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AuthHeader {
    Bearer,
    XApiKey,
}

impl From<ProviderKind> for AuthHeader {
    fn from(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::Anthropic => Self::XApiKey,
            ProviderKind::OpenAi => Self::Bearer,
        }
    }
}

pub(super) struct UpstreamKey {
    pub name: HeaderName,
    pub value: HeaderValue,
}

impl UpstreamKey {
    pub(super) fn new(style: AuthHeader, secret: &str) -> Option<Self> {
        if secret.trim().is_empty() {
            return None;
        }
        let (name, mut value) = match style {
            AuthHeader::Bearer => (
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {secret}")).ok()?,
            ),
            AuthHeader::XApiKey => (
                HeaderName::from_static("x-api-key"),
                HeaderValue::from_str(secret).ok()?,
            ),
        };
        value.set_sensitive(true);
        Some(Self { name, value })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePool {
    kind: ProviderKind,
    upstream: String,
    auth: Option<AuthHeader>,
    agent_base_url_env: Option<String>,
    agent_key_env: Option<String>,
    retry_after_seconds: u64,
    quota_errors: Vec<QuotaRule>,
    plans: Vec<FilePlan>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePlan {
    id: String,
    key_env: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuotaRule {
    status: u16,
    #[serde(default)]
    matches: Vec<QuotaMatch>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuotaMatch {
    pointer: String,
    equals: Option<ErrorCode>,
    ends_with: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum ErrorCode {
    Text(String),
    Number(i64),
}

impl QuotaMatch {
    fn is_valid(&self) -> bool {
        self.pointer.starts_with('/')
            && self.pointer.len() > 1
            && match (&self.equals, &self.ends_with) {
                (Some(ErrorCode::Text(text)), None) => !text.trim().is_empty(),
                (Some(ErrorCode::Number(_)), None) => true,
                (None, Some(suffix)) => !suffix.trim().is_empty(),
                _ => false,
            }
    }

    fn matches(&self, body: &Value) -> bool {
        let Some(field) = body.pointer(&self.pointer) else {
            return false;
        };
        match (&self.equals, &self.ends_with) {
            (Some(ErrorCode::Text(code)), None) => field.as_str() == Some(code),
            (Some(ErrorCode::Number(code)), None) => field.as_i64() == Some(*code),
            (None, Some(suffix)) => field.as_str().is_some_and(|text| text.ends_with(suffix)),
            _ => false,
        }
    }
}

impl QuotaRule {
    fn is_valid(&self) -> bool {
        // 402 can itself express insufficient balance. Other supported statuses
        // require a provider-specific signal, especially 429 which also means RPM/TPM.
        matches!(self.status, 400 | 402 | 403 | 429)
            && (self.status == 402 || !self.matches.is_empty())
            && self.matches.iter().all(QuotaMatch::is_valid)
    }
}

#[derive(Clone)]
pub(super) struct PoolConfig {
    auth: AuthHeader,
    retry_after: Duration,
    quota_errors: Vec<QuotaRule>,
    plans: Vec<(String, String)>,
}

impl PoolConfig {
    pub(super) fn resolve(&self, provider_id: &str) -> CoreResult<KeyPool> {
        let mut keys = HashSet::new();
        let plans = self
            .plans
            .iter()
            .map(|(id, secret)| {
                if !keys.insert(secret.as_str()) {
                    return Err(CoreError::InvalidInput(format!(
                        "provider {provider_id} has duplicate API keys in its plan pool"
                    )));
                }
                let key = UpstreamKey::new(self.auth, secret).ok_or_else(|| {
                    CoreError::InvalidInput(format!(
                        "provider {provider_id} plan {id} has an invalid API key"
                    ))
                })?;
                Ok(Plan {
                    id: id.clone(),
                    key,
                    retry_at: Mutex::new(None),
                })
            })
            .collect::<CoreResult<_>>()?;
        Ok(KeyPool {
            plans,
            retry_after: self.retry_after,
            quota_errors: self.quota_errors.clone(),
        })
    }
}

/// Loads provider entries whose plan keys are supplied through the server environment.
pub fn load_plan_pools(path: &Path) -> CoreResult<Vec<ProviderConfig>> {
    let source = std::fs::read(path)?;
    parse_plan_pools(&source, |name| std::env::var(name).ok())
}

fn parse_plan_pools(
    source: &[u8],
    read_env: impl Fn(&str) -> Option<String>,
) -> CoreResult<Vec<ProviderConfig>> {
    let file: BTreeMap<String, FilePool> = serde_json::from_slice(source).map_err(|e| {
        CoreError::InvalidInput(format!(
            "invalid plan pools file at line {} column {}",
            e.line(),
            e.column()
        ))
    })?;
    if file.is_empty() {
        return Err(CoreError::InvalidInput(
            "plan pools file has no providers".into(),
        ));
    }
    file.into_iter()
        .map(|(id, spec)| spec.into_provider(id, &read_env))
        .collect()
}

impl FilePool {
    fn into_provider(
        self,
        id: String,
        read_env: &impl Fn(&str) -> Option<String>,
    ) -> CoreResult<ProviderConfig> {
        if !(1..=MAX_PLANS).contains(&self.plans.len())
            || !(1..=MAX_COOLDOWN_SECONDS).contains(&self.retry_after_seconds)
            || self.quota_errors.is_empty()
            || !self.quota_errors.iter().all(QuotaRule::is_valid)
        {
            return Err(CoreError::InvalidInput(format!(
                "provider {id} needs 1-{MAX_PLANS} plans, a positive retry delay and valid quota rules"
            )));
        }
        if [&self.agent_base_url_env, &self.agent_key_env]
            .into_iter()
            .flatten()
            .any(|key| !valid_env_name(key))
        {
            return Err(CoreError::InvalidInput(format!(
                "provider {id} has an invalid agent environment variable name"
            )));
        }
        let mut ids = HashSet::new();
        let plans = self.plans.into_iter().map(|plan| {
            if !super::valid_provider_id(&plan.id)
                || !ids.insert(plan.id.clone())
                || !valid_env_name(&plan.key_env)
            {
                return Err(CoreError::InvalidInput(format!(
                    "provider {id} needs unique plan ids and valid key environment variable names"
                )));
            }
            let secret = read_env(&plan.key_env)
                .map(|key| key.trim().to_owned())
                .filter(|key| !key.is_empty())
                .ok_or_else(|| CoreError::InvalidInput(format!(
                    "provider {id} plan {} needs environment variable {}", plan.id, plan.key_env
                )))?;
            Ok((plan.id, secret))
        }).collect::<CoreResult<_>>()?;
        let (base_url_env, api_key_env) = match (id.as_str(), self.kind) {
            ("deepseek", ProviderKind::OpenAi) => {
                (Some("DEEPSEEK_BASE_URL"), Some("DEEPSEEK_API_KEY"))
            }
            ("openrouter", ProviderKind::OpenAi) => {
                (Some("OPENROUTER_BASE_URL"), Some("OPENROUTER_API_KEY"))
            }
            _ => (None, None),
        };
        Ok(ProviderConfig {
            id,
            kind: self.kind,
            upstream: self.upstream,
            credentials: super::ProviderCredentials::Pool(PoolConfig {
                auth: self.auth.unwrap_or_else(|| self.kind.into()),
                retry_after: Duration::from_secs(self.retry_after_seconds),
                quota_errors: self.quota_errors,
                plans,
            }),
            base_url_env: self
                .agent_base_url_env
                .or_else(|| base_url_env.map(str::to_owned)),
            api_key_env: self
                .agent_key_env
                .or_else(|| api_key_env.map(str::to_owned)),
        })
    }
}

fn valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A pooled request must be portable across the provider accounts.
pub(super) fn validate_model_request(api: WireApi, body: &[u8]) -> Result<(), &'static str> {
    let request: serde_json::Map<String, Value> = serde_json::from_slice(body)
        .map_err(|_| "plan pools require a valid JSON model request")?;
    let has = |name: &str| request.get(name).is_some_and(|value| !value.is_null());
    if api == WireApi::Responses
        && (request.get("background").and_then(Value::as_bool) == Some(true)
            || ["previous_response_id", "conversation", "prompt"]
                .into_iter()
                .any(has))
    {
        return Err("plan pools require a foreground response with self-contained context");
    }
    if (api == WireApi::Anthropic && has("container"))
        || ["input", "messages", "tools"]
            .into_iter()
            .filter_map(|name| request.get(name))
            .any(uses_account_storage)
    {
        return Err("plan pools require inline input and tools without account-owned resources");
    }
    Ok(())
}

fn uses_account_storage(value: &Value) -> bool {
    if let Some(items) = value.as_array() {
        return items.iter().any(uses_account_storage);
    }
    let Some(item) = value.as_object() else {
        return false;
    };
    let resource = match item.get("type").and_then(Value::as_str) {
        Some("item_reference" | "mcp_approval_response" | "file_search") => true,
        Some("code_interpreter") => {
            value["container"].is_string()
                || value["container"]["file_ids"]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty())
        }
        // Responses also accepts an item reference written as {"id":"msg_..."}.
        None => {
            item.get("id").is_some_and(Value::is_string)
                && !item.contains_key("role")
                && item.len() <= 2
        }
        _ => false,
    };
    resource
        || ["/file_id", "/file/file_id", "/source/file_id"]
            .into_iter()
            .any(|pointer| value.pointer(pointer).is_some_and(|field| !field.is_null()))
        || ["content", "output"]
            .into_iter()
            .filter_map(|name| item.get(name))
            .any(uses_account_storage)
}

struct Plan {
    id: String,
    key: UpstreamKey,
    retry_at: Mutex<Option<Instant>>,
}

impl Plan {
    fn remaining_wait(&self, now: Instant) -> Duration {
        self.retry_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map(|until| until.saturating_duration_since(now))
            .unwrap_or_default()
    }

    fn pause(&self, now: Instant, wait: Duration) {
        let until = now + wait;
        let mut retry_at = self
            .retry_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A later concurrent rejection may carry a later reset time.
        *retry_at = Some(retry_at.map_or(until, |current| current.max(until)));
    }
}

pub(super) struct KeyPool {
    plans: Vec<Plan>,
    retry_after: Duration,
    quota_errors: Vec<QuotaRule>,
}

pub(super) enum UpstreamFailure {
    Transport(reqwest::Error),
    AllPlansExhausted { retry_after: u64 },
}

pub(super) struct UpstreamReply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub content_length: Option<u64>,
    pub body: BoxStream<'static, Result<Bytes, reqwest::Error>>,
}

impl From<reqwest::Response> for UpstreamReply {
    fn from(mut response: reqwest::Response) -> Self {
        Self {
            status: response.status(),
            content_length: response.content_length(),
            headers: std::mem::take(response.headers_mut()),
            body: response.bytes_stream().boxed(),
        }
    }
}

impl KeyPool {
    /// Snapshot the same ordered slots and deadlines used by send(). No secret,
    /// upstream endpoint or operator-supplied plan label crosses the API.
    pub(super) fn slots(&self, now: Instant, wall_ms: i64) -> Vec<PlanSlot> {
        let mut preferred = true;
        self.plans
            .iter()
            .enumerate()
            .map(|(index, plan)| {
                let wait = plan.remaining_wait(now);
                let (status, retry_at) = if !wait.is_zero() {
                    let millis = wait.as_nanos().div_ceil(1_000_000) as i64;
                    (
                        PlanAvailability::Cooldown,
                        Some(wall_ms.saturating_add(millis)),
                    )
                } else if std::mem::take(&mut preferred) {
                    (PlanAvailability::Preferred, None)
                } else {
                    (PlanAvailability::Standby, None)
                };
                PlanSlot {
                    position: (index + 1) as u8,
                    status,
                    retry_at,
                }
            })
            .collect()
    }

    /// All attempts use one provider endpoint and the original request. A successful
    /// response or an ambiguous failure ends the attempt sequence.
    pub(super) async fn send<Fut>(
        &self,
        provider_id: &str,
        send: impl Fn(&UpstreamKey) -> Fut,
    ) -> Result<UpstreamReply, UpstreamFailure>
    where
        Fut: Future<Output = Result<reqwest::Response, reqwest::Error>>,
    {
        for plan in &self.plans {
            if !plan.remaining_wait(Instant::now()).is_zero() {
                continue;
            }
            let mut reply =
                UpstreamReply::from(send(&plan.key).await.map_err(UpstreamFailure::Transport)?);
            if !self.exhausted(&mut reply).await {
                return Ok(reply);
            }
            let wait = retry_after(&reply.headers, SystemTime::now()).unwrap_or(self.retry_after);
            plan.pause(Instant::now(), wait);
            tracing::info!(provider = %provider_id, plan = %plan.id, retry_after = wait.as_secs(),
                "upstream plan reported quota exhaustion");
        }
        let now = Instant::now();
        let wait = self
            .plans
            .iter()
            .map(|plan| plan.remaining_wait(now))
            .min()
            .unwrap_or(self.retry_after);
        Err(UpstreamFailure::AllPlansExhausted {
            retry_after: (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1),
        })
    }

    async fn exhausted(&self, reply: &mut UpstreamReply) -> bool {
        if !allows_plan_failover(&reply.headers) {
            return false;
        }
        let status = reply.status.as_u16();
        let mut applicable = self
            .quota_errors
            .iter()
            .filter(|rule| rule.status == status);
        if applicable.clone().any(|rule| rule.matches.is_empty()) {
            return true;
        }
        if applicable.clone().next().is_none() {
            return false;
        }
        let Some(body) = read_error_body(reply).await else {
            return false;
        };
        applicable.any(|rule| rule.matches.iter().all(|rule| rule.matches(&body)))
    }
}

// Like the desktop Mirasim relay client, distinguish account quota from shared
// platform incidents when the upstream provides a structured failure scope.
fn allows_plan_failover(headers: &HeaderMap) -> bool {
    let Some(reason) = headers.get("x-router-failure") else {
        return true;
    };
    let Ok(reason) = reason.to_str() else {
        return false;
    };
    let mut fields = reason.split(';').map(str::trim);
    fields.next() == Some("quota")
        && fields.find_map(|field| {
            let (name, value) = field.split_once('=')?;
            (name.trim() == "scope").then_some(value.trim())
        }) == Some("account")
}

fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let standard = headers.get(header::RETRY_AFTER).and_then(|value| {
        let value = value.to_str().ok()?.trim();
        if let Ok(seconds) = value.parse::<f64>() {
            if seconds.is_finite() && seconds >= 0.0 {
                return Some(Duration::from_secs_f64(
                    seconds.min(MAX_COOLDOWN_SECONDS as f64),
                ));
            }
            return None;
        }
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .ok()
    });
    let milliseconds = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok()?.trim().parse().ok())
        .map(Duration::from_millis);
    standard.max(milliseconds).map(|delay| {
        delay.clamp(
            Duration::from_secs(1),
            Duration::from_secs(MAX_COOLDOWN_SECONDS),
        )
    })
}

/// Reads a small error body while preserving its bytes if no rule matches.
async fn read_error_body(reply: &mut UpstreamReply) -> Option<Value> {
    if reply
        .content_length
        .is_some_and(|size| size > MAX_ERROR_BYTES as u64)
        || reply
            .headers
            .get(header::CONTENT_ENCODING)
            .is_some_and(|encoding| !encoding.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return None;
    }
    let mut prefix = Vec::new();
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + ERROR_READ_TIMEOUT;
    let result = loop {
        match tokio::time::timeout_at(deadline, reply.body.next()).await {
            Ok(Some(Ok(chunk))) if prefix.len() + chunk.len() <= MAX_ERROR_BYTES => {
                prefix.extend_from_slice(&chunk);
                seen.push(Ok(chunk));
            }
            Ok(Some(item)) => {
                seen.push(item);
                break None;
            }
            Ok(None) => break serde_json::from_slice(&prefix).ok(),
            Err(_) => break None,
        }
    };
    let rest = std::mem::replace(&mut reply.body, stream::empty().boxed());
    reply.body = stream::iter(seen).chain(rest).boxed();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{ProxyConfig, validate};
    use serde_json::json;

    fn config(quota_errors: Value) -> Value {
        json!({
            "deepseek": {
                "kind": "open_ai",
                "upstream": "https://api.deepseek.com",
                "retry_after_seconds": 120,
                "quota_errors": quota_errors,
                "plans": [
                    {"id":"a","key_env":"PLAN_A_KEY"},
                    {"id":"b","key_env":"PLAN_B_KEY"}
                ]
            }
        })
    }

    #[test]
    fn refuses_unspecific_429_and_duplicate_keys() {
        let unspecific = config(json!([{"status":429}])).to_string();
        assert!(parse_plan_pools(unspecific.as_bytes(), |name| Some(name.to_owned())).is_err());
        let status_only = config(json!([{"status":402}])).to_string();
        assert!(parse_plan_pools(status_only.as_bytes(), |_| None).is_err());
        let dupes =
            parse_plan_pools(status_only.as_bytes(), |_| Some("test-secret".into())).unwrap();
        assert!(
            validate(&ProxyConfig {
                providers: dupes,
                ..ProxyConfig::default()
            })
            .is_err()
        );
        let providers =
            parse_plan_pools(status_only.as_bytes(), |name| Some(name.to_owned())).unwrap();
        assert_eq!(
            providers[0].env_names(),
            ("DEEPSEEK_BASE_URL".into(), "DEEPSEEK_API_KEY".into())
        );
        let preview = format!("{providers:?}");
        assert!(!preview.contains("PLAN_A_KEY"));
        assert!(
            validate(&ProxyConfig {
                providers,
                ..ProxyConfig::default()
            })
            .is_ok()
        );
    }

    #[test]
    fn dashboard_slots_follow_priority_and_hide_credentials() {
        let plans = ["private-plan-name", "other-private-name"].map(|id| Plan {
            id: id.into(),
            key: UpstreamKey::new(AuthHeader::Bearer, "private-api-secret").unwrap(),
            retry_at: Mutex::new(None),
        });
        let pool = KeyPool {
            plans: plans.into(),
            retry_after: Duration::from_secs(30),
            quota_errors: vec![],
        };
        let now = Instant::now();
        let state = |at| pool.slots(now + Duration::from_secs(at), 1_000 + at as i64 * 1_000);
        assert_eq!(
            state(0).iter().map(|p| p.status).collect::<Vec<_>>(),
            [PlanAvailability::Preferred, PlanAvailability::Standby]
        );
        pool.plans[0].pause(now, Duration::from_secs(5));
        let slots = state(1);
        assert_eq!(
            (slots[0].status, slots[0].retry_at),
            (PlanAvailability::Cooldown, Some(6_000))
        );
        assert_eq!(slots[1].status, PlanAvailability::Preferred);
        pool.plans[1].pause(now, Duration::from_secs(7));
        assert!(
            state(2)
                .iter()
                .all(|p| p.status == PlanAvailability::Cooldown)
        );
        assert_eq!(state(5)[0].status, PlanAvailability::Preferred);
        assert_eq!(state(7)[1].status, PlanAvailability::Standby);
        let json = serde_json::to_string(&slots).unwrap();
        assert!(!json.contains("private"));
    }

    #[test]
    fn reuses_retry_hints_and_keeps_the_longest_pause() {
        let mut headers = HeaderMap::new();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        headers.insert(
            header::RETRY_AFTER,
            HeaderValue::from_str(&httpdate::fmt_http_date(now + Duration::from_secs(30))).unwrap(),
        );
        headers.insert("retry-after-ms", HeaderValue::from_static("45500"));
        let delay = retry_after(&headers, now).unwrap();
        assert_eq!(delay, Duration::from_millis(45_500));
        let plan = Plan {
            id: "a".into(),
            key: UpstreamKey::new(AuthHeader::Bearer, "test-key").unwrap(),
            retry_at: Mutex::new(None),
        };
        let started = Instant::now();
        plan.pause(started, delay);
        plan.pause(started + Duration::from_secs(1), Duration::from_secs(3));
        assert_eq!(plan.remaining_wait(started), delay);
        assert!(plan.remaining_wait(started + delay).is_zero());
    }

    #[test]
    fn pooled_requests_require_portable_context() {
        for request in [
            r#"{"model":"test","conversation":"conv_example"}"#,
            r#"{"model":"test","previous_response_id":"resp_example"}"#,
            r#"{"model":"test","background":true}"#,
            r#"{"model":"test","input":[{"type":"item_reference","id":"msg_sample"}]}"#,
            r#"{"model":"test","input":[{"id":"msg_sample"}]}"#,
            r#"{"model":"test","input":[{"role":"user","content":[{"type":"input_file","file_id":"file_sample"}]}]}"#,
            r#"{"model":"test","input":"hi","tools":[{"type":"file_search","vector_store_ids":["vs_sample"]}]}"#,
        ] {
            assert!(validate_model_request(WireApi::Responses, request.as_bytes()).is_err());
        }
        let chat = br#"{"model":"test","messages":[{"role":"user","content":[{"type":"file","file":{"file_id":"file_sample"}}]}]}"#;
        let anthropic = br#"{"model":"test","messages":[{"role":"user","content":[{"type":"document","source":{"type":"file","file_id":"file_sample"}}]}]}"#;
        assert!(validate_model_request(WireApi::Chat, chat).is_err());
        assert!(validate_model_request(WireApi::Anthropic, anthropic).is_err());
        let portable = br#"{"model":"test","input":[{"role":"user","content":[{"type":"input_file","filename":"demo.txt","file_data":"aGk="}]}],"stream":true}"#;
        assert!(validate_model_request(WireApi::Responses, portable).is_ok());
    }
}
