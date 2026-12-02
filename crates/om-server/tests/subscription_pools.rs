//! End-to-end integration tests for `/api/v1/pools`, Claude Code (`cc`) OAuth,
//! Codex (`codex`) OAuth, OpenAI/Anthropic-compatible relay imports, OAuth token rotation,
//! and strict Owner-only RBAC boundaries.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{any, post};
use base64::Engine as _;
use om_core::ids::{PoolId, SessionId};
use om_core::proxy::ProviderKind;
use om_core::subscription_pool::{ImportSubscriptionsResponse, MAX_ACCOUNTS_PER_POOL};
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::HarnessRegistry;
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::proxy::crypto::CredentialCipher;
use om_server::proxy::pool::{PoolRouter, PoolRouterConfig};
use om_server::proxy::{KeyProxy, ProviderConfig, ProxyConfig};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower::ServiceExt;

const TEST_CREDENTIAL_KEY: &str =
    "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";

type SeenRequests = Vec<(String, HashMap<String, String>)>;

#[derive(Clone, Default)]
struct CaptureServer {
    seen: Arc<Mutex<SeenRequests>>,
    next_status: Arc<Mutex<Vec<StatusCode>>>,
    refresh_calls: Arc<Mutex<Vec<Value>>>,
}

impl CaptureServer {
    async fn start() -> (Self, String, JoinHandle<()>) {
        let cap = Self::default();
        let app = Router::new()
            .route("/oauth/claude", post(Self::handle_claude_refresh))
            .route("/oauth/codex", post(Self::handle_codex_refresh))
            .fallback(any(Self::handle_upstream))
            .with_state(cap.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (cap, format!("http://{addr}"), task)
    }

    async fn handle_claude_refresh(
        State(cap): State<Self>,
        axum::Json(body): axum::Json<Value>,
    ) -> impl IntoResponse {
        cap.refresh_calls.lock().unwrap().push(body);
        (
            StatusCode::OK,
            axum::Json(json!({
                "access_token": "sk-ant-oat01-refreshed-claude-token",
                "refresh_token": "sk-ant-ort01-rotated-refresh",
                "expires_in": 3600
            })),
        )
    }

    async fn handle_codex_refresh(
        State(cap): State<Self>,
        axum::Json(body): axum::Json<Value>,
    ) -> impl IntoResponse {
        cap.refresh_calls.lock().unwrap().push(body);
        let jwt = make_codex_jwt("acct-rotated-999", "pro", 4_102_444_800);
        (
            StatusCode::OK,
            axum::Json(json!({
                "access_token": jwt,
                "refresh_token": "rt-codex-rotated",
                "expires_in": 3600
            })),
        )
    }

    async fn handle_upstream(State(cap): State<Self>, req: Request<Body>) -> impl IntoResponse {
        let path = req.uri().path().to_owned();
        let mut hdrs = HashMap::new();
        for (k, v) in req.headers() {
            if let Ok(s) = v.to_str() {
                hdrs.insert(k.as_str().to_owned(), s.to_owned());
            }
        }
        cap.seen.lock().unwrap().push((path, hdrs));
        let status = {
            let mut q = cap.next_status.lock().unwrap();
            if q.is_empty() {
                StatusCode::OK
            } else {
                q.remove(0)
            }
        };
        (status, axum::Json(json!({ "ok": status.is_success() })))
    }

    fn take_seen(&self) -> SeenRequests {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

fn make_codex_jwt(account_id: &str, plan: &str, exp_secs: i64) -> String {
    let hdr = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256"}"#);
    let payload = json!({
        "exp": exp_secs,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": account_id,
            "chatgpt_plan_type": plan,
        }
    });
    let body =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes());
    format!("{hdr}.{body}.sig")
}

struct PoolsFx {
    _temp: TempDir,
    db: Db,
    app: Router,
    proxy: KeyProxy,
    space_id: om_core::ids::SpaceId,
    owner_token: String,
    admin_token: String,
    member_token: String,
    upstream: CaptureServer,
    upstream_url: String,
    http: reqwest::Client,
    _tasks: Vec<JoinHandle<()>>,
}

impl PoolsFx {
    async fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let db = Db::open(temp.path().join("pools.db")).unwrap();
        let space_id = db.ensure_space("default").await.unwrap();
        let auth = Auth::new(db.clone());
        let (owner, owner_issued) = auth
            .bootstrap_owner(&space_id, "Owner", "owner-dev")
            .await
            .unwrap()
            .unwrap();
        let owner_principal = om_core::auth::Principal {
            member_id: owner.id.clone(),
            space_id: space_id.clone(),
            role: om_core::auth::Role::Owner,
            display_name: owner.display_name.clone(),
            token_id: owner_issued.token.id.clone(),
        };
        let admin = auth
            .add_member(&owner_principal, "Admin", om_core::auth::Role::Admin)
            .await
            .unwrap();
        let admin_issued = auth
            .issue_token(&owner_principal, &admin.id, "admin-dev", None)
            .await
            .unwrap();
        let member = auth
            .add_member(&owner_principal, "Member", om_core::auth::Role::Member)
            .await
            .unwrap();
        let member_issued = auth
            .issue_token(&owner_principal, &member.id, "member-dev", None)
            .await
            .unwrap();

        let (upstream, upstream_url, up_task) = CaptureServer::start().await;
        let cipher = CredentialCipher::from_hex(TEST_CREDENTIAL_KEY).unwrap();
        let pool_cfg = PoolRouterConfig {
            allow_loopback_targets: true,
            allow_private_upstreams: true,
            claude_oauth_token_url: format!("{upstream_url}/oauth/claude"),
            codex_oauth_token_url: format!("{upstream_url}/oauth/codex"),
            codex_oauth_base_url: format!("{upstream_url}/backend-api/codex"),
            ..Default::default()
        };
        let provider_kinds = vec![
            ("anthropic".to_string(), ProviderKind::Anthropic),
            ("openai".to_string(), ProviderKind::OpenAi),
            ("deepseek".to_string(), ProviderKind::OpenAi),
            ("openrouter".to_string(), ProviderKind::OpenAi),
        ];
        let router = PoolRouter::load_with_kinds(db.clone(), cipher, pool_cfg, provider_kinds)
            .await
            .unwrap();
        let proxy_cfg = ProxyConfig {
            providers: vec![
                ProviderConfig::pooled(
                    "anthropic",
                    ProviderKind::Anthropic,
                    format!("{upstream_url}/anthropic"),
                ),
                ProviderConfig::pooled(
                    "openai",
                    ProviderKind::OpenAi,
                    format!("{upstream_url}/openai/v1"),
                ),
                ProviderConfig::pooled(
                    "deepseek",
                    ProviderKind::OpenAi,
                    format!("{upstream_url}/deepseek"),
                )
                .with_env("DEEPSEEK_BASE_URL", "DEEPSEEK_API_KEY"),
                ProviderConfig::pooled(
                    "openrouter",
                    ProviderKind::OpenAi,
                    format!("{upstream_url}/openrouter/v1"),
                )
                .with_env("OPENROUTER_BASE_URL", "OPENROUTER_API_KEY"),
            ],
            use_system_proxy: false,
            ..Default::default()
        };
        let (proxy, proxy_task) = KeyProxy::start_full(
            proxy_cfg,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            Some(router),
            None,
        )
        .await
        .unwrap();

        let orchestrator = Orchestrator::new(
            db.clone(),
            HarnessRegistry::with_phase1_defaults(true),
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        )
        .with_key_proxy(proxy.clone());

        let app = build_router(AppState {
            orchestrator,
            config: ApiConfig {
                auth_token: String::new(),
                default_space_id: space_id.clone(),
                static_dir: None,
                allow_cors_origin: None,
            },
        });

        Self {
            _temp: temp,
            db,
            app,
            proxy,
            space_id,
            owner_token: owner_issued.secret,
            admin_token: admin_issued.secret,
            member_token: member_issued.secret,
            upstream,
            upstream_url,
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            _tasks: vec![up_task, proxy_task],
        }
    }

    async fn req(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(builder.body(req_body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn import_batch(&self, pool: Option<&PoolId>, accounts: Value) -> (StatusCode, Value) {
        self.req(
            &self.owner_token,
            "POST",
            "/api/v1/pools/import",
            Some(json!({
                "source": "openai_compatible",
                "pool_id": pool,
                "payload": accounts.to_string(),
            })),
        )
        .await
    }
}

#[tokio::test]
async fn failed_batch_import_leaves_no_new_pool_or_partial_accounts() {
    let fx = PoolsFx::new().await;
    let mut batch = json!([
        {"label": "first", "api_key": "first-test-key"},
        {"label": "second", "api_key": "second-test-key", "max_concurrency": 0}
    ]);
    let (status, body) = fx.import_batch(None, batch.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(fx.db.list_pools(&fx.space_id).await.unwrap().is_empty());

    let (status, body) = fx
        .import_batch(None, json!([{"api_key": "existing-test-key"}]))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let seed: ImportSubscriptionsResponse = serde_json::from_value(body).unwrap();
    assert!(seed.created_pool);
    let pool = &seed.pool.pool.id;
    let (status, body) = fx.import_batch(Some(pool), batch.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let stored = fx.db.load_pool(pool).await.unwrap();
    assert_eq!(stored.accounts.len(), 1);
    assert_eq!(
        stored.accounts[0].0.summary.id,
        seed.imported_account_ids[0]
    );

    batch[1]["max_concurrency"] = json!(1);
    let (status, body) = fx.import_batch(Some(pool), batch).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let retried: ImportSubscriptionsResponse = serde_json::from_value(body).unwrap();
    assert!(!retried.created_pool);
    assert_eq!(retried.imported_count, 2);
    let accounts = retried.pool.accounts;
    assert_eq!(accounts.len(), 3);
    assert_eq!(accounts[0].account.id, seed.imported_account_ids[0]);
    assert_eq!(accounts[1].account.label, "first");
    assert_eq!(accounts[2].account.label, "second");
    assert_eq!(
        retried.imported_account_ids,
        [
            accounts[1].account.id.clone(),
            accounts[2].account.id.clone()
        ]
    );
}

#[tokio::test]
async fn batch_exceeding_remaining_capacity_preserves_the_last_slot() {
    let fx = PoolsFx::new().await;
    let seed: Vec<_> = (1..MAX_ACCOUNTS_PER_POOL)
        .map(|n| json!({"label": format!("account {n}"), "api_key": format!("test-key-{n}")}))
        .collect();
    let (status, body) = fx.import_batch(None, json!(seed)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let initial: ImportSubscriptionsResponse = serde_json::from_value(body).unwrap();
    assert_eq!(initial.imported_count, MAX_ACCOUNTS_PER_POOL - 1);
    let pool = &initial.pool.pool.id;
    let (status, body) = fx
        .import_batch(
            Some(pool),
            json!([
                {"api_key": "overflow-first"}, {"api_key": "overflow-second"}
            ]),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(
        fx.db.load_pool(pool).await.unwrap().accounts.len(),
        MAX_ACCOUNTS_PER_POOL - 1
    );
    let (status, body) = fx
        .import_batch(Some(pool), json!([{"api_key": "last-slot"}]))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let last: ImportSubscriptionsResponse = serde_json::from_value(body).unwrap();
    assert_eq!(last.pool.accounts.len(), MAX_ACCOUNTS_PER_POOL);
    assert_eq!(last.imported_count, 1);
}

#[tokio::test]
async fn concurrent_imports_share_one_default_pool_and_return_their_own_ids() {
    let fx = PoolsFx::new().await;
    let (left, right) = tokio::join!(
        fx.import_batch(None, json!([{"label": "left", "api_key": "left-test-key"}])),
        fx.import_batch(
            None,
            json!([{"label": "right", "api_key": "right-test-key"}])
        )
    );
    let mut responses = Vec::new();
    for (label, (status, body)) in [("left", left), ("right", right)] {
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let result: ImportSubscriptionsResponse = serde_json::from_value(body).unwrap();
        let account = result
            .pool
            .accounts
            .iter()
            .find(|a| a.account.label == label)
            .unwrap();
        assert_eq!(result.imported_count, 1);
        assert_eq!(
            result.imported_account_ids.as_slice(),
            std::slice::from_ref(&account.account.id)
        );
        responses.push(result);
    }
    assert_ne!(responses[0].created_pool, responses[1].created_pool);
    assert_eq!(responses[0].pool.pool.id, responses[1].pool.pool.id);
    let pools = fx.db.list_pools(&fx.space_id).await.unwrap();
    assert_eq!(pools.len(), 1);
    assert_eq!(
        fx.db.load_pool(&pools[0].id).await.unwrap().accounts.len(),
        2
    );
}

#[tokio::test]
async fn import_cc_oauth_rotates_token_and_forwards_bearer_with_oauth_beta() {
    let fx = PoolsFx::new().await;

    // Import an expired Claude Code .credentials.json payload so refresh runs proactively.
    let creds_json = json!({
        "claudeAiOauth": {
            "accessToken": "sk-ant-oat01-expired-access",
            "refreshToken": "sk-ant-ort01-initial-refresh",
            "expiresAt": 1_000_000,
            "subscriptionType": "max"
        }
    })
    .to_string();

    let (status, imported) = fx
        .req(
            &fx.owner_token,
            "POST",
            "/api/v1/pools/import",
            Some(json!({
                "source": "cc",
                "payload": creds_json,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "import failed: {imported}");
    assert_eq!(imported["created_pool"], true);
    assert_eq!(imported["imported_count"], 1);
    assert_eq!(imported["pool"]["pool"]["provider"], "anthropic");
    assert_eq!(
        imported["pool"]["accounts"][0]["account"]["kind"],
        "claude_oauth"
    );
    assert_eq!(imported["pool"]["accounts"][0]["has_refresh_token"], true);

    // Issue a session grant and call /p/anthropic/v1/messages via KeyProxy.
    let grant = fx
        .proxy
        .grant_in_space(&SessionId::new(), &fx.space_id)
        .unwrap();
    assert!(grant.env.contains_key("ANTHROPIC_BASE_URL"));
    assert_eq!(grant.env["ANTHROPIC_API_KEY"], grant.token);
    // Unconfigured providers must NOT be injected into session env!
    assert!(!grant.env.contains_key("OPENAI_BASE_URL"));

    let resp = fx
        .http
        .post(format!("{}/v1/messages", grant.env["ANTHROPIC_BASE_URL"]))
        .header("x-api-key", &grant.token)
        .header("anthropic-beta", "claude-code-20250219")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Verify OAuth refresh fired and upstream received Bearer (not x-api-key) + merged anthropic-beta.
    assert_eq!(fx.upstream.refresh_calls.lock().unwrap().len(), 1);
    let seen = fx.upstream.take_seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "/anthropic/v1/messages");
    assert_eq!(
        seen[0].1.get("authorization").map(String::as_str),
        Some("Bearer sk-ant-oat01-refreshed-claude-token")
    );
    assert!(!seen[0].1.contains_key("x-api-key"));
    let beta = seen[0].1.get("anthropic-beta").expect("anthropic-beta");
    assert!(beta.contains("claude-code-20250219"), "beta={beta}");
    assert!(beta.contains("oauth-2025-04-20"), "beta={beta}");
}

#[tokio::test]
async fn import_codex_oauth_routes_to_codex_backend_with_account_id_and_401_refresh() {
    let fx = PoolsFx::new().await;
    let initial_jwt = make_codex_jwt("acct-codex-123", "plus", 4_102_444_800);
    let auth_json = json!({
        "auth_mode": "chatgpt",
        "tokens": {
            "access_token": initial_jwt,
            "refresh_token": "rt-codex-initial",
        }
    })
    .to_string();

    let (status, imported) = fx
        .req(
            &fx.owner_token,
            "POST",
            "/api/v1/pools/import",
            Some(json!({
                "source": "codex",
                "payload": auth_json,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "import failed: {imported}");
    assert_eq!(imported["pool"]["pool"]["provider"], "openai");
    assert_eq!(
        imported["pool"]["accounts"][0]["account"]["kind"],
        "codex_oauth"
    );
    assert_eq!(
        imported["pool"]["accounts"][0]["oauth_account_id"],
        "acct-codex-123"
    );

    // Force first upstream call to return 401 -> KeyProxy must rotate OAuth token and retry once.
    fx.upstream
        .next_status
        .lock()
        .unwrap()
        .push(StatusCode::UNAUTHORIZED);

    let grant = fx
        .proxy
        .grant_in_space(&SessionId::new(), &fx.space_id)
        .unwrap();
    assert_eq!(grant.env["OPENAI_API_KEY"], grant.token);
    assert_eq!(grant.env["CODEX_API_KEY"], grant.token);

    let resp = fx
        .http
        .post(format!("{}/v1/responses", grant.env["OPENAI_BASE_URL"]))
        .header(header::AUTHORIZATION, format!("Bearer {}", grant.token))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let seen = fx.upstream.take_seen();
    assert_eq!(seen.len(), 2);
    // Leading `v1/` stripped for ChatGPT Codex backend!
    assert_eq!(seen[0].0, "/backend-api/codex/responses");
    assert_eq!(
        seen[0].1.get("chatgpt-account-id").map(String::as_str),
        Some("acct-codex-123")
    );
    assert_eq!(seen[1].0, "/backend-api/codex/responses");
    assert_eq!(
        seen[1].1.get("chatgpt-account-id").map(String::as_str),
        Some("acct-rotated-999")
    );
    assert!(seen[1].1.contains_key("openai-beta"));
    assert!(seen[1].1.contains_key("originator"));
}

#[tokio::test]
async fn import_openai_and_anthropic_compatible_relays_and_enforce_rbac() {
    let fx = PoolsFx::new().await;

    // 1. Anthropic-compatible relay using Bearer auth (e.g., ANTHROPIC_AUTH_TOKEN gateway)
    let (status, anth) = fx
        .req(
            &fx.owner_token,
            "POST",
            "/api/v1/pools/import",
            Some(json!({
                "source": "anthropic_compatible",
                "label": "Anthropic Bearer 中继",
                "upstream_base_url": format!("{}/custom-anthropic", fx.upstream_url),
                "api_key": "sk-relay-bearer-1",
                "auth_mode": "bearer",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{anth}");
    assert_eq!(anth["pool"]["accounts"][0]["auth_mode"], "bearer");

    let grant = fx
        .proxy
        .grant_in_space(&SessionId::new(), &fx.space_id)
        .unwrap();
    let resp = fx
        .http
        .post(format!("{}/v1/messages", grant.env["ANTHROPIC_BASE_URL"]))
        .header("x-api-key", &grant.token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let seen = fx.upstream.take_seen();
    assert_eq!(seen[0].0, "/custom-anthropic/v1/messages");
    assert_eq!(
        seen[0].1.get("authorization").map(String::as_str),
        Some("Bearer sk-relay-bearer-1")
    );
    assert!(!seen[0].1.contains_key("x-api-key"));

    // 2. OpenAI-compatible batch JSON import (2 relays) + reorder + switch-away + reset
    let batch = json!([
        {
            "label": "OpenAI Relay A",
            "base_url": format!("{}/relay-a/v1", fx.upstream_url),
            "api_key": "sk-relay-a"
        },
        {
            "label": "OpenAI Relay B",
            "base_url": format!("{}/relay-b/v1", fx.upstream_url),
            "api_key": "sk-relay-b"
        }
    ])
    .to_string();
    let (status, oai) = fx
        .req(
            &fx.owner_token,
            "POST",
            "/api/v1/pools/import",
            Some(json!({
                "source": "openai_compatible",
                "provider": "openai",
                "payload": batch,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{oai}");
    assert_eq!(oai["imported_count"], 2);
    let pool_id = oai["pool"]["pool"]["id"].as_str().unwrap();
    let acc_a = oai["pool"]["accounts"][0]["account"]["id"]
        .as_str()
        .unwrap();
    let acc_b = oai["pool"]["accounts"][1]["account"]["id"]
        .as_str()
        .unwrap();

    // Reorder: B before A
    let (status, reordered) = fx
        .req(
            &fx.owner_token,
            "PUT",
            &format!("/api/v1/pools/{pool_id}/order"),
            Some(json!({ "account_ids": [acc_b, acc_a] })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reordered}");
    assert_eq!(reordered["accounts"][0]["account"]["id"], acc_b);

    // Switch-away then reset
    let (status, switched) = fx
        .req(
            &fx.owner_token,
            "POST",
            &format!("/api/v1/pools/{pool_id}/accounts/{acc_b}/switch-away"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(switched["accounts"][0]["state"]["status"], "draining");

    let (status, reset) = fx
        .req(
            &fx.owner_token,
            "POST",
            &format!("/api/v1/pools/{pool_id}/accounts/{acc_b}/reset"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert_eq!(reset["accounts"][0]["state"]["status"], "ready");

    // 3. RBAC enforcement: Admin can list (read-only), cannot import or detect-local; Member gets 403 on all
    let (status, _) = fx.req(&fx.admin_token, "GET", "/api/v1/pools", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = fx
        .req(&fx.admin_token, "GET", "/api/v1/pools/detect-local", None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = fx
        .req(
            &fx.admin_token,
            "POST",
            "/api/v1/pools/import",
            Some(json!({ "source": "cc", "api_key": "sk-ant-forbidden" })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = fx.req(&fx.member_token, "GET", "/api/v1/pools", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Ensure no raw secret ever appears in GET /api/v1/pools response
    let (status, listed) = fx.req(&fx.owner_token, "GET", "/api/v1/pools", None).await;
    assert_eq!(status, StatusCode::OK);
    let dumped = listed.to_string();
    assert!(!dumped.contains("sk-relay-bearer-1"));
    assert!(!dumped.contains("sk-relay-a"));
    assert!(!dumped.contains("sk-relay-b"));
}
