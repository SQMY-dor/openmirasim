use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use om_core::api::ListApprovalsResponse;
use om_core::approval::{ApprovalDecision, ApprovalRecord, ApprovalStatus};
use om_core::auth::{IssuedToken, MemberRecord};
use om_core::content::{ContentBlock, Prompt};
use om_core::harness::{
    Harness, HarnessCapabilities, HarnessEvent, HarnessSession, StartContext, StartedSession,
};
use om_core::session::{SessionSummary, StopReason};
use om_core::team::{
    TeamAssistant, TeamMessage, TeamMessagePage, TeamOverview, TeamRoom, TeamRoomKind, TeamSpeaker,
    TeamTask, TeamTaskStatus,
};
use om_core::{CoreError, CoreResult};
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::stream::ReceiverStream;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc;
use tower::ServiceExt;

const OWNER: &str = "planner-test-owner";
const PLANNER: &str = "local-test-planner";

#[derive(Clone, Default)]
struct Planner {
    output: Arc<OnceLock<String>>,
    received: Arc<OnceLock<String>>,
}

struct PlannerSession {
    planner: Planner,
    events: mpsc::UnboundedSender<HarnessEvent>,
}

#[async_trait]
impl Harness for Planner {
    fn id(&self) -> &str {
        PLANNER
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities::default()
    }

    async fn start(&self, _ctx: StartContext) -> CoreResult<StartedSession> {
        let (events, stream) = mpsc::unbounded_channel();
        Ok(StartedSession {
            session: Box::new(PlannerSession {
                planner: self.clone(),
                events,
            }),
            events: Box::pin(ReceiverStream::new(stream)),
        })
    }
}

#[async_trait]
impl HarnessSession for PlannerSession {
    fn native_session_id(&self) -> Option<String> {
        None
    }

    async fn prompt(&self, prompt: Prompt) -> CoreResult<()> {
        let [ContentBlock::Text { text }] = prompt.content.as_slice() else {
            return Err(CoreError::Harness("expected one coordinator prompt".into()));
        };
        self.planner
            .received
            .set(text.clone())
            .map_err(|_| CoreError::Harness("coordinator was called twice".into()))?;
        let output = self
            .planner
            .output
            .get()
            .ok_or_else(|| CoreError::Harness("test plan was not configured".into()))?;
        for event in [
            HarnessEvent::MessageChunk(ContentBlock::Text {
                text: output.clone(),
            }),
            HarnessEvent::TurnEnded {
                stop_reason: StopReason::EndTurn,
                error: None,
            },
        ] {
            self.events
                .send(event)
                .map_err(|_| CoreError::Harness("planner session closed".into()))?;
        }
        Ok(())
    }

    async fn respond_approval(&self, _: &str, _: ApprovalDecision) -> CoreResult<()> {
        Err(CoreError::Harness("planner has no pending approval".into()))
    }

    async fn cancel(&self) -> CoreResult<()> {
        Ok(())
    }

    async fn shutdown(&self) -> CoreResult<()> {
        Ok(())
    }
}

struct Team {
    app: Router,
    planner: Planner,
    _dir: tempfile::TempDir,
}

impl Team {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("team.db")).unwrap();
        let space = db.ensure_space("Planner tests").await.unwrap();
        let registry = HarnessRegistry::new();
        let planner = Planner::default();
        registry.register(Arc::new(planner.clone()));
        registry.register(Arc::new(MockHarness::instant()));
        let app = build_router(AppState {
            orchestrator: Orchestrator::new(
                db,
                registry,
                OrchestratorConfig {
                    allow_direct_sandbox: true,
                    ..Default::default()
                },
            ),
            config: ApiConfig {
                auth_token: OWNER.into(),
                default_space_id: space,
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        Self {
            app,
            planner,
            _dir: dir,
        }
    }

    async fn request(
        &self,
        key: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {key}"));
        let body = if body.is_null() {
            Body::empty()
        } else {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        };
        let res = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn json<T: DeserializeOwned>(
        &self,
        key: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> T {
        let (status, response) = self.request(key, method, path, body).await;
        assert!(
            status.is_success(),
            "{method} {path} returned {status}: {response}"
        );
        serde_json::from_value(response).unwrap()
    }

    async fn assistant(&self, name: &str, harness: &str) -> TeamAssistant {
        self.json(
            OWNER,
            "POST",
            "/api/v1/team/assistants",
            json!({"name":name, "description":name, "harness_id":harness}),
        )
        .await
    }

    async fn member(&self, name: &str) -> (MemberRecord, String) {
        let member: MemberRecord = self
            .json(
                OWNER,
                "POST",
                "/api/v1/members",
                json!({"display_name":name,"role":"member"}),
            )
            .await;
        let token: IssuedToken = self
            .json(
                OWNER,
                "POST",
                &format!("/api/v1/members/{}/tokens", member.id),
                json!({"label":"browser"}),
            )
            .await;
        (member, token.secret)
    }

    async fn wait_tasks(&self, key: &str, n: usize, expected: TeamTaskStatus) -> Vec<TeamTask> {
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let tasks: Vec<TeamTask> = self
                    .json(key, "GET", "/api/v1/team/tasks", Value::Null)
                    .await;
                assert!(
                    !tasks
                        .iter()
                        .any(|task| task.status == TeamTaskStatus::Failed),
                    "{tasks:?}"
                );
                if tasks.len() == n && tasks.iter().all(|task| task.status == expected) {
                    return tasks;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("team tasks did not reach the expected state")
    }
}

#[tokio::test]
async fn a_configured_coordinator_splits_one_plain_language_request_into_two_agent_sessions() {
    let t = Team::new().await;
    let planner = t.assistant("协调员", PLANNER).await;
    let writer = t.assistant("编辑", "mock").await;
    let analyst = t.assistant("分析师", "mock").await;
    let work = [
        (&writer.id, "起草公告", "写一份两段式发布公告。"),
        (&analyst.id, "比较指标", "对比过去两周的发布指标。"),
    ];
    let plan: Vec<_> = work.iter().map(|(id, title, instruction)| {
        json!({"assistant_id":id,"title":title,"instruction":instruction})
    }).collect();
    t.planner
        .output
        .set(json!({"reply":"分两路准备发布材料。","tasks":plan}).to_string())
        .unwrap();
    let configured: TeamOverview = t
        .json(
            OWNER,
            "PUT",
            "/api/v1/team/mira/settings",
            json!({"coordinator_id":planner.id}),
        )
        .await;
    assert_eq!(configured.coordinator_id.as_ref(), Some(&planner.id));
    let lobby = configured
        .rooms
        .iter()
        .find(|room| room.kind == TeamRoomKind::Channel)
        .unwrap();
    let path = format!("/api/v1/team/rooms/{}/messages", lobby.id);
    let (member, key) = t.member("发起人").await;
    // No names, separators or prefabricated subtasks for the fallback splitter.
    let text = "请为周五的发布会做好准备";
    let authored: TeamMessage = t
        .json(
            &key,
            "POST",
            &path,
            json!({"text":text,"bot":{"mode":"delegate"}}),
        )
        .await;
    let tasks = t.wait_tasks(&key, 2, TeamTaskStatus::Completed).await;
    let passed_to_planner = t
        .planner
        .received
        .get()
        .expect("coordinator did not receive the request");
    assert!(passed_to_planner.contains(text));
    assert_ne!(tasks[0].session_id, tasks[1].session_id);
    let messages: TeamMessagePage = t
        .json(
            &key,
            "GET",
            &format!("{path}?thread_id={}", authored.id),
            Value::Null,
        )
        .await;
    assert!(
        messages
            .messages
            .iter()
            .any(|m| m.speaker == TeamSpeaker::Mira)
    );
    for (assistant_id, title, instruction) in work {
        assert!(passed_to_planner.contains(assistant_id.as_str()));
        let task = tasks
            .iter()
            .find(|t| &t.assistant_id == assistant_id)
            .unwrap();
        assert_eq!(task.title, title);
        assert_eq!(task.requester_id, member.id);
        assert_ne!(task.thread_id, authored.id);
        let result = task.result.as_deref().unwrap();
        assert!(result.contains(instruction));
        let sid = task.session_id.as_ref().unwrap();
        let session: SessionSummary = t
            .json(&key, "GET", &format!("/api/v1/sessions/{sid}"), Value::Null)
            .await;
        assert_eq!(session.id, *sid);
        assert_eq!(session.config.harness_id, "mock");
        assert!(messages.messages.iter().any(|m| {
            m.speaker == TeamSpeaker::Assistant
                && m.assistant_id.as_ref() == Some(assistant_id)
                && m.session_id.as_ref() == Some(sid)
                && m.text == result
        }));
    }
}

#[tokio::test]
async fn only_the_requester_can_answer_a_private_agent_approval_and_receive_the_thread_result() {
    let t = Team::new().await;
    let assistant = t.assistant("演练助手", "mock").await;
    let (requester, key) = t.member("申请人").await;
    let (_, other) = t.member("同空间同事").await;
    let room: TeamRoom = t
        .json(
            &key,
            "POST",
            "/api/v1/team/mira",
            json!({"assistant_id":assistant.id}),
        )
        .await;
    let path = format!("/api/v1/team/rooms/{}/messages", room.id);
    let authored: TeamMessage = t
        .json(
            &key,
            "POST",
            &path,
            json!({"text":"审批", "bot":{"mode":"delegate"}}),
        )
        .await;
    let tasks = t.wait_tasks(&key, 1, TeamTaskStatus::Waiting).await;
    let task = &tasks[0];
    assert_eq!(task.thread_id, authored.id);
    assert_eq!(task.requester_id, requester.id);
    let sid = task.session_id.as_ref().unwrap();
    let approvals = format!("/api/v1/sessions/{sid}/approvals?pending_only=true");
    let pending: ListApprovalsResponse = t.json(&key, "GET", &approvals, Value::Null).await;
    assert_eq!(pending.approvals.len(), 1);
    let approval = &pending.approvals[0];
    assert_eq!(approval.status, ApprovalStatus::Pending);
    let resolve = format!("/api/v1/approvals/{}/resolve", approval.id);
    let allow = json!({"decision":{"outcome":"selected","option_id":"allow_once"}});
    assert_eq!(
        t.request(&other, "POST", &resolve, allow.clone()).await.0,
        StatusCode::NOT_FOUND
    );
    let still_pending: ListApprovalsResponse = t.json(&key, "GET", &approvals, Value::Null).await;
    assert_eq!(still_pending.approvals, pending.approvals);
    let resolved: ApprovalRecord = t.json(&key, "POST", &resolve, allow).await;
    assert_eq!(resolved.status, ApprovalStatus::Resolved);
    assert_eq!(resolved.resolved_by.as_ref(), Some(&requester.id));
    let finished = t.wait_tasks(&key, 1, TeamTaskStatus::Completed).await;
    assert_eq!(finished[0].id, task.id);
    let result = finished[0].result.as_deref().unwrap();
    assert!(result.contains("审批已通过"));
    let thread = format!("{path}?thread_id={}", authored.id);
    let messages: TeamMessagePage = t.json(&key, "GET", &thread, Value::Null).await;
    assert!(messages.messages.iter().any(|m| {
        m.speaker == TeamSpeaker::Assistant
            && m.assistant_id.as_ref() == Some(&assistant.id)
            && m.session_id.as_ref() == Some(sid)
            && m.thread_id.as_ref() == Some(&authored.id)
            && m.text == result
    }));
    assert_eq!(
        t.request(&other, "GET", &thread, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
}
