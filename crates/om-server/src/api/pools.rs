//! Subscription pool management, local CLI (`cc`/`codex`) detection, and smart import REST API.
//!
//! All write operations, local CLI detection, and subscription imports strictly require the
//! space `Owner` role (`Action::ManageSpace`). Read endpoints require `Action::ViewAudit`
//! (`Owner` or `Admin`) and never return raw secrets.

use super::{ApiResult, GatewayState, HttpApiError};
use crate::db::{Authorize, ImportPool};
use crate::proxy::pool::{PoolRouter, extract_jwt_metadata};
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use om_core::CoreError;
use om_core::auth::{Action, Principal};
use om_core::ids::{PoolAccountId, PoolId};
use om_core::subscription_pool::{
    AddPoolAccountRequest, CreatePoolRequest, DetectHostSubscriptionsResponse,
    HostSubscriptionCandidate, ImportSubscriptionsRequest, ImportSubscriptionsResponse,
    ListPoolsResponse, MAX_ACCOUNTS_PER_POOL, MAX_NAME_LEN, PoolAccountKind, RelayAuthMode,
    ReorderPoolAccountsRequest, SubscriptionImportSource, SubscriptionPoolDetail,
    UpdatePoolAccountRequest, UpdatePoolRequest,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/pools", get(list_pools).post(create_pool))
        .route("/pools/detect-local", get(detect_local_subscriptions))
        .route("/pools/import", post(import_subscriptions))
        .route(
            "/pools/{id}",
            get(get_pool).patch(update_pool).delete(delete_pool),
        )
        .route("/pools/{id}/accounts", post(add_account))
        .route(
            "/pools/{id}/accounts/{account}",
            patch(update_account).delete(delete_account),
        )
        .route("/pools/{id}/order", put(reorder_accounts))
        .route("/pools/{id}/accounts/{account}/reset", post(reset_account))
        .route(
            "/pools/{id}/accounts/{account}/switch-away",
            post(switch_away),
        )
}

fn pool_router(gw: &GatewayState) -> Result<Arc<PoolRouter>, HttpApiError> {
    gw.app
        .orchestrator
        .key_proxy()
        .and_then(|proxy| proxy.pools().cloned())
        .ok_or_else(|| {
            CoreError::Unsupported {
                harness: "key_proxy".into(),
                capability: "subscription pools (enable KeyProxy on om-server)",
            }
            .into()
        })
}

fn pool_auth(p: &Principal) -> Authorize {
    Authorize::with_token(p.member_id.clone(), p.token_id.clone(), |_, _| Ok(()))
}

async fn list_pools(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<ListPoolsResponse>> {
    gw.auth.require(&p, Action::ViewAudit)?;
    let proxy = gw.app.orchestrator.key_proxy();
    let providers = proxy.map(|px| px.providers()).unwrap_or_default();
    let router = proxy.and_then(|px| px.pools());
    let (pools, pools_enabled, allow_private_upstreams) = match router {
        Some(r) => (r.list(&p.space_id), true, r.allow_private_upstreams()),
        None => (Vec::new(), false, false),
    };
    Ok(Json(ListPoolsResponse {
        pools,
        providers,
        pools_enabled,
        allow_private_upstreams,
    }))
}

async fn get_pool(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<SubscriptionPoolDetail>> {
    gw.auth.require(&p, Action::ViewAudit)?;
    let router = pool_router(&gw)?;
    let detail = router.detail(&p.space_id, &PoolId::from(id))?;
    Ok(Json(detail))
}

async fn create_pool(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<CreatePoolRequest>,
) -> ApiResult<(StatusCode, Json<SubscriptionPoolDetail>)> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let created = router.create_pool(&p.space_id, req, pool_auth(&p)).await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_pool(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<UpdatePoolRequest>,
) -> ApiResult<Json<SubscriptionPoolDetail>> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let updated = router
        .update_pool(&PoolId::from(id), req, pool_auth(&p))
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(Json(updated))
}

async fn delete_pool(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    router.delete_pool(&PoolId::from(id), pool_auth(&p)).await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_account(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<AddPoolAccountRequest>,
) -> ApiResult<(StatusCode, Json<SubscriptionPoolDetail>)> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let detail = router
        .add_account(&PoolId::from(id), req, pool_auth(&p))
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok((StatusCode::CREATED, Json(detail)))
}

async fn update_account(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path((pool_id, account_id)): Path<(String, String)>,
    Json(req): Json<UpdatePoolAccountRequest>,
) -> ApiResult<Json<SubscriptionPoolDetail>> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let pool_id = PoolId::from(pool_id);
    let account_id = PoolAccountId::from(account_id);
    // Verify the account belongs to the named pool in this space before mutating.
    let current = router.detail(&p.space_id, &pool_id)?;
    if !current.accounts.iter().any(|a| a.account.id == account_id) {
        return Err(CoreError::NotFound(format!("pool account {account_id}")).into());
    }
    let detail = router
        .update_account(&account_id, req, pool_auth(&p))
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(Json(detail))
}

async fn delete_account(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path((pool_id, account_id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let pool_id = PoolId::from(pool_id);
    let account_id = PoolAccountId::from(account_id);
    let current = router.detail(&p.space_id, &pool_id)?;
    if !current.accounts.iter().any(|a| a.account.id == account_id) {
        return Err(CoreError::NotFound(format!("pool account {account_id}")).into());
    }
    router.delete_account(&account_id, pool_auth(&p)).await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn reorder_accounts(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<ReorderPoolAccountsRequest>,
) -> ApiResult<Json<SubscriptionPoolDetail>> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let detail = router
        .reorder(&PoolId::from(id), req, pool_auth(&p))
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(Json(detail))
}

async fn reset_account(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path((pool_id, account_id)): Path<(String, String)>,
) -> ApiResult<Json<SubscriptionPoolDetail>> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let detail = router
        .reset_account(
            &PoolId::from(pool_id),
            &PoolAccountId::from(account_id),
            pool_auth(&p),
        )
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(Json(detail))
}

async fn switch_away(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path((pool_id, account_id)): Path<(String, String)>,
) -> ApiResult<Json<SubscriptionPoolDetail>> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;
    let detail = router
        .switch_away(
            &PoolId::from(pool_id),
            &PoolAccountId::from(account_id),
            pool_auth(&p),
        )
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok(Json(detail))
}

async fn detect_local_subscriptions(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<DetectHostSubscriptionsResponse>> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let _ = pool_router(&gw)?;
    let detected = tokio::task::spawn_blocking(scan_host_cli_subscriptions)
        .await
        .map_err(|e| CoreError::Storage(format!("host subscription scan failed: {e}")))?;
    let candidates = detected.into_iter().map(|c| c.public).collect();
    Ok(Json(DetectHostSubscriptionsResponse { candidates }))
}

async fn import_subscriptions(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<ImportSubscriptionsRequest>,
) -> ApiResult<(StatusCode, Json<ImportSubscriptionsResponse>)> {
    gw.auth.require(&p, Action::ManageSpace)?;
    let router = pool_router(&gw)?;

    let mut warnings = Vec::new();
    let parsed = if req.from_host_cli == Some(true) {
        let source = req.source;
        let label_override = req.label.clone();
        let detected = tokio::task::spawn_blocking(scan_host_cli_subscriptions)
            .await
            .map_err(|e| CoreError::Storage(format!("host subscription scan failed: {e}")))?;
        let mut selected: Vec<ParsedImportAccount> = detected
            .into_iter()
            .filter(|c| match source {
                SubscriptionImportSource::Auto => true,
                SubscriptionImportSource::Cc => c.public.source == SubscriptionImportSource::Cc,
                SubscriptionImportSource::Codex => {
                    c.public.source == SubscriptionImportSource::Codex
                }
                SubscriptionImportSource::AnthropicCompatible => c.provider == "anthropic",
                SubscriptionImportSource::OpenaiCompatible => c.provider != "anthropic",
            })
            .map(|c| c.account)
            .collect();
        if selected.is_empty() {
            return Err(CoreError::NotFound(
                "未在服务端本机检测到可导入的 Claude Code (~/.claude) 或 Codex (~/.codex) 订阅凭据；可直接粘贴 JSON 或手动填写"
                    .into(),
            )
            .into());
        }
        // When importing from a single CLI source with a custom label, apply it cleanly.
        if let Some(lbl) = label_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if selected.len() == 1 {
                selected[0].label = truncate_label(lbl);
            } else {
                for (i, item) in selected.iter_mut().enumerate() {
                    item.label = truncate_label(&format!("{lbl} #{}", i + 1));
                }
            }
        }
        selected
    } else {
        parse_import_request(&req, &mut warnings)?
    };

    if parsed.is_empty() {
        return Err(CoreError::InvalidInput("未解析到任何可导入的订阅凭据".into()).into());
    }
    if parsed.len() > MAX_ACCOUNTS_PER_POOL {
        return Err(CoreError::LimitExceeded(format!(
            "单次最多导入 {MAX_ACCOUNTS_PER_POOL} 个订阅账号"
        ))
        .into());
    }

    // Determine target pool (or auto-create one for the resolved provider).
    let target_provider = if let Some(ref pid) = req.pool_id {
        let existing = router.detail(&p.space_id, pid)?;
        existing.pool.provider
    } else if let Some(ref prov) = req.provider
        && !prov.trim().is_empty()
    {
        prov.trim().to_ascii_lowercase()
    } else {
        parsed[0].provider.clone()
    };

    if router.provider_kind(&target_provider).is_none() {
        return Err(CoreError::InvalidInput(format!(
            "未知的模型供应商 `{target_provider}`（支持 anthropic / openai / deepseek / openrouter）"
        ))
        .into());
    }

    // Reject mixed anthropic vs non-anthropic accounts in a single import batch.
    for item in &parsed {
        if item.kind == PoolAccountKind::ClaudeOauth && target_provider != "anthropic" {
            return Err(CoreError::InvalidInput(
                "Claude Code (cc) OAuth 订阅必须导入到 anthropic 订阅池".into(),
            )
            .into());
        }
        if item.kind == PoolAccountKind::CodexOauth && target_provider == "anthropic" {
            return Err(
                CoreError::InvalidInput("Codex OAuth 订阅必须导入到 openai 订阅池".into()).into(),
            );
        }
        if item.provider != target_provider && req.provider.is_none() && req.pool_id.is_none() {
            return Err(CoreError::InvalidInput(format!(
                "单次导入包含多个不同供应商（`{target_provider}` 与 `{}`），请按供应商分别导入",
                item.provider
            ))
            .into());
        }
    }

    let target = match req.pool_id {
        Some(id) => ImportPool::Existing(id),
        None => {
            let name = req
                .pool_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(truncate_label)
                .unwrap_or_else(|| default_pool_name_for(&target_provider));
            ImportPool::DefaultOrNew(router.prepare_pool(
                &p.space_id,
                CreatePoolRequest {
                    name,
                    provider: target_provider,
                    strategy: None,
                    drain_threshold_pct: None,
                    sticky_ttl_secs: None,
                    rate_limit_placement: None,
                    session_affinity: None,
                    fallback_pool_id: None,
                    make_default: Some(true),
                },
            )?)
        }
    };
    let accounts = parsed
        .into_iter()
        .map(|item| AddPoolAccountRequest {
            label: item.label,
            kind: item.kind,
            api_key: item.api_key,
            priority: None,
            upstream_base_url: item.upstream_base_url,
            auth_mode: item.auth_mode,
            refresh_token: item.refresh_token,
            expires_at: item.expires_at,
            account_id: item.account_id,
            egress_proxy_url: item
                .egress_proxy_url
                .or_else(|| req.egress_proxy_url.clone()),
            max_concurrency: item.max_concurrency.or(req.max_concurrency),
            soft_limit_requests_5h: item.soft_limit_requests_5h.or(req.soft_limit_requests_5h),
        })
        .collect();
    let (detail, created_pool, imported_account_ids) = router
        .import_accounts(&p.space_id, target, accounts, pool_auth(&p))
        .await?;
    let _ = gw.team.touch_space(&p.space_id).await;
    Ok((
        StatusCode::CREATED,
        Json(ImportSubscriptionsResponse {
            pool: detail,
            created_pool,
            imported_count: imported_account_ids.len(),
            imported_account_ids,
            warnings,
        }),
    ))
}

// ---------- Host CLI Detection & Smart Import Parsing ----------

#[derive(Clone)]
struct ParsedImportAccount {
    provider: String,
    label: String,
    kind: PoolAccountKind,
    api_key: String,
    upstream_base_url: Option<String>,
    auth_mode: Option<RelayAuthMode>,
    refresh_token: Option<String>,
    expires_at: Option<i64>,
    account_id: Option<String>,
    egress_proxy_url: Option<String>,
    max_concurrency: Option<u32>,
    soft_limit_requests_5h: Option<u32>,
}

struct DetectedHostSubscription {
    provider: String,
    public: HostSubscriptionCandidate,
    account: ParsedImportAccount,
}

fn default_pool_name_for(provider: &str) -> String {
    match provider {
        "anthropic" => "Claude / Anthropic 订阅池".into(),
        "openai" => "Codex / OpenAI 订阅池".into(),
        "deepseek" => "DeepSeek 订阅池".into(),
        "openrouter" => "OpenRouter 订阅池".into(),
        other => format!("{other} 订阅池"),
    }
}

fn truncate_label(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_LEN)
        .collect();
    if cleaned.is_empty() {
        "导入订阅".into()
    } else {
        cleaned
    }
}

fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.trim().chars().collect();
    if chars.len() < 12 {
        return "****".into();
    }
    let prefix: String = chars.iter().take(8).collect();
    let suffix: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("{prefix}…{suffix}")
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn claude_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    user_home_dir().map(|h| h.join(".claude"))
}

fn codex_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CODEX_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    user_home_dir().map(|h| h.join(".codex"))
}

fn is_official_anthropic_url(url: &str) -> bool {
    let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
    norm == "https://api.anthropic.com" || norm == "https://api.anthropic.com/v1"
}

fn is_official_openai_url(url: &str) -> bool {
    let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
    norm == "https://api.openai.com" || norm == "https://api.openai.com/v1"
}

/// Scans standard local CLI credential locations (`~/.claude` and `~/.codex`) on the server host.
fn scan_host_cli_subscriptions() -> Vec<DetectedHostSubscription> {
    let mut out = Vec::new();
    if let Some(dir) = claude_config_dir() {
        scan_claude_dir(&dir, &mut out);
    }
    if let Some(dir) = codex_config_dir() {
        scan_codex_dir(&dir, &mut out);
    }
    out
}

fn scan_claude_dir(dir: &FsPath, out: &mut Vec<DetectedHostSubscription>) {
    let cred_path = dir.join(".credentials.json");
    if let Ok(raw) = std::fs::read_to_string(&cred_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some((acc, plan)) = parse_claude_credentials_json(&val, None)
    {
        let origin = cred_path.to_string_lossy().into_owned();
        out.push(DetectedHostSubscription {
            provider: acc.provider.clone(),
            public: HostSubscriptionCandidate {
                source: SubscriptionImportSource::Cc,
                provider: acc.provider.clone(),
                kind: acc.kind,
                label: acc.label.clone(),
                origin_path: origin,
                masked_credential: mask_secret(&acc.api_key),
                upstream_base_url: acc.upstream_base_url.clone(),
                auth_mode: acc.auth_mode,
                has_refresh_token: acc.refresh_token.is_some(),
                expires_at: acc.expires_at,
                account_id: acc.account_id.clone(),
                plan_hint: plan,
            },
            account: acc,
        });
    }

    let settings_path = dir.join("settings.json");
    if let Ok(raw) = std::fs::read_to_string(&settings_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(acc) = parse_claude_settings_json(&val, None)
    {
        let origin = settings_path.to_string_lossy().into_owned();
        out.push(DetectedHostSubscription {
            provider: acc.provider.clone(),
            public: HostSubscriptionCandidate {
                source: SubscriptionImportSource::Cc,
                provider: acc.provider.clone(),
                kind: acc.kind,
                label: acc.label.clone(),
                origin_path: origin,
                masked_credential: mask_secret(&acc.api_key),
                upstream_base_url: acc.upstream_base_url.clone(),
                auth_mode: acc.auth_mode,
                has_refresh_token: acc.refresh_token.is_some(),
                expires_at: acc.expires_at,
                account_id: acc.account_id.clone(),
                plan_hint: None,
            },
            account: acc,
        });
    }
}

fn scan_codex_dir(dir: &FsPath, out: &mut Vec<DetectedHostSubscription>) {
    let auth_path = dir.join("auth.json");
    let config_base_url = codex_api_key_base_url(dir);
    if let Ok(raw) = std::fs::read_to_string(&auth_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some((acc, plan)) = parse_codex_auth_json(&val, config_base_url.as_deref(), None)
        // OAuth accounts always use the Codex OAuth backend. Only file-backed API keys
        // need an inference endpoint resolved from the host configuration.
        && (config_base_url.is_some() || acc.kind == PoolAccountKind::CodexOauth)
    {
        let origin = auth_path.to_string_lossy().into_owned();
        out.push(DetectedHostSubscription {
            provider: acc.provider.clone(),
            public: HostSubscriptionCandidate {
                source: SubscriptionImportSource::Codex,
                provider: acc.provider.clone(),
                kind: acc.kind,
                label: acc.label.clone(),
                origin_path: origin,
                masked_credential: mask_secret(&acc.api_key),
                upstream_base_url: acc.upstream_base_url.clone(),
                auth_mode: acc.auth_mode,
                has_refresh_token: acc.refresh_token.is_some(),
                expires_at: acc.expires_at,
                account_id: acc.account_id.clone(),
                plan_hint: plan,
            },
            account: acc,
        });
    }
}

/// Resolves the inference destination that uses the API key stored in auth.json.
/// Only the default launch configuration is known during a host scan.
fn codex_api_key_base_url(dir: &FsPath) -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct CodexConfig {
        model_provider: Option<String>,
        openai_base_url: Option<String>,
        profile: Option<String>,
        #[serde(default)]
        model_providers: HashMap<String, toml::Table>,
    }

    let config: CodexConfig = match std::fs::read_to_string(dir.join("config.toml")) {
        Ok(raw) => toml::from_str(&raw).ok()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => CodexConfig::default(),
        Err(_) => return None,
    };
    // An explicit legacy profile changes the effective settings on older clients.
    if config.profile.is_some() {
        return None;
    }
    let id = config.model_provider.as_deref().unwrap_or("openai");
    match id {
        "openai" => Some(
            config
                .openai_base_url
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| "https://api.openai.com/v1".to_owned()),
        ),
        // These built-in providers have their own authentication and routing.
        "amazon-bedrock" | "amazon-bedrock-runtime" | "gcp" | "ollama" | "lmstudio" => None,
        _ => {
            let provider = config.model_providers.get(id)?;
            if provider.get("requires_openai_auth")?.as_bool() != Some(true)
                || [
                    "env_key",
                    "experimental_bearer_token",
                    "auth",
                    "aws",
                    "gateway_oauth",
                ]
                .iter()
                .any(|key| provider.contains_key(*key))
            {
                return None;
            }
            let url = provider.get("base_url")?.as_str()?.trim();
            (!url.is_empty()).then(|| url.to_owned())
        }
    }
}

fn str_field(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        v.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

fn i64_field(v: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_i64))
}

fn parse_auth_mode_str(raw: &str) -> Option<RelayAuthMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" | "auto" => Some(RelayAuthMode::Default),
        "bearer" | "authorization" | "auth_token" => Some(RelayAuthMode::Bearer),
        "x_api_key" | "x-api-key" | "api_key" => Some(RelayAuthMode::XApiKey),
        _ => None,
    }
}

fn parse_claude_credentials_json(
    val: &Value,
    label_override: Option<&str>,
) -> Option<(ParsedImportAccount, Option<String>)> {
    let oauth = val.get("claudeAiOauth").unwrap_or(val);
    let access = str_field(oauth, &["accessToken", "access_token"])?;
    let refresh = str_field(oauth, &["refreshToken", "refresh_token"]);
    let expires = i64_field(oauth, &["expiresAt", "expires_at"]).map(|ts| {
        if ts > 0 && ts < 10_000_000_000 {
            ts.saturating_mul(1000)
        } else {
            ts
        }
    });
    let plan = str_field(oauth, &["subscriptionType", "subscription_type"]);
    let default_label = match plan.as_deref() {
        Some(p) => format!("Claude Code ({p})"),
        None => "Claude Code OAuth".into(),
    };
    let label = truncate_label(label_override.unwrap_or(&default_label));
    Some((
        ParsedImportAccount {
            provider: "anthropic".into(),
            label,
            kind: PoolAccountKind::ClaudeOauth,
            api_key: access,
            upstream_base_url: None,
            auth_mode: None,
            refresh_token: refresh,
            expires_at: expires,
            account_id: None,
            egress_proxy_url: None,
            max_concurrency: None,
            soft_limit_requests_5h: None,
        },
        plan,
    ))
}

fn parse_claude_settings_json(
    val: &Value,
    label_override: Option<&str>,
) -> Option<ParsedImportAccount> {
    let env = val.get("env").and_then(Value::as_object)?;
    let get = |k: &str| {
        env.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let auth_tok = get("ANTHROPIC_AUTH_TOKEN").or_else(|| get("CLAUDE_CODE_OAUTH_TOKEN"));
    let api_key = get("ANTHROPIC_API_KEY");
    let base_url = get("ANTHROPIC_BASE_URL").filter(|u| !is_official_anthropic_url(u));

    let (cred, used_auth_token) = match (auth_tok, api_key) {
        (Some(t), _) => (t, true),
        (None, Some(k)) => (k, false),
        (None, None) => return None,
    };

    if let Some(url) = base_url {
        let host = reqwest::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "Anthropic 中继".into());
        return Some(ParsedImportAccount {
            provider: "anthropic".into(),
            label: truncate_label(label_override.unwrap_or(&format!("CC 中继 ({host})"))),
            kind: PoolAccountKind::ExternalRelay,
            api_key: cred,
            upstream_base_url: Some(url),
            auth_mode: Some(if used_auth_token {
                RelayAuthMode::Bearer
            } else {
                RelayAuthMode::Default
            }),
            refresh_token: None,
            expires_at: None,
            account_id: None,
            egress_proxy_url: None,
            max_concurrency: None,
            soft_limit_requests_5h: None,
        });
    }

    let kind = if cred.starts_with("sk-ant-oat") {
        PoolAccountKind::ClaudeOauth
    } else {
        PoolAccountKind::ApiKey
    };
    let default_label = if kind == PoolAccountKind::ClaudeOauth {
        "Claude Code OAuth"
    } else {
        "Claude Code API Key"
    };
    Some(ParsedImportAccount {
        provider: "anthropic".into(),
        label: truncate_label(label_override.unwrap_or(default_label)),
        kind,
        api_key: cred,
        upstream_base_url: None,
        auth_mode: None,
        refresh_token: None,
        expires_at: None,
        account_id: None,
        egress_proxy_url: None,
        max_concurrency: None,
        soft_limit_requests_5h: None,
    })
}

fn parse_codex_auth_json(
    val: &Value,
    config_base_url: Option<&str>,
    label_override: Option<&str>,
) -> Option<(ParsedImportAccount, Option<String>)> {
    if let Some(tokens) = val.get("tokens")
        && let Some(access) = str_field(tokens, &["access_token", "accessToken"])
    {
        let refresh = str_field(tokens, &["refresh_token", "refreshToken"]);
        let id_tok = str_field(tokens, &["id_token", "idToken"]);
        let access_meta = extract_jwt_metadata(&access);
        let id_meta = id_tok
            .as_deref()
            .map(extract_jwt_metadata)
            .unwrap_or_default();
        let account_id = str_field(tokens, &["account_id", "accountId"])
            .or(access_meta.chatgpt_account_id)
            .or(id_meta.chatgpt_account_id);
        let expires_at = i64_field(tokens, &["expires_at", "expiresAt"])
            .or(access_meta.expires_at_ms)
            .or(id_meta.expires_at_ms);
        let plan = access_meta.plan_type.or(id_meta.plan_type);
        let default_label = match plan.as_deref() {
            Some(p) => format!("Codex ({p})"),
            None => "Codex OAuth".into(),
        };
        return Some((
            ParsedImportAccount {
                provider: "openai".into(),
                label: truncate_label(label_override.unwrap_or(&default_label)),
                kind: PoolAccountKind::CodexOauth,
                api_key: access,
                upstream_base_url: None,
                auth_mode: None,
                refresh_token: refresh,
                expires_at,
                account_id,
                egress_proxy_url: None,
                max_concurrency: None,
                soft_limit_requests_5h: None,
            },
            plan,
        ));
    }

    if let Some(key) = str_field(val, &["OPENAI_API_KEY", "CODEX_API_KEY", "openai_api_key"]) {
        let custom_url = config_base_url
            .map(str::trim)
            .filter(|u| !u.is_empty() && !is_official_openai_url(u))
            .map(ToOwned::to_owned);
        let (kind, default_label) = match &custom_url {
            Some(_) => (PoolAccountKind::ExternalRelay, "Codex 中继"),
            None => (PoolAccountKind::ApiKey, "Codex API Key"),
        };
        return Some((
            ParsedImportAccount {
                provider: "openai".into(),
                label: truncate_label(label_override.unwrap_or(default_label)),
                kind,
                api_key: key,
                upstream_base_url: custom_url,
                auth_mode: Some(RelayAuthMode::Default),
                refresh_token: None,
                expires_at: None,
                account_id: None,
                egress_proxy_url: None,
                max_concurrency: None,
                soft_limit_requests_5h: None,
            },
            None,
        ));
    }

    None
}

fn default_provider_for_source(source: SubscriptionImportSource, explicit: Option<&str>) -> String {
    if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return p.to_ascii_lowercase();
    }
    match source {
        SubscriptionImportSource::Cc | SubscriptionImportSource::AnthropicCompatible => {
            "anthropic".into()
        }
        SubscriptionImportSource::Codex
        | SubscriptionImportSource::OpenaiCompatible
        | SubscriptionImportSource::Auto => "openai".into(),
    }
}

fn parse_import_request(
    req: &ImportSubscriptionsRequest,
    warnings: &mut Vec<String>,
) -> Result<Vec<ParsedImportAccount>, CoreError> {
    let label_override = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(raw_payload) = req
        .payload
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(json_val) = serde_json::from_str::<Value>(raw_payload) {
            return parse_json_payload(&json_val, req, label_override);
        }
        return parse_text_payload(raw_payload, req, label_override, warnings);
    }

    // Structured single-account import from form fields.
    let api_key = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::InvalidInput("请填写 API Key / OAuth Token，或粘贴 JSON 配置".into())
        })?
        .to_owned();

    let base_url = req
        .upstream_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let refresh_token = req
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let account_id = req
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let (provider, kind, effective_url, default_label) = match req.source {
        SubscriptionImportSource::Cc => {
            if let Some(url) = base_url.filter(|u| !is_official_anthropic_url(u)) {
                (
                    "anthropic".to_owned(),
                    PoolAccountKind::ExternalRelay,
                    Some(url),
                    "Anthropic 兼容中继",
                )
            } else if refresh_token.is_some() || api_key.starts_with("sk-ant-oat") {
                (
                    "anthropic".to_owned(),
                    PoolAccountKind::ClaudeOauth,
                    None,
                    "Claude Code OAuth",
                )
            } else {
                (
                    "anthropic".to_owned(),
                    PoolAccountKind::ApiKey,
                    None,
                    "Claude API Key",
                )
            }
        }
        SubscriptionImportSource::Codex => {
            let meta = extract_jwt_metadata(&api_key);
            if let Some(url) = base_url.filter(|u| !is_official_openai_url(u)) {
                (
                    "openai".to_owned(),
                    PoolAccountKind::ExternalRelay,
                    Some(url),
                    "OpenAI 兼容中继",
                )
            } else if refresh_token.is_some()
                || account_id.is_some()
                || meta.chatgpt_account_id.is_some()
                || api_key.starts_with("eyJ")
            {
                (
                    "openai".to_owned(),
                    PoolAccountKind::CodexOauth,
                    None,
                    "Codex OAuth",
                )
            } else {
                (
                    "openai".to_owned(),
                    PoolAccountKind::ApiKey,
                    None,
                    "Codex API Key",
                )
            }
        }
        SubscriptionImportSource::AnthropicCompatible => {
            let url = base_url.filter(|u| !is_official_anthropic_url(u));
            let kind = if url.is_some() {
                PoolAccountKind::ExternalRelay
            } else {
                PoolAccountKind::ApiKey
            };
            (
                "anthropic".to_owned(),
                kind,
                url,
                if kind == PoolAccountKind::ExternalRelay {
                    "Anthropic 兼容中继"
                } else {
                    "Anthropic API Key"
                },
            )
        }
        SubscriptionImportSource::OpenaiCompatible => {
            let prov = default_provider_for_source(req.source, req.provider.as_deref());
            let url = base_url.filter(|u| !(prov == "openai" && is_official_openai_url(u)));
            let kind = if url.is_some() {
                PoolAccountKind::ExternalRelay
            } else {
                PoolAccountKind::ApiKey
            };
            (
                prov,
                kind,
                url,
                if kind == PoolAccountKind::ExternalRelay {
                    "OpenAI 兼容中继"
                } else {
                    "OpenAI API Key"
                },
            )
        }
        SubscriptionImportSource::Auto => {
            let is_claude_oauth = api_key.starts_with("sk-ant-oat");
            let is_anthropic_key = api_key.starts_with("sk-ant-");
            let meta = extract_jwt_metadata(&api_key);
            if is_claude_oauth && base_url.is_none() {
                (
                    "anthropic".to_owned(),
                    PoolAccountKind::ClaudeOauth,
                    None,
                    "Claude Code OAuth",
                )
            } else if is_anthropic_key && base_url.is_none() {
                (
                    "anthropic".to_owned(),
                    PoolAccountKind::ApiKey,
                    None,
                    "Anthropic API Key",
                )
            } else if (meta.chatgpt_account_id.is_some() || refresh_token.is_some())
                && base_url.is_none()
            {
                (
                    "openai".to_owned(),
                    PoolAccountKind::CodexOauth,
                    None,
                    "Codex OAuth",
                )
            } else {
                let prov = default_provider_for_source(req.source, req.provider.as_deref());
                let kind = if base_url.is_some() {
                    PoolAccountKind::ExternalRelay
                } else {
                    PoolAccountKind::ApiKey
                };
                (prov, kind, base_url, "导入订阅")
            }
        }
    };

    Ok(vec![ParsedImportAccount {
        provider,
        label: truncate_label(label_override.unwrap_or(default_label)),
        kind,
        api_key,
        upstream_base_url: effective_url,
        auth_mode: req.auth_mode,
        refresh_token,
        expires_at: req.expires_at,
        account_id,
        egress_proxy_url: req.egress_proxy_url.clone(),
        max_concurrency: req.max_concurrency,
        soft_limit_requests_5h: req.soft_limit_requests_5h,
    }])
}

fn parse_json_payload(
    val: &Value,
    req: &ImportSubscriptionsRequest,
    label_override: Option<&str>,
) -> Result<Vec<ParsedImportAccount>, CoreError> {
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let item_label = label_override.map(|l| format!("{l} #{}", i + 1));
            out.push(parse_single_json_object(
                item,
                req,
                item_label.as_deref(),
                i + 1,
            )?);
        }
        return Ok(out);
    }
    if let Some(arr) = val
        .get("accounts")
        .or_else(|| val.get("subscriptions"))
        .and_then(Value::as_array)
    {
        let mut out = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let item_label = label_override.map(|l| format!("{l} #{}", i + 1));
            out.push(parse_single_json_object(
                item,
                req,
                item_label.as_deref(),
                i + 1,
            )?);
        }
        return Ok(out);
    }
    Ok(vec![parse_single_json_object(val, req, label_override, 1)?])
}

fn parse_single_json_object(
    val: &Value,
    req: &ImportSubscriptionsRequest,
    label_override: Option<&str>,
    idx: usize,
) -> Result<ParsedImportAccount, CoreError> {
    // 1. Claude Code .credentials.json
    if (val.get("claudeAiOauth").is_some()
        || (req.source == SubscriptionImportSource::Cc
            && str_field(val, &["accessToken"]).is_some()))
        && let Some((acc, _)) = parse_claude_credentials_json(val, label_override)
    {
        return Ok(acc);
    }
    // 2. Claude Code settings.json
    if val.get("env").and_then(Value::as_object).is_some()
        && let Some(acc) = parse_claude_settings_json(val, label_override)
    {
        return Ok(acc);
    }
    // 3. Codex auth.json
    if (val.get("tokens").is_some()
        || str_field(val, &["OPENAI_API_KEY", "CODEX_API_KEY"]).is_some())
        && let Some((acc, _)) =
            parse_codex_auth_json(val, req.upstream_base_url.as_deref(), label_override)
    {
        return Ok(acc);
    }

    // 4. Generic OpenAI / Anthropic compatible API object or OAuth token object
    let api_key = str_field(
        val,
        &[
            "api_key",
            "apiKey",
            "key",
            "token",
            "auth_token",
            "authToken",
            "access_token",
            "accessToken",
        ],
    )
    .ok_or_else(|| {
        CoreError::InvalidInput(format!("JSON 第 {idx} 项缺少 api_key / access_token 字段"))
    })?;
    let refresh_token = str_field(val, &["refresh_token", "refreshToken"]);
    let expires_at = i64_field(val, &["expires_at", "expiresAt"]);
    let account_id = str_field(val, &["account_id", "accountId", "chatgpt_account_id"]);
    let base_url = str_field(val, &["upstream_base_url", "base_url", "baseUrl", "url"])
        .or_else(|| req.upstream_base_url.clone())
        .filter(|u| !u.trim().is_empty());
    let explicit_prov = str_field(val, &["provider", "format"]);
    let provider = match explicit_prov.as_deref() {
        Some("anthropic" | "anthropic_compatible" | "claude" | "cc") => "anthropic".to_owned(),
        Some("openai" | "openai_compatible" | "codex") => "openai".to_owned(),
        Some(other) => other.to_ascii_lowercase(),
        None => default_provider_for_source(req.source, req.provider.as_deref()),
    };
    let explicit_kind = str_field(val, &["kind"]).and_then(|k| match k.as_str() {
        "api_key" => Some(PoolAccountKind::ApiKey),
        "external_relay" => Some(PoolAccountKind::ExternalRelay),
        "claude_oauth" => Some(PoolAccountKind::ClaudeOauth),
        "codex_oauth" => Some(PoolAccountKind::CodexOauth),
        _ => None,
    });
    let auth_mode = str_field(val, &["auth_mode", "authMode"])
        .and_then(|s| parse_auth_mode_str(&s))
        .or(req.auth_mode);
    let egress_proxy_url = str_field(val, &["egress_proxy_url", "egressProxyUrl", "proxy"]);
    let max_concurrency = val
        .get("max_concurrency")
        .or_else(|| val.get("maxConcurrency"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let soft_limit_requests_5h = val
        .get("soft_limit_requests_5h")
        .or_else(|| val.get("softLimitRequests5h"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());

    let (kind, effective_url) = if let Some(k) = explicit_kind {
        (
            k,
            if k == PoolAccountKind::ExternalRelay {
                base_url
            } else {
                None
            },
        )
    } else if let Some(u) = base_url {
        let is_official = (provider == "anthropic" && is_official_anthropic_url(&u))
            || (provider == "openai" && is_official_openai_url(&u));
        if is_official {
            (PoolAccountKind::ApiKey, None)
        } else {
            (PoolAccountKind::ExternalRelay, Some(u))
        }
    } else if api_key.starts_with("sk-ant-oat")
        || (provider == "anthropic" && refresh_token.is_some())
    {
        (PoolAccountKind::ClaudeOauth, None)
    } else if provider != "anthropic"
        && (refresh_token.is_some()
            || account_id.is_some()
            || extract_jwt_metadata(&api_key).chatgpt_account_id.is_some())
    {
        (PoolAccountKind::CodexOauth, None)
    } else {
        (PoolAccountKind::ApiKey, None)
    };

    let obj_label = str_field(val, &["label", "name"]);
    let fallback_label = format!("订阅 #{idx}");
    let label = truncate_label(
        obj_label
            .as_deref()
            .or(label_override)
            .unwrap_or(&fallback_label),
    );

    Ok(ParsedImportAccount {
        provider,
        label,
        kind,
        api_key,
        upstream_base_url: effective_url,
        auth_mode,
        refresh_token,
        expires_at,
        account_id,
        egress_proxy_url,
        max_concurrency,
        soft_limit_requests_5h,
    })
}

fn parse_text_payload(
    raw: &str,
    req: &ImportSubscriptionsRequest,
    label_override: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<Vec<ParsedImportAccount>, CoreError> {
    // 1. Check if payload looks like .env / shell export KEY=VALUE assignments.
    let mut env_map: HashMap<String, String> = HashMap::new();
    let mut has_env_lines = false;
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let stripped = line.strip_prefix("export ").unwrap_or(line).trim();
        if let Some((k, v)) = stripped.split_once('=') {
            let key = k.trim();
            if !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                if !val.is_empty() {
                    env_map.insert(key.to_owned(), val.to_owned());
                    has_env_lines = true;
                }
            }
        }
    }
    if has_env_lines {
        let mut results = Vec::new();
        if let Some(cred) = env_map
            .get("ANTHROPIC_AUTH_TOKEN")
            .or_else(|| env_map.get("CLAUDE_CODE_OAUTH_TOKEN"))
            .or_else(|| env_map.get("ANTHROPIC_API_KEY"))
        {
            let used_auth_token = env_map.contains_key("ANTHROPIC_AUTH_TOKEN");
            let base = env_map
                .get("ANTHROPIC_BASE_URL")
                .cloned()
                .or_else(|| req.upstream_base_url.clone())
                .filter(|u| !is_official_anthropic_url(u));
            let kind = if base.is_some() {
                PoolAccountKind::ExternalRelay
            } else if cred.starts_with("sk-ant-oat") {
                PoolAccountKind::ClaudeOauth
            } else {
                PoolAccountKind::ApiKey
            };
            results.push(ParsedImportAccount {
                provider: "anthropic".into(),
                label: truncate_label(label_override.unwrap_or("Anthropic 环境变量导入")),
                kind,
                api_key: cred.clone(),
                upstream_base_url: base,
                auth_mode: req.auth_mode.or(Some(if used_auth_token {
                    RelayAuthMode::Bearer
                } else {
                    RelayAuthMode::Default
                })),
                refresh_token: None,
                expires_at: None,
                account_id: None,
                egress_proxy_url: None,
                max_concurrency: None,
                soft_limit_requests_5h: None,
            });
        }
        if let Some(cred) = env_map
            .get("OPENAI_API_KEY")
            .or_else(|| env_map.get("CODEX_API_KEY"))
        {
            let base = env_map
                .get("OPENAI_BASE_URL")
                .cloned()
                .or_else(|| req.upstream_base_url.clone())
                .filter(|u| !is_official_openai_url(u));
            let kind = if base.is_some() {
                PoolAccountKind::ExternalRelay
            } else {
                PoolAccountKind::ApiKey
            };
            results.push(ParsedImportAccount {
                provider: "openai".into(),
                label: truncate_label(label_override.unwrap_or("OpenAI 环境变量导入")),
                kind,
                api_key: cred.clone(),
                upstream_base_url: base,
                auth_mode: req.auth_mode,
                refresh_token: None,
                expires_at: None,
                account_id: None,
                egress_proxy_url: None,
                max_concurrency: None,
                soft_limit_requests_5h: None,
            });
        }
        if let Some(cred) = env_map.get("DEEPSEEK_API_KEY") {
            let base = env_map.get("DEEPSEEK_BASE_URL").cloned();
            let kind = if base.is_some() {
                PoolAccountKind::ExternalRelay
            } else {
                PoolAccountKind::ApiKey
            };
            results.push(ParsedImportAccount {
                provider: "deepseek".into(),
                label: truncate_label(label_override.unwrap_or("DeepSeek 环境变量导入")),
                kind,
                api_key: cred.clone(),
                upstream_base_url: base,
                auth_mode: req.auth_mode,
                refresh_token: None,
                expires_at: None,
                account_id: None,
                egress_proxy_url: None,
                max_concurrency: None,
                soft_limit_requests_5h: None,
            });
        }
        if let Some(cred) = env_map.get("OPENROUTER_API_KEY") {
            let base = env_map.get("OPENROUTER_BASE_URL").cloned();
            let kind = if base.is_some() {
                PoolAccountKind::ExternalRelay
            } else {
                PoolAccountKind::ApiKey
            };
            results.push(ParsedImportAccount {
                provider: "openrouter".into(),
                label: truncate_label(label_override.unwrap_or("OpenRouter 环境变量导入")),
                kind,
                api_key: cred.clone(),
                upstream_base_url: base,
                auth_mode: req.auth_mode,
                refresh_token: None,
                expires_at: None,
                account_id: None,
                egress_proxy_url: None,
                max_concurrency: None,
                soft_limit_requests_5h: None,
            });
        }
        if !results.is_empty() {
            return Ok(results);
        }
    }

    // 2. Multi-line batch: one entry per line (`key`, `url | key`, or `label | url | key`).
    let mut results = Vec::new();
    let default_base = req
        .upstream_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    for (idx, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = if line.contains('|') {
            line.split('|').map(str::trim).collect()
        } else if line.contains('\t') {
            line.split('\t').map(str::trim).collect()
        } else {
            vec![line]
        };

        let (line_label, line_url, key) = match parts.as_slice() {
            [k] => (None, default_base.clone(), (*k).to_owned()),
            [a, b] if a.starts_with("http://") || a.starts_with("https://") => {
                (None, Some((*a).to_owned()), (*b).to_owned())
            }
            [a, b] => (Some((*a).to_owned()), default_base.clone(), (*b).to_owned()),
            [a, b, c, ..] => (
                Some((*a).to_owned()),
                Some((*b).to_owned()).filter(|u| !u.is_empty()),
                (*c).to_owned(),
            ),
            [] => continue,
        };
        if key.is_empty() {
            warnings.push(format!("第 {} 行为空凭据，已跳过", idx + 1));
            continue;
        }

        let (provider, kind, effective_url) = match req.source {
            SubscriptionImportSource::Cc => {
                if let Some(u) = line_url.filter(|u| !is_official_anthropic_url(u)) {
                    (
                        "anthropic".to_owned(),
                        PoolAccountKind::ExternalRelay,
                        Some(u),
                    )
                } else if key.starts_with("sk-ant-oat") {
                    ("anthropic".to_owned(), PoolAccountKind::ClaudeOauth, None)
                } else {
                    ("anthropic".to_owned(), PoolAccountKind::ApiKey, None)
                }
            }
            SubscriptionImportSource::Codex => {
                let meta = extract_jwt_metadata(&key);
                if let Some(u) = line_url.filter(|u| !is_official_openai_url(u)) {
                    ("openai".to_owned(), PoolAccountKind::ExternalRelay, Some(u))
                } else if meta.chatgpt_account_id.is_some() || key.starts_with("eyJ") {
                    ("openai".to_owned(), PoolAccountKind::CodexOauth, None)
                } else {
                    ("openai".to_owned(), PoolAccountKind::ApiKey, None)
                }
            }
            SubscriptionImportSource::AnthropicCompatible => {
                let u = line_url.filter(|u| !is_official_anthropic_url(u));
                let k = if u.is_some() {
                    PoolAccountKind::ExternalRelay
                } else {
                    PoolAccountKind::ApiKey
                };
                ("anthropic".to_owned(), k, u)
            }
            SubscriptionImportSource::OpenaiCompatible => {
                let prov = default_provider_for_source(req.source, req.provider.as_deref());
                let u = line_url.filter(|u| !(prov == "openai" && is_official_openai_url(u)));
                let k = if u.is_some() {
                    PoolAccountKind::ExternalRelay
                } else {
                    PoolAccountKind::ApiKey
                };
                (prov, k, u)
            }
            SubscriptionImportSource::Auto => {
                if key.starts_with("sk-ant-oat") && line_url.is_none() {
                    ("anthropic".to_owned(), PoolAccountKind::ClaudeOauth, None)
                } else if key.starts_with("sk-ant-") && line_url.is_none() {
                    ("anthropic".to_owned(), PoolAccountKind::ApiKey, None)
                } else if extract_jwt_metadata(&key).chatgpt_account_id.is_some()
                    && line_url.is_none()
                {
                    ("openai".to_owned(), PoolAccountKind::CodexOauth, None)
                } else {
                    let prov = default_provider_for_source(req.source, req.provider.as_deref());
                    let k = if line_url.is_some() {
                        PoolAccountKind::ExternalRelay
                    } else {
                        PoolAccountKind::ApiKey
                    };
                    (prov, k, line_url)
                }
            }
        };

        let n = results.len() + 1;
        let label = match (line_label, label_override) {
            (Some(l), _) => truncate_label(&l),
            (None, Some(prefix)) => truncate_label(&format!("{prefix} #{n}")),
            (None, None) => truncate_label(&format!("导入订阅 #{n}")),
        };
        results.push(ParsedImportAccount {
            provider,
            label,
            kind,
            api_key: key,
            upstream_base_url: effective_url,
            auth_mode: req.auth_mode,
            refresh_token: None,
            expires_at: None,
            account_id: None,
            egress_proxy_url: None,
            max_concurrency: None,
            soft_limit_requests_5h: None,
        });
    }

    if results.len() == 1
        && let Some(lbl) = label_override
    {
        results[0].label = truncate_label(lbl);
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_codex_key(dir: &FsPath, config: Option<&str>) -> Option<HostSubscriptionCandidate> {
        std::fs::write(dir.join("auth.json"), r#"{"OPENAI_API_KEY":"test-key"}"#).unwrap();
        if let Some(config) = config {
            std::fs::write(dir.join("config.toml"), config).unwrap();
        }
        let mut found = Vec::new();
        scan_codex_dir(dir, &mut found);
        found.pop().map(|candidate| candidate.public)
    }

    #[test]
    fn host_codex_key_uses_only_the_selected_provider() {
        let defaults = tempfile::tempdir().unwrap();
        let key = host_codex_key(defaults.path(), None).unwrap();
        assert_eq!(key.kind, PoolAccountKind::ApiKey);

        let providers = r#"
            [model_providers.standby]
            base_url = "https://standby.example.test/v1"
            requires_openai_auth = true
            [model_providers."work.relay"]
            base_url = "https://work.example.test/v1"
            requires_openai_auth = true
        "#;
        let key = host_codex_key(defaults.path(), Some(providers)).unwrap();
        assert_eq!(key.kind, PoolAccountKind::ApiKey);
        assert_eq!(key.upstream_base_url, None);

        let config = format!("openai_base_url = 'https://default.example.test/v1'\n{providers}");
        let key = host_codex_key(defaults.path(), Some(&config)).unwrap();
        assert_eq!(
            key.upstream_base_url.as_deref(),
            Some("https://default.example.test/v1")
        );

        let config = format!("model_provider = 'work.relay'\n{config}");
        let key = host_codex_key(defaults.path(), Some(&config)).unwrap();
        assert_eq!(key.kind, PoolAccountKind::ExternalRelay);
        assert_eq!(
            key.upstream_base_url.as_deref(),
            Some("https://work.example.test/v1")
        );
    }

    #[test]
    fn host_codex_key_skips_unresolved_or_separately_authenticated_providers() {
        let dir = tempfile::tempdir().unwrap();
        for config in [
            "[invalid TOML",
            "model_provider = 'unknown'\n[model_providers.other]\nbase_url = 'https://unused.example.test'",
            "profile = 'work'\n[profiles.work]\nmodel_provider = 'custom'",
            "model_provider = 'custom'\n[model_providers.custom]\nbase_url = 'https://anonymous.example.test'",
            "model_provider = 'custom'\n[model_providers.custom]\nbase_url = 'https://other.example.test'\nrequires_openai_auth = true\nenv_key = 'PROVIDER_KEY'",
        ] {
            assert!(
                host_codex_key(dir.path(), Some(config)).is_none(),
                "{config}"
            );
        }
        std::fs::write(
            dir.path().join("auth.json"),
            r#"{"tokens":{"access_token":"test-access"}}"#,
        )
        .unwrap();
        let mut found = Vec::new();
        scan_codex_dir(dir.path(), &mut found);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].public.kind, PoolAccountKind::CodexOauth);
        assert_eq!(found[0].public.upstream_base_url, None);
    }
}
