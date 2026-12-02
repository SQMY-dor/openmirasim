#[path = "support/symlink.rs"]
mod symlink;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::{Engine, engine::general_purpose::STANDARD};
use om_core::artifacts::MAX_ARTIFACT_BYTES;
use om_core::auth::{Principal, Role};
use om_core::ids::{SessionId, SpaceId};
use om_core::sandbox::SandboxMode;
use om_core::session::SessionConfig;
use om_core::session_sharing::ScopedSessionAccess;
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::{HarnessRegistry, MockHarness};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::workspace::{WorkspaceConfig, WorkspaceManager};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower::ServiceExt;

const COLLECTION: &str = "/team/artifacts";

struct Fixture {
    temp: tempfile::TempDir,
    workspaces: WorkspaceManager,
    orch: Orchestrator,
    app: Router,
    owner: Principal,
    token: String,
    member: String,
    viewer: String,
    foreign: String,
}

fn router(orch: Orchestrator, space: SpaceId) -> Router {
    build_router(AppState {
        orchestrator: orch,
        config: ApiConfig {
            auth_token: String::new(),
            default_space_id: space,
            static_dir: None,
            allow_cors_origin: None,
        },
    })
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let db = Db::open(temp.path().join("library.sqlite")).unwrap();
        let space = db.ensure_space("studio").await.unwrap();
        let other = db.ensure_space("other studio").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, issued) = auth
            .bootstrap_owner(&space, "Editor", "test")
            .await
            .unwrap()
            .unwrap();
        let (_, external) = auth
            .bootstrap_owner(&other, "Other editor", "test")
            .await
            .unwrap()
            .unwrap();
        let owner = auth.authenticate(&issued.secret).await.unwrap();
        let contributor = auth
            .add_member(&owner, "Contributor", Role::Member)
            .await
            .unwrap();
        let observer = auth
            .add_member(&owner, "Reader", Role::Viewer)
            .await
            .unwrap();
        let member = auth
            .issue_token(&owner, &contributor.id, "test", None)
            .await
            .unwrap()
            .secret;
        let viewer = auth
            .issue_token(&owner, &observer.id, "test", None)
            .await
            .unwrap()
            .secret;
        let mut config = WorkspaceConfig::new(temp.path().join("managed"));
        config.max_file_bytes = u64::from(MAX_ARTIFACT_BYTES) * 2;
        let workspaces = WorkspaceManager::new(db.clone(), config).unwrap();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(MockHarness::instant()));
        let orch = Orchestrator::new(
            db,
            registry,
            OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        )
        .with_workspaces(workspaces.clone());
        let app = router(orch.clone(), space);
        Self {
            temp,
            workspaces,
            orch,
            app,
            owner,
            token: issued.secret,
            member,
            viewer,
            foreign: external.secret,
        }
    }

    async fn session(&self, settings: ScopedSessionAccess) -> (SessionId, PathBuf) {
        let prepared = self
            .workspaces
            .prepare(None, None, Some(&self.owner.member_id))
            .await
            .unwrap();
        let dir = PathBuf::from(prepared.cwd());
        let config = SessionConfig {
            harness_id: "mock".into(),
            cwd: prepared.cwd().into(),
            workspace_id: None,
            model: None,
            sandbox: SandboxMode::Direct,
            title: Some("Deliverable".into()),
        };
        let session = self
            .orch
            .create_scoped_session(
                self.owner.space_id.clone(),
                config,
                self.owner.member_id.clone(),
                settings,
            )
            .await
            .unwrap();
        self.workspaces.attach(&session.id, prepared).await.unwrap();
        (session.id, dir)
    }
}

async fn call(
    app: &Router,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
    expected: StatusCode,
) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 2 << 20).await.unwrap();
    assert_eq!(
        status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn versioned_bytes_survive_source_changes_and_reopening_the_database() {
    let f = Fixture::new().await;
    let (session, dir) = f
        .session(ScopedSessionAccess {
            shared: true,
            ..Default::default()
        })
        .await;
    let path = dir.join("package.bin");
    let first = b"\0release\xff1";
    std::fs::write(&path, first).unwrap();
    let body = json!({"session_id":session, "path":"package.bin", "title":"Sample package", "labels":["Build"], "notes":"first"});
    let saved = call(
        &f.app,
        &f.token,
        "POST",
        COLLECTION,
        body.clone(),
        StatusCode::CREATED,
    )
    .await;
    let artifact = saved["id"].as_str().unwrap();
    let history = format!("{COLLECTION}/{artifact}/versions");
    assert_eq!(saved["path"], "package.bin");
    assert_eq!(saved["latest"]["size"], first.len());
    assert_eq!(saved["latest"]["media_type"], "application/octet-stream");
    assert!(!saved.to_string().contains(dir.to_str().unwrap()));
    call(
        &f.app,
        &f.token,
        "POST",
        COLLECTION,
        body,
        StatusCode::CONFLICT,
    )
    .await;
    let catalog = call(
        &f.app,
        &f.viewer,
        "GET",
        "/team/artifacts?q=build",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(catalog["artifacts"][0]["id"], artifact);
    let second = b"Revised report\n";
    std::fs::write(&path, second).unwrap();
    // A racing second write from the same base cannot silently overwrite the first.
    let update = json!({"base_version":1,"notes":"second","labels":["Reviewed"]});
    let (a, b) = tokio::join!(
        post_status(&f.app, &f.member, &history, &update),
        post_status(&f.app, &f.member, &history, &update),
    );
    assert!(
        (a == StatusCode::CREATED && b == StatusCode::CONFLICT)
            || (b == StatusCode::CREATED && a == StatusCode::CONFLICT)
    );
    std::fs::remove_file(path).unwrap();
    let versions = call(
        &f.app,
        &f.viewer,
        "GET",
        &history,
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(versions["versions"].as_array().unwrap().len(), 2);
    assert_eq!(versions["versions"][0]["author_name"], "Contributor");
    assert_eq!(versions["versions"][1]["notes"], "first");
    let reopened = Db::open(f.temp.path().join("library.sqlite")).unwrap();
    let app = router(
        Orchestrator::new(reopened, HarnessRegistry::new(), Default::default()),
        f.owner.space_id.clone(),
    );
    for (version, expected) in [(1, first.as_slice()), (2, second.as_slice())] {
        let reply = call(
            &app,
            &f.viewer,
            "GET",
            &format!("{history}/{version}/content"),
            Value::Null,
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            STANDARD.decode(reply["base64"].as_str().unwrap()).unwrap(),
            expected
        );
    }
    call(
        &app,
        &f.viewer,
        "GET",
        &format!("{history}/3/content"),
        Value::Null,
        StatusCode::NOT_FOUND,
    )
    .await;
}

async fn post_status(app: &Router, token: &str, path: &str, body: &Value) -> StatusCode {
    let req = Request::post(format!("/api/v1{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn every_publication_and_read_obeys_the_source_session() {
    let f = Fixture::new().await;
    let (session, dir) = f
        .session(ScopedSessionAccess {
            private: true,
            ..Default::default()
        })
        .await;
    std::fs::write(dir.join("notes.md"), b"# Private").unwrap();
    let body = json!({"session_id":session,"path":"notes.md"});
    let initial = call(
        &f.app,
        &f.member,
        "GET",
        "/team/changes",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let saved = call(
        &f.app,
        &f.token,
        "POST",
        COLLECTION,
        body.clone(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(saved["private"], true);
    let history = format!("{COLLECTION}/{}/versions", saved["id"].as_str().unwrap());
    for token in [&f.member, &f.foreign] {
        let list = call(
            &f.app,
            token,
            "GET",
            COLLECTION,
            Value::Null,
            StatusCode::OK,
        )
        .await;
        assert_eq!(list["artifacts"], json!([]));
        call(
            &f.app,
            token,
            "GET",
            &history,
            Value::Null,
            StatusCode::NOT_FOUND,
        )
        .await;
        call(
            &f.app,
            token,
            "GET",
            &format!("{history}/1/content"),
            Value::Null,
            StatusCode::NOT_FOUND,
        )
        .await;
        call(
            &f.app,
            token,
            "POST",
            &history,
            json!({"base_version":1}),
            StatusCode::NOT_FOUND,
        )
        .await;
        call(
            &f.app,
            token,
            "POST",
            COLLECTION,
            body.clone(),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    assert_eq!(
        initial,
        call(
            &f.app,
            &f.member,
            "GET",
            "/team/changes",
            Value::Null,
            StatusCode::OK
        )
        .await
    );
    let (session, dir) = f.session(ScopedSessionAccess::default()).await;
    std::fs::write(dir.join("shared.txt"), "hello").unwrap();
    let body = json!({"session_id":session,"path":"shared.txt"});
    call(
        &f.app,
        &f.member,
        "POST",
        COLLECTION,
        body.clone(),
        StatusCode::FORBIDDEN,
    )
    .await;
    call(
        &f.app,
        &f.viewer,
        "POST",
        COLLECTION,
        body.clone(),
        StatusCode::FORBIDDEN,
    )
    .await;
    let shared = call(
        &f.app,
        &f.token,
        "POST",
        COLLECTION,
        body,
        StatusCode::CREATED,
    )
    .await;
    let path = format!("{COLLECTION}/{}/versions", shared["id"].as_str().unwrap());
    call(&f.app, &f.member, "GET", &path, Value::Null, StatusCode::OK).await;
    call(
        &f.app,
        &f.member,
        "POST",
        &path,
        json!({"base_version":1}),
        StatusCode::FORBIDDEN,
    )
    .await;
    call(
        &f.app,
        &f.foreign,
        "GET",
        &format!("{path}/1/content"),
        Value::Null,
        StatusCode::NOT_FOUND,
    )
    .await;
}

#[tokio::test]
async fn publishes_only_bounded_ordinary_files_and_keeps_server_credentials_out() {
    let f = Fixture::new().await;
    let (session, dir) = f.session(ScopedSessionAccess::default()).await;
    std::fs::write(dir.join("report.txt"), "ready").unwrap();
    std::fs::write(dir.join(".env"), "configuration").unwrap();
    std::fs::write(dir.join("secret.txt"), &f.token).unwrap();
    std::fs::write(dir.join("local-path.txt"), dir.to_str().unwrap()).unwrap();
    std::fs::write(
        dir.join("large.bin"),
        vec![0; MAX_ARTIFACT_BYTES as usize + 1],
    )
    .unwrap();
    let mut blocked = vec![
        "../report.txt",
        "/report.txt",
        ".env",
        "secret.txt",
        "local-path.txt",
        "large.bin",
    ];
    if symlink::file_link(Path::new("report.txt"), &dir.join("linked.txt")) {
        blocked.push("linked.txt");
    }
    for path in blocked {
        let failure = call(
            &f.app,
            &f.token,
            "POST",
            COLLECTION,
            json!({"session_id":session, "path":path}),
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert!(!failure.to_string().contains(&f.token));
        assert!(!failure.to_string().contains(dir.to_str().unwrap()));
    }
    let listed = call(
        &f.app,
        &f.token,
        "GET",
        &format!("{COLLECTION}/sources/{session}"),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let names: Vec<_> = listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["path"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"report.txt") && !names.contains(&".env") && !names.contains(&"large.bin")
    );
    let saved = call(
        &f.app,
        &f.token,
        "POST",
        COLLECTION,
        json!({"session_id":session,"path":"report.txt"}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(saved["latest"]["version"], 1);
}
