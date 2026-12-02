use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use futures::StreamExt;
use om_core::api::ListEventsResponse;
use om_core::auth::{IssuedToken, MemberRecord};
use om_core::event::EventPayload;
use om_core::session::SessionSummary;
use om_core::team::{TeamAssistant, TeamMessagePage};
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const OWNER: &str = "collab-suite-owner-token";

struct SuiteFx {
    app: Router,
    temp: tempfile::TempDir,
}

impl SuiteFx {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let db = Db::open(temp.path().join("collab.sqlite")).unwrap();
        let space = db.ensure_space("Collab Lab").await.unwrap();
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
        Self { app, temp }
    }

    async fn raw(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let payload = if body.is_null() {
            Body::empty()
        } else {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(payload).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec();
        (status, headers, bytes)
    }

    async fn json<T: DeserializeOwned>(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> T {
        let (status, _, bytes) = self.raw(token, method, path, body).await;
        assert!(
            status.is_success(),
            "{method} {path}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn member(&self, name: &str, role: &str) -> (MemberRecord, String) {
        let member: MemberRecord = self
            .json(
                OWNER,
                "POST",
                "/api/v1/members",
                json!({ "display_name": name, "role": role }),
            )
            .await;
        let path = format!("/api/v1/members/{}/tokens", member.id);
        let tok: IssuedToken = self
            .json(OWNER, "POST", &path, json!({ "label": "suite" }))
            .await;
        (member, tok.secret)
    }

    async fn assistant(&self, name: &str, desc: &str) -> TeamAssistant {
        self.json(
            OWNER,
            "POST",
            "/api/v1/team/assistants",
            json!({
                "name": name,
                "description": desc,
                "instructions": "",
                "harness_id": "mock",
            }),
        )
        .await
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

async fn wait_discussion_status(fx: &SuiteFx, token: &str, id: &str, expected: &str) -> Value {
    let path = format!("/api/v1/team/discussions/{id}");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let detail: Value = fx.json(token, "GET", &path, Value::Null).await;
            if detail["discussion"]["status"].as_str() == Some(expected) {
                return detail;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("discussion {id} did not reach status `{expected}`"))
}

#[tokio::test]
async fn multi_agent_discussion_lifecycle_interject_stop_and_continue() {
    let fx = SuiteFx::new().await;
    let (_, alice) = fx.member("Alice", "member").await;
    let (_, viewer) = fx.member("Observer", "viewer").await;
    let arch = fx.assistant("架构师", "系统架构与数据建模").await;
    let qa = fx.assistant("质量专家", "稳定性与边界审查").await;

    // Viewer cannot start a discussion.
    let (status, _, _) = fx
        .raw(
            &viewer,
            "POST",
            "/api/v1/team/discussions",
            json!({
                "topic": "评估读写分离方案",
                "participant_ids": [arch.id, qa.id],
                "mode": "debate",
                "max_rounds": 3,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Start a roundtable discussion; MockHarness echoes [CONSENSUS] so round 2 converges early.
    let (status, _, bytes) = fx
        .raw(
            &alice,
            "POST",
            "/api/v1/team/discussions",
            json!({
                "topic": "设计 SQLite WAL 写入队列的背压策略",
                "participant_ids": [arch.id, qa.id],
                "mode": "debate",
                "max_rounds": 3,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let disc_id = created["id"].as_str().unwrap().to_owned();
    let room_id = created["room_id"].as_str().unwrap().to_owned();
    let thread_id = created["thread_id"].as_str().unwrap().to_owned();

    let settled = wait_discussion_status(&fx, &viewer, &disc_id, "completed").await;
    assert_eq!(settled["discussion"]["current_round"].as_u64(), Some(2));
    assert!(
        settled["discussion"]["summary"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    );
    let turns = settled["turns"].as_array().unwrap();
    assert!(turns.len() >= 5);
    assert!(
        turns
            .iter()
            .any(|t| t["speaker_kind"].as_str() == Some("summary"))
    );

    // Linked channel thread receives replies from the discussion.
    let thread_url = format!("/api/v1/team/rooms/{room_id}/messages?thread_id={thread_id}");
    let thread: TeamMessagePage = fx.json(&viewer, "GET", &thread_url, Value::Null).await;
    assert!(thread.messages.len() >= 4);

    // List endpoint includes the created discussion.
    let listed: Value = fx
        .json(&viewer, "GET", "/api/v1/team/discussions", Value::Null)
        .await;
    let items = listed["discussions"].as_array().unwrap();
    assert!(items.iter().any(|d| d["id"].as_str() == Some(&disc_id)));

    // Continue for 1 more round and wait for completion.
    let cont_path = format!("/api/v1/team/discussions/{disc_id}/continue");
    let continued: Value = fx
        .json(&alice, "POST", &cont_path, json!({ "extra_rounds": 1 }))
        .await;
    assert_eq!(continued["status"].as_str(), Some("running"));
    assert_eq!(continued["max_rounds"].as_u64(), Some(3));
    let settled_again = wait_discussion_status(&fx, &alice, &disc_id, "completed").await;
    assert_eq!(
        settled_again["discussion"]["current_round"].as_u64(),
        Some(3)
    );

    // Slow discussion supports live human interjection and mid-flight stop.
    let slow: Value = fx
        .json(
            &alice,
            "POST",
            "/api/v1/team/discussions",
            json!({
                "topic": "slow 链路追踪采样策略评估",
                "participant_ids": [arch.id, qa.id],
                "mode": "review",
                "max_rounds": 2,
            }),
        )
        .await;
    let slow_id = slow["id"].as_str().unwrap().to_owned();
    let interject_path = format!("/api/v1/team/discussions/{slow_id}/interject");
    let (status, _, bytes) = fx
        .raw(
            &alice,
            "POST",
            &interject_path,
            json!({ "text": "请重点控制 P99 延迟开销" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let interjected: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(interjected["speaker_kind"].as_str(), Some("member"));

    let stop_path = format!("/api/v1/team/discussions/{slow_id}/stop");
    let stopped: Value = fx.json(&alice, "POST", &stop_path, json!({})).await;
    assert_eq!(stopped["status"].as_str(), Some("stopped"));

    let slow_detail = wait_discussion_status(&fx, &alice, &slow_id, "stopped").await;
    let slow_turns = slow_detail["turns"].as_array().unwrap();
    assert!(
        slow_turns
            .iter()
            .any(|t| t["speaker_kind"].as_str() == Some("member"))
    );
}

#[tokio::test]
async fn team_kanban_crud_move_rbac_and_delegate() {
    let fx = SuiteFx::new().await;
    let (alice_rec, alice) = fx.member("Alice", "member").await;
    let (_, bob) = fx.member("Bob", "member").await;
    let (_, viewer) = fx.member("Observer", "viewer").await;
    let builder = fx.assistant("研发助手", "实现与验证功能").await;

    // Viewer can read cards but cannot create.
    let list: Value = fx
        .json(&viewer, "GET", "/api/v1/team/board/cards", Value::Null)
        .await;
    assert_eq!(list["cards"].as_array().unwrap().len(), 0);
    let (status, _, _) = fx
        .raw(
            &viewer,
            "POST",
            "/api/v1/team/board/cards",
            json!({ "title": "Viewer denied" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Create cards across Alice and Bob.
    let c1: Value = fx
        .json(
            &alice,
            "POST",
            "/api/v1/team/board/cards",
            json!({
                "title": "重构事件流",
                "description": "支持增量断线续传",
                "priority": "p1",
                "labels": ["backend", "ws"],
                "assignee_member_id": alice_rec.id,
            }),
        )
        .await;
    let c1_id = c1["id"].as_str().unwrap().to_owned();
    let c2: Value = fx
        .json(
            &alice,
            "POST",
            "/api/v1/team/board/cards",
            json!({ "title": "补充移动端抽屉测试" }),
        )
        .await;
    let c2_id = c2["id"].as_str().unwrap().to_owned();
    let b1: Value = fx
        .json(
            &bob,
            "POST",
            "/api/v1/team/board/cards",
            json!({ "title": "梳理灰度指标" }),
        )
        .await;
    let b1_id = b1["id"].as_str().unwrap().to_owned();
    assert_eq!(c1["position"].as_u64(), Some(0));
    assert_eq!(c2["position"].as_u64(), Some(1));
    assert_eq!(b1["position"].as_u64(), Some(2));

    // Patch C1: upgrade priority, clear assignee_member_id via explicit null.
    let patched: Value = fx
        .json(
            &alice,
            "PATCH",
            &format!("/api/v1/team/board/cards/{c1_id}"),
            json!({
                "title": "重构事件流 v2",
                "priority": "p0",
                "assignee_member_id": null,
            }),
        )
        .await;
    assert_eq!(patched["title"].as_str(), Some("重构事件流 v2"));
    assert_eq!(patched["priority"].as_str(), Some("p0"));
    assert!(patched.get("assignee_member_id").is_none());

    // Move B1 to in_review(0) and reorder C2 to todo(0).
    let moved_b1: Value = fx
        .json(
            &alice,
            "POST",
            &format!("/api/v1/team/board/cards/{b1_id}/move"),
            json!({ "column": "in_review", "position": 0 }),
        )
        .await;
    assert_eq!(moved_b1["column"].as_str(), Some("in_review"));
    assert_eq!(moved_b1["position"].as_u64(), Some(0));

    let moved_c2: Value = fx
        .json(
            &alice,
            "POST",
            &format!("/api/v1/team/board/cards/{c2_id}/move"),
            json!({ "column": "todo", "position": 0 }),
        )
        .await;
    assert_eq!(moved_c2["position"].as_u64(), Some(0));

    // RBAC delete: Bob cannot delete Alice's card; Owner can delete Bob's; Alice deletes C2.
    let (status, _, _) = fx
        .raw(
            &bob,
            "DELETE",
            &format!("/api/v1/team/board/cards/{c1_id}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, _) = fx
        .raw(
            OWNER,
            "DELETE",
            &format!("/api/v1/team/board/cards/{b1_id}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _, _) = fx
        .raw(
            &alice,
            "DELETE",
            &format!("/api/v1/team/board/cards/{c2_id}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Delegate C1 to the space assistant and verify a real session + PromptSubmitted event.
    let delegated: Value = fx
        .json(
            &alice,
            "POST",
            &format!("/api/v1/team/board/cards/{c1_id}/delegate"),
            json!({
                "assistant_id": builder.id,
                "prompt": "优先补充单元测试",
            }),
        )
        .await;
    assert_eq!(delegated["card"]["column"].as_str(), Some("in_progress"));
    let sid = delegated["session_id"].as_str().unwrap();
    assert_eq!(delegated["card"]["session_id"].as_str(), Some(sid));
    let events_url = format!("/api/v1/sessions/{sid}/events");
    let events: ListEventsResponse = fx.json(&alice, "GET", &events_url, Value::Null).await;
    assert!(
        events
            .events
            .iter()
            .any(|ev| matches!(ev.payload, EventPayload::PromptSubmitted { .. }))
    );
}

#[tokio::test]
async fn quick_file_transfer_upload_sha256_xss_guard_drop_and_delete() {
    let fx = SuiteFx::new().await;
    let (_, alice) = fx.member("Alice", "member").await;
    let (_, bob) = fx.member("Bob", "member").await;
    let (_, viewer) = fx.member("Observer", "viewer").await;

    // CORS preflight allows X-File-Name for Tauri cross-origin binary uploads.
    let preflight = Request::builder()
        .method("OPTIONS")
        .uri("/api/v1/team/files")
        .header(header::ORIGIN, "http://tauri.localhost")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "authorization, content-type, x-file-name",
        )
        .body(Body::empty())
        .unwrap();
    let preflight_resp = fx.app.clone().oneshot(preflight).await.unwrap();
    assert_eq!(preflight_resp.status(), StatusCode::OK);
    let allow_headers = preflight_resp
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(allow_headers.contains("x-file-name"));

    // Viewer cannot upload.
    let viewer_req = Request::builder()
        .method("POST")
        .uri("/api/v1/team/files")
        .header(header::AUTHORIZATION, format!("Bearer {viewer}"))
        .header("x-file-name", "denied.txt")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("nope"))
        .unwrap();
    let viewer_resp = fx.app.clone().oneshot(viewer_req).await.unwrap();
    assert_eq!(viewer_resp.status(), StatusCode::FORBIDDEN);

    // Upload safe PNG bytes with percent-encoded UTF-8 filename.
    let mut png_bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    png_bytes.resize(256 * 1024, 0xA5);
    let expected_sha = hex_lower(&Sha256::digest(&png_bytes));
    let upload_req = Request::builder()
        .method("POST")
        .uri("/api/v1/team/files?note=logo&ttl_secs=3600")
        .header(header::AUTHORIZATION, format!("Bearer {alice}"))
        .header("x-file-name", "%E8%AE%BE%E8%AE%A1.png")
        .header(header::CONTENT_TYPE, "image/png")
        .body(Body::from(png_bytes.clone()))
        .unwrap();
    let upload_resp = fx.app.clone().oneshot(upload_req).await.unwrap();
    assert_eq!(upload_resp.status(), StatusCode::CREATED);
    let upload_body = to_bytes(upload_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let png_rec: Value = serde_json::from_slice(&upload_body).unwrap();
    let png_id = png_rec["id"].as_str().unwrap().to_owned();
    assert_eq!(png_rec["filename"].as_str(), Some("设计.png"));
    assert_eq!(png_rec["size_bytes"].as_u64(), Some(png_bytes.len() as u64));
    assert_eq!(png_rec["sha256"].as_str(), Some(expected_sha.as_str()));

    // Upload XSS HTML with traversal filename: must be sanitized and forced to attachment.
    let html_req = Request::builder()
        .method("POST")
        .uri("/api/v1/team/files")
        .header(header::AUTHORIZATION, format!("Bearer {alice}"))
        .header("x-file-name", "../../evil.html")
        .header(header::CONTENT_TYPE, "text/html")
        .body(Body::from("<script>alert(1)</script>"))
        .unwrap();
    let html_resp = fx.app.clone().oneshot(html_req).await.unwrap();
    assert_eq!(html_resp.status(), StatusCode::CREATED);
    let html_body = to_bytes(html_resp.into_body(), 1024 * 1024).await.unwrap();
    let html_rec: Value = serde_json::from_slice(&html_body).unwrap();
    let html_id = html_rec["id"].as_str().unwrap().to_owned();
    assert_eq!(html_rec["filename"].as_str(), Some("evil.html"));

    let html_dl = format!("/api/v1/team/files/{html_id}/download?inline=1");
    let (status, headers, _) = fx.raw(&viewer, "GET", &html_dl, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let disp = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let nosniff = headers
        .get(header::X_CONTENT_TYPE_OPTIONS)
        .and_then(|v| v.to_str().ok());
    assert_eq!(ct, Some("application/octet-stream"));
    assert!(disp.starts_with("attachment;"));
    assert_eq!(nosniff, Some("nosniff"));

    // Safe PNG inline preview serves image/png + inline disposition and increments download_count.
    let png_dl = format!("/api/v1/team/files/{png_id}/download?inline=1");
    let download = Request::get(&png_dl)
        .header(header::AUTHORIZATION, format!("Bearer {viewer}"))
        .body(Body::empty())
        .unwrap();
    let (response, body) = fx.app.clone().oneshot(download).await.unwrap().into_parts();
    assert_eq!(response.status, StatusCode::OK);
    let headers = response.headers;
    assert_eq!(headers[header::CONTENT_LENGTH], png_bytes.len().to_string());
    let mut chunks = body.into_data_stream();
    let mut downloaded = chunks.next().await.unwrap().unwrap().to_vec();
    assert!(
        downloaded.len() < png_bytes.len(),
        "download was buffered in full"
    );
    while let Some(chunk) = chunks.next().await {
        downloaded.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(downloaded, png_bytes);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    let png_disp = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(png_disp.starts_with("inline;"));

    let search: Value = fx
        .json(&viewer, "GET", "/api/v1/team/files?q=logo", Value::Null)
        .await;
    let files = search["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["download_count"].as_u64(), Some(1));

    // Create a session with an isolated temp cwd and drop the uploaded file into it.
    let session_cwd = fx.temp.path().join("session-cwd");
    std::fs::create_dir_all(&session_cwd).unwrap();
    let session: SessionSummary = fx
        .json(
            &alice,
            "POST",
            "/api/v1/sessions",
            json!({
                "config": {
                    "harness_id": "mock",
                    "cwd": session_cwd.to_string_lossy(),
                    "sandbox": "direct",
                    "title": "File Drop Session",
                }
            }),
        )
        .await;

    let drop_path = format!("/api/v1/team/files/{png_id}/drop-to-session");
    let dropped: Value = fx
        .json(
            &alice,
            "POST",
            &drop_path,
            json!({
                "session_id": session.id,
                "target_dir": "assets/uploads",
            }),
        )
        .await;
    assert_eq!(
        dropped["relative_path"].as_str(),
        Some("assets/uploads/设计.png")
    );
    let dropped_disk = session_cwd.join("assets").join("uploads").join("设计.png");
    assert_eq!(std::fs::read(dropped_disk).unwrap(), png_bytes);

    // Path traversal target_dir is rejected.
    let (status, _, _) = fx
        .raw(
            &alice,
            "POST",
            &drop_path,
            json!({
                "session_id": session.id,
                "target_dir": "../escape",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // RBAC delete: Bob cannot delete Alice's file; Alice deletes it -> 404 thereafter.
    let del_path = format!("/api/v1/team/files/{png_id}");
    let (status, _, _) = fx.raw(&bob, "DELETE", &del_path, Value::Null).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = fx.raw(&alice, "DELETE", &del_path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = fx.raw(&viewer, "GET", &png_dl, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn board_card_discussion_backlinks_card_and_bumps_team_revision() {
    let fx = SuiteFx::new().await;
    let (_, alice) = fx.member("Alice", "member").await;
    let (_, bob) = fx.member("Bob", "member").await;
    let arch = fx.assistant("架构师", "系统架构").await;
    let qa = fx.assistant("审计员", "安全审计").await;

    let card: Value = fx
        .json(
            &alice,
            "POST",
            "/api/v1/team/board/cards",
            json!({
                "title": "卡片关联多 Agent 讨论",
                "description": "创建讨论时必须自动回写 board card discussion_id",
                "priority": "p1",
                "status": "todo",
            }),
        )
        .await;
    let card_id = card["id"].as_str().unwrap().to_owned();
    assert!(card["discussion_id"].is_null());

    let before: Value = fx
        .json(&bob, "GET", "/api/v1/team/changes?after=0", Value::Null)
        .await;
    let rev_before = before["seq"].as_i64().unwrap();

    let (status, _, bytes) = fx
        .raw(
            &alice,
            "POST",
            "/api/v1/team/discussions",
            json!({
                "topic": "卡片关联多 Agent 讨论",
                "participant_ids": [arch.id, qa.id],
                "mode": "round_robin",
                "max_rounds": 1,
                "board_card_id": card_id,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let disc_id = created["id"].as_str().unwrap().to_owned();

    // Board card now has discussion_id back-linked and team revision bumped for peers.
    let board: Value = fx
        .json(&bob, "GET", "/api/v1/team/board/cards", Value::Null)
        .await;
    let cards = board["cards"].as_array().unwrap();
    let linked = cards
        .iter()
        .find(|c| c["id"].as_str() == Some(card_id.as_str()))
        .expect("card should exist");
    assert_eq!(linked["discussion_id"].as_str(), Some(disc_id.as_str()));

    let after: Value = fx
        .json(&bob, "GET", "/api/v1/team/changes?after=0", Value::Null)
        .await;
    assert!(
        after["seq"].as_i64().unwrap() > rev_before,
        "creating a board-linked discussion must advance team revision"
    );

    // Creating a shared team session also advances peer's team revision.
    let rev_before_sess = after["seq"].as_i64().unwrap();
    let _: SessionSummary = fx
        .json(
            &alice,
            "POST",
            "/api/v1/team/sessions",
            json!({
                "config": {
                    "harness_id": "mock",
                    "cwd": fx.temp.path().to_string_lossy(),
                    "sandbox": "direct",
                    "title": "Peer Synced Session",
                },
                "shared": true,
            }),
        )
        .await;
    let after_sess: Value = fx
        .json(&bob, "GET", "/api/v1/team/changes?after=0", Value::Null)
        .await;
    assert!(
        after_sess["seq"].as_i64().unwrap() > rev_before_sess,
        "creating a shared team session must advance team revision"
    );
}
