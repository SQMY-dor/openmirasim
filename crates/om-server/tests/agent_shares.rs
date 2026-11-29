use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use om_core::agent_shares::{IssuedAgentShare, SharedAgentEvents, SharedAgentSession};
use om_core::auth::Role;
use om_core::ids::SessionId;
use om_core::sandbox::SandboxMode;
use om_core::session::SessionStatus;
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::{Auth, hash_secret};
use om_server::db::Db;
use om_server::harness::{ClaudeCodeConfig, HarnessRegistry, MockHarness, cc_harness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::sandbox::BwrapSandbox;
use om_server::workspace::{WorkspaceConfig, WorkspaceManager};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const MANAGEMENT: &str = "/team/agent-shares";
const OPEN: &str = "/agent-share/sessions";
const INSTRUCTIONS: &str = "Internal assistant instructions for this fixture";

struct Fixture {
    app: Router,
    orch: Orchestrator,
    owner: String,
    assistant: String,
    _dir: tempfile::TempDir,
}

fn profile(model: &str) -> Value {
    json!({"name":"Reviewer", "description":"Reviews changes", "instructions":INSTRUCTIONS,
        "harness_id":"mock", "model":model})
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("server.db")).unwrap();
        let space = db.ensure_space("Team").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, token) = auth
            .bootstrap_owner(&space, "Owner", "owner-device")
            .await
            .unwrap()
            .unwrap();
        let workspace = WorkspaceManager::new(
            db.clone(),
            WorkspaceConfig::new(dir.path().join("workspace")),
        )
        .unwrap();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness::instant()));
        // The in-process mock emits events without spawning a real host program.
        let orch = Orchestrator::new(
            db,
            registry,
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        )
        .with_workspaces(workspace)
        .with_bwrap_sandbox(Arc::new(BwrapSandbox::default()));
        let app = build_router(AppState {
            orchestrator: orch.clone(),
            config: ApiConfig {
                auth_token: String::new(),
                default_space_id: space,
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        let mut fx = Self {
            app,
            orch,
            owner: token.secret,
            assistant: String::new(),
            _dir: dir,
        };
        let (_, result) = fx
            .api(
                &fx.owner,
                "POST",
                "/team/assistants",
                profile("private-model"),
            )
            .await;
        fx.assistant = result["id"].as_str().unwrap().to_owned();
        fx
    }

    async fn api(&self, token: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn issue(&self, owner: &str, max_sessions: u32) -> IssuedAgentShare {
        let (code, result) = self.api(owner, "POST", MANAGEMENT, json!({
            "name":"Outside review", "assistant_id":self.assistant, "max_sessions":max_sessions
        })).await;
        assert_eq!(code, StatusCode::CREATED, "{result}");
        serde_json::from_value(result).unwrap()
    }

    async fn wait(&self, id: &SessionId, status: SessionStatus) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.orch.db().get_session(id).await.unwrap().status == status {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn one_slot_creates_one_private_session_and_only_its_delegate_can_drive_it() {
    let fx = Fixture::new().await;
    let issued = fx.issue(&fx.owner, 1).await;
    let other = fx.issue(&fx.owner, 1).await;
    let token = &issued.secret;
    assert!(token.starts_with("omag_") && token.len() == 69);
    let share_id = issued.share.id.clone();
    let stored = fx
        .orch
        .db()
        .read(move |conn| {
            conn.query_row(
                "SELECT secret_hash FROM agent_shares WHERE id=?1",
                [share_id],
                |r| r.get::<_, String>(0),
            )
            .map_err(|e| om_core::CoreError::Storage(e.to_string()))
        })
        .await
        .unwrap();
    assert_eq!(stored, hash_secret(token));
    let (_, list) = fx.api(&fx.owner, "GET", MANAGEMENT, Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert!(!list.to_string().contains(token));
    let (code, info) = fx.api(token, "GET", "/agent-share", Value::Null).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        info,
        json!({"name":"Outside review", "assistant_id":fx.assistant})
    );
    assert_eq!(
        fx.api(token, "GET", "/me", Value::Null).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.api(&fx.owner, "GET", "/agent-share", Value::Null)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.api(
            token,
            "POST",
            OPEN,
            json!({"cwd": "/tmp", "sandbox": "direct"})
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (left, right) = tokio::join!(
        fx.api(token, "POST", OPEN, json!({})),
        fx.api(token, "POST", OPEN, json!({}))
    );
    let (created, denied) = if left.0 == StatusCode::CREATED {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(created.0, StatusCode::CREATED, "{}", created.1);
    assert_eq!(denied.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(created.1.as_object().unwrap().len(), 2);
    let session: SharedAgentSession = serde_json::from_value(created.1).unwrap();
    let sid = &session.id;
    let base = format!("{OPEN}/{sid}");
    fx.wait(sid, SessionStatus::Idle).await;
    let stored = fx.orch.db().get_session(sid).await.unwrap();
    assert_eq!(stored.config.sandbox, SandboxMode::Bwrap);
    assert_eq!(stored.config.model.as_deref(), Some("private-model"));
    let (_, access) = fx
        .api(
            &fx.owner,
            "GET",
            &format!("/sessions/{sid}/access"),
            Value::Null,
        )
        .await;
    assert_eq!(access["private"], true);
    assert_eq!(access["requester_approvals_only"], true);
    for (method, suffix, body) in [
        ("GET", "", Value::Null),
        ("GET", "/events", Value::Null),
        ("POST", "/prompts", json!({"text":"hello"})),
        ("POST", "/cancel", Value::Null),
    ] {
        assert_eq!(
            fx.api(&other.secret, method, &format!("{base}{suffix}"), body)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }
    let (_, first) = fx
        .api(
            token,
            "GET",
            &format!("{base}/events?after_seq=0&limit=1"),
            Value::Null,
        )
        .await;
    assert_eq!(first, json!({"events":[], "next_seq":1, "has_more":true}));
    let prompts = format!("{base}/prompts");
    let private_token = format!("ost_{}", "a".repeat(64));
    let (code, turn) = fx
        .api(
            token,
            "POST",
            &prompts,
            json!({"text":format!("Hello {private_token}")}),
        )
        .await;
    assert_eq!(code, StatusCode::OK);
    assert!(turn["turn_id"].is_string());
    fx.wait(sid, SessionStatus::Idle).await;
    let (_, page) = fx
        .api(
            token,
            "GET",
            &format!("{base}/events?after_seq=1"),
            Value::Null,
        )
        .await;
    let _: SharedAgentEvents = serde_json::from_value(page.clone()).unwrap();
    let serialized = page.to_string();
    assert!(serialized.contains("Hello"));
    for hidden in [
        INSTRUCTIONS,
        stored.config.cwd.as_str(),
        "private-model",
        "tool_call",
        "prompt_submitted",
        "agent_thought_chunk",
        "session_created",
        "harness_ready",
        &private_token,
    ] {
        assert!(
            !serialized.contains(hidden),
            "unexpected private value in guest history"
        );
    }
    assert_eq!(
        fx.api(token, "POST", &prompts, json!({"text":"deploy"}))
            .await
            .0,
        StatusCode::OK
    );
    fx.wait(sid, SessionStatus::WaitingApproval).await;
    let (_, approvals) = fx
        .api(
            &fx.owner,
            "GET",
            &format!("/sessions/{sid}/approvals"),
            Value::Null,
        )
        .await;
    let approval = approvals["approvals"][0]["id"].as_str().unwrap();
    assert_eq!(
        fx.api(
            token,
            "POST",
            &format!("/approvals/{approval}/resolve"),
            json!({"decision":{"outcome":"selected","option_id":"allow_once"}})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.api(token, "POST", &format!("{base}/cancel"), Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    fx.wait(sid, SessionStatus::Idle).await;
    assert_eq!(
        fx.api(
            &fx.owner,
            "DELETE",
            &format!("{MANAGEMENT}/{}", issued.share.id),
            Value::Null
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        fx.api(token, "GET", &base, Value::Null).await.0,
        StatusCode::UNAUTHORIZED
    );
    fx.wait(sid, SessionStatus::Closed).await;
}

#[tokio::test]
async fn expiry_sponsor_demotions_device_revocation_and_configuration_edits_invalidate_delegation()
{
    let fx = Fixture::new().await;
    let auth = Auth::new(fx.orch.db().clone());
    let owner = auth.authenticate(&fx.owner).await.unwrap();
    let admin = auth.add_member(&owner, "Admin", Role::Admin).await.unwrap();
    let device = auth
        .issue_token(&owner, &admin.id, "work", None)
        .await
        .unwrap();
    let share = fx.issue(&device.secret, 3).await;
    auth.change_role(&owner, &admin.id, Role::Member)
        .await
        .unwrap();
    assert_eq!(
        fx.api(&share.secret, "GET", "/agent-share", Value::Null)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.api(&device.secret, "GET", MANAGEMENT, Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    auth.change_role(&owner, &admin.id, Role::Admin)
        .await
        .unwrap();
    auth.revoke_token(&owner, &device.token.id).await.unwrap();
    assert_eq!(
        fx.api(&share.secret, "POST", OPEN, json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );

    let expired = fx.issue(&fx.owner, 1).await;
    let id = expired.share.id;
    fx.orch
        .db()
        .write(move |conn| {
            conn.execute("UPDATE agent_shares SET expires_at=0 WHERE id=?1", [id])
                .map(|_| ())
                .map_err(|e| om_core::CoreError::Storage(e.to_string()))
        })
        .await
        .unwrap();
    assert_eq!(
        fx.api(&expired.secret, "GET", "/agent-share", Value::Null)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let original = fx.issue(&fx.owner, 1).await;
    let profile_path = format!("/team/assistants/{}", fx.assistant);
    assert_eq!(
        fx.api(&fx.owner, "PUT", &profile_path, profile("other"))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fx.api(&original.secret, "POST", OPEN, json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );
    let updated = fx.issue(&fx.owner, 1).await;
    assert_eq!(
        fx.api(&fx.owner, "DELETE", &profile_path, Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        fx.api(&updated.secret, "GET", "/agent-share", Value::Null)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn unavailable_bwrap_never_falls_back_to_direct_or_consumes_a_slot() {
    let mut fx = Fixture::new().await;
    let issued = fx.issue(&fx.owner, 1).await;
    // Rebuild the gateway against the same database with only direct mode available.
    let space = Auth::new(fx.orch.db().clone())
        .authenticate(&fx.owner)
        .await
        .unwrap()
        .space_id;
    fx.app = build_router(AppState {
        orchestrator: Orchestrator::new(
            fx.orch.db().clone(),
            fx.orch.registry().clone(),
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        )
        .with_workspaces(fx.orch.workspaces().unwrap().clone()),
        config: ApiConfig {
            auth_token: String::new(),
            default_space_id: space,
            static_dir: None,
            allow_cors_origin: None,
        },
    });
    let (code, reason) = fx
        .api(
            &fx.owner,
            "POST",
            MANAGEMENT,
            json!({"name":"Another", "assistant_id":fx.assistant}),
        )
        .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(reason["message"].as_str().unwrap().contains("bwrap"));
    let (code, error) = fx.api(&issued.secret, "POST", OPEN, json!({})).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!error.to_string().contains("private-model"));
    let (_, list) = fx.api(&fx.owner, "GET", MANAGEMENT, Value::Null).await;
    assert_eq!(list[0]["sessions_used"], 0);
}

#[tokio::test]
async fn raw_provider_credentials_prevent_sharing_only_the_affected_harness() {
    let fx = Fixture::new().await;
    fx.orch
        .registry()
        .register(Arc::new(cc_harness(ClaudeCodeConfig::default())));
    let mut configured = profile("private-model");
    configured["harness_id"] = "cc".into();
    configured["name"] = "Hosted reviewer".into();
    let (code, assistant) = fx
        .api(&fx.owner, "POST", "/team/assistants", configured)
        .await;
    assert_eq!(code, StatusCode::CREATED);
    let request = json!({"name":"Client", "assistant_id":assistant["id"]});
    let (code, old) = fx.api(&fx.owner, "POST", MANAGEMENT, request.clone()).await;
    assert_eq!(code, StatusCode::CREATED);
    fx.orch
        .registry()
        .register(Arc::new(cc_harness(ClaudeCodeConfig {
            env: vec![("ANTHROPIC_API_KEY".into(), "test-only-secret".into())],
            ..Default::default()
        })));
    let (code, err) = fx.api(&fx.owner, "POST", MANAGEMENT, request).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert!(err["message"].as_str().unwrap().contains("key proxy"));
    assert!(!err.to_string().contains("test-only-secret"));
    assert_eq!(
        fx.api(old["secret"].as_str().unwrap(), "POST", OPEN, json!({}))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let _ = fx.issue(&fx.owner, 1).await;
}
