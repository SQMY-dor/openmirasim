use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use futures::{SinkExt, StreamExt};
use om_core::auth::{Principal, Role};
use om_core::content::Prompt;
use om_core::event::EventPayload;
use om_core::ids::{MemberId, SessionId};
use om_core::queue::{QueueRemoval, SubmitMode};
use om_core::sandbox::SandboxMode;
use om_core::session::{SessionConfig, SessionStatus};
use om_core::session_sharing::ScopedSessionAccess;
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tower::ServiceExt;

struct Team {
    _dir: tempfile::TempDir,
    app: Router,
    orch: Orchestrator,
    config: SessionConfig,
    owner: Principal,
    owner_token: String,
    member: MemberId,
    member_token: String,
    viewer_token: String,
}

impl Team {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("team.db")).unwrap();
        let space = db.ensure_space("team").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, token) = auth
            .bootstrap_owner(&space, "owner", "owner")
            .await
            .unwrap()
            .unwrap();
        let owner = auth.authenticate(&token.secret).await.unwrap();
        let member = auth
            .add_member(&owner, "member", Role::Member)
            .await
            .unwrap();
        let viewer = auth
            .add_member(&owner, "viewer", Role::Viewer)
            .await
            .unwrap();
        let member_token = auth
            .issue_token(&owner, &member.id, "member", None)
            .await
            .unwrap()
            .secret;
        let viewer_token = auth
            .issue_token(&owner, &viewer.id, "viewer", None)
            .await
            .unwrap()
            .secret;
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness::instant()));
        let orch = Orchestrator::new(
            db,
            registry,
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        );
        let app = build_router(AppState {
            orchestrator: orch.clone(),
            config: ApiConfig {
                default_space_id: space,
                auth_token: String::new(),
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        let config = SessionConfig {
            harness_id: "mock".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            model: None,
            sandbox: SandboxMode::Direct,
            title: Some("team session".into()),
        };
        Self {
            _dir: dir,
            app,
            orch,
            config,
            owner,
            owner_token: token.secret,
            member: member.id,
            member_token,
            viewer_token,
        }
    }

    async fn api(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
        status: StatusCode,
    ) -> Value {
        let req = Request::builder()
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
        let res = self.app.clone().oneshot(req).await.unwrap();
        let actual = res.status();
        let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024).await.unwrap();
        assert_eq!(
            actual,
            status,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        }
    }

    async fn create(&self, settings: ScopedSessionAccess) -> SessionId {
        self.orch
            .create_scoped_session(
                self.owner.space_id.clone(),
                self.config.clone(),
                self.member.clone(),
                settings,
            )
            .await
            .unwrap()
            .id
    }

    async fn wait(&self, sid: &SessionId, status: SessionStatus) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut sub = self.orch.subscribe(sid, 0).await.unwrap();
            loop {
                let event = sub.next().await.unwrap().unwrap();
                if matches!(event.payload, EventPayload::StatusChanged { to, .. } if to == status) {
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn team_control_requires_a_grant_or_sharing_and_never_elevates_viewers() {
    let t = Team::new().await;
    let created = t
        .api(
            &t.member_token,
            "POST",
            "/team/sessions",
            json!({ "config": t.config }),
            StatusCode::CREATED,
        )
        .await;
    let id = created["id"].as_str().unwrap();
    let access = format!("/sessions/{id}/access");
    let requests = format!("{access}/requests");
    let decide = format!("{requests}/{}", t.owner.member_id);
    let initial = t
        .api(&t.owner_token, "GET", &access, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(initial["can_control"], false);
    assert_eq!(initial["can_manage"], false);
    assert_eq!(initial["owner_id"], t.member.as_str());
    for (method, uri, body) in [
        ("POST", format!("/sessions/{id}/cancel"), Value::Null),
        ("POST", format!("/sessions/{id}/queue/resume"), Value::Null),
        (
            "DELETE",
            format!("/sessions/{id}/approval-rules"),
            Value::Null,
        ),
        ("PATCH", access.clone(), json!({"shared":true})),
    ] {
        t.api(&t.owner_token, method, &uri, body, StatusCode::FORBIDDEN)
            .await;
    }
    let pending = t
        .api(
            &t.owner_token,
            "POST",
            &requests,
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(pending["requests"][0]["granted"], false);
    let viewer_access = t
        .api(&t.viewer_token, "GET", &access, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(viewer_access["requests"], json!([]));
    t.api(
        &t.owner_token,
        "PATCH",
        &decide,
        json!({"granted":true}),
        StatusCode::FORBIDDEN,
    )
    .await;
    t.api(
        &t.member_token,
        "PATCH",
        &decide,
        json!({"granted":true}),
        StatusCode::OK,
    )
    .await;
    let granted = t
        .api(&t.owner_token, "GET", &access, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(granted["can_approve"], true);
    t.api(
        &t.member_token,
        "PATCH",
        &decide,
        json!({"granted":false}),
        StatusCode::OK,
    )
    .await;
    assert!(
        !t.orch
            .db()
            .session_access(&SessionId::from(id), &t.owner)
            .await
            .unwrap()
            .can_control
    );
    t.api(
        &t.member_token,
        "PATCH",
        &access,
        json!({"shared":true}),
        StatusCode::OK,
    )
    .await;
    assert!(
        t.orch
            .db()
            .session_access(&SessionId::from(id), &t.owner)
            .await
            .unwrap()
            .can_control
    );
    let viewer_access = t
        .api(&t.viewer_token, "GET", &access, Value::Null, StatusCode::OK)
        .await;
    assert_eq!(viewer_access["can_control"], false);
    t.api(
        &t.viewer_token,
        "POST",
        &requests,
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    let legacy = t
        .api(
            &t.member_token,
            "POST",
            "/sessions",
            json!({"config":t.config}),
            StatusCode::CREATED,
        )
        .await;
    let legacy = t
        .api(
            &t.owner_token,
            "GET",
            &format!("/sessions/{}/access", legacy["id"].as_str().unwrap()),
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        (legacy["scoped"].as_bool(), legacy["can_control"].as_bool()),
        (Some(false), Some(true))
    );
    t.orch.shutdown_all().await;
}

#[tokio::test]
async fn dm_sessions_stay_private_in_rest_streams_approvals_and_schedule_metadata() {
    let t = Team::new().await;
    let sid = t
        .create(ScopedSessionAccess {
            private: true,
            shared: false,
            requester_approvals_only: true,
        })
        .await;
    t.wait(&sid, SessionStatus::Idle).await;
    let list = t
        .api(
            &t.owner_token,
            "GET",
            "/sessions",
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list["sessions"], json!([]));
    let list = t
        .api(
            &t.member_token,
            "GET",
            "/sessions",
            Value::Null,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list["sessions"][0]["id"], sid.as_str());
    for suffix in [
        "",
        "/access",
        "/events",
        "/pty",
        "/pty/recording",
        "/queue",
        "/approvals",
        "/dispatches",
        "/goals",
    ] {
        t.api(
            &t.owner_token,
            "GET",
            &format!("/sessions/{sid}{suffix}"),
            Value::Null,
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    t.api(
        &t.member_token,
        "PATCH",
        &format!("/sessions/{sid}/access"),
        json!({"shared":true}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let schedule = json!({"name":"private schedule", "spec":{"kind":"once","at":om_core::now_ms()+120000},
        "target":{"kind":"session","session_id":sid,"prompt":Prompt::text("private schedule prompt")}});
    t.api(
        &t.owner_token,
        "POST",
        "/schedules",
        schedule.clone(),
        StatusCode::NOT_FOUND,
    )
    .await;
    let schedule = t
        .api(
            &t.member_token,
            "POST",
            "/schedules",
            schedule,
            StatusCode::CREATED,
        )
        .await;
    let schedule_path = format!("/schedules/{}", schedule["id"].as_str().unwrap());
    assert_eq!(
        t.api(
            &t.owner_token,
            "GET",
            "/schedules",
            Value::Null,
            StatusCode::OK
        )
        .await["schedules"],
        json!([])
    );
    t.api(
        &t.owner_token,
        "GET",
        &schedule_path,
        Value::Null,
        StatusCode::NOT_FOUND,
    )
    .await;
    t.api(
        &t.owner_token,
        "DELETE",
        &schedule_path,
        Value::Null,
        StatusCode::NOT_FOUND,
    )
    .await;
    t.api(
        &t.member_token,
        "DELETE",
        &schedule_path,
        Value::Null,
        StatusCode::NO_CONTENT,
    )
    .await;
    t.orch
        .submit_prompt(&sid, Some(t.member.clone()), Prompt::text("approve"))
        .await
        .unwrap();
    t.wait(&sid, SessionStatus::WaitingApproval).await;
    let approval = t
        .orch
        .db()
        .list_approvals(&sid, true)
        .await
        .unwrap()
        .remove(0)
        .record;
    let resolve = format!("/approvals/{}/resolve", approval.id);
    let decision = json!({"decision":{"outcome":"selected","option_id":"reject_once"}});
    t.api(
        &t.owner_token,
        "POST",
        &resolve,
        decision.clone(),
        StatusCode::NOT_FOUND,
    )
    .await;
    t.api(&t.member_token, "POST", &resolve, decision, StatusCode::OK)
        .await;
    let audit = t
        .api(&t.owner_token, "GET", "/audit", Value::Null, StatusCode::OK)
        .await
        .to_string();
    assert!(
        !audit.contains(sid.as_str())
            && !audit.contains("private schedule")
            && !audit.contains(approval.id.as_str())
    );

    // An authenticated nonparticipant cannot subscribe by guessing the ID or attach a PTY.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = t.app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events?token={}", t.owner_token))
            .await
            .unwrap();
    for (msg, kind) in [
        (json!({"type":"hello","protocol_version":1}), "welcome"),
        (
            json!({"type":"subscribe","session_id":sid,"last_seq":0}),
            "error",
        ),
    ] {
        ws.send(Message::Text(msg.to_string().into()))
            .await
            .unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(response["type"], kind);
        if kind == "error" {
            assert_eq!(response["error"]["code"], "not_found");
        }
    }
    let err = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/pty/{sid}?token={}",
        t.owner_token
    ))
    .await
    .unwrap_err();
    assert!(matches!(err, WsError::Http(res) if res.status() == StatusCode::NOT_FOUND));
    server.abort();
    t.orch.shutdown_all().await;
}

#[tokio::test]
async fn requester_bound_approvals_and_queued_prompts_recheck_authority() {
    let t = Team::new().await;
    let bot = t
        .create(ScopedSessionAccess {
            requester_approvals_only: true,
            ..Default::default()
        })
        .await;
    t.wait(&bot, SessionStatus::Idle).await;
    t.api(
        &t.owner_token,
        "GET",
        &format!("/sessions/{bot}"),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    t.api(
        &t.owner_token,
        "POST",
        &format!("/sessions/{bot}/access/requests"),
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(
        t.orch
            .submit_prompt(&bot, Some(t.owner.member_id.clone()), Prompt::text("other"))
            .await
            .is_err()
    );
    t.orch
        .submit_prompt(&bot, Some(t.member.clone()), Prompt::text("approve"))
        .await
        .unwrap();
    t.wait(&bot, SessionStatus::WaitingApproval).await;
    let aid = t
        .orch
        .db()
        .list_approvals(&bot, true)
        .await
        .unwrap()
        .remove(0)
        .record
        .id;
    let decision = json!({"decision":{"outcome":"selected","option_id":"reject_once"}});
    t.api(
        &t.owner_token,
        "POST",
        &format!("/approvals/{aid}/resolve"),
        decision.clone(),
        StatusCode::FORBIDDEN,
    )
    .await;
    let reply = t
        .api(
            &t.member_token,
            "POST",
            &format!("/approvals/{aid}/resolve"),
            decision.clone(),
            StatusCode::OK,
        )
        .await;
    assert_eq!(reply["resolved_by"], t.member.as_str());

    let sid = t
        .create(ScopedSessionAccess {
            shared: true,
            ..Default::default()
        })
        .await;
    t.wait(&sid, SessionStatus::Idle).await;
    t.orch
        .submit_prompt(&sid, Some(t.member.clone()), Prompt::text("approve"))
        .await
        .unwrap();
    t.wait(&sid, SessionStatus::WaitingApproval).await;
    t.orch
        .send_prompt(
            &sid,
            Some(t.owner.member_id.clone()),
            Prompt::text("queued before revocation"),
            SubmitMode::Queue,
        )
        .await
        .unwrap();
    t.api(
        &t.member_token,
        "PATCH",
        &format!("/sessions/{sid}/access"),
        json!({"shared":false}),
        StatusCode::OK,
    )
    .await;
    let aid = t
        .orch
        .db()
        .list_approvals(&sid, true)
        .await
        .unwrap()
        .remove(0)
        .record
        .id;
    t.api(
        &t.member_token,
        "POST",
        &format!("/approvals/{aid}/resolve"),
        decision,
        StatusCode::OK,
    )
    .await;
    let mut sub = t.orch.subscribe(&sid, 0).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = sub.next().await.unwrap().unwrap();
            match event.payload {
                EventPayload::QueueItemRemoved {
                    reason: QueueRemoval::Failed { .. },
                    ..
                } => break,
                EventPayload::PromptSubmitted {
                    member_id: Some(m), ..
                } => assert_ne!(m, t.owner.member_id),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    t.orch.shutdown_all().await;
}
