//! Subscription pool router (Phase 5A).
//!
//! Holds every space's pools in memory with their decrypted secrets, picks the account
//! for each proxied request, and moves accounts between states as the upstream answers:
//!
//! - a failure (out of credit, out of quota, rate limited, overloaded, an upstream or
//!   transport error, a restricted account) is classified by its status and words
//!   ([`super::failover`], after magpie) and rests the account `Exhausted` for as long as
//!   that kind needs: until the reset the upstream names (`retry-after`,
//!   `anthropic-ratelimit-*-reset`, `x-ratelimit-reset-*`, `resets_at`, "resets in 3h"),
//!   else a per-kind guess that climbs while the failure keeps coming back.
//! - `401` / `403` with no restriction words: `AuthFailed` until an admin resets it or
//!   replaces the key.
//! - a refusal of the request rather than the account (`451`, an unsupported region):
//!   the next account is asked and nobody rests.
//! - success with usage headers at or above the pool's drain threshold: `Draining`
//!   until the reported reset (or a default drain cooldown).
//! - success past the account's local 5-hour request cap: `Exhausted` until the window
//!   ends.
//!
//! Timed states end on their own. State changes are saved (so a restart does not hammer
//! a rate-limited account) and announced to [`PoolRouter::subscribe`]rs.
//!
//! Admin changes go through the router so the database (with its permission check and
//! audit entry, in one transaction) and the in-memory view never disagree.

use super::crypto::CredentialCipher;
use super::failover::{self, Failure, Strikes};
use crate::db::{
    AccountChange, Authorize, Db, ImportPool, PoolSnapshot, StoredAccountState, StoredPoolAccount,
};
use axum::http::HeaderMap;
use base64::Engine as _;
use om_core::ids::{PoolAccountId, PoolId, SessionId, SpaceId};
use om_core::proxy::ProviderKind;
use om_core::subscription_pool::{
    AddPoolAccountRequest, CreatePoolRequest, DEFAULT_DRAIN_THRESHOLD_PCT, DEFAULT_MAX_CONCURRENCY,
    DEFAULT_STICKY_TTL_SECS, PoolAccountKind, PoolAccountState, PoolAccountStatus,
    PoolAccountSummary, PoolFailoverEvent, PoolStrategy, RateLimitPlacement, RelayAuthMode,
    ReorderPoolAccountsRequest, SessionAffinity, SubscriptionPool, SubscriptionPoolDetail,
    UpdatePoolAccountRequest, UpdatePoolRequest, validate_account_id, validate_api_key,
    validate_concurrency, validate_refresh_token,
};
use om_core::{CoreError, CoreResult, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// Official Claude Code (`cc`) OAuth client id & token refresh endpoint.
pub const CLAUDE_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
pub const CLAUDE_OAUTH_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Official Codex CLI (`codex`) OAuth client id, token endpoint, and ChatGPT backend base URL.
pub const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_OAUTH_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
/// Refresh OAuth access tokens proactively when within 5 minutes of expiry.
const OAUTH_REFRESH_LEAD_MS: i64 = 5 * 60 * 1000;

/// Non-secret metadata decoded from the payload segment of a JWT (no signature check; used
/// purely for expiry scheduling and extracting ChatGPT workspace `account_id`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct JwtMetadata {
    pub expires_at_ms: Option<i64>,
    pub chatgpt_account_id: Option<String>,
    pub plan_type: Option<String>,
}

pub(crate) fn extract_jwt_metadata(token: &str) -> JwtMetadata {
    let mut parts = token.split('.');
    let (Some(_hdr), Some(payload_b64), Some(_sig)) = (parts.next(), parts.next(), parts.next())
    else {
        return JwtMetadata::default();
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64));
    let Ok(bytes) = decoded else {
        return JwtMetadata::default();
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return JwtMetadata::default();
    };
    let expires_at_ms = val
        .get("exp")
        .and_then(|v| v.as_i64())
        .map(|s| s.saturating_mul(1000));
    let auth_claim = val.get("https://api.openai.com/auth");
    let chatgpt_account_id = auth_claim
        .and_then(|c| c.get("chatgpt_account_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let plan_type = auth_claim
        .and_then(|c| c.get("chatgpt_plan_type"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    JwtMetadata {
        expires_at_ms,
        chatgpt_account_id,
        plan_type,
    }
}

/// Length of the local request window used by `soft_limit_requests_5h`.
pub const WINDOW_MS: i64 = 5 * 3600 * 1000;
/// Longest cooldown taken from upstream headers (a bogus header cannot park an account
/// for longer).
const MAX_COOLDOWN_MS: i64 = 7 * 24 * 3600 * 1000;
/// Sticky entries kept before stale ones are swept.
const MAX_STICKY: usize = 4096;
/// Longest allowed sticky TTL (24 hours).
const MAX_STICKY_TTL_SECS: u32 = 86_400;
/// Successful requests between two saves of an account's counters.
const SAVE_EVERY: u32 = 20;

/// Router settings.
#[derive(Debug, Clone)]
pub struct PoolRouterConfig {
    /// Cooldown after a rate limit that named no reset time.
    pub default_cooldown: Duration,
    /// Drain time when usage crossed the threshold and no reset time was given.
    pub default_drain: Duration,
    /// How long an admin's "switch to the next account" keeps the account out.
    pub manual_switch_cooldown: Duration,
    /// Accounts one request may try before the proxy answers with the last failure.
    pub max_attempts: usize,
    /// Allow loopback and plain-HTTP relay/egress targets (tests only; disabled by default).
    pub allow_loopback_targets: bool,
    /// Allow loopback & RFC1918 LAN `http(s)` OpenAI/Anthropic-compatible relays (e.g. Ollama,
    /// vLLM, LAN New-API), while still blocking link-local / cloud metadata addresses.
    pub allow_private_upstreams: bool,
    /// Override for Claude Code OAuth refresh endpoint (tests).
    pub claude_oauth_token_url: String,
    /// Override for Codex CLI OAuth refresh endpoint (tests).
    pub codex_oauth_token_url: String,
    /// Override for Codex ChatGPT OAuth backend base URL (tests).
    pub codex_oauth_base_url: String,
}

impl Default for PoolRouterConfig {
    fn default() -> Self {
        Self {
            default_cooldown: Duration::from_secs(60),
            default_drain: Duration::from_secs(15 * 60),
            manual_switch_cooldown: Duration::from_secs(3600),
            max_attempts: 4,
            allow_loopback_targets: false,
            allow_private_upstreams: false,
            claude_oauth_token_url: CLAUDE_OAUTH_TOKEN_URL.into(),
            codex_oauth_token_url: CODEX_OAUTH_TOKEN_URL.into(),
            codex_oauth_base_url: CODEX_OAUTH_BASE_URL.into(),
        }
    }
}

/// What is encrypted per account.
#[derive(Serialize, Deserialize)]
struct SecretPayload {
    api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    egress_proxy_url: Option<String>,
    #[serde(default)]
    auth_mode: RelayAuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
}

/// An account's decrypted secret. `Debug` never prints secret tokens or proxy URLs.
#[derive(Clone)]
pub struct AccountSecret {
    pub api_key: String,
    pub egress_proxy_url: Option<String>,
    pub auth_mode: RelayAuthMode,
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
    pub account_id: Option<String>,
}

impl fmt::Debug for AccountSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountSecret")
            .field("api_key", &"<redacted>")
            .field("has_egress_proxy", &self.egress_proxy_url.is_some())
            .field("auth_mode", &self.auth_mode)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at", &self.expires_at)
            .field("account_id", &self.account_id)
            .finish()
    }
}

struct AccountRt {
    summary: PoolAccountSummary,
    ciphertext: String,
    /// `None` when the stored secret could not be decrypted (wrong key, corruption).
    secret: Option<Arc<AccountSecret>>,
    /// Parsed relay base URL.
    base: Option<reqwest::Url>,
    state: PoolAccountState,
    window_used_pct: Option<f32>,
    window_started_at: Option<i64>,
    requests_in_window: u32,
    in_flight: u32,
    last_used_at: Option<i64>,
    unsaved: u32,
    /// Failures in a row, per backoff ladder; an answer clears them.
    strikes: Strikes,
    /// Why it rests and whether the upstream named the time (a guessed rest of a
    /// transient kind may be probed early when nothing else can answer).
    rest: Option<(Failure, bool)>,
    /// Whether this guessed rest window has already been probed once.
    probed: bool,
    /// Places a rate-limited account behind the others (`RateLimitPlacement::ToBack`);
    /// 0 keeps its own place.
    requeue: u64,
}

impl AccountRt {
    /// Ends a timed state whose time has come; true when it changed.
    fn recover(&mut self, now: i64) -> bool {
        match self.state.until() {
            Some(until) if until <= now => {
                self.state = PoolAccountState::Ready;
                self.window_used_pct = None;
                self.rest = None;
                self.probed = false;
                true
            }
            _ => false,
        }
    }

    fn healthy(&self) -> bool {
        self.summary.enabled && self.secret.is_some() && self.state == PoolAccountState::Ready
    }

    fn saturated(&self) -> bool {
        self.in_flight >= self.summary.max_concurrency.max(1)
    }

    fn stored_state(&self) -> StoredAccountState {
        StoredAccountState {
            account_id: self.summary.id.clone(),
            state: self.state.clone(),
            window_used_pct: self.window_used_pct,
            window_started_at: self.window_started_at,
            requests_in_window: self.requests_in_window,
            last_used_at: self.last_used_at,
        }
    }
}

struct PoolRt {
    pool: SubscriptionPool,
    accounts: Vec<AccountRt>,
}

impl PoolRt {
    fn active(&self) -> Option<&PoolAccountId> {
        self.accounts
            .iter()
            .find(|a| a.healthy())
            .map(|a| &a.summary.id)
    }
}

/// Where a conversation was last sent, for [`SessionAffinity`].
#[derive(Debug, Clone)]
struct Stick {
    account: PoolAccountId,
    /// When it was last answered (or first sent there).
    at: i64,
    /// When the entry lapses (`sticky_ttl_secs` after `at`).
    expires: i64,
    /// It went there only because an account ahead of it was resting: under `Auto` it
    /// goes back at the next turn once one of those is ready again (magpie's stand-in).
    stand_in: bool,
}

/// Across turns, `Auto` keeps a conversation where it is while the vendor's prompt
/// cache is likely still warm (Anthropic's and OpenAI's default cache lives 5 minutes).
pub const AUTO_WARM_MS: i64 = 5 * 60 * 1000;

/// What a request says about its conversation, for [`SessionAffinity`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Ask {
    /// The agent is sending tool results back: the same turn goes on.
    pub continues_turn: bool,
}

fn affinity_of(pool: &SubscriptionPool) -> SessionAffinity {
    // The old sticky strategy is whole-session affinity.
    match (pool.strategy, pool.session_affinity) {
        (PoolStrategy::StickyThenDrain, SessionAffinity::Auto) => SessionAffinity::Session,
        (_, a) => a,
    }
}

/// Records where a conversation went, sweeping lapsed entries when the map is full.
fn stick_to(
    map: &mut HashMap<(PoolId, SessionId), Stick>,
    key: (PoolId, SessionId),
    stick: Stick,
    now: i64,
) {
    if map.len() >= MAX_STICKY && !map.contains_key(&key) {
        map.retain(|_, s| s.expires > now);
        if map.len() >= MAX_STICKY
            && let Some(oldest) = map.iter().min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, stick);
}

/// Whether a conversation last answered by `stick` stays there for this request.
fn keeps(affinity: SessionAffinity, stick: &Stick, ask: Ask, now: i64) -> bool {
    if stick.expires <= now {
        return false;
    }
    match affinity {
        SessionAffinity::Off => false,
        SessionAffinity::Turn => ask.continues_turn,
        SessionAffinity::Auto => ask.continues_turn || now - stick.at < AUTO_WARM_MS,
        SessionAffinity::Session | SessionAffinity::Strict => true,
    }
}

#[derive(Default)]
struct State {
    pools: HashMap<PoolId, PoolRt>,
    /// Hands out [`AccountRt::requeue`] places.
    requeue_seq: u64,
    /// `(pool, session) -> where the conversation was last answered`
    sticky: HashMap<(PoolId, SessionId), Stick>,
}

/// Why no account could be leased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireError {
    /// Every account (fallbacks included) is out; the earliest comes back at `retry_at`.
    Exhausted { retry_at: Option<i64> },
    /// Healthy accounts exist but all are at their concurrency limit.
    Busy,
}

/// Outcome of an OAuth token refresh attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OAuthRefreshError {
    Transport,
    Rejected(String),
}

/// How an upstream answered a leased request.
#[derive(Debug)]
pub enum Outcome<'a> {
    /// The upstream's answer: a success, or an error about the request itself that
    /// another account would give too.
    Response { status: u16, headers: &'a HeaderMap },
    /// A failure another account may not have ([`failover::classify`]).
    Failed {
        failure: Failure,
        status: u16,
        headers: Option<&'a HeaderMap>,
        /// The start of the error body, for a reset time written in it.
        body: &'a [u8],
    },
}

impl<'a> Outcome<'a> {
    /// Classifies an upstream answer from its status, headers and (error) body.
    pub fn classify(status: u16, headers: &'a HeaderMap, body: &'a [u8]) -> Self {
        match failover::classify(status, headers, body) {
            Some(failure) => Self::Failed {
                failure,
                status,
                headers: Some(headers),
                body,
            },
            None => Self::Response { status, headers },
        }
    }

    /// No answer at all (connect error, timeout).
    pub fn transport() -> Self {
        Self::Failed {
            failure: Failure::Transport,
            status: 0,
            headers: None,
            body: &[],
        }
    }

    /// The key could not even be sent (not a valid header value).
    pub fn unusable_key() -> Self {
        Self::Failed {
            failure: Failure::Auth,
            status: 0,
            headers: None,
            body: &[],
        }
    }

    /// Whether another account should be tried.
    pub fn retry_elsewhere(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }
}

/// One account reserved for one request; frees its concurrency slot when dropped.
pub struct PoolLease {
    router: Arc<PoolRouter>,
    pub space_id: SpaceId,
    pub pool_id: PoolId,
    pub account_id: PoolAccountId,
    pub kind: PoolAccountKind,
    pub secret: Arc<AccountSecret>,
    /// Relay base URL; `None` means the provider's own upstream.
    pub base: Option<reqwest::Url>,
    /// The conversation the request belongs to.
    pub session: SessionId,
    /// The conversation was kept on this account by its affinity.
    pub kept: bool,
    /// `SessionAffinity::Strict` kept it: no other account may answer.
    pub strict: bool,
}

impl fmt::Debug for PoolLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolLease")
            .field("pool_id", &self.pool_id)
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl Drop for PoolLease {
    fn drop(&mut self) {
        let mut st = self.router.lock();
        if let Some(a) = st.pools.get_mut(&self.pool_id).and_then(|p| {
            p.accounts
                .iter_mut()
                .find(|a| a.summary.id == self.account_id)
        }) {
            a.in_flight = a.in_flight.saturating_sub(1);
        }
    }
}

/// The pools of every space, in memory, plus their admin operations.
pub struct PoolRouter {
    db: Db,
    cipher: CredentialCipher,
    config: PoolRouterConfig,
    /// Key-proxy provider ids pools may serve, mapped to their protocol kind.
    provider_kinds: HashMap<String, ProviderKind>,
    state: Mutex<State>,
    events: broadcast::Sender<PoolFailoverEvent>,
    reload_lock: tokio::sync::Mutex<()>,
    /// Per-account locks serializing OAuth refresh token rotations.
    refresh_locks: Mutex<HashMap<PoolAccountId, Arc<tokio::sync::Mutex<()>>>>,
}

impl fmt::Debug for PoolRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolRouter")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn infer_provider_kind(id: &str) -> ProviderKind {
    if id.eq_ignore_ascii_case("anthropic") {
        ProviderKind::Anthropic
    } else {
        ProviderKind::OpenAi
    }
}

impl PoolRouter {
    /// Loads every pool. `providers` are the key proxy's provider ids. Accounts whose
    /// secret cannot be decrypted load as `AuthFailed` instead of failing startup.
    pub async fn load(
        db: Db,
        cipher: CredentialCipher,
        config: PoolRouterConfig,
        providers: impl IntoIterator<Item = String>,
    ) -> CoreResult<Arc<Self>> {
        let kinds = providers
            .into_iter()
            .map(|id| {
                let k = infer_provider_kind(&id);
                (id, k)
            })
            .collect::<HashMap<_, _>>();
        Self::load_with_kinds(db, cipher, config, kinds).await
    }

    /// Loads every pool with explicit `(provider_id -> ProviderKind)` mapping.
    pub async fn load_with_kinds(
        db: Db,
        cipher: CredentialCipher,
        config: PoolRouterConfig,
        provider_kinds: impl IntoIterator<Item = (String, ProviderKind)>,
    ) -> CoreResult<Arc<Self>> {
        let (events, _) = broadcast::channel(256);
        let router = Arc::new(Self {
            db,
            cipher,
            config,
            provider_kinds: provider_kinds.into_iter().collect(),
            state: Mutex::new(State::default()),
            events,
            reload_lock: tokio::sync::Mutex::new(()),
            refresh_locks: Mutex::new(HashMap::new()),
        });
        let snapshots = router.db.load_all_pools().await?;
        {
            let mut st = router.lock();
            for snap in snapshots {
                let rt = router.build_pool(snap, None);
                st.pools.insert(rt.pool.id.clone(), rt);
            }
        }
        Ok(router)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Accounts one request may try.
    pub fn max_attempts(&self) -> usize {
        self.config.max_attempts.max(1)
    }

    /// Whether private/loopback `http(s)` relay upstreams are allowed.
    pub fn allow_private_upstreams(&self) -> bool {
        self.config.allow_private_upstreams || self.config.allow_loopback_targets
    }

    /// Known provider kind, if registered.
    pub fn provider_kind(&self, provider: &str) -> Option<ProviderKind> {
        self.provider_kinds.get(provider).copied()
    }

    /// Failover events, for consoles.
    pub fn subscribe(&self) -> broadcast::Receiver<PoolFailoverEvent> {
        self.events.subscribe()
    }

    fn decrypt(&self, account: &StoredPoolAccount) -> Option<Arc<AccountSecret>> {
        let plain = self
            .cipher
            .decrypt(&account.secret_ciphertext, account.summary.id.as_str())
            .ok()?;
        let payload: SecretPayload = serde_json::from_slice(&plain).ok()?;
        Some(Arc::new(AccountSecret {
            api_key: payload.api_key,
            egress_proxy_url: payload.egress_proxy_url,
            auth_mode: payload.auth_mode,
            refresh_token: payload.refresh_token,
            expires_at: payload.expires_at,
            account_id: payload.account_id,
        }))
    }

    fn resolve_account_base(&self, summary: &PoolAccountSummary) -> Option<reqwest::Url> {
        match summary.kind {
            PoolAccountKind::ExternalRelay => summary
                .upstream_base_url
                .as_deref()
                .and_then(|u| super::parse_upstream_base(u).ok()),
            PoolAccountKind::CodexOauth => {
                super::parse_upstream_base(&self.config.codex_oauth_base_url).ok()
            }
            PoolAccountKind::ApiKey | PoolAccountKind::ClaudeOauth => None,
        }
    }

    /// Builds a pool's runtime view from a snapshot, keeping the live state of accounts
    /// that `previous` already had with the same secret.
    fn build_pool(&self, snap: PoolSnapshot, mut previous: Option<PoolRt>) -> PoolRt {
        let mut accounts = Vec::with_capacity(snap.accounts.len());
        for (stored, saved) in snap.accounts {
            let old = previous.as_mut().and_then(|p| {
                let i = p
                    .accounts
                    .iter()
                    .position(|a| a.summary.id == stored.summary.id)?;
                Some(p.accounts.swap_remove(i))
            });
            let base = self.resolve_account_base(&stored.summary);
            match old {
                Some(mut a) if a.ciphertext == stored.secret_ciphertext => {
                    a.summary = stored.summary;
                    a.base = base;
                    accounts.push(a);
                }
                old => {
                    let secret = self.decrypt(&stored);
                    let mut a = AccountRt {
                        secret: secret.clone(),
                        base,
                        state: PoolAccountState::Ready,
                        window_used_pct: None,
                        window_started_at: None,
                        requests_in_window: 0,
                        in_flight: old.as_ref().map_or(0, |o| o.in_flight),
                        last_used_at: None,
                        unsaved: 0,
                        strikes: old.as_ref().map(|o| o.strikes).unwrap_or_default(),
                        rest: None,
                        probed: false,
                        requeue: old.as_ref().map_or(0, |o| o.requeue),
                        summary: stored.summary,
                        ciphertext: stored.secret_ciphertext,
                    };
                    if let Some(s) = saved {
                        a.state = s.state;
                        a.window_used_pct = s.window_used_pct;
                        a.window_started_at = s.window_started_at;
                        a.requests_in_window = s.requests_in_window;
                        a.last_used_at = s.last_used_at;
                    }
                    if secret.is_none() {
                        a.state = PoolAccountState::AuthFailed {
                            message: "stored credential cannot be decrypted (was OM_CREDENTIAL_KEY changed?)"
                                .into(),
                        };
                    }
                    accounts.push(a);
                }
            }
        }
        accounts.sort_by(|a, b| {
            (a.summary.priority, &a.summary.id).cmp(&(b.summary.priority, &b.summary.id))
        });
        PoolRt {
            pool: snap.pool,
            accounts,
        }
    }

    /// Re-reads every pool of `space` from the database (after an admin change).
    async fn reload_space(&self, space: &SpaceId) -> CoreResult<()> {
        // One reload at a time, so a slower reload never applies an older read.
        let _serial = self.reload_lock.lock().await;
        let pools = self.db.list_pools(space).await?;
        let mut snaps = Vec::with_capacity(pools.len());
        for p in pools {
            match self.db.load_pool(&p.id).await {
                Ok(s) => snaps.push(s),
                Err(CoreError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let mut st = self.lock();
        let mut previous: HashMap<PoolId, PoolRt> = HashMap::new();
        st.pools.retain(|id, rt| {
            if &rt.pool.space_id == space {
                previous.insert(
                    id.clone(),
                    std::mem::replace(
                        rt,
                        PoolRt {
                            pool: rt.pool.clone(),
                            accounts: Vec::new(),
                        },
                    ),
                );
                false
            } else {
                true
            }
        });
        for snap in snaps {
            let prev = previous.remove(&snap.pool.id);
            let rt = self.build_pool(snap, prev);
            st.pools.insert(rt.pool.id.clone(), rt);
        }
        let live: HashSet<PoolId> = st.pools.keys().cloned().collect();
        st.sticky.retain(|(p, _), _| live.contains(p));
        Ok(())
    }

    /// The pool sessions of `space` use for `provider`, if one is set up and enabled.
    pub fn pool_for(&self, space: &SpaceId, provider: &str) -> Option<PoolId> {
        let st = self.lock();
        st.pools
            .values()
            .find(|p| {
                &p.pool.space_id == space
                    && p.pool.provider == provider
                    && p.pool.is_default
                    && p.pool.enabled
            })
            .map(|p| p.pool.id.clone())
    }

    /// Removes sticky affinity entries for a session that ended or had its grant revoked.
    pub fn forget_session(&self, session_id: &SessionId) {
        let mut st = self.lock();
        st.sticky.retain(|(_, s), _| s != session_id);
    }

    /// Leases an account of `pool_id` (or of its fallbacks) for one request, skipping
    /// `excluded` accounts (those already tried for this request).
    pub fn acquire(
        self: &Arc<Self>,
        pool_id: &PoolId,
        session: &SessionId,
        excluded: &HashSet<PoolAccountId>,
    ) -> Result<PoolLease, AcquireError> {
        self.acquire_for(pool_id, session, Ask::default(), excluded)
    }

    /// [`PoolRouter::acquire`] with what the request says of its conversation.
    pub fn acquire_for(
        self: &Arc<Self>,
        pool_id: &PoolId,
        session: &SessionId,
        ask: Ask,
        excluded: &HashSet<PoolAccountId>,
    ) -> Result<PoolLease, AcquireError> {
        let now = now_ms();
        let mut st = self.lock();
        let mut visited = HashSet::new();
        let mut next = Some(pool_id.clone());
        let mut retry_at: Option<i64> = None;
        let mut recovered = Vec::new();
        while let Some(pid) = next.take() {
            if !visited.insert(pid.clone()) {
                break;
            }
            let sticky = st.sticky.get(&(pid.clone(), session.clone())).cloned();
            let Some(rt) = st.pools.get_mut(&pid) else {
                break;
            };
            next = rt.pool.fallback_pool_id.clone();
            if !rt.pool.enabled {
                continue;
            }
            for a in rt.accounts.iter_mut() {
                if a.recover(now) {
                    recovered.push(a.stored_state());
                }
            }
            let candidates = || {
                rt.accounts
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.healthy() && !excluded.contains(&a.summary.id))
            };
            let any_healthy = candidates().next().is_some();
            let free = |i: &usize| !rt.accounts[*i].saturated();
            let affinity = affinity_of(&rt.pool);
            let kept_on = sticky
                .filter(|stick| keeps(affinity, stick, ask, now))
                .filter(|stick| {
                    // A stand-in gives the conversation back at a new turn.
                    let back = affinity == SessionAffinity::Auto
                        && stick.stand_in
                        && !ask.continues_turn
                        && rt
                            .accounts
                            .iter()
                            .take_while(|a| a.summary.id != stick.account)
                            .any(|a| a.healthy() && !a.saturated());
                    !back
                })
                .map(|stick| stick.account);
            // Strict never moves a conversation: its account is asked whatever its state
            // (only one switched off, without a key, or already tried is let go).
            if affinity == SessionAffinity::Strict
                && let Some(acc) = &kept_on
                && let Some(i) = rt.accounts.iter().position(|a| {
                    &a.summary.id == acc
                        && a.summary.enabled
                        && a.secret.is_some()
                        && !excluded.contains(&a.summary.id)
                })
            {
                let a = &mut rt.accounts[i];
                if a.saturated() {
                    drop(st);
                    self.persist(recovered);
                    return Err(AcquireError::Busy);
                }
                a.in_flight += 1;
                a.last_used_at = Some(now);
                let lease = PoolLease {
                    router: Arc::clone(self),
                    space_id: rt.pool.space_id.clone(),
                    pool_id: pid.clone(),
                    account_id: a.summary.id.clone(),
                    kind: a.summary.kind,
                    secret: a.secret.clone().expect("checked above"),
                    base: a.base.clone(),
                    session: session.clone(),
                    kept: true,
                    strict: true,
                };
                drop(st);
                self.persist(recovered);
                return Ok(lease);
            }
            let sticky_pick = kept_on.and_then(|acc| {
                candidates()
                    .map(|(i, _)| i)
                    .filter(free)
                    .find(|&i| rt.accounts[i].summary.id == acc)
            });
            let kept = sticky_pick.is_some();
            let pick = sticky_pick.or_else(|| match rt.pool.strategy {
                PoolStrategy::SequentialDrain | PoolStrategy::StickyThenDrain => candidates()
                    .map(|(i, _)| i)
                    .filter(free)
                    .min_by_key(|&i| (rt.accounts[i].requeue, i)),
                PoolStrategy::LeastUsedWindow => {
                    candidates().map(|(i, _)| i).filter(free).min_by(|&x, &y| {
                        let (a, b) = (&rt.accounts[x], &rt.accounts[y]);
                        a.window_used_pct
                            .unwrap_or(0.0)
                            .total_cmp(&b.window_used_pct.unwrap_or(0.0))
                            .then(a.in_flight.cmp(&b.in_flight))
                            .then(a.summary.priority.cmp(&b.summary.priority))
                    })
                }
            });
            if let Some(i) = pick {
                // Picked while an account ahead of it rests: a stand-in.
                let stood_in = rt.accounts[..i]
                    .iter()
                    .any(|a| a.summary.enabled && a.secret.is_some() && !a.healthy());
                let a = &mut rt.accounts[i];
                a.in_flight += 1;
                a.last_used_at = Some(now);
                let lease = PoolLease {
                    router: Arc::clone(self),
                    space_id: rt.pool.space_id.clone(),
                    pool_id: pid.clone(),
                    account_id: a.summary.id.clone(),
                    kind: a.summary.kind,
                    secret: a.secret.clone().expect("healthy accounts have a secret"),
                    base: a.base.clone(),
                    session: session.clone(),
                    kept,
                    strict: false,
                };
                let ttl = i64::from(rt.pool.sticky_ttl_secs) * 1000;
                if affinity != SessionAffinity::Off {
                    // A kept conversation keeps the time of its last answer.
                    let (at, stand_in) = if kept {
                        st.sticky
                            .get(&(pid.clone(), session.clone()))
                            .map_or((now, false), |s| (s.at, s.stand_in))
                    } else {
                        (now, stood_in)
                    };
                    stick_to(
                        &mut st.sticky,
                        (pid, session.clone()),
                        Stick {
                            account: lease.account_id.clone(),
                            at,
                            expires: at.saturating_add(ttl),
                            stand_in,
                        },
                        now,
                    );
                }
                drop(st);
                self.persist(recovered);
                return Ok(lease);
            }
            if any_healthy {
                // Healthy but all busy: wait rather than spill into the fallback.
                drop(st);
                self.persist(recovered);
                return Err(AcquireError::Busy);
            }
            let earliest = rt
                .accounts
                .iter()
                .filter(|a| a.summary.enabled && a.secret.is_some())
                .filter_map(|a| a.state.until())
                .min();
            retry_at = match (retry_at, earliest) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (x, y) => x.or(y),
            };
        }
        // Nothing is ready. Like magpie's probeOne: ask the one whose guessed rest for a
        // passing failure (a rate limit, an overload, an upstream or transport error)
        // ends soonest, once, rather than answer 429 for a rest the upstream never named.
        // Rests the upstream named, and credit, quota or restriction rests, are kept.
        let probe = visited
            .iter()
            .filter_map(|pid| st.pools.get(pid).map(|rt| (pid, rt)))
            .filter(|(_, rt)| rt.pool.enabled)
            .flat_map(|(pid, rt)| {
                rt.accounts
                    .iter()
                    .enumerate()
                    .map(move |(i, a)| (pid, i, a))
            })
            .filter(|(_, _, a)| {
                a.summary.enabled
                    && a.secret.is_some()
                    && a.in_flight == 0
                    && !a.probed
                    && !excluded.contains(&a.summary.id)
                    && matches!(
                        a.rest,
                        Some((
                            Failure::Rate
                                | Failure::Overloaded
                                | Failure::Server
                                | Failure::Transport,
                            false
                        ))
                    )
            })
            .min_by_key(|(_, i, a)| (a.state.until().unwrap_or(i64::MAX), *i))
            .map(|(pid, i, _)| (pid.clone(), i));
        if let Some((pid, i)) = probe
            && let Some(rt) = st.pools.get_mut(&pid)
        {
            let a = &mut rt.accounts[i];
            a.probed = true;
            a.in_flight += 1;
            a.last_used_at = Some(now);
            let lease = PoolLease {
                router: Arc::clone(self),
                space_id: rt.pool.space_id.clone(),
                pool_id: pid,
                account_id: a.summary.id.clone(),
                kind: a.summary.kind,
                secret: a.secret.clone().expect("checked above"),
                base: a.base.clone(),
                session: session.clone(),
                kept: false,
                strict: false,
            };
            drop(st);
            self.persist(recovered);
            tracing::debug!(account = %lease.account_id, "probing a resting pool account");
            return Ok(lease);
        }
        drop(st);
        self.persist(recovered);
        Err(AcquireError::Exhausted { retry_at })
    }

    /// Records how the upstream answered `lease`'s request.
    pub fn report(&self, lease: &PoolLease, outcome: Outcome<'_>) {
        let now = now_ms();
        let mut guard = self.lock();
        let st: &mut State = &mut guard;
        let Some(rt) = st.pools.get_mut(&lease.pool_id) else {
            return;
        };
        let threshold = f32::from(rt.pool.drain_threshold_pct);
        let before = rt.active().cloned();
        let affinity = affinity_of(&rt.pool);
        let ttl = i64::from(rt.pool.sticky_ttl_secs) * 1000;
        let answered =
            matches!(outcome, Outcome::Response { status, .. } if (200..300).contains(&status));
        let failed =
            matches!(outcome, Outcome::Failed { failure, .. } if failure != Failure::Refused);
        let Some(a) = rt
            .accounts
            .iter_mut()
            .find(|a| a.summary.id == lease.account_id)
        else {
            return;
        };
        let mut changed = false;
        let mut reason = String::new();
        match outcome {
            Outcome::Failed {
                failure: Failure::Refused,
                ..
            } => return,
            Outcome::Failed {
                failure: Failure::Auth,
                status,
                ..
            } => {
                a.state = PoolAccountState::AuthFailed {
                    message: if status == 0 {
                        "the key is not a valid header value".into()
                    } else {
                        format!("upstream answered {status}")
                    },
                };
                reason = Failure::Auth.code().into();
                changed = true;
            }
            Outcome::Failed {
                failure,
                status,
                headers,
                body,
            } => {
                // Never extract a named reset timestamp from a 400 body, which may echo
                // caller-controlled prompt text.
                let stated = headers.and_then(|h| reset_at(h, now)).or_else(|| {
                    (status != 400)
                        .then(|| failover::reset_in_body(body, now))
                        .flatten()
                });
                let Some((until, named)) =
                    failover::rest_until(failure, stated, &mut a.strikes, now)
                else {
                    return;
                };
                reason = failure.code().into();
                a.rest = Some((failure, named));
                if failure == Failure::Rate
                    && rt.pool.rate_limit_placement == RateLimitPlacement::ToBack
                {
                    st.requeue_seq += 1;
                    a.requeue = st.requeue_seq;
                }
                a.state = PoolAccountState::Exhausted {
                    until,
                    reason: if status == 0 {
                        reason.clone()
                    } else {
                        format!("{reason} (upstream {status})")
                    },
                };
                changed = true;
            }
            Outcome::Response { status, headers } => {
                if !(200..300).contains(&status) {
                    return;
                }
                a.strikes = Strikes::default();
                a.probed = false;
                // A probed account that answered is back before its guessed rest ends.
                if matches!(a.rest, Some((_, false)))
                    && matches!(a.state, PoolAccountState::Exhausted { .. })
                {
                    a.state = PoolAccountState::Ready;
                    a.rest = None;
                    reason = "recovered".into();
                    changed = true;
                }
                if a.window_started_at.is_none_or(|s| now - s >= WINDOW_MS) {
                    a.window_started_at = Some(now);
                    a.requests_in_window = 0;
                }
                a.requests_in_window = a.requests_in_window.saturating_add(1);
                a.unsaved += 1;
                if let Some(pct) = used_pct(headers) {
                    a.window_used_pct = Some(pct);
                    if pct >= threshold && a.state == PoolAccountState::Ready {
                        let until = reset_at(headers, now)
                            .unwrap_or(now + self.config.default_drain.as_millis() as i64);
                        reason = "drain_threshold".into();
                        a.state = PoolAccountState::Draining {
                            until,
                            reason: format!("upstream reported {pct:.1}% used"),
                        };
                        changed = true;
                    }
                }
                if let Some(cap) = a.summary.soft_limit_requests_5h
                    && a.requests_in_window >= cap
                    && a.state == PoolAccountState::Ready
                {
                    let until = a.window_started_at.unwrap_or(now) + WINDOW_MS;
                    reason = "local_request_cap".into();
                    a.state = PoolAccountState::Exhausted {
                        until,
                        reason: format!("local cap of {cap} requests per 5h reached"),
                    };
                    changed = true;
                }
            }
        }
        let save = (changed || a.unsaved >= SAVE_EVERY).then(|| {
            a.unsaved = 0;
            a.stored_state()
        });
        let until = a.state.until();
        let event = changed.then(|| PoolFailoverEvent {
            space_id: rt.pool.space_id.clone(),
            pool_id: rt.pool.id.clone(),
            from_account_id: before.or_else(|| Some(lease.account_id.clone())),
            to_account_id: rt.active().cloned(),
            reason,
            until,
            ts: now,
        });
        // An answer renews the conversation's place; a failure lets it go (Strict keeps it).
        let key = (lease.pool_id.clone(), lease.session.clone());
        if answered && affinity != SessionAffinity::Off {
            let stand_in = st
                .sticky
                .get(&key)
                .is_some_and(|s| s.account == lease.account_id && s.stand_in);
            stick_to(
                &mut st.sticky,
                key,
                Stick {
                    account: lease.account_id.clone(),
                    at: now,
                    expires: now.saturating_add(ttl),
                    stand_in,
                },
                now,
            );
        } else if failed
            && affinity != SessionAffinity::Strict
            && st
                .sticky
                .get(&key)
                .is_some_and(|s| s.account == lease.account_id)
        {
            st.sticky.remove(&key);
        }
        drop(guard);
        if let Some(e) = event {
            tracing::info!(
                pool = %e.pool_id,
                from = ?e.from_account_id,
                to = ?e.to_account_id,
                reason = %e.reason,
                "subscription pool moved traffic"
            );
            let _ = self.events.send(e);
        }
        self.persist(save.into_iter().collect());
    }

    /// Saves states in the background (never on the request path).
    fn persist(&self, states: Vec<StoredAccountState>) {
        if states.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let db = self.db.clone();
        handle.spawn(async move {
            for s in states {
                if let Err(e) = db.save_pool_account_state(s).await {
                    tracing::warn!(error = %e, "saving pool account state failed");
                }
            }
        });
    }

    // ----- views -----

    fn detail_of(rt: &PoolRt, now: i64) -> SubscriptionPoolDetail {
        let active = rt.active().cloned();
        let accounts: Vec<_> = rt
            .accounts
            .iter()
            .map(|a| {
                // Show timed states that already ended as `Ready`.
                let state = match a.state.until() {
                    Some(u) if u <= now => PoolAccountState::Ready,
                    _ => a.state.clone(),
                };
                let (has_refresh_token, token_expires_at, oauth_account_id, auth_mode) =
                    match a.secret.as_deref() {
                        Some(sec) => (
                            sec.refresh_token.is_some(),
                            sec.expires_at,
                            sec.account_id.clone(),
                            (a.summary.kind == PoolAccountKind::ExternalRelay)
                                .then_some(sec.auth_mode),
                        ),
                        None => (false, None, None, None),
                    };
                PoolAccountStatus {
                    account: a.summary.clone(),
                    active: active.as_ref() == Some(&a.summary.id),
                    state,
                    window_used_pct: a.window_used_pct,
                    requests_in_window: a.requests_in_window,
                    in_flight: a.in_flight,
                    last_used_at: a.last_used_at,
                    has_refresh_token,
                    token_expires_at,
                    oauth_account_id,
                    auth_mode,
                }
            })
            .collect();
        let routable = rt.accounts.iter().any(|a| {
            a.summary.enabled
                && a.secret.is_some()
                && a.state.until().is_none_or(|u| u <= now)
                && !matches!(a.state, PoolAccountState::AuthFailed { .. })
        });
        let next_recovery_at = if routable {
            None
        } else {
            rt.accounts
                .iter()
                .filter(|a| a.summary.enabled)
                .filter_map(|a| a.state.until())
                .min()
        };
        SubscriptionPoolDetail {
            pool: rt.pool.clone(),
            accounts,
            next_recovery_at,
        }
    }

    /// A pool with its accounts' live state. Pools of other spaces are `NotFound`.
    pub fn detail(&self, space: &SpaceId, pool_id: &PoolId) -> CoreResult<SubscriptionPoolDetail> {
        let st = self.lock();
        st.pools
            .get(pool_id)
            .filter(|p| &p.pool.space_id == space)
            .map(|p| Self::detail_of(p, now_ms()))
            .ok_or_else(|| CoreError::NotFound(format!("pool {pool_id}")))
    }

    /// Every pool of a space, by name.
    pub fn list(&self, space: &SpaceId) -> Vec<SubscriptionPoolDetail> {
        let st = self.lock();
        let now = now_ms();
        let mut v: Vec<_> = st
            .pools
            .values()
            .filter(|p| &p.pool.space_id == space)
            .map(|p| Self::detail_of(p, now))
            .collect();
        v.sort_by(|a, b| a.pool.name.cmp(&b.pool.name));
        v
    }

    // ----- admin operations (each checks permissions and audits in the database) -----

    /// Creates a pool for one of the key proxy's providers.
    pub async fn create_pool(
        &self,
        space: &SpaceId,
        req: CreatePoolRequest,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        let pool = self.prepare_pool(space, req)?;
        let created = self.db.create_pool(pool, auth).await?;
        self.reload_space(space).await?;
        self.detail(space, &created.id)
    }

    pub(crate) fn prepare_pool(
        &self,
        space: &SpaceId,
        req: CreatePoolRequest,
    ) -> CoreResult<SubscriptionPool> {
        if !self.provider_kinds.contains_key(&req.provider) {
            return Err(CoreError::InvalidInput(format!(
                "unknown provider `{}`",
                req.provider
            )));
        }
        let sticky_ttl_secs = req.sticky_ttl_secs.unwrap_or(DEFAULT_STICKY_TTL_SECS);
        if sticky_ttl_secs > MAX_STICKY_TTL_SECS {
            return Err(CoreError::InvalidInput(format!(
                "sticky_ttl_secs must be at most {MAX_STICKY_TTL_SECS}"
            )));
        }
        let now = now_ms();
        Ok(SubscriptionPool {
            id: PoolId::new(),
            space_id: space.clone(),
            name: req.name.trim().to_owned(),
            provider: req.provider,
            strategy: req.strategy.unwrap_or_default(),
            drain_threshold_pct: req
                .drain_threshold_pct
                .unwrap_or(DEFAULT_DRAIN_THRESHOLD_PCT),
            sticky_ttl_secs,
            rate_limit_placement: req.rate_limit_placement.unwrap_or_default(),
            session_affinity: req.session_affinity.unwrap_or_default(),
            fallback_pool_id: req.fallback_pool_id,
            is_default: req.make_default.unwrap_or(false),
            enabled: true,
            created_at: now,
            updated_at: now,
        })
    }

    pub async fn update_pool(
        &self,
        pool_id: &PoolId,
        mut req: UpdatePoolRequest,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        if let Some(ttl) = req.sticky_ttl_secs
            && ttl > MAX_STICKY_TTL_SECS
        {
            return Err(CoreError::InvalidInput(format!(
                "sticky_ttl_secs must be at most {MAX_STICKY_TTL_SECS}"
            )));
        }
        req.name = req.name.map(|n| n.trim().to_owned());
        let pool = self.db.update_pool(pool_id, req, auth).await?;
        self.reload_space(&pool.space_id).await?;
        self.detail(&pool.space_id, pool_id)
    }

    pub async fn delete_pool(&self, pool_id: &PoolId, auth: Authorize) -> CoreResult<()> {
        let pool = self.db.delete_pool(pool_id, auth).await?;
        self.reload_space(&pool.space_id).await
    }

    fn validate_egress(&self, url: &str) -> CoreResult<()> {
        let parsed = reqwest::Url::parse(url)
            .map_err(|e| CoreError::InvalidInput(format!("egress_proxy_url: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5h")
            || parsed.host_str().is_none()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(CoreError::InvalidInput(
                "egress_proxy_url must be an http, https or socks5h URL with a host".into(),
            ));
        }
        super::validate_proxy_target_host_with_policy(
            &parsed,
            self.config.allow_loopback_targets,
            self.config.allow_private_upstreams,
        )?;
        reqwest::Proxy::all(url).map_err(|_| {
            CoreError::InvalidInput("egress_proxy_url is not a usable proxy".into())
        })?;
        Ok(())
    }

    fn seal_payload(&self, id: &PoolAccountId, payload: &SecretPayload) -> CoreResult<String> {
        let raw = serde_json::to_vec(payload).map_err(|e| CoreError::Storage(e.to_string()))?;
        self.cipher.encrypt(&raw, id.as_str())
    }

    /// Adds an account to a pool.
    pub async fn add_account(
        &self,
        pool_id: &PoolId,
        req: AddPoolAccountRequest,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        let priority = req.priority;
        let account = self.prepare_account(pool_id, req)?;
        self.db.add_pool_account(account, priority, auth).await?;
        let pool = self.db.get_pool(pool_id).await?;
        self.reload_space(&pool.space_id).await?;
        self.detail(&pool.space_id, pool_id)
    }

    pub(crate) async fn import_accounts(
        &self,
        space: &SpaceId,
        target: ImportPool,
        requests: Vec<AddPoolAccountRequest>,
        auth: Authorize,
    ) -> CoreResult<(SubscriptionPoolDetail, bool, Vec<PoolAccountId>)> {
        let pool_id = match &target {
            ImportPool::Existing(id) => id,
            ImportPool::DefaultOrNew(pool) => &pool.id,
        };
        let accounts = requests
            .into_iter()
            .map(|req| self.prepare_account(pool_id, req))
            .collect::<CoreResult<Vec<_>>>()?;
        let ids = accounts.iter().map(|a| a.summary.id.clone()).collect();
        let (pool_id, created) = self
            .db
            .import_pool_accounts(space, target, accounts, auth)
            .await?;
        self.reload_space(space).await?;
        Ok((self.detail(space, &pool_id)?, created, ids))
    }

    fn prepare_account(
        &self,
        pool_id: &PoolId,
        req: AddPoolAccountRequest,
    ) -> CoreResult<StoredPoolAccount> {
        validate_api_key(&req.api_key)?;
        let max_concurrency = req.max_concurrency.unwrap_or(DEFAULT_MAX_CONCURRENCY);
        validate_concurrency(max_concurrency)?;
        if req.soft_limit_requests_5h == Some(0) {
            return Err(CoreError::InvalidInput(
                "soft_limit_requests_5h must be at least 1".into(),
            ));
        }
        let base = match (req.kind, &req.upstream_base_url) {
            (PoolAccountKind::ExternalRelay, Some(u)) => {
                let parsed = super::parse_upstream_base(u)?;
                super::validate_proxy_target_host_with_policy(
                    &parsed,
                    self.config.allow_loopback_targets,
                    self.config.allow_private_upstreams,
                )?;
                let allow_http =
                    self.config.allow_loopback_targets || self.config.allow_private_upstreams;
                if !allow_http && parsed.scheme() != "https" {
                    return Err(CoreError::InvalidInput(
                        "external relay upstream_base_url must use https (set OM_ALLOW_PRIVATE_RELAY_UPSTREAMS=1 for local/LAN http relays)"
                            .into(),
                    ));
                }
                Some(parsed.as_str().trim_end_matches('/').to_owned())
            }
            (PoolAccountKind::ExternalRelay, None) => {
                return Err(CoreError::InvalidInput(
                    "an external relay needs upstream_base_url".into(),
                ));
            }
            (
                PoolAccountKind::ApiKey
                | PoolAccountKind::ClaudeOauth
                | PoolAccountKind::CodexOauth,
                Some(_),
            ) => {
                return Err(CoreError::InvalidInput(
                    "only external_relay accounts may set upstream_base_url".into(),
                ));
            }
            (
                PoolAccountKind::ApiKey
                | PoolAccountKind::ClaudeOauth
                | PoolAccountKind::CodexOauth,
                None,
            ) => None,
        };
        let refresh_token = req
            .refresh_token
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Some(rt) = &refresh_token {
            validate_refresh_token(rt)?;
        }
        let mut account_id = req
            .account_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let mut expires_at = req.expires_at;
        if req.kind == PoolAccountKind::CodexOauth {
            let meta = extract_jwt_metadata(&req.api_key);
            if account_id.is_none() {
                account_id = meta.chatgpt_account_id;
            }
            if expires_at.is_none() {
                expires_at = meta.expires_at_ms;
            }
        }
        if let Some(aid) = &account_id {
            validate_account_id(aid)?;
        }
        let auth_mode = if req.kind == PoolAccountKind::ExternalRelay {
            req.auth_mode.unwrap_or_default()
        } else {
            RelayAuthMode::Default
        };
        let egress = req.egress_proxy_url.filter(|u| !u.trim().is_empty());
        if let Some(e) = &egress {
            self.validate_egress(e)?;
        }
        let id = PoolAccountId::new();
        let now = now_ms();
        let payload = SecretPayload {
            api_key: req.api_key,
            egress_proxy_url: egress.clone(),
            auth_mode,
            refresh_token,
            expires_at,
            account_id,
        };
        Ok(StoredPoolAccount {
            secret_ciphertext: self.seal_payload(&id, &payload)?,
            summary: PoolAccountSummary {
                id,
                pool_id: pool_id.clone(),
                label: req.label.trim().to_owned(),
                priority: 0,
                kind: req.kind,
                upstream_base_url: base,
                has_egress_proxy: egress.is_some(),
                max_concurrency,
                soft_limit_requests_5h: req.soft_limit_requests_5h,
                enabled: true,
                created_at: now,
                updated_at: now,
            },
        })
    }

    /// Changes an account. Updating secrets/auth also clears any prior failure state.
    pub async fn update_account(
        &self,
        account_id: &PoolAccountId,
        req: UpdatePoolAccountRequest,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        if let Some(m) = req.max_concurrency {
            validate_concurrency(m)?;
        }
        if req.soft_limit_requests_5h == Some(0) {
            return Err(CoreError::InvalidInput(
                "soft_limit_requests_5h must be at least 1".into(),
            ));
        }
        let touches_secret = req.api_key.is_some()
            || req.egress_proxy_url.is_some()
            || req.refresh_token.is_some()
            || req.expires_at.is_some()
            || req.account_id.is_some()
            || req.auth_mode.is_some();
        let secret = if touches_secret {
            // Keep the parts not being replaced.
            let found = {
                let st = self.lock();
                st.pools
                    .values()
                    .flat_map(|p| p.accounts.iter())
                    .find(|a| &a.summary.id == account_id)
                    .map(|a| (a.summary.kind, a.secret.clone()))
            };
            let (kind, current) =
                found.ok_or_else(|| CoreError::NotFound(format!("pool account {account_id}")))?;
            let api_key = match (&req.api_key, &current) {
                (Some(k), _) => {
                    validate_api_key(k)?;
                    k.clone()
                }
                (None, Some(c)) => c.api_key.clone(),
                (None, None) => {
                    return Err(CoreError::InvalidInput(
                        "the stored key cannot be read; send a new api_key".into(),
                    ));
                }
            };
            let egress = match &req.egress_proxy_url {
                Some(e) if e.trim().is_empty() => None,
                Some(e) => {
                    self.validate_egress(e)?;
                    Some(e.clone())
                }
                None => current.as_ref().and_then(|c| c.egress_proxy_url.clone()),
            };
            let refresh_token = match &req.refresh_token {
                Some(rt) if rt.trim().is_empty() => None,
                Some(rt) => {
                    let trimmed = rt.trim().to_owned();
                    validate_refresh_token(&trimmed)?;
                    Some(trimmed)
                }
                None => current.as_ref().and_then(|c| c.refresh_token.clone()),
            };
            let mut oauth_account_id = match &req.account_id {
                Some(aid) if aid.trim().is_empty() => None,
                Some(aid) => {
                    let trimmed = aid.trim().to_owned();
                    validate_account_id(&trimmed)?;
                    Some(trimmed)
                }
                None => current.as_ref().and_then(|c| c.account_id.clone()),
            };
            let mut expires_at = req
                .expires_at
                .or_else(|| current.as_ref().and_then(|c| c.expires_at));
            if kind == PoolAccountKind::CodexOauth && req.api_key.is_some() {
                let meta = extract_jwt_metadata(&api_key);
                if req.account_id.is_none() && meta.chatgpt_account_id.is_some() {
                    oauth_account_id = meta.chatgpt_account_id;
                }
                if req.expires_at.is_none() && meta.expires_at_ms.is_some() {
                    expires_at = meta.expires_at_ms;
                }
            }
            let auth_mode = if kind == PoolAccountKind::ExternalRelay {
                req.auth_mode.unwrap_or_else(|| {
                    current
                        .as_ref()
                        .map_or(RelayAuthMode::Default, |c| c.auth_mode)
                })
            } else {
                RelayAuthMode::Default
            };
            let has_egress = egress.is_some();
            let payload = SecretPayload {
                api_key,
                egress_proxy_url: egress,
                auth_mode,
                refresh_token,
                expires_at,
                account_id: oauth_account_id,
            };
            Some((self.seal_payload(account_id, &payload)?, has_egress))
        } else {
            None
        };
        let change = AccountChange {
            label: req.label.map(|l| l.trim().to_owned()),
            enabled: req.enabled,
            max_concurrency: req.max_concurrency,
            soft_limit_requests_5h: if req.clear_soft_limit == Some(true) {
                Some(None)
            } else {
                req.soft_limit_requests_5h.map(Some)
            },
            secret,
        };
        let acc = self
            .db
            .update_pool_account(account_id, change, auth)
            .await?;
        let pool = self.db.get_pool(&acc.summary.pool_id).await?;
        self.reload_space(&pool.space_id).await?;
        self.detail(&pool.space_id, &pool.id)
    }

    /// Returns a fresh OAuth secret for `lease`, rotating via `refresh_token` if expired
    /// (within 5 minutes) or `force == true`. Concurrent callers for the same account share
    /// one serialized refresh lock so refresh tokens are never reused simultaneously.
    pub(super) async fn ensure_fresh_oauth_secret(
        &self,
        lease: &PoolLease,
        client: &reqwest::Client,
        force: bool,
    ) -> Result<Arc<AccountSecret>, OAuthRefreshError> {
        if !matches!(
            lease.kind,
            PoolAccountKind::ClaudeOauth | PoolAccountKind::CodexOauth
        ) {
            return Ok(lease.secret.clone());
        }
        let needs_refresh = |sec: &AccountSecret| -> bool {
            if sec.refresh_token.is_none() {
                return false;
            }
            if force {
                return true;
            }
            sec.expires_at
                .is_some_and(|exp| exp <= now_ms().saturating_add(OAUTH_REFRESH_LEAD_MS))
        };
        if !needs_refresh(&lease.secret) {
            return Ok(lease.secret.clone());
        }

        let lock = {
            let mut map = self
                .refresh_locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(lease.account_id.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;

        // Re-check latest in-memory secret in case another request already refreshed it.
        let latest = {
            let st = self.lock();
            st.pools
                .get(&lease.pool_id)
                .and_then(|p| p.accounts.iter().find(|a| a.summary.id == lease.account_id))
                .and_then(|a| a.secret.clone())
        };
        let current = latest.unwrap_or_else(|| lease.secret.clone());
        if !force && !needs_refresh(&current) {
            return Ok(current);
        }
        if force && current.api_key != lease.secret.api_key {
            return Ok(current);
        }
        let Some(refresh_token) = current.refresh_token.clone() else {
            return Ok(current);
        };

        let (url, client_id, is_claude) = match lease.kind {
            PoolAccountKind::ClaudeOauth => (
                self.config.claude_oauth_token_url.as_str(),
                CLAUDE_OAUTH_CLIENT_ID,
                true,
            ),
            PoolAccountKind::CodexOauth => (
                self.config.codex_oauth_token_url.as_str(),
                CODEX_OAUTH_CLIENT_ID,
                false,
            ),
            _ => return Ok(current),
        };

        let mut req_builder = client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json");
        if is_claude {
            req_builder = req_builder
                .header("anthropic-beta", "oauth-2025-04-20")
                .header(reqwest::header::USER_AGENT, "claude-code/2.0");
        }
        let req_payload = serde_json::to_vec(&serde_json::json!({
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
            "client_id": client_id,
        }))
        .map_err(|_| OAuthRefreshError::Transport)?;
        let resp = req_builder
            .body(req_payload)
            .send()
            .await
            .map_err(|_| OAuthRefreshError::Transport)?;

        let status = resp.status().as_u16();
        let raw_body = resp.bytes().await.unwrap_or_default();
        let body: serde_json::Value =
            serde_json::from_slice(&raw_body).unwrap_or(serde_json::Value::Null);
        if !(200..300).contains(&status) {
            return if matches!(status, 400 | 401 | 403) {
                Err(OAuthRefreshError::Rejected(format!(
                    "OAuth token refresh failed (HTTP {status})"
                )))
            } else {
                Err(OAuthRefreshError::Transport)
            };
        }

        let Some(new_access) = body
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            return Err(OAuthRefreshError::Rejected(
                "OAuth token refresh response missing access_token".into(),
            ));
        };
        if validate_api_key(&new_access).is_err() {
            return Err(OAuthRefreshError::Rejected(
                "refreshed OAuth access_token has invalid format".into(),
            ));
        }

        let new_refresh = body
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && validate_refresh_token(s).is_ok())
            .map(ToOwned::to_owned)
            .or_else(|| current.refresh_token.clone());

        let new_expires_at = body
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .filter(|&secs| secs > 0)
            .map(|secs| now_ms().saturating_add(secs.saturating_mul(1000)))
            .or_else(|| {
                if !is_claude {
                    extract_jwt_metadata(&new_access).expires_at_ms
                } else {
                    None
                }
            })
            .or(current.expires_at);

        let new_account_id = if !is_claude {
            extract_jwt_metadata(&new_access)
                .chatgpt_account_id
                .or_else(|| current.account_id.clone())
        } else {
            current.account_id.clone()
        };

        let payload = SecretPayload {
            api_key: new_access.clone(),
            egress_proxy_url: current.egress_proxy_url.clone(),
            auth_mode: current.auth_mode,
            refresh_token: new_refresh.clone(),
            expires_at: new_expires_at,
            account_id: new_account_id.clone(),
        };
        let sealed = self
            .seal_payload(&lease.account_id, &payload)
            .map_err(|_| OAuthRefreshError::Transport)?;

        if let Err(e) = self
            .db
            .rotate_pool_account_secret(&lease.account_id, sealed.clone())
            .await
        {
            tracing::warn!(
                account = %lease.account_id,
                error = %e,
                "failed to persist rotated OAuth token to SQLite"
            );
        }

        let updated = Arc::new(AccountSecret {
            api_key: new_access,
            egress_proxy_url: current.egress_proxy_url.clone(),
            auth_mode: current.auth_mode,
            refresh_token: new_refresh,
            expires_at: new_expires_at,
            account_id: new_account_id,
        });
        {
            let mut st = self.lock();
            if let Some(a) = st.pools.get_mut(&lease.pool_id).and_then(|p| {
                p.accounts
                    .iter_mut()
                    .find(|a| a.summary.id == lease.account_id)
            }) {
                a.secret = Some(updated.clone());
                a.ciphertext = sealed;
            }
        }
        tracing::info!(
            account = %lease.account_id,
            kind = ?lease.kind,
            "refreshed OAuth subscription token"
        );
        Ok(updated)
    }

    pub async fn delete_account(
        &self,
        account_id: &PoolAccountId,
        auth: Authorize,
    ) -> CoreResult<()> {
        let acc = self.db.delete_pool_account(account_id, auth).await?;
        let pool = self.db.get_pool(&acc.summary.pool_id).await?;
        self.reload_space(&pool.space_id).await
    }

    pub async fn reorder(
        &self,
        pool_id: &PoolId,
        req: ReorderPoolAccountsRequest,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        self.db
            .reorder_pool_accounts(pool_id, req.account_ids, auth)
            .await?;
        let pool = self.db.get_pool(pool_id).await?;
        self.reload_space(&pool.space_id).await?;
        self.detail(&pool.space_id, pool_id)
    }

    /// Puts an account back to `Ready` (clears cooldowns and `AuthFailed`).
    pub async fn reset_account(
        &self,
        pool_id: &PoolId,
        account_id: &PoolAccountId,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        self.set_state(pool_id, account_id, auth, "pool.account_reset", |_| {
            PoolAccountState::Ready
        })
        .await
    }

    /// Moves traffic off an account for the manual-switch cooldown.
    pub async fn switch_away(
        &self,
        pool_id: &PoolId,
        account_id: &PoolAccountId,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPoolDetail> {
        let cooldown = self.config.manual_switch_cooldown.as_millis() as i64;
        self.set_state(
            pool_id,
            account_id,
            auth,
            "pool.account_switched_away",
            move |now| PoolAccountState::Draining {
                until: now + cooldown,
                reason: "switched away by an admin".into(),
            },
        )
        .await
    }

    async fn set_state(
        &self,
        pool_id: &PoolId,
        account_id: &PoolAccountId,
        auth: Authorize,
        action: &str,
        state: impl FnOnce(i64) -> PoolAccountState,
    ) -> CoreResult<SubscriptionPoolDetail> {
        // Check the account belongs to the pool before authorizing / auditing.
        let known = {
            let st = self.lock();
            st.pools
                .get(pool_id)
                .is_some_and(|p| p.accounts.iter().any(|a| &a.summary.id == account_id))
        };
        if !known {
            return Err(CoreError::NotFound(format!("pool account {account_id}")));
        }
        let pool = self
            .db
            .authorize_pool_action(
                pool_id,
                auth,
                action,
                account_id.as_str(),
                serde_json::json!({"pool_id": pool_id}),
            )
            .await?;
        let now = now_ms();
        let (save, event) = {
            let mut st = self.lock();
            let rt = st
                .pools
                .get_mut(pool_id)
                .ok_or_else(|| CoreError::NotFound(format!("pool {pool_id}")))?;
            let before = rt.active().cloned();
            let a = rt
                .accounts
                .iter_mut()
                .find(|a| &a.summary.id == account_id)
                .ok_or_else(|| CoreError::NotFound(format!("pool account {account_id}")))?;
            let next_state = state(now);
            if next_state == PoolAccountState::Ready && a.secret.is_none() {
                return Err(CoreError::InvalidInput(
                    "cannot reset an account whose credential cannot be decrypted".into(),
                ));
            }
            a.state = next_state;
            if a.state == PoolAccountState::Ready {
                a.window_used_pct = None;
                a.requests_in_window = 0;
                a.window_started_at = None;
                a.strikes = Strikes::default();
                a.rest = None;
                a.requeue = 0;
                a.probed = false;
            }
            let save = a.stored_state();
            let until = a.state.until();
            let event = PoolFailoverEvent {
                space_id: rt.pool.space_id.clone(),
                pool_id: pool_id.clone(),
                from_account_id: before,
                to_account_id: rt.active().cloned(),
                reason: action.trim_start_matches("pool.").to_owned(),
                until,
                ts: now,
            };
            (save, event)
        };
        self.db.save_pool_account_state(save).await?;
        let _ = self.events.send(event);
        self.detail(&pool.space_id, pool_id)
    }
}

// ----- upstream header parsing -----

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name)?.to_str().ok().map(str::trim)
}

/// When the upstream says its limit resets (unix ms), the latest of the times it gives,
/// capped at a week from now.
pub fn reset_at(h: &HeaderMap, now: i64) -> Option<i64> {
    let mut best: Option<i64> = None;
    let mut take = |t: i64| {
        let t = t.clamp(now + 1000, now + MAX_COOLDOWN_MS);
        best = Some(best.map_or(t, |b| b.max(t)));
    };
    if let Some(s) = header(h, "retry-after").and_then(|v| v.parse::<u64>().ok()) {
        take(now.saturating_add((s.min(u32::MAX as u64) as i64) * 1000));
    }
    if let Some(s) = header(h, "x-om-quota-reset-after-seconds").and_then(|v| v.parse::<f64>().ok())
        && s.is_finite()
        && s >= 0.0
    {
        take(now.saturating_add((s.min(1e9) * 1000.0) as i64));
    }
    for kind in ["tokens", "input-tokens", "output-tokens", "requests"] {
        if let Some(t) =
            header(h, &format!("anthropic-ratelimit-{kind}-reset")).and_then(parse_rfc3339_ms)
        {
            take(t);
        }
    }
    for kind in ["tokens", "requests"] {
        if let Some(ms) =
            header(h, &format!("x-ratelimit-reset-{kind}")).and_then(parse_duration_ms)
        {
            take(now.saturating_add(ms));
        }
    }
    best
}

/// Window usage the upstream reports, in percent: the highest of its limits.
pub fn used_pct(h: &HeaderMap) -> Option<f32> {
    let mut best: Option<f32> = None;
    let mut take = |p: f32| {
        if p.is_finite() {
            let p = p.clamp(0.0, 100.0);
            best = Some(best.map_or(p, |b| b.max(p)));
        }
    };
    if let Some(p) = header(h, "x-om-quota-used-percent").and_then(|v| v.parse::<f32>().ok()) {
        take(p);
    }
    for (limit, remaining) in [
        (
            "anthropic-ratelimit-tokens-limit",
            "anthropic-ratelimit-tokens-remaining",
        ),
        (
            "anthropic-ratelimit-requests-limit",
            "anthropic-ratelimit-requests-remaining",
        ),
        ("x-ratelimit-limit-tokens", "x-ratelimit-remaining-tokens"),
        (
            "x-ratelimit-limit-requests",
            "x-ratelimit-remaining-requests",
        ),
    ] {
        let l = header(h, limit).and_then(|v| v.parse::<f64>().ok());
        let r = header(h, remaining).and_then(|v| v.parse::<f64>().ok());
        if let (Some(l), Some(r)) = (l, r)
            && l > 0.0
        {
            take(((l - r) / l * 100.0) as f32);
        }
    }
    best
}

/// `1h2m3.5s`, `6m0s`, `20ms`, `30s` or bare seconds, in milliseconds.
fn parse_duration_ms(s: &str) -> Option<i64> {
    if let Ok(secs) = s.parse::<f64>() {
        return (secs.is_finite() && secs >= 0.0).then(|| (secs.min(1e9) * 1000.0) as i64);
    }
    let mut total = 0f64;
    let mut num = String::new();
    let mut chars = s.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let v: f64 = num.parse().ok()?;
        num.clear();
        let unit = match c {
            'h' => 3_600_000.0,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                1.0
            }
            'm' => 60_000.0,
            's' => 1000.0,
            _ => return None,
        };
        total += v * unit;
        any = true;
    }
    (any && num.is_empty() && total.is_finite()).then(|| total.min(1e12) as i64)
}

/// `YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)` to unix milliseconds.
fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = s.get(r)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut i = 19;
    let mut frac_ms = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let digits = s.get(start..i)?;
        if digits.is_empty() {
            return None;
        }
        let padded = format!("{:0<3}", &digits[..digits.len().min(3)]);
        frac_ms = padded.parse().ok()?;
    }
    let offset_min = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && b[i + 3] == b':' => {
            let m = num(i + 1..i + 3)? * 60 + num(i + 4..i + 6)?;
            if *sign == b'+' { m } else { -m }
        }
        _ => return None,
    };
    // Days from civil (Howard Hinnant).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + hh * 3600 + mm * 60 + ss - offset_min * 60) * 1000) + frac_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn rfc3339() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-11-29T12:00:00Z"),
            Some(1_795_953_600_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-11-29T20:00:00.5+08:00"),
            Some(1_795_953_600_500)
        );
        for bad in [
            "",
            "2026-11-29",
            "2026-13-01T00:00:00Z",
            "2026-11-29T00:00:00",
            "2026-11-29T00:00:00Zx",
            "２０２６-11-29T00:00:00Z",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration_ms("20ms"), Some(20));
        assert_eq!(parse_duration_ms("6m0s"), Some(360_000));
        assert_eq!(parse_duration_ms("1h2m3.5s"), Some(3_723_500));
        assert_eq!(parse_duration_ms("30"), Some(30_000));
        for bad in ["", "5x", "m", "1h2", "-3"] {
            assert_eq!(parse_duration_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn reset_takes_latest_and_is_capped() {
        let now = 1_000_000;
        let h = headers(&[("retry-after", "30"), ("x-ratelimit-reset-tokens", "1m0s")]);
        assert_eq!(reset_at(&h, now), Some(now + 60_000));
        let h = headers(&[("retry-after", "999999999")]);
        assert_eq!(reset_at(&h, now), Some(now + MAX_COOLDOWN_MS));
        let h = headers(&[("retry-after", "0")]);
        assert_eq!(reset_at(&h, now), Some(now + 1000));
        assert_eq!(reset_at(&HeaderMap::new(), now), None);
    }

    #[test]
    fn usage_is_the_highest_limit() {
        let h = headers(&[
            ("anthropic-ratelimit-tokens-limit", "1000"),
            ("anthropic-ratelimit-tokens-remaining", "40"),
            ("anthropic-ratelimit-requests-limit", "100"),
            ("anthropic-ratelimit-requests-remaining", "90"),
        ]);
        assert_eq!(used_pct(&h), Some(96.0));
        assert_eq!(
            used_pct(&headers(&[("x-om-quota-used-percent", "250")])),
            Some(100.0)
        );
        assert_eq!(
            used_pct(&headers(&[("x-om-quota-used-percent", "NaN")])),
            None
        );
        assert_eq!(used_pct(&HeaderMap::new()), None);
    }
}
