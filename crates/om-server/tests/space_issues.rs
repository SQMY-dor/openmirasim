use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use om_core::auth::{Principal, Role};
use om_core::content::Prompt;
use om_core::event::EventPayload;
use om_core::ids::TurnId;
use om_core::sandbox::SandboxMode;
use om_core::session::SessionConfig;
use om_core::session_sharing::ScopedSessionAccess;
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const ISSUES: &str = "/team/issues";

struct Actor {
    p: Principal,
    token: String,
}
struct Space {
    _dir: tempfile::TempDir,
    app: Router,
    orch: Orchestrator,
    owner: Actor,
    member: Actor,
    viewer: Actor,
    other: Actor,
}

async fn principal(auth: &Auth, token: String) -> Actor {
    Actor {
        p: auth.authenticate(&token).await.unwrap(),
        token,
    }
}

impl Space {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("issues.sqlite")).unwrap();
        let space = db.ensure_space("team").await.unwrap();
        let away = db.ensure_space("another team").await.unwrap();
        let auth = Auth::new(db.clone());
        let owner = principal(
            &auth,
            auth.bootstrap_owner(&space, "Owner", "test")
                .await
                .unwrap()
                .unwrap()
                .1
                .secret,
        )
        .await;
        let other = principal(
            &auth,
            auth.bootstrap_owner(&away, "Other owner", "test")
                .await
                .unwrap()
                .unwrap()
                .1
                .secret,
        )
        .await;
        let new_member = |name, role| {
            let auth = auth.clone();
            let owner = owner.p.clone();
            async move {
                let m = auth.add_member(&owner, name, role).await.unwrap();
                let token = auth.issue_token(&owner, &m.id, "test", None).await.unwrap();
                principal(&auth, token.secret).await
            }
        };
        let member = new_member("Writer", Role::Member).await;
        let viewer = new_member("Reader", Role::Viewer).await;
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
        Self {
            _dir: dir,
            app,
            orch,
            owner,
            member,
            viewer,
            other,
        }
    }

    async fn call(
        &self,
        actor: &Actor,
        method: &str,
        path: &str,
        data: Value,
        expected: StatusCode,
    ) -> Value {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("authorization", format!("Bearer {}", actor.token))
            .header("content-type", "application/json")
            .body(if data.is_null() {
                Body::empty()
            } else {
                Body::from(data.to_string())
            })
            .unwrap();
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(
            status,
            expected,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    async fn get(&self, actor: &Actor, path: &str) -> Value {
        self.call(actor, "GET", path, Value::Null, StatusCode::OK)
            .await
    }
}

#[tokio::test]
async fn numbered_issues_support_assignment_filters_review_completion_and_separate_spaces() {
    let t = Space::new().await;
    let owner = &t.owner;
    let writer = &t.member;
    let channel = t.get(writer, "/team").await["rooms"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/team/rooms/{channel}/messages");
    let topic = t
        .call(
            writer,
            "POST",
            &path,
            json!({"text":"Team decision"}),
            StatusCode::CREATED,
        )
        .await;
    let reply = t
        .call(
            writer,
            "POST",
            &path,
            json!({"text":"Turn this reply into work","thread_id":topic["id"]}),
            StatusCode::CREATED,
        )
        .await;
    let source = json!({"kind":"message","room_id":channel,"message_id":reply["id"]});
    let item = t
        .call(
            owner,
            "POST",
            ISSUES,
            json!({"title":" Check notes ", "body":"Put notes in the report",
        "assignee_id":writer.p.member_id, "due_date":"2028-02-29", "source":source}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(item["number"], 1);
    assert_eq!(item["title"], "Check notes");
    assert_eq!(item["status"], "open");
    assert_eq!(item["source"]["thread_id"], topic["id"]);
    assert_eq!(item["source"]["source"], source);
    assert_eq!(
        t.get(writer, "/team/issues?mine=true").await["issues"][0]["number"],
        1
    );
    assert_eq!(
        t.get(owner, "/team/issues?mine=true").await["issues"],
        json!([])
    );
    assert_eq!(
        t.get(&t.viewer, ISSUES).await["issues"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let detail = "/team/issues/1";
    t.call(
        &t.viewer,
        "PATCH",
        detail,
        json!({"status":"completed"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    t.call(
        writer,
        "PATCH",
        detail,
        json!({"status":"review","expected_version":1}),
        StatusCode::OK,
    )
    .await;
    t.call(
        writer,
        "PATCH",
        detail,
        json!({"status":"in_progress","expected_version":1}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let done = t
        .call(
            writer,
            "PATCH",
            detail,
            json!({"status":"completed","due_date":null,"assignee_id":null}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(done["status"], "completed");
    assert_eq!(done["body"], "Put notes in the report");
    assert!(done.get("assignee_id").is_none() && done.get("due_date").is_none());
    assert_eq!(
        t.get(writer, "/team/issues?mine=true").await["issues"],
        json!([])
    );
    t.call(
        writer,
        "PATCH",
        detail,
        json!({"due_date":"2027-02-29"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    t.call(&t.other, "GET", detail, Value::Null, StatusCode::NOT_FOUND)
        .await;
    t.call(
        writer,
        "POST",
        ISSUES,
        json!({"title":"bad assignment","assignee_id":t.other.p.member_id}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    t.call(
        &t.other,
        "POST",
        ISSUES,
        json!({"title":"another team's source","source":source}),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(
        t.call(
            &t.other,
            "POST",
            ISSUES,
            json!({"title":"Other space"}),
            StatusCode::CREATED
        )
        .await["number"],
        1
    );
    assert_eq!(t.get(writer, detail).await["title"], "Check notes");
    let (a, b) = tokio::join!(
        t.call(
            writer,
            "POST",
            ISSUES,
            json!({"title":"Parallel A"}),
            StatusCode::CREATED
        ),
        t.call(
            owner,
            "POST",
            ISSUES,
            json!({"title":"Parallel B"}),
            StatusCode::CREATED
        ),
    );
    let mut numbers = [a["number"].as_u64().unwrap(), b["number"].as_u64().unwrap()];
    numbers.sort();
    assert_eq!(numbers, [2, 3]);
}

#[tokio::test]
async fn only_public_sources_and_turns_that_belong_to_the_session_can_be_published() {
    let t = Space::new().await;
    let writer = &t.member;
    let dm = t
        .call(
            writer,
            "POST",
            "/team/direct",
            json!({"member_id":t.owner.p.member_id}),
            StatusCode::OK,
        )
        .await;
    let private_message = t
        .call(
            writer,
            "POST",
            &format!("/team/rooms/{}/messages", dm["id"].as_str().unwrap()),
            json!({"text":"private content"}),
            StatusCode::CREATED,
        )
        .await;
    t.call(
        writer,
        "POST",
        ISSUES,
        json!({"title":"Private reference", "source":{
        "kind":"message","room_id":dm["id"],"message_id":private_message["id"]}}),
        StatusCode::NOT_FOUND,
    )
    .await;
    let config = SessionConfig {
        harness_id: "mock".into(),
        cwd: t._dir.path().to_string_lossy().into_owned(),
        workspace_id: None,
        model: None,
        sandbox: SandboxMode::Direct,
        title: Some("Room notes".into()),
    };
    let private = t
        .orch
        .create_scoped_session(
            writer.p.space_id.clone(),
            config.clone(),
            writer.p.member_id.clone(),
            ScopedSessionAccess {
                private: true,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id;
    let (public, _) = t
        .orch
        .db()
        .create_session(
            writer.p.space_id.clone(),
            config.clone(),
            Some(writer.p.member_id.clone()),
        )
        .await
        .unwrap();
    let (away, _) = t
        .orch
        .db()
        .create_session(
            t.other.p.space_id.clone(),
            config,
            Some(t.other.p.member_id.clone()),
        )
        .await
        .unwrap();
    let turn = TurnId::new();
    t.orch
        .db()
        .append_events(
            &public.id,
            vec![EventPayload::PromptSubmitted {
                turn_id: turn.clone(),
                member_id: Some(writer.p.member_id.clone()),
                prompt: Prompt::text("Visible turn"),
            }],
        )
        .await
        .unwrap();
    let choices = t.get(writer, "/team/issues/source-sessions").await;
    assert_eq!(choices, json!([public.id]));
    for (sid, tid) in [
        (&private, None),
        (&away.id, None),
        (&public.id, Some(TurnId::new())),
    ] {
        t.call(
            writer,
            "POST",
            ISSUES,
            json!({"title":"Denied source","source":{
            "kind":"session","session_id":sid,"turn_id":tid}}),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    let issue = t
        .call(
            writer,
            "POST",
            ISSUES,
            json!({"title":"Visible round","source":{
        "kind":"session","session_id":public.id,"turn_id":turn}}),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(issue["number"], 1);
    assert_eq!(
        t.get(&t.viewer, "/team/issues/1").await["source"]["source"]["turn_id"],
        json!(turn)
    );
    // A missing source must not reappear through the persisted reference or its old title.
    let sid = public.id.0;
    t.orch
        .db()
        .write(move |conn| {
            conn.execute("DELETE FROM sessions WHERE id=?1", [&sid])
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let redacted = t.get(&t.viewer, "/team/issues/1").await;
    assert_eq!(redacted["source_unavailable"], true);
    assert!(redacted.get("source").is_none());
}

#[tokio::test]
async fn delegating_once_starts_real_team_work_and_tracks_only_that_requests_tasks() {
    let t = Space::new().await;
    let writer = &t.member;
    let assistant = t
        .call(
            &t.owner,
            "POST",
            "/team/assistants",
            json!({
                "name":"Notes","description":"Writes notes","instructions":"","harness_id":"mock"
            }),
            StatusCode::CREATED,
        )
        .await;
    t.call(
        writer,
        "POST",
        ISSUES,
        json!({"title":"Summarize the notes","body":"Keep both decisions"}),
        StatusCode::CREATED,
    )
    .await;
    let send = "/team/issues/1/delegate";
    t.call(&t.viewer, "POST", send, json!({}), StatusCode::FORBIDDEN)
        .await;
    let request = json!({"assistant_id":assistant["id"]});
    let (first, repeat) = tokio::join!(
        t.call(writer, "POST", send, request.clone(), StatusCode::OK),
        t.call(&t.owner, "POST", send, request.clone(), StatusCode::OK)
    );
    let origin = first["delegation"]["message_id"].as_str().unwrap();
    assert_eq!(repeat["delegation"]["message_id"], origin);
    let issue = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let issue = t.get(&t.viewer, "/team/issues/1").await;
            if issue["delegation"]["tasks"][0]["status"] == "completed" {
                break issue;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let task = &issue["delegation"]["tasks"][0];
    assert_eq!(issue["status"], "in_progress");
    assert!(task["result"].as_str().is_some_and(|text| !text.is_empty()));
    assert!(task["session_id"].is_string());
    assert_eq!(t.get(&t.viewer, "/team/tasks").await, json!([task]));
    let room = issue["delegation"]["room_id"].as_str().unwrap();
    t.call(writer,"POST",&format!("/team/rooms/{room}/messages"),json!({
        "text":"Additional independent work","thread_id":origin,"bot":{"mode":"delegate","assistant_id":assistant["id"]}
    }),StatusCode::CREATED).await;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let tasks = t.get(writer, "/team/tasks").await;
            let items = tasks.as_array().unwrap();
            if items.len() == 2 && items.iter().all(|v| v["status"] == "completed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let after = t.call(writer, "POST", send, request, StatusCode::OK).await;
    assert_eq!(after["delegation"]["tasks"], json!([task]));
    assert_eq!(after["delegation"]["message_id"], origin);
}
