use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use om_core::api::ListEventsResponse;
use om_core::auth::{IssuedToken, MemberRecord};
use om_core::event::EventPayload;
use om_core::team::{
    TeamAssistant, TeamMessage, TeamMessagePage, TeamOverview, TeamRoom, TeamRoomKind, TeamSpeaker,
    TeamTask, TeamTaskStatus,
};
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const OWNER: &str = "team-owner-for-tests";

struct Fx {
    app: Router,
    _temp: tempfile::TempDir,
}

impl Fx {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let db = Db::open(temp.path().join("team.sqlite")).unwrap();
        let space = db.ensure_space("Design studio").await.unwrap();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness::instant()));
        let orch = Orchestrator::new(
            db,
            registry,
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..OrchestratorConfig::default()
            },
        );
        let app = build_router(AppState {
            orchestrator: orch,
            config: ApiConfig {
                auth_token: OWNER.into(),
                default_space_id: space,
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        Self { app, _temp: temp }
    }

    async fn raw(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Vec<u8>) {
        run(self.app.clone(), token, method, path, body).await
    }

    async fn json<T: DeserializeOwned>(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> T {
        let (status, data) = self.raw(token, method, path, body).await;
        assert!(
            status.is_success(),
            "{method} {path}: {status} {}",
            String::from_utf8_lossy(&data)
        );
        serde_json::from_slice(&data).unwrap()
    }

    async fn member(&self, name: &str, role: &str) -> (MemberRecord, String) {
        let member: MemberRecord = self
            .json(
                OWNER,
                "POST",
                "/api/v1/members",
                json!({
                    "display_name": name, "role": role
                }),
            )
            .await;
        let path = format!("/api/v1/members/{}/tokens", member.id);
        let token: IssuedToken = self
            .json(OWNER, "POST", &path, json!({"label":"test"}))
            .await;
        (member, token.secret)
    }

    async fn overview(&self, token: &str) -> TeamOverview {
        self.json(token, "GET", "/api/v1/team", Value::Null).await
    }

    async fn tasks(&self, token: &str) -> Vec<TeamTask> {
        self.json(token, "GET", "/api/v1/team/tasks", Value::Null)
            .await
    }
}

async fn run(
    app: Router,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let body = if body.is_null() {
        Body::empty()
    } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    };
    let response = app.oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    (
        status,
        to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn message_path(id: &str) -> String {
    format!("/api/v1/team/rooms/{id}/messages")
}

#[tokio::test]
async fn members_discuss_in_channels_and_private_rooms_without_cross_room_leaks() {
    let fx = Fx::new().await;
    let (alice, a) = fx.member("Alice", "member").await;
    let (bob, b) = fx.member("Bob", "member").await;
    let (_, viewer) = fx.member("Observer", "viewer").await;
    let space = fx.overview(&a).await;
    assert_eq!(space.name, "Design studio");
    assert_eq!(space.rooms[0].title, "大厅");
    let channel: TeamRoom = fx
        .json(
            OWNER,
            "POST",
            "/api/v1/team/rooms",
            json!({"name":"launch"}),
        )
        .await;
    assert_eq!(channel.kind, TeamRoomKind::Channel);
    let seq: Value = fx
        .json(&b, "GET", "/api/v1/team/changes", Value::Null)
        .await;
    let poll = format!("/api/v1/team/changes?after={}", seq["seq"]);
    let app = fx.app.clone();
    let reader = b.clone();
    let watcher = tokio::spawn(async move { run(app, &reader, "GET", &poll, Value::Null).await });
    let path = message_path(&channel.id);
    let nonce = uuid::Uuid::now_v7().to_string();
    let post = json!({"text":"Ready for review", "client_ref":nonce});
    let kickoff: TeamMessage = fx.json(&a, "POST", &path, post.clone()).await;
    let retried: TeamMessage = fx.json(&a, "POST", &path, post).await;
    assert_eq!(kickoff.id, retried.id);
    let (status, bytes) = tokio::time::timeout(Duration::from_secs(2), watcher)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    let changed: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(changed["seq"].as_u64().unwrap() > seq["seq"].as_u64().unwrap());
    let reply: TeamMessage = fx
        .json(
            &b,
            "POST",
            &path,
            json!({
                "text":"I will review it", "thread_id":kickoff.id
            }),
        )
        .await;
    assert_eq!(reply.author_name, "Bob");
    let view: TeamMessagePage = fx.json(&viewer, "GET", &path, Value::Null).await;
    assert_eq!(view.messages.len(), 1);
    assert_eq!(
        (
            view.messages[0].replies,
            view.messages[0].member_id.as_ref()
        ),
        (1, Some(&alice.id))
    );
    assert_eq!(
        fx.raw(&viewer, "POST", &path, json!({"text":"viewer writes"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let direct: TeamRoom = fx
        .json(
            &a,
            "POST",
            "/api/v1/team/direct",
            json!({"member_id":bob.id}),
        )
        .await;
    let same: TeamRoom = fx
        .json(
            &b,
            "POST",
            "/api/v1/team/direct",
            json!({"member_id":alice.id}),
        )
        .await;
    assert_eq!(same.id, direct.id);
    let public_before: Value = fx
        .json(&viewer, "GET", "/api/v1/team/changes", Value::Null)
        .await;
    let private_path = message_path(&direct.id);
    let _: TeamMessage = fx
        .json(
            &a,
            "POST",
            &private_path,
            json!({"text":"Private review note"}),
        )
        .await;
    let public_after: Value = fx
        .json(&viewer, "GET", "/api/v1/team/changes", Value::Null)
        .await;
    assert_eq!(public_before, public_after);
    let peer: TeamMessagePage = fx.json(&b, "GET", &private_path, Value::Null).await;
    assert_eq!(peer.messages[0].text, "Private review note");
    assert!(
        !fx.overview(OWNER)
            .await
            .rooms
            .iter()
            .any(|room| room.id == direct.id)
    );
    assert_eq!(
        fx.raw(OWNER, "GET", &private_path, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fx.raw(
            &a,
            "POST",
            &private_path,
            json!({"text":"wrong thread", "thread_id": kickoff.id})
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

async fn wait_finished(fx: &Fx, token: &str, count: usize) -> Vec<TeamTask> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let tasks = fx.tasks(token).await;
            if tasks.len() == count && tasks.iter().all(|task| task.status.finished()) {
                return tasks;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("assistant tasks did not settle")
}

#[tokio::test]
async fn mira_hands_off_parallel_assistants_and_results_return_to_the_requesting_thread() {
    let fx = Fx::new().await;
    let (alice, a) = fx.member("Alice", "member").await;
    let (_, b) = fx.member("Bob", "member").await;
    let backend: TeamAssistant = fx
        .json(
            OWNER,
            "POST",
            "/api/v1/team/assistants",
            json!({
                "name":"工程","description":"检查接口","instructions":"","harness_id":"mock"
            }),
        )
        .await;
    let review: TeamAssistant = fx
        .json(
            OWNER,
            "POST",
            "/api/v1/team/assistants",
            json!({
                "name":"复核","description":"检查说明","instructions":"","harness_id":"mock"
            }),
        )
        .await;
    let lobby = fx.overview(&a).await.rooms[0].id.clone();
    let path = message_path(&lobby);
    let dispatch: TeamMessage = fx
        .json(
            &a,
            "POST",
            &path,
            json!({
                "text":"@Mira Bot：@工程 检查接口；@复核 阅读说明"
            }),
        )
        .await;
    let tasks = wait_finished(&fx, &b, 2).await;
    assert!(
        tasks
            .iter()
            .all(|task| task.status == TeamTaskStatus::Completed && task.requester_id == alice.id)
    );
    assert_ne!(tasks[0].session_id, tasks[1].session_id);
    assert_ne!(tasks[0].thread_id, tasks[1].thread_id);
    assert!(tasks.iter().any(|task| task.assistant_id == backend.id));
    assert!(tasks.iter().any(|task| task.assistant_id == review.id));
    let thread_url = format!("{path}?thread_id={}", dispatch.id);
    let thread: TeamMessagePage = fx.json(&b, "GET", &thread_url, Value::Null).await;
    assert!(
        thread
            .messages
            .iter()
            .any(|m| m.speaker == TeamSpeaker::Mira)
    );
    assert_eq!(
        thread
            .messages
            .iter()
            .filter(|m| m.speaker == TeamSpeaker::Assistant)
            .count(),
        2
    );
    let work = &tasks[0];
    let work_session = work.session_id.as_ref().unwrap();
    let follow = format!("/api/v1/team/tasks/{}/follow-up", work.id);
    assert_eq!(
        fx.raw(&b, "POST", &follow, json!({"text":"not mine"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let _: TeamMessage = fx
        .json(
            &b,
            "POST",
            &path,
            json!({
                "thread_id":work.thread_id,"text":"旁观成员讨论"
            }),
        )
        .await;
    let _: TeamMessage = fx
        .json(
            &a,
            "POST",
            &path,
            json!({
                "thread_id":work.thread_id,"text":"请再补一句结论"
            }),
        )
        .await;
    let done = wait_finished(&fx, &a, 2).await;
    let continued = done.iter().find(|t| t.id == work.id).unwrap();
    assert_eq!(continued.status, TeamTaskStatus::Completed);
    assert_eq!(continued.session_id.as_ref(), Some(work_session));
    let events_url = format!("/api/v1/sessions/{work_session}/events");
    let events: ListEventsResponse = fx.json(&a, "GET", &events_url, Value::Null).await;
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| matches!(&event.payload,
                EventPayload::PromptSubmitted { member_id: Some(me), .. } if me == &alice.id
            ))
            .count(),
        2
    );
    let other_session = tasks[1].session_id.as_ref().unwrap();
    let other: ListEventsResponse = fx
        .json(
            &a,
            "GET",
            &format!("/api/v1/sessions/{other_session}/events"),
            Value::Null,
        )
        .await;
    assert_eq!(
        other
            .events
            .iter()
            .filter(|event| matches!(event.payload, EventPayload::PromptSubmitted { .. }))
            .count(),
        1
    );
    let archive = format!("/api/v1/team/tasks/{}", work.id);
    let archived: TeamTask = fx
        .json(&a, "PATCH", &archive, json!({"archived":true}))
        .await;
    assert!(archived.archived);
    let restored: TeamTask = fx
        .json(&a, "PATCH", &archive, json!({"archived":false}))
        .await;
    assert!(!restored.archived);

    let mira: TeamRoom = fx.json(&a, "POST", "/api/v1/team/mira", json!({})).await;
    let _: TeamMessage = fx
        .json(
            &a,
            "POST",
            &message_path(&mira.id),
            json!({"text":"空间有哪些助手？"}),
        )
        .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let dm: TeamMessagePage = fx
                .json(&a, "GET", &message_path(&mira.id), Value::Null)
                .await;
            if dm.messages.iter().any(|m| m.speaker == TeamSpeaker::Mira) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fx.tasks(&a).await.len(), 2);
    let private: TeamRoom = fx
        .json(
            &a,
            "POST",
            "/api/v1/team/mira",
            json!({"assistant_id":backend.id}),
        )
        .await;
    let _: TeamMessage = fx
        .json(
            &a,
            "POST",
            &message_path(&private.id),
            json!({
                "text":"处理一件私人的工作", "bot":{"mode":"delegate"}
            }),
        )
        .await;
    let all = wait_finished(&fx, &a, 3).await;
    let private_task = all.iter().find(|t| t.room_id == private.id).unwrap();
    assert_eq!(fx.tasks(&b).await.len(), 2);
    let visible = format!(
        "/api/v1/sessions/{}",
        private_task.session_id.as_ref().unwrap()
    );
    assert_eq!(
        fx.raw(&b, "GET", &visible, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
}
