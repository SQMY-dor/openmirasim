use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode as S};
use om_core::auth::{Principal, Role};
use om_core::content::{ContentBlock, Prompt};
use om_core::event::{EventPayload, SessionEvent};
use om_core::harness::{Harness, HarnessCapabilities, StartContext, StartedSession};
use om_core::ids::{SessionId, TurnId, WorkspaceId};
use om_core::sandbox::SandboxMode;
use om_core::session::{SessionConfig, SessionStatus, SessionSummary};
use om_core::session_sharing::ScopedSessionAccess;
use om_core::{CoreError, CoreResult};
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::workspace::{WorkspaceConfig, WorkspaceManager};
use serde_json::{Value, json};
use std::{path::Path, process::Command, sync::Arc, time::Duration};
use tower::ServiceExt;

struct InterruptedStartup {
    first: std::sync::atomic::AtomicBool,
    mock: MockHarness,
}

#[async_trait::async_trait]
impl Harness for InterruptedStartup {
    fn id(&self) -> &str {
        "interrupted-startup"
    }
    fn capabilities(&self) -> HarnessCapabilities {
        self.mock.capabilities()
    }
    async fn start(&self, ctx: StartContext) -> CoreResult<StartedSession> {
        if self.first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            Err(CoreError::Harness("temporary startup failure".into()))
        } else {
            self.mock.start(ctx).await
        }
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    orch: Orchestrator,
    app: Router,
    owner: Principal,
    token: String,
    writer: String,
    reader: String,
    outside: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("db")).unwrap();
        let space = db.ensure_space("inside").await.unwrap();
        let away = db.ensure_space("outside").await.unwrap();
        let auth = Auth::new(db.clone());
        let token = auth
            .bootstrap_owner(&space, "Owner", "test")
            .await
            .unwrap()
            .unwrap()
            .1
            .secret;
        let outside = auth
            .bootstrap_owner(&away, "Other", "test")
            .await
            .unwrap()
            .unwrap()
            .1
            .secret;
        let owner = auth.authenticate(&token).await.unwrap();
        let mut tokens = Vec::new();
        for (label, role) in [("writer", Role::Member), ("reader", Role::Viewer)] {
            let m = auth.add_member(&owner, label, role).await.unwrap();
            tokens.push(
                auth.issue_token(&owner, &m.id, label, None)
                    .await
                    .unwrap()
                    .secret,
            );
        }
        let reader = tokens.pop().unwrap();
        let writer = tokens.pop().unwrap();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness::instant()));
        registry.register(Arc::new(InterruptedStartup {
            first: std::sync::atomic::AtomicBool::new(true),
            mock: MockHarness::instant(),
        }));
        let workspace = WorkspaceManager::new(
            db.clone(),
            WorkspaceConfig::new(dir.path().join("workdirs")),
        )
        .unwrap();
        let orch = Orchestrator::new(
            db,
            registry,
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        )
        .with_workspaces(workspace);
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
            dir,
            orch,
            app,
            owner,
            token,
            writer,
            reader,
            outside,
        }
    }

    async fn source(&self, workspace_id: Option<WorkspaceId>, private: bool) -> SessionSummary {
        self.orch
            .create_scoped_session(
                self.owner.space_id.clone(),
                SessionConfig {
                    harness_id: "mock".into(),
                    cwd: self.dir.path().to_string_lossy().into_owned(),
                    workspace_id,
                    model: Some("original-model".into()),
                    sandbox: SandboxMode::Direct,
                    title: Some("原始方案".into()),
                },
                self.owner.member_id.clone(),
                ScopedSessionAccess {
                    private,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    }

    async fn call(
        &self,
        token: &str,
        method: &str,
        source: &SessionId,
        body: Value,
        status: S,
    ) -> Value {
        let req = Request::builder()
            .uri(format!("/api/v1/sessions/{source}/branches"))
            .method(method)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let code = res.status();
        let bytes = to_bytes(res.into_body(), 2 << 20).await.unwrap();
        assert_eq!(code, status, "{}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).unwrap()
    }
    async fn history(&self, id: &SessionId) -> Value {
        self.call(&self.token, "GET", id, Value::Null, S::OK).await
    }
    async fn events(&self, id: &SessionId) -> Vec<SessionEvent> {
        self.orch
            .db()
            .list_events(id, 0, 1000)
            .await
            .unwrap()
            .events
    }
    async fn wait_for(&self, id: &SessionId, predicate: impl Fn(&EventPayload) -> bool) {
        tokio::time::timeout(Duration::from_secs(8), async {
            let mut sub = self.orch.subscribe(id, 0).await.unwrap();
            while let Some(ev) = sub.next().await.unwrap() {
                if predicate(&ev.payload) {
                    return;
                }
            }
            panic!("stream ended before matching event");
        })
        .await
        .unwrap();
    }
    async fn turn(&self, id: &SessionId, prompt: Prompt) -> TurnId {
        let t = self
            .orch
            .submit_prompt(id, Some(self.owner.member_id.clone()), prompt)
            .await
            .unwrap();
        self.wait_for(
            id,
            |e| matches!(e,EventPayload::TurnEnded {turn_id,..} if turn_id==&t),
        )
        .await;
        t
    }
    async fn create(&self, source: &SessionId, body: Value) -> SessionSummary {
        serde_json::from_value(
            self.call(&self.token, "POST", source, body, S::CREATED)
                .await,
        )
        .unwrap()
    }
}

fn initial(events: &[SessionEvent]) -> Prompt {
    events
        .iter()
        .find_map(|e| match &e.payload {
            EventPayload::PromptSubmitted { prompt, .. } => Some(prompt.clone()),
            _ => None,
        })
        .unwrap()
}

fn response(events: &[SessionEvent]) -> String {
    events
        .iter()
        .filter_map(|ev| match &ev.payload {
            EventPayload::AgentMessageChunk {
                content: ContentBlock::Text { text },
                ..
            } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn historical_cutoff_original_structured_prompt_siblings_and_live_source_survive() {
    let f = Fixture::new().await;
    let source = f.source(None, false).await;
    let sid = &source.id;
    f.turn(sid, Prompt::text("first apple")).await;
    let prompt = Prompt {
        content: vec![
            ContentBlock::Text {
                text: "second pear".into(),
            },
            ContentBlock::ResourceLink {
                uri: "https://example.invalid/record".into(),
                name: "source".into(),
                mime_type: Some("text/plain".into()),
            },
        ],
    };
    let selected = f.turn(sid, prompt.clone()).await;
    f.turn(sid, Prompt::text("third mango")).await;
    let pending = f
        .orch
        .submit_prompt(
            sid,
            Some(f.owner.member_id.clone()),
            Prompt::text("approve orange"),
        )
        .await
        .unwrap();
    f.wait_for(
        sid,
        |e| matches!(e,EventPayload::ApprovalRequested {turn_id:Some(t),..} if t==&pending),
    )
    .await;
    f.wait_for(sid, |e| {
        matches!(
            e,
            EventPayload::StatusChanged {
                to: SessionStatus::WaitingApproval,
                ..
            }
        )
    })
    .await;
    let before = f.events(sid).await;
    let fork=f.create(sid,json!({"mode":"fork","turn_id":selected,"request_id":"fork-1","instruction":"fresh kiwi"})).await;
    let rerun_req = json!({"mode":"rerun","turn_id":selected,"request_id":"rerun-1"});
    let (rerun, same) = tokio::join!(f.create(sid, rerun_req.clone()), f.create(sid, rerun_req));
    assert_eq!(rerun.id, same.id);
    assert_ne!(rerun.id, fork.id);
    for child in [&fork, &rerun] {
        f.wait_for(&child.id, |e| matches!(e, EventPayload::TurnEnded { .. }))
            .await;
        assert_ne!(child.config.cwd, source.config.cwd);
        assert!(Path::new(&child.config.cwd).starts_with(f.dir.path().join("workdirs/scratch")));
        let now = f.orch.db().get_session(&child.id).await.unwrap();
        let old = f.orch.db().get_session(sid).await.unwrap();
        assert!(now.native_session_id.is_some());
        assert_ne!(now.native_session_id, old.native_session_id);
        let records = f.events(&child.id).await;
        assert_eq!(
            records
                .iter()
                .filter(|e| matches!(&e.payload,
            EventPayload::PromptSubmitted {member_id:Some(id),..} if *id==f.owner.member_id))
                .count(),
            1
        );
        assert!(!response(&records).contains("third mango"));
        assert!(!response(&records).contains("approve orange"));
    }
    assert_eq!(
        initial(&f.events(&fork.id).await),
        Prompt::text("fresh kiwi")
    );
    assert_eq!(initial(&f.events(&rerun.id).await), prompt);
    assert!(response(&f.events(&rerun.id).await).contains("first apple"));
    assert!(response(&f.events(&fork.id).await).contains("second pear"));
    assert_eq!(rerun.config.model, source.config.model);
    f.call(&f.token,"POST",sid,json!({"mode":"fork","turn_id":selected,"request_id":"unsupported-model","model":"different-model"}),S::BAD_REQUEST).await;
    let fork_links = f.history(&fork.id).await;
    let rerun_links = f.history(&rerun.id).await;
    assert_eq!(fork_links["origin"]["turn_number"], 2);
    assert_eq!(fork_links["origin"]["session_id"], sid.as_str());
    assert!(fork_links["history"].to_string().contains("second pear"));
    assert!(!rerun_links["history"].to_string().contains("second pear"));
    assert_eq!(
        f.history(sid).await["children"].as_array().unwrap().len(),
        2
    );
    assert_eq!(f.events(sid).await, before);
    f.call(
        &f.token,
        "POST",
        sid,
        json!({"mode":"rerun","turn_id":pending,"request_id":"unfinished"}),
        S::BAD_REQUEST,
    )
    .await;
    f.call(
        &f.token,
        "POST",
        sid,
        json!({"mode":"rerun","turn_id":selected,"request_id":"rerun-1","model":"wrong"}),
        S::BAD_REQUEST,
    )
    .await;
    f.call(
        &f.token,
        "POST",
        sid,
        json!({"mode":"fork","turn_id":selected,"request_id":"rerun-1"}),
        S::BAD_REQUEST,
    )
    .await;
    f.orch.shutdown_all().await;
}

#[tokio::test]
async fn access_filtered_lineage_deferred_first_prompt_and_nested_history() {
    let f = Fixture::new().await;
    let source = f.source(None, false).await;
    let selected = f
        .turn(&source.id, Prompt::text("Grandparent message"))
        .await;
    let request = json!({"mode":"fork","turn_id":selected,"request_id":"deferred"});
    f.call(&f.writer, "POST", &source.id, request.clone(), S::FORBIDDEN)
        .await;
    f.call(&f.reader, "POST", &source.id, request.clone(), S::FORBIDDEN)
        .await;
    f.call(&f.outside, "GET", &source.id, Value::Null, S::NOT_FOUND)
        .await;
    f.call(
        &f.outside,
        "POST",
        &source.id,
        request.clone(),
        S::NOT_FOUND,
    )
    .await;
    let child = f.create(&source.id, request).await;
    assert!(
        f.call(&f.writer, "GET", &source.id, Value::Null, S::OK)
            .await["children"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    f.call(&f.writer, "GET", &child.id, Value::Null, S::NOT_FOUND)
        .await;
    f.call(&f.outside, "GET", &child.id, Value::Null, S::NOT_FOUND)
        .await;
    f.wait_for(&child.id, |e| {
        matches!(
            e,
            EventPayload::StatusChanged {
                to: SessionStatus::Idle,
                ..
            }
        )
    })
    .await;
    assert!(
        !f.events(&child.id)
            .await
            .iter()
            .any(|e| matches!(e.payload, EventPayload::PromptSubmitted { .. }))
    );
    let turn = f.turn(&child.id, Prompt::text("Child message")).await;
    assert!(response(&f.events(&child.id).await).contains("Grandparent message"));
    let nested = f
        .create(
            &child.id,
            json!({"mode":"rerun","turn_id":turn,"request_id":"nested"}),
        )
        .await;
    f.wait_for(&nested.id, |e| matches!(e, EventPayload::TurnEnded { .. }))
        .await;
    let history = f.history(&nested.id).await["history"].to_string();
    assert!(history.contains("Grandparent message"));
    assert!(!history.contains("Child message"));
    assert_eq!(
        initial(&f.events(&nested.id).await),
        Prompt::text("Child message")
    );
    let private = f.source(None, true).await;
    f.call(
        &f.writer,
        "POST",
        &private.id,
        json!({"mode":"rerun","turn_id":turn,"request_id":"hidden"}),
        S::NOT_FOUND,
    )
    .await;
    f.call(
        &f.token,
        "POST",
        &source.id,
        json!({"mode":"rerun","turn_id":turn,"request_id":"other-turn"}),
        S::NOT_FOUND,
    )
    .await;
    f.orch.shutdown_all().await;
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Branch Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn failed_start_resumes_same_child_and_utf8_history_is_bounded() {
    let f = Fixture::new().await;
    let parent = f.source(None, false).await;
    let long = format!("old-marker {} latest-marker", "你好\u{1}".repeat(6000));
    let turn = f.turn(&parent.id, Prompt::text(long)).await;
    let body = json!({"mode":"fork","turn_id":turn,"request_id":"resume-after-start",
        "harness_id":"interrupted-startup","instruction":"new request"});
    let child = f.create(&parent.id, body.clone()).await;
    f.wait_for(&child.id, |event| {
        matches!(
            event,
            EventPayload::StatusChanged {
                to: SessionStatus::Failed,
                ..
            }
        )
    })
    .await;
    assert_eq!(f.create(&parent.id, body).await.id, child.id);
    assert_eq!(child.config.model, None);
    let transferred = f.history(&child.id).await;
    assert_eq!(transferred["origin"]["history_truncated"], true);
    let messages: Vec<om_core::session_branches::BranchMessage> =
        serde_json::from_value(transferred["history"].clone()).unwrap();
    assert!(serde_json::to_vec(&messages).unwrap().len() <= 24 * 1024);
    let text: String = messages.iter().map(|m| m.text.as_str()).collect();
    assert!(text.len() <= 24 * 1024);
    assert!(!text.contains("old-marker"));
    assert!(text.contains("latest-marker"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.orch.is_session_live(&child.id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.orch.resume_session(&child.id).await.unwrap();
    f.wait_for(&child.id, |e| matches!(e, EventPayload::TurnEnded { .. }))
        .await;
    let events = f.events(&child.id).await;
    assert_eq!(initial(&events), Prompt::text("new request"));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::PromptSubmitted { .. }))
            .count(),
        1
    );
    f.orch.shutdown_all().await;
}

#[tokio::test]
async fn acp_branch_recovers_its_own_dialogue_when_native_load_is_unsupported() {
    let f = Fixture::new().await;
    let harness = om_server::acp::AcpHarness::new(
        "fresh-acp",
        om_core::sandbox::CommandSpec::new(env!("CARGO_BIN_EXE_om-fake-acp-agent"))
            .env("FAKE_ACP_NO_LOAD", "1"),
    );
    f.orch.registry().register(Arc::new(harness));
    let parent = f.source(None, false).await;
    let selected = f.turn(&parent.id, Prompt::text("ancestor alpha")).await;
    let child = f
        .create(
            &parent.id,
            json!({
                "mode":"fork", "turn_id":selected, "request_id":"restart",
                "harness_id":"fresh-acp", "instruction":"child beta"
            }),
        )
        .await;
    f.wait_for(&child.id, |e| matches!(e, EventPayload::TurnEnded { .. }))
        .await;
    f.turn(&child.id, Prompt::text("later gamma")).await;
    f.orch.shutdown_all().await;
    f.orch.recover().await.unwrap();
    f.orch.resume_session(&child.id).await.unwrap();
    f.wait_for(&child.id, |e| {
        matches!(e, EventPayload::Error { message }
        if message.contains("工具的临时状态无法恢复"))
    })
    .await;
    let turn = f.turn(&child.id, Prompt::text("continue delta")).await;
    let events = f.events(&child.id).await;
    let prompts: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::PromptSubmitted { prompt, .. } => Some(prompt.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        prompts,
        [
            Prompt::text("child beta"),
            Prompt::text("later gamma"),
            Prompt::text("continue delta")
        ]
    );
    let resumed: Vec<_> = events
        .into_iter()
        .filter(|event| {
            matches!(&event.payload, EventPayload::AgentMessageChunk { turn_id, .. } if turn_id == &turn)
        })
        .collect();
    let answer = response(&resumed);
    for text in [
        "ancestor alpha",
        "child beta",
        "later gamma",
        "continue delta",
    ] {
        assert!(answer.contains(text), "{answer}");
    }
    f.orch.shutdown_all().await;
}

#[tokio::test]
async fn acp_deferred_branch_from_truncated_parent_resumes_without_error() {
    let f = Fixture::new().await;
    let harness = om_server::acp::AcpHarness::new(
        "fresh-acp",
        om_core::sandbox::CommandSpec::new(env!("CARGO_BIN_EXE_om-fake-acp-agent"))
            .env("FAKE_ACP_NO_LOAD", "1"),
    );
    f.orch.registry().register(Arc::new(harness));
    let parent = f.source(None, false).await;
    let long = format!("old-marker {} latest-marker", "你好".repeat(5000));
    let selected = f.turn(&parent.id, Prompt::text(long)).await;
    let child = f
        .create(
            &parent.id,
            json!({
                "mode": "fork",
                "turn_id": selected,
                "request_id": "deferred-truncated",
                "harness_id": "fresh-acp"
            }),
        )
        .await;
    f.wait_for(&child.id, |e| {
        matches!(
            e,
            EventPayload::StatusChanged {
                to: SessionStatus::Idle,
                ..
            }
        )
    })
    .await;
    let transferred = f.history(&child.id).await;
    assert_eq!(transferred["origin"]["history_truncated"], true);
    let stored = f.orch.db().get_session(&child.id).await.unwrap();
    assert!(stored.native_session_id.is_some());

    f.orch.shutdown_all().await;
    f.orch.recover().await.unwrap();
    let after_recover = f.events(&child.id).await.len();
    f.orch.resume_session(&child.id).await.unwrap();
    let turn = f.turn(&child.id, Prompt::text("first child turn")).await;
    let events = f.events(&child.id).await;
    for event in &events[after_recover..] {
        assert!(!matches!(event.payload, EventPayload::Error { .. }));
    }
    let resumed: Vec<_> = events
        .into_iter()
        .filter(|ev| {
            matches!(
                &ev.payload,
                EventPayload::AgentMessageChunk { turn_id, .. } if turn_id == &turn
            )
        })
        .collect();
    let answer = response(&resumed);
    assert!(answer.contains("latest-marker"), "{answer}");
    assert!(answer.contains("first child turn"), "{answer}");
    assert!(!answer.contains("old-marker"), "{answer}");
    f.orch.shutdown_all().await;
}

#[tokio::test]
async fn acp_branch_refuses_non_native_resume_when_child_turns_overflow_replay() {
    let f = Fixture::new().await;
    let harness = om_server::acp::AcpHarness::new(
        "fresh-acp",
        om_core::sandbox::CommandSpec::new(env!("CARGO_BIN_EXE_om-fake-acp-agent"))
            .env("FAKE_ACP_NO_LOAD", "1"),
    );
    f.orch.registry().register(Arc::new(harness));
    let parent = f.source(None, false).await;
    let selected = f.turn(&parent.id, Prompt::text("short parent")).await;
    let child = f
        .create(
            &parent.id,
            json!({
                "mode": "fork",
                "turn_id": selected,
                "request_id": "overflow-child",
                "harness_id": "fresh-acp",
                "instruction": "child start"
            }),
        )
        .await;
    f.wait_for(&child.id, |e| matches!(e, EventPayload::TurnEnded { .. }))
        .await;
    f.turn(&child.id, Prompt::text("a".repeat(15_000))).await;

    f.orch.shutdown_all().await;
    f.orch.recover().await.unwrap();
    f.orch.resume_session(&child.id).await.unwrap();
    f.wait_for(&child.id, |e| {
        matches!(
            e,
            EventPayload::StatusChanged {
                from: SessionStatus::Starting,
                to: SessionStatus::Failed,
            }
        )
    })
    .await;
    let events = f.events(&child.id).await;
    let mut refused = false;
    for event in &events {
        if let EventPayload::Error { message } = &event.payload
            && message.contains("超出完整回放范围")
        {
            refused = true;
        }
    }
    assert!(refused, "expected replay-cap refusal error in {events:?}");
    f.orch.shutdown_all().await;
}

#[cfg(unix)]
#[tokio::test]
async fn cli_adapters_receive_changed_model_and_independent_history_without_native_resume() {
    use om_server::harness::{ClaudeCodeConfig, CodexCliConfig, cc_harness, codexcli_harness};
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new().await;
    let program = f.dir.path().join("record-cli-arguments");
    std::fs::write(&program, "#!/bin/sh\nprintf '%s\\n' \"$@\" > branch-argv\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let binary = program.to_str().unwrap().to_owned();
    f.orch
        .registry()
        .register(Arc::new(cc_harness(ClaudeCodeConfig {
            binary: binary.clone(),
            network: false,
            ..Default::default()
        })));
    f.orch
        .registry()
        .register(Arc::new(codexcli_harness(CodexCliConfig {
            binary,
            network: false,
            ..Default::default()
        })));
    let parent = f.source(None, false).await;
    let selected = f.turn(&parent.id, Prompt::text("prior conversation")).await;
    for agent in ["cc", "codexcli"] {
        let child=f.create(&parent.id,json!({"mode":"fork","turn_id":selected,
            "request_id":agent,"harness_id":agent,"model":"chosen-model","instruction":"different plan"})).await;
        f.wait_for(&child.id, |e| matches!(e, EventPayload::TurnEnded { .. }))
            .await;
        let args =
            std::fs::read_to_string(Path::new(&child.config.cwd).join("branch-argv")).unwrap();
        assert!(args.contains("--model\nchosen-model\n"));
        assert!(args.contains("prior conversation"));
        assert!(args.contains("different plan"));
        assert!(!args.lines().any(|v| v == "--resume" || v == "resume"));
        assert!(!args.contains("mock-session-"));
        assert_eq!(
            initial(&f.events(&child.id).await),
            Prompt::text("different plan")
        );
        f.turn(&child.id, Prompt::text("follow up")).await;
        let next =
            std::fs::read_to_string(Path::new(&child.config.cwd).join("branch-argv")).unwrap();
        assert!(
            next.contains("prior conversation")
                && next.contains("different plan")
                && next.contains("follow up")
        );
    }
    f.orch.shutdown_all().await;
}

#[tokio::test]
async fn worktree_uses_recorded_source_base_after_main_moves_and_skips_dirty_files() {
    let f = Fixture::new().await;
    let repo = f.dir.path().join("application");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("version"), "one").unwrap();
    git(&repo, &["add", "version"]);
    git(&repo, &["commit", "-qm", "one"]);
    let mgr = f.orch.workspaces().unwrap();
    let ws = mgr
        .register(f.owner.space_id.clone(), "app", repo.to_str().unwrap())
        .await
        .unwrap();
    let original = f.source(Some(ws.id), false).await;
    let selected = f
        .turn(&original.id, Prompt::text("from first checkout"))
        .await;
    std::fs::write(
        Path::new(&original.config.cwd).join("uncommitted"),
        "private edits",
    )
    .unwrap();
    std::fs::write(repo.join("version"), "two").unwrap();
    git(&repo, &["commit", "-qam", "two"]);
    let child = f
        .create(
            &original.id,
            json!({"mode":"fork","turn_id":selected,"request_id":"checkout"}),
        )
        .await;
    let branch = mgr.worktree(&child.id).await.unwrap();
    let source = mgr.worktree(&original.id).await.unwrap();
    assert_ne!(branch.info.path, source.info.path);
    assert_ne!(branch.git_dir, source.git_dir);
    assert_eq!(branch.info.base_commit, source.info.base_commit);
    assert_eq!(
        std::fs::read_to_string(Path::new(&branch.info.path).join("version")).unwrap(),
        "one"
    );
    assert!(!Path::new(&branch.info.path).join("uncommitted").exists());
    assert!(Path::new(&source.info.path).join("uncommitted").is_file());
    f.orch.shutdown_all().await;
}
