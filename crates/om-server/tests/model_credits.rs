use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use om_core::approval::ApprovalDecision;
use om_core::auth::Role;
use om_core::content::{ContentBlock, Prompt};
use om_core::credits::{CreditCall, CreditCallState, CreditPool, ModelTokenUsage};
use om_core::harness::{
    Harness, HarnessCapabilities, HarnessEvent, HarnessSession, StartContext, StartedSession,
};
use om_core::ids::SessionId;
use om_core::proxy::ProviderKind;
use om_core::sandbox::{CommandSpec, SandboxMode, SandboxSpec};
use om_core::session::{SessionConfig, SessionStatus, StopReason};
use om_core::usage_dashboard::UsageDashboard;
use om_core::{CoreError, CoreResult, now_ms};
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::HarnessRegistry;
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::proxy::{KeyProxy, ProviderConfig, ProxyConfig};
use om_server::stream::ReceiverStream;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};
use tower::ServiceExt;

const OWNER: &str = "test-space-owner";
const PROVIDER_KEY: &str = "dummy-provider-key";
const POOL: &str = "/api/v1/model-credits";

#[derive(Default)]
struct Upstream {
    entered: Notify,
    release: Notify,
}

async fn chat(
    State(upstream): State<Arc<Upstream>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    assert_eq!(
        headers[header::AUTHORIZATION],
        format!("Bearer {PROVIDER_KEY}")
    );
    assert_eq!(body["model"], "chat-model");
    assert_eq!(body["stream_options"]["include_usage"], true);
    match body["messages"][0]["content"].as_str().unwrap() {
        "slow" => {
            upstream.entered.notify_one();
            upstream.release.notified().await;
        }
        "rejected" => return StatusCode::TOO_MANY_REQUESTS.into_response(),
        "unknown" => {
            return (
                [(header::CONTENT_TYPE, "text/event-stream")],
                "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            )
                .into_response();
        }
        "normal" => {}
        other => panic!("unexpected upstream call: {other}"),
    }
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":1}}}\n\ndata: [DONE]\n\n",
    ).into_response()
}

async fn messages(headers: HeaderMap, axum::Json(body): axum::Json<Value>) -> Response {
    assert_eq!(headers["x-api-key"], PROVIDER_KEY);
    assert_eq!(body["model"], "messages-model");
    axum::Json(json!({
        "usage": {"input_tokens": 5, "output_tokens": 5, "cache_creation_input_tokens": 1}
    }))
    .into_response()
}

struct TestHarness;

struct TestSession {
    client: reqwest::Client,
    env: std::collections::BTreeMap<String, String>,
    events: mpsc::UnboundedSender<HarnessEvent>,
}

#[async_trait]
impl Harness for TestHarness {
    fn id(&self) -> &str {
        "credit-test"
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities::default()
    }

    async fn start(&self, ctx: StartContext) -> CoreResult<StartedSession> {
        let cmd = ctx
            .sandbox
            .wrap(&SandboxSpec::default(), CommandSpec::new("unused"))?;
        assert_ne!(cmd.env["OPENAI_API_KEY"], PROVIDER_KEY);
        assert_ne!(cmd.env["ANTHROPIC_API_KEY"], PROVIDER_KEY);
        let (events, rx) = mpsc::unbounded_channel();
        Ok(StartedSession {
            session: Box::new(TestSession {
                client: reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap(),
                env: cmd.env,
                events,
            }),
            events: Box::pin(ReceiverStream::new(rx)),
        })
    }
}

#[async_trait]
impl HarnessSession for TestSession {
    fn native_session_id(&self) -> Option<String> {
        None
    }

    async fn prompt(&self, prompt: Prompt) -> CoreResult<()> {
        let ContentBlock::Text { text } = &prompt.content[0] else {
            panic!("expected text");
        };
        let request = if text == "messages" {
            self.client
                .post(format!("{}/v1/messages", self.env["ANTHROPIC_BASE_URL"]))
                .header("x-api-key", &self.env["ANTHROPIC_API_KEY"])
                .body(json!({"model":"messages-model","max_tokens":12,"messages":[]}).to_string())
        } else {
            self.client.post(format!("{}/chat/completions", self.env["OPENAI_BASE_URL"]))
                .bearer_auth(&self.env["OPENAI_API_KEY"])
                .body(json!({"model":"chat-model","stream":true,"messages":[{"role":"user","content":text}]}).to_string())
        };
        // Deliberately start the HTTP call before returning from prompt acceptance.
        let response = request
            .header(header::CONTENT_TYPE, "application/json")
            .send()
            .await
            .unwrap();
        let status = response.status();
        let _ = response.bytes().await.unwrap();
        if status == StatusCode::PAYMENT_REQUIRED {
            return Err(CoreError::LimitExceeded(
                "proxy refused shared credit (402)".into(),
            ));
        }
        if !status.is_success() {
            return Err(CoreError::Harness(format!(
                "provider returned {}",
                status.as_u16()
            )));
        }
        self.events
            .send(HarnessEvent::TurnEnded {
                stop_reason: StopReason::EndTurn,
                error: None,
            })
            .unwrap();
        Ok(())
    }

    async fn respond_approval(
        &self,
        _request_id: &str,
        _decision: ApprovalDecision,
    ) -> CoreResult<()> {
        Ok(())
    }

    async fn cancel(&self) -> CoreResult<()> {
        Ok(())
    }

    async fn shutdown(&self) -> CoreResult<()> {
        Ok(())
    }
}

async fn send(
    app: &Router,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 40_000).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn get<T: DeserializeOwned>(app: &Router, token: &str, path: &str) -> T {
    let (status, view) = send(app, token, "GET", path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    serde_json::from_value(view).unwrap()
}

async fn idle(db: &Db, session: &SessionId) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while db.get_session(session).await.unwrap().status != SessionStatus::Idle {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn submit(
    app: &Router,
    token: &str,
    session: &SessionId,
    prompt: &str,
) -> (StatusCode, Value) {
    send(
        app,
        token,
        "POST",
        &format!("/api/v1/sessions/{session}/prompts"),
        json!({
            "prompt": Prompt::text(prompt),
        }),
    )
    .await
}

#[tokio::test]
async fn members_share_batches_across_providers_with_turn_billing_and_atomic_holds() {
    let upstream = Arc::new(Upstream::default());
    let up_app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/messages", post(messages))
        .with_state(upstream.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let upstream_task = tokio::spawn(async move { axum::serve(listener, up_app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("openmira.db")).unwrap();
    let space = db.ensure_space("test").await.unwrap();
    let auth = Auth::new(db.clone());
    let (_, owner_token) = auth
        .bootstrap_owner(&space, "Owner", "owner")
        .await
        .unwrap()
        .unwrap();
    let owner = auth.authenticate(&owner_token.secret).await.unwrap();
    let alice = auth
        .add_member(&owner, "Alice", Role::Member)
        .await
        .unwrap();
    let bob = auth.add_member(&owner, "Bob", Role::Member).await.unwrap();
    let alice_token = auth
        .issue_token(&owner, &alice.id, "alice", None)
        .await
        .unwrap();
    let bob_token = auth
        .issue_token(&owner, &bob.id, "bob", None)
        .await
        .unwrap();

    let proxy_config = ProxyConfig {
        providers: vec![
            ProviderConfig::new(
                "openai",
                ProviderKind::OpenAi,
                format!("{base}/v1"),
                PROVIDER_KEY,
            ),
            ProviderConfig::new("anthropic", ProviderKind::Anthropic, base, PROVIDER_KEY),
        ],
        use_system_proxy: false,
        ..Default::default()
    };
    let rates = serde_json::from_value(json!({
        "openai": { "chat-model": { "input_per_token": 3, "output_per_token": 5, "cache_read_per_token": 1, "reserve": 60 } },
        "anthropic": { "messages-model": { "input_per_token": 2, "output_per_token": 5, "cache_write_per_token": 3, "reserve": 60 } },
    })).unwrap();
    let (proxy, proxy_task) = KeyProxy::start_with_credit_pool(
        proxy_config,
        "127.0.0.1:0".parse().unwrap(),
        db.clone(),
        rates,
    )
    .await
    .unwrap();
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(TestHarness));
    let orchestrator = Orchestrator::new(
        db.clone(),
        registry,
        OrchestratorConfig {
            allow_direct_sandbox: true,
            ..Default::default()
        },
    )
    .with_key_proxy(proxy);
    let app = build_router(AppState {
        orchestrator: orchestrator.clone(),
        config: ApiConfig {
            auth_token: OWNER.into(),
            default_space_id: space.clone(),
            static_dir: None,
            allow_cors_origin: None,
        },
    });
    let early_batch = json!({"reference":"plan-early","units":60,"expires_at": now_ms() + 60_000});
    let late_batch = json!({"reference":"plan-later","units":40});
    let batches = format!("{POOL}/batches");
    assert_eq!(
        send(
            &app,
            &alice_token.secret,
            "POST",
            &batches,
            late_batch.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, OWNER, "POST", &batches, late_batch).await.0,
        StatusCode::OK
    );
    let receipt = send(&app, OWNER, "POST", &batches, early_batch.clone()).await;
    assert_eq!(receipt.0, StatusCode::OK);
    assert_eq!(
        send(&app, OWNER, "POST", &batches, early_batch).await,
        receipt
    );
    assert_eq!(get::<CreditPool>(&app, OWNER, POOL).await.available, 100);

    let config = SessionConfig {
        harness_id: "credit-test".into(),
        cwd: dir.path().to_string_lossy().into_owned(),
        workspace_id: None,
        model: None,
        sandbox: SandboxMode::Direct,
        title: None,
    };
    let first = orchestrator
        .create_session(space.clone(), config.clone(), Some(alice.id.clone()))
        .await
        .unwrap()
        .id;
    let second = orchestrator
        .create_session(space, config, Some(bob.id.clone()))
        .await
        .unwrap()
        .id;
    idle(&db, &first).await;
    idle(&db, &second).await;

    let call_app = app.clone();
    let call_token = alice_token.secret.clone();
    let call_session = first.clone();
    let first_call =
        tokio::spawn(async move { submit(&call_app, &call_token, &call_session, "slow").await });
    tokio::time::timeout(Duration::from_secs(3), upstream.entered.notified())
        .await
        .unwrap();
    let holding: CreditPool = get(&app, OWNER, POOL).await;
    assert_eq!(holding.available, 40);
    let usage_path = "/api/v1/team/usage";
    let held: UsageDashboard = get(&app, &alice_token.secret, usage_path).await;
    assert_eq!(
        (held.report.totals.held, held.report.totals.pending),
        (1, 60)
    );
    let (status, failed) = submit(
        &app,
        &bob_token.secret,
        &second,
        "should-not-reach-upstream",
    )
    .await;
    assert!(!status.is_success());
    assert!(
        failed["message"]
            .as_str()
            .unwrap_or_default()
            .contains("402")
    );
    upstream.release.notify_one();
    let alice_turn = first_call.await.unwrap();
    assert!(alice_turn.0.is_success(), "{:?}", alice_turn);
    idle(&db, &first).await;
    assert_eq!(get::<CreditPool>(&app, OWNER, POOL).await.available, 80);

    let cap = format!("{POOL}/members/{}/cap", bob.id);
    assert_eq!(
        send(&app, OWNER, "PUT", &cap, json!({"units":59})).await.0,
        StatusCode::OK
    );
    assert!(
        !submit(&app, &bob_token.secret, &first, "messages")
            .await
            .0
            .is_success()
    );
    assert_eq!(
        send(&app, OWNER, "DELETE", &cap, Value::Null).await.0,
        StatusCode::OK
    );
    let bob_turn = submit(&app, &bob_token.secret, &first, "messages").await;
    assert!(bob_turn.0.is_success(), "{:?}", bob_turn);
    idle(&db, &first).await;
    let final_pool: CreditPool = get(&app, &bob_token.secret, POOL).await;
    assert_eq!(final_pool.available, 42);
    assert_eq!(final_pool.me.committed, 38);
    assert!(final_pool.members.is_none());
    let calls = format!("{POOL}/calls");
    let alice_calls: Vec<CreditCall> = get(&app, &alice_token.secret, &calls).await;
    let bob_calls: Vec<CreditCall> = get(&app, &bob_token.secret, &calls).await;
    assert_eq!(alice_calls.len(), 1);
    assert_eq!(bob_calls.len(), 1);
    assert_eq!(
        alice_calls[0].turn_id.as_str(),
        alice_turn.1["turn_id"].as_str().unwrap()
    );
    assert_eq!(
        bob_calls[0].turn_id.as_str(),
        bob_turn.1["turn_id"].as_str().unwrap()
    );
    assert_eq!(bob_calls[0].member_id, bob.id);
    assert_eq!(bob_calls[0].session_id, first);
    assert_eq!(alice_calls[0].state, CreditCallState::Measured);
    assert_eq!(
        alice_calls[0].usage,
        Some(ModelTokenUsage {
            input: 3,
            output: 2,
            cache_read: 1,
            cache_write: 0
        })
    );
    assert_eq!(bob_calls[0].charged, Some(38));
    let earliest: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT remaining FROM model_credit_batches WHERE reference = 'plan-early'",
                [],
                |r| r.get(0),
            )
            .map_err(|err| CoreError::Storage(err.to_string()))
        })
        .await
        .unwrap();
    assert_eq!(earliest, 2);

    let more = json!({"reference":"plan-extra","units":100});
    assert_eq!(
        send(&app, OWNER, "POST", &batches, more).await.0,
        StatusCode::OK
    );
    assert!(
        !submit(&app, &bob_token.secret, &first, "rejected")
            .await
            .0
            .is_success()
    );
    assert_eq!(get::<CreditPool>(&app, OWNER, POOL).await.available, 142);
    assert!(
        submit(&app, &bob_token.secret, &first, "unknown")
            .await
            .0
            .is_success()
    );
    idle(&db, &first).await;
    let admin_calls: Vec<CreditCall> = get(&app, OWNER, &calls).await;
    assert_eq!(admin_calls.len(), 4);
    assert_eq!(admin_calls[0].state, CreditCallState::Unverified);
    assert_eq!(admin_calls[0].usage, None);
    assert_eq!(admin_calls[0].charged, Some(60));
    assert_eq!(admin_calls[1].state, CreditCallState::Rejected);
    assert_eq!(admin_calls[1].charged, Some(0));
    assert_eq!(get::<CreditPool>(&app, OWNER, POOL).await.available, 82);
    let all: UsageDashboard = get(&app, OWNER, usage_path).await;
    assert!(all.metering_enabled && all.can_view_members);
    assert_eq!(
        (
            all.available,
            all.report.totals.charged,
            all.report.totals.measured
        ),
        (82, 118, 2)
    );
    assert_eq!(
        (all.report.totals.unverified, all.report.totals.rejected),
        (1, 1)
    );
    let mine: UsageDashboard = get(&app, &alice_token.secret, usage_path).await;
    assert!(!mine.can_view_members);
    assert_eq!(mine.report.totals.charged, 20);
    assert_eq!(mine.accounts.len(), 1);
    assert_eq!(mine.accounts[0].member_id, alice.id);
    assert!(!mine.accounts[0].can_set_cap);
    let view = serde_json::to_string(&mine).unwrap();
    for hidden in [
        PROVIDER_KEY,
        "http://",
        first.as_str(),
        second.as_str(),
        bob.id.as_str(),
    ] {
        assert!(!view.contains(hidden));
    }
    let denied = format!("{usage_path}?member_id={}", bob.id);
    assert_eq!(
        send(&app, &alice_token.secret, "GET", &denied, Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    orchestrator.shutdown_all().await;
    proxy_task.abort();
    upstream_task.abort();
}
