//! Black-box acceptance and regression tests for the `om-server` self-update engine (`R2`).
//!
//! Spawns the real `om-server` binary over TCP against a local mock GitHub Releases +
//! artifact HTTP server and verifies:
//! - Happy path: metadata parsing, redirect following, GitHub token scoping, SHA-256 verification,
//!   atomic binary & `web/` swap (`defer_restart: true` and `defer_restart: false`), audit entries
//! - Safe failure & rollback: checksum mismatch, missing checksum/asset, Zip-Slip/Tar-Slip,
//!   missing `om-server` / `web/index.html`, redirect SSRF attempts, non-Owner RBAC `403`,
//!   up-to-date `409`, upstream `429` / `500`
//! - Real process respawn recovery (`defer_restart: false` without `OM_UPDATE_NO_RESPAWN`)

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect};
use axum::routing::get;
use flate2::Compression;
use flate2::write::GzEncoder;
use om_core::api::{
    ApiError, ApiErrorCode, ApplyServerUpdateRequest, ApplyServerUpdateResponse, ListAuditResponse,
    ServerUpdateInfo, ServerUpdateState,
};
use om_core::auth::{IssuedToken, MemberRecord, Role};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

const OWNER_TOKEN: &str = "server-update-e2e-owner-token";

fn platform_asset_name(tag: &str) -> String {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => format!("openmirasim-{tag}-linux-x86_64.tar.gz"),
        ("windows", "x86_64") => format!("OpenMirasim-{tag}-windows-x64-portable.zip"),
        (os, arch) => panic!("unsupported test platform {os}-{arch}"),
    }
}

fn server_bin_filename() -> &'static str {
    if cfg!(windows) {
        "om-server.exe"
    } else {
        "om-server"
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn build_platform_archive(
    tag: &str,
    server_bin_bytes: Option<&[u8]>,
    web_html: Option<&str>,
    traversal_entry: Option<&str>,
    store_only: bool,
) -> Vec<u8> {
    if cfg!(windows) {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(if store_only {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            });
            if let Some(entry) = traversal_entry {
                zip.start_file(entry, opts).unwrap();
                zip.write_all(b"evil-traversal").unwrap();
            }
            if let Some(bin) = server_bin_bytes {
                zip.start_file("om-server.exe", opts).unwrap();
                zip.write_all(bin).unwrap();
            }
            if let Some(html) = web_html {
                zip.start_file("web/index.html", opts).unwrap();
                zip.write_all(html.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    } else {
        let level = if store_only {
            Compression::fast()
        } else {
            Compression::default()
        };
        let enc = GzEncoder::new(Vec::new(), level);
        let mut builder = tar::Builder::new(enc);
        let prefix = format!("openmirasim-{tag}-linux-x86_64");

        if let Some(entry) = traversal_entry {
            let mut hdr = tar::Header::new_gnu();
            let data = b"evil-traversal";
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            let raw = entry.as_bytes();
            hdr.as_gnu_mut().unwrap().name[..raw.len()].copy_from_slice(raw);
            hdr.set_cksum();
            builder.append(&hdr, &data[..]).unwrap();
        }
        if let Some(bin) = server_bin_bytes {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(bin.len() as u64);
            hdr.set_mode(0o755);
            hdr.set_cksum();
            builder
                .append_data(&mut hdr, format!("{prefix}/bin/om-server"), bin)
                .unwrap();
        }
        if let Some(html) = web_html {
            let data = html.as_bytes();
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            builder
                .append_data(&mut hdr, format!("{prefix}/web/index.html"), data)
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }
}

#[derive(Clone)]
enum MockReleaseMode {
    Good {
        tag: String,
        archive: Vec<u8>,
        redirect_asset: bool,
    },
    UpToDate {
        tag: String,
    },
    BadChecksum {
        tag: String,
        archive: Vec<u8>,
    },
    MissingChecksum {
        tag: String,
        archive: Vec<u8>,
    },
    MissingPlatformAsset {
        tag: String,
    },
    RedirectSsrf {
        tag: String,
        archive: Vec<u8>,
        redirect_target: String,
    },
    RateLimit429,
    Upstream500,
}

#[derive(Clone)]
struct MockGithubState {
    base_url: String,
    mode: Arc<Mutex<MockReleaseMode>>,
    api_auth_headers: Arc<Mutex<Vec<Option<String>>>>,
    dl_auth_headers: Arc<Mutex<Vec<Option<String>>>>,
}

async fn start_mock_github(initial: MockReleaseMode) -> (MockGithubState, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let state = MockGithubState {
        base_url: base_url.clone(),
        mode: Arc::new(Mutex::new(initial)),
        api_auth_headers: Arc::new(Mutex::new(Vec::new())),
        dl_auth_headers: Arc::new(Mutex::new(Vec::new())),
    };

    let router = Router::new()
        .route(
            "/repos/SQMY-dor/openmirasim/releases/latest",
            get(|State(st): State<MockGithubState>, headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                st.api_auth_headers.lock().unwrap().push(auth);

                let mode = st.mode.lock().unwrap().clone();
                match mode {
                    MockReleaseMode::RateLimit429 => (
                        StatusCode::TOO_MANY_REQUESTS,
                        axum::Json(json!({ "message": "API rate limit exceeded" })),
                    )
                        .into_response(),
                    MockReleaseMode::Upstream500 => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({ "message": "Internal GitHub Error" })),
                    )
                        .into_response(),
                    MockReleaseMode::UpToDate { tag } => axum::Json(json!({
                        "tag_name": tag,
                        "html_url": format!("{}/releases/tag/{tag}", st.base_url),
                        "body": "Already current",
                        "published_at": "2026-12-17T10:00:00Z",
                        "draft": false,
                        "prerelease": false,
                        "assets": []
                    }))
                    .into_response(),
                    MockReleaseMode::MissingPlatformAsset { tag } => axum::Json(json!({
                        "tag_name": tag,
                        "html_url": format!("{}/releases/tag/{tag}", st.base_url),
                        "body": "Missing platform asset",
                        "published_at": "2026-12-17T15:30:00Z",
                        "draft": false,
                        "prerelease": false,
                        "assets": [
                            {
                                "name": "SHA256SUMS.txt",
                                "size": 64,
                                "browser_download_url": format!("{}/dl/sums", st.base_url)
                            }
                        ]
                    }))
                    .into_response(),
                    MockReleaseMode::MissingChecksum { tag, archive } => {
                        let asset_name = platform_asset_name(&tag);
                        axum::Json(json!({
                            "tag_name": tag,
                            "html_url": format!("{}/releases/tag/{tag}", st.base_url),
                            "body": "Missing SHA256SUMS",
                            "published_at": "2026-12-17T15:30:00Z",
                            "draft": false,
                            "prerelease": false,
                            "assets": [
                                {
                                    "name": asset_name,
                                    "size": archive.len(),
                                    "browser_download_url": format!("{}/dl/asset-final", st.base_url)
                                }
                            ]
                        }))
                        .into_response()
                    }
                    MockReleaseMode::Good {
                        tag,
                        archive,
                        redirect_asset,
                    } => {
                        let asset_name = platform_asset_name(&tag);
                        let asset_path = if redirect_asset {
                            "/dl/asset-redirect"
                        } else {
                            "/dl/asset-final"
                        };
                        axum::Json(json!({
                            "tag_name": tag,
                            "html_url": format!("{}/releases/tag/{tag}", st.base_url),
                            "body": "Daily automated release",
                            "published_at": "2026-12-17T15:30:00Z",
                            "draft": false,
                            "prerelease": false,
                            "assets": [
                                {
                                    "name": asset_name,
                                    "size": archive.len(),
                                    "browser_download_url": format!("{}{asset_path}", st.base_url)
                                },
                                {
                                    "name": "SHA256SUMS.txt",
                                    "size": 128,
                                    "browser_download_url": format!("{}/dl/sums", st.base_url)
                                }
                            ]
                        }))
                        .into_response()
                    }
                    MockReleaseMode::BadChecksum { tag, archive }
                    | MockReleaseMode::RedirectSsrf { tag, archive, .. } => {
                        let asset_name = platform_asset_name(&tag);
                        let asset_path = match &*st.mode.lock().unwrap() {
                            MockReleaseMode::RedirectSsrf { .. } => "/dl/asset-redirect-ssrf",
                            _ => "/dl/asset-final",
                        };
                        axum::Json(json!({
                            "tag_name": tag,
                            "html_url": format!("{}/releases/tag/{tag}", st.base_url),
                            "body": "Daily automated release",
                            "published_at": "2026-12-17T15:30:00Z",
                            "draft": false,
                            "prerelease": false,
                            "assets": [
                                {
                                    "name": asset_name,
                                    "size": archive.len(),
                                    "browser_download_url": format!("{}{asset_path}", st.base_url)
                                },
                                {
                                    "name": "SHA256SUMS.txt",
                                    "size": 128,
                                    "browser_download_url": format!("{}/dl/sums", st.base_url)
                                }
                            ]
                        }))
                        .into_response()
                    }
                }
            }),
        )
        .route(
            "/dl/asset-redirect",
            get(|| async { Redirect::temporary("/dl/asset-final") }),
        )
        .route(
            "/dl/asset-redirect-ssrf",
            get(|State(st): State<MockGithubState>| async move {
                let target = match &*st.mode.lock().unwrap() {
                    MockReleaseMode::RedirectSsrf {
                        redirect_target, ..
                    } => redirect_target.clone(),
                    _ => "https://evil.example.com/payload.zip".to_string(),
                };
                Redirect::temporary(&target).into_response()
            }),
        )
        .route(
            "/dl/asset-final",
            get(|State(st): State<MockGithubState>, headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                st.dl_auth_headers.lock().unwrap().push(auth);
                let archive = match &*st.mode.lock().unwrap() {
                    MockReleaseMode::Good { archive, .. }
                    | MockReleaseMode::BadChecksum { archive, .. }
                    | MockReleaseMode::MissingChecksum { archive, .. }
                    | MockReleaseMode::RedirectSsrf { archive, .. } => archive.clone(),
                    _ => Vec::new(),
                };
                (StatusCode::OK, archive).into_response()
            }),
        )
        .route(
            "/dl/sums",
            get(|State(st): State<MockGithubState>, headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                st.dl_auth_headers.lock().unwrap().push(auth);
                let mode = st.mode.lock().unwrap().clone();
                match mode {
                    MockReleaseMode::Good { tag, archive, .. }
                    | MockReleaseMode::RedirectSsrf { tag, archive, .. } => {
                        let name = platform_asset_name(&tag);
                        format!("{}  {name}\n", sha256_hex(&archive)).into_response()
                    }
                    MockReleaseMode::BadChecksum { tag, .. } => {
                        let name = platform_asset_name(&tag);
                        format!("{}  {name}\n", "0".repeat(64)).into_response()
                    }
                    _ => (StatusCode::NOT_FOUND, "missing").into_response(),
                }
            }),
        )
        .with_state(state.clone());

    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (state, base_url)
}

struct ServerProcess {
    child: Option<Child>,
    base_url: String,
    cleanup_exe_path: Option<PathBuf>,
}

impl ServerProcess {
    fn spawn(
        bin_path: &Path,
        data_dir: &Path,
        github_api_url: &str,
        github_token: Option<&str>,
        target_bin: Option<&Path>,
        target_web_dir: Option<&Path>,
        static_dir: Option<&Path>,
        no_respawn: bool,
        track_exe_for_cleanup: bool,
    ) -> Self {
        let mut cmd = Command::new(bin_path);
        cmd.env("OM_BIND", "127.0.0.1:0")
            .env("OM_DATA_DIR", data_dir)
            .env("OM_TOKEN", OWNER_TOKEN)
            .env("OM_ALLOW_DIRECT_SANDBOX", "1")
            .env("OM_ANNOUNCE_READY", "1")
            .env("OM_UPDATE_GITHUB_API_URL", github_api_url)
            .env("RUST_LOG", "warn")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(tok) = github_token {
            cmd.env("OM_UPDATE_GITHUB_TOKEN", tok);
        } else {
            cmd.env_remove("OM_UPDATE_GITHUB_TOKEN");
        }
        if let Some(tb) = target_bin {
            cmd.env("OM_UPDATE_TARGET_BIN", tb);
        } else {
            cmd.env_remove("OM_UPDATE_TARGET_BIN");
        }
        if let Some(tw) = target_web_dir {
            cmd.env("OM_UPDATE_TARGET_WEB_DIR", tw);
        } else {
            cmd.env_remove("OM_UPDATE_TARGET_WEB_DIR");
        }
        if let Some(sd) = static_dir {
            cmd.env("OM_STATIC_DIR", sd);
        } else {
            cmd.env_remove("OM_STATIC_DIR");
        }
        if no_respawn {
            cmd.env("OM_UPDATE_NO_RESPAWN", "1");
        } else {
            cmd.env_remove("OM_UPDATE_NO_RESPAWN");
        }

        let mut child = cmd.spawn().expect("spawn om-server");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut sent = false;
            for line in reader.lines().map_while(Result::ok) {
                if !sent && let Some(rest) = line.strip_prefix("OM_READY ") {
                    let _ = tx.send(rest.to_string());
                    sent = true;
                }
            }
        });
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_tail_c = stderr_tail.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut buf = stderr_tail_c.lock().unwrap();
                buf.push_str(&line);
                buf.push('\n');
            }
        });

        let ready_json = rx.recv_timeout(Duration::from_secs(15)).unwrap_or_else(|e| {
            let logs = stderr_tail.lock().unwrap();
            panic!("timed out waiting for OM_READY ({e}): stderr={logs}");
        });
        let ready: serde_json::Value = serde_json::from_str(&ready_json).unwrap();
        let addr = ready["addr"].as_str().expect("OM_READY addr");

        Self {
            child: Some(child),
            base_url: format!("http://{addr}"),
            cleanup_exe_path: track_exe_for_cleanup.then(|| bin_path.to_path_buf()),
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let child = self.child.as_mut().expect("child present");
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for om-server child exit"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        #[cfg(windows)]
        if let Some(exe_path) = &self.cleanup_exe_path {
            // If om-server self-respawned into a new Windows child process, kill any
            // running process whose ExecutablePath matches this unique tempdir binary.
            let target = exe_path.to_string_lossy().replace('\'', "''");
            let script = format!(
                "Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -eq '{target}' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
            );
            let _ = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output();
        }
        #[cfg(not(windows))]
        let _ = &self.cleanup_exe_path;
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap()
}

async fn send_json<B: serde::Serialize>(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    token: &str,
    body: Option<&B>,
) -> reqwest::Response {
    let mut req = client.request(method, url).bearer_auth(token);
    if let Some(b) = body {
        req = req
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(b).unwrap());
    }
    req.send().await.unwrap()
}

async fn parse_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
    let bytes = resp.bytes().await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn server_update_happy_path_rbac_redirect_audit_and_defer_false_no_respawn() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let bin_dir = dir.path().join("bin");
    let web_dir = dir.path().join("web");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&web_dir).unwrap();

    let target_bin = bin_dir.join(server_bin_filename());
    std::fs::write(&target_bin, b"old-binary-v0.1.0").unwrap();
    std::fs::write(web_dir.join("index.html"), b"<html>old-web</html>").unwrap();

    let archive = build_platform_archive(
        "v9.9.9",
        Some(b"new-binary-v9.9.9"),
        Some("<html>new-web-v9.9.9</html>"),
        None,
        false,
    );

    let (gh_state, gh_url) = start_mock_github(MockReleaseMode::Good {
        tag: "v9.9.9".into(),
        archive,
        redirect_asset: true,
    })
    .await;

    let mut srv = ServerProcess::spawn(
        Path::new(env!("CARGO_BIN_EXE_om-server")),
        &data_dir,
        &gh_url,
        Some("ghp_secret_blackbox_token"),
        Some(&target_bin),
        Some(&web_dir),
        Some(&web_dir),
        true,
        false,
    );

    let client = http_client();

    // 1. Initial status before check
    let st_resp = send_json::<()>(
        &client,
        reqwest::Method::GET,
        &format!("{}/api/v1/system/update/status", srv.base_url),
        OWNER_TOKEN,
        None,
    )
    .await;
    assert_eq!(st_resp.status(), StatusCode::OK);
    let st: ServerUpdateInfo = parse_json(st_resp).await;
    assert_eq!(st.current_version, om_server::server_version());
    assert_eq!(st.state, ServerUpdateState::UpToDate);
    assert_eq!(st.checked_at, 0);
    assert!(!st.update_available);
    assert!(!st.can_apply);

    // 2. Provision a non-Owner (Admin) RBAC token
    let member_resp = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/members", srv.base_url),
        OWNER_TOKEN,
        Some(&json!({ "display_name": "ReleaseAdmin", "role": Role::Admin })),
    )
    .await;
    assert_eq!(member_resp.status(), StatusCode::CREATED);
    let admin_member: MemberRecord = parse_json(member_resp).await;

    let tok_resp = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/members/{}/tokens", srv.base_url, admin_member.id),
        OWNER_TOKEN,
        Some(&json!({ "label": "admin-check" })),
    )
    .await;
    assert_eq!(tok_resp.status(), StatusCode::CREATED);
    let admin_token: IssuedToken = parse_json(tok_resp).await;

    // 3. Check update as Admin -> sees UpdateAvailable, metadata parsed, but can_apply = false
    let checked_admin_resp = send_json::<()>(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/system/update/check", srv.base_url),
        &admin_token.secret,
        None,
    )
    .await;
    assert_eq!(checked_admin_resp.status(), StatusCode::OK);
    let checked_admin: ServerUpdateInfo = parse_json(checked_admin_resp).await;
    assert_eq!(checked_admin.state, ServerUpdateState::UpdateAvailable);
    assert!(checked_admin.update_available);
    assert!(!checked_admin.can_apply);
    assert_eq!(checked_admin.latest_version.as_deref(), Some("9.9.9"));
    assert_eq!(checked_admin.latest_tag.as_deref(), Some("v9.9.9"));
    assert_eq!(
        checked_admin.asset_name.as_deref(),
        Some(platform_asset_name("v9.9.9").as_str())
    );
    assert!(checked_admin.checksum_available);
    assert!(checked_admin.blocker_reason.is_some());

    // 4. Non-Owner calling /apply gets 403 Forbidden
    let forbidden = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/system/update/apply", srv.base_url),
        &admin_token.secret,
        Some(&ApplyServerUpdateRequest {
            defer_restart: true,
        }),
    )
    .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let forbidden_err: ApiError = parse_json(forbidden).await;
    assert_eq!(forbidden_err.code, ApiErrorCode::Forbidden);

    // 5. Owner sees can_apply = true and applies with defer_restart: true
    let status_owner_resp = send_json::<()>(
        &client,
        reqwest::Method::GET,
        &format!("{}/api/v1/system/update/status", srv.base_url),
        OWNER_TOKEN,
        None,
    )
    .await;
    assert_eq!(status_owner_resp.status(), StatusCode::OK);
    let status_owner: ServerUpdateInfo = parse_json(status_owner_resp).await;
    assert!(status_owner.can_apply);

    let apply_resp = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/system/update/apply", srv.base_url),
        OWNER_TOKEN,
        Some(&ApplyServerUpdateRequest {
            defer_restart: true,
        }),
    )
    .await;
    assert_eq!(apply_resp.status(), StatusCode::OK);
    let applied: ApplyServerUpdateResponse = parse_json(apply_resp).await;
    assert_eq!(applied.state, ServerUpdateState::RestartRequired);
    assert_eq!(applied.target_version, "9.9.9");
    assert_eq!(applied.target_tag, "v9.9.9");
    assert!(applied.restart_required);
    assert!(!applied.self_restarting);

    // Verify files swapped atomically
    assert_eq!(std::fs::read(&target_bin).unwrap(), b"new-binary-v9.9.9");
    assert_eq!(
        std::fs::read_to_string(web_dir.join("index.html")).unwrap(),
        "<html>new-web-v9.9.9</html>"
    );

    // Verify GitHub token was sent only to API host and stripped on asset/checksum downloads
    assert!(
        gh_state
            .api_auth_headers
            .lock()
            .unwrap()
            .iter()
            .all(|h| h.as_deref() == Some("Bearer ghp_secret_blackbox_token"))
    );
    assert!(
        !gh_state.dl_auth_headers.lock().unwrap().is_empty()
            && gh_state
                .dl_auth_headers
                .lock()
                .unwrap()
                .iter()
                .all(|h| h.is_none())
    );

    // Verify audit log recorded update start & completion
    let audits_resp = send_json::<()>(
        &client,
        reqwest::Method::GET,
        &format!("{}/api/v1/audit", srv.base_url),
        OWNER_TOKEN,
        None,
    )
    .await;
    assert_eq!(audits_resp.status(), StatusCode::OK);
    let audits: ListAuditResponse = parse_json(audits_resp).await;
    let actions: Vec<&str> = audits.entries.iter().map(|e| e.action.as_str()).collect();
    assert!(actions.contains(&"system.server_update_started"));
    assert!(actions.contains(&"system.server_updated"));

    // Subsequent apply while RestartRequired returns 409 Conflict
    let conflict = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/system/update/apply", srv.base_url),
        OWNER_TOKEN,
        Some(&ApplyServerUpdateRequest {
            defer_restart: false,
        }),
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    drop(srv);

    // 6. Fresh server with defer_restart: false + OM_UPDATE_NO_RESPAWN=1 -> 202 Accepted and clean exit 0
    let dir2 = tempfile::tempdir().unwrap();
    let data2 = dir2.path().join("data");
    let bin2_dir = dir2.path().join("bin");
    let web2_dir = dir2.path().join("web");
    std::fs::create_dir_all(&data2).unwrap();
    std::fs::create_dir_all(&bin2_dir).unwrap();
    std::fs::create_dir_all(&web2_dir).unwrap();
    let target_bin2 = bin2_dir.join(server_bin_filename());
    std::fs::write(&target_bin2, b"old-bin-2").unwrap();
    std::fs::write(web2_dir.join("index.html"), b"old-web-2").unwrap();

    srv = ServerProcess::spawn(
        Path::new(env!("CARGO_BIN_EXE_om-server")),
        &data2,
        &gh_url,
        None,
        Some(&target_bin2),
        Some(&web2_dir),
        None,
        true,
        false,
    );
    let resp2 = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{}/api/v1/system/update/apply", srv.base_url),
        OWNER_TOKEN,
        Some(&ApplyServerUpdateRequest {
            defer_restart: false,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::ACCEPTED);
    let body2: ApplyServerUpdateResponse = parse_json(resp2).await;
    assert_eq!(body2.state, ServerUpdateState::Restarting);
    assert!(body2.self_restarting);

    let exit_status = srv.wait_exit(Duration::from_secs(10));
    assert!(
        exit_status.success(),
        "expected clean exit 0 with OM_UPDATE_NO_RESPAWN=1, got {exit_status}"
    );
    assert_eq!(std::fs::read(&target_bin2).unwrap(), b"new-binary-v9.9.9");
    assert_eq!(
        std::fs::read_to_string(web2_dir.join("index.html")).unwrap(),
        "<html>new-web-v9.9.9</html>"
    );
}

#[tokio::test]
async fn server_update_failure_and_rollback_paths_preserve_live_environment() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let bin_dir = dir.path().join("bin");
    let web_dir = dir.path().join("web");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&web_dir).unwrap();

    let target_bin = bin_dir.join(server_bin_filename());
    let sentinel_bin = b"sentinel-live-binary";
    let sentinel_web = b"<html>sentinel-live-web</html>";
    std::fs::write(&target_bin, sentinel_bin).unwrap();
    std::fs::write(web_dir.join("index.html"), sentinel_web).unwrap();

    let valid_archive = build_platform_archive(
        "v9.9.9",
        Some(b"should-never-land"),
        Some("<html>should-never-land</html>"),
        None,
        false,
    );
    let traversal_archive = build_platform_archive(
        "v9.9.9",
        Some(b"should-never-land"),
        Some("<html>should-never-land</html>"),
        Some("../evil.txt"),
        false,
    );
    let missing_bin_archive = build_platform_archive(
        "v9.9.9",
        None,
        Some("<html>no-bin</html>"),
        None,
        false,
    );
    let missing_web_archive = build_platform_archive(
        "v9.9.9",
        Some(b"no-web-bin"),
        None,
        None,
        false,
    );

    let (gh_state, gh_url) = start_mock_github(MockReleaseMode::UpToDate {
        tag: format!("v{}", om_server::server_version()),
    })
    .await;

    let srv = ServerProcess::spawn(
        Path::new(env!("CARGO_BIN_EXE_om-server")),
        &data_dir,
        &gh_url,
        None,
        Some(&target_bin),
        Some(&web_dir),
        Some(&web_dir),
        true,
        false,
    );
    let client = http_client();

    struct ApplyFailureCase {
        name: &'static str,
        mode: MockReleaseMode,
        expected_check_can_apply: Option<bool>,
        expected_apply_status: StatusCode,
    }

    let cases = vec![
        ApplyFailureCase {
            name: "already_up_to_date",
            mode: MockReleaseMode::UpToDate {
                tag: format!("v{}", om_server::server_version()),
            },
            expected_check_can_apply: Some(false),
            expected_apply_status: StatusCode::CONFLICT,
        },
        ApplyFailureCase {
            name: "checksum_mismatch",
            mode: MockReleaseMode::BadChecksum {
                tag: "v9.9.9".into(),
                archive: valid_archive.clone(),
            },
            expected_check_can_apply: Some(true),
            expected_apply_status: StatusCode::BAD_REQUEST,
        },
        ApplyFailureCase {
            name: "missing_sha256sums",
            mode: MockReleaseMode::MissingChecksum {
                tag: "v9.9.9".into(),
                archive: valid_archive.clone(),
            },
            expected_check_can_apply: Some(false),
            expected_apply_status: StatusCode::UNPROCESSABLE_ENTITY,
        },
        ApplyFailureCase {
            name: "missing_platform_asset",
            mode: MockReleaseMode::MissingPlatformAsset {
                tag: "v9.9.9".into(),
            },
            expected_check_can_apply: Some(false),
            expected_apply_status: StatusCode::UNPROCESSABLE_ENTITY,
        },
        ApplyFailureCase {
            name: "path_traversal_archive",
            mode: MockReleaseMode::Good {
                tag: "v9.9.9".into(),
                archive: traversal_archive,
                redirect_asset: false,
            },
            expected_check_can_apply: Some(true),
            expected_apply_status: StatusCode::BAD_REQUEST,
        },
        ApplyFailureCase {
            name: "missing_server_bin",
            mode: MockReleaseMode::Good {
                tag: "v9.9.9".into(),
                archive: missing_bin_archive,
                redirect_asset: false,
            },
            expected_check_can_apply: Some(true),
            expected_apply_status: StatusCode::BAD_REQUEST,
        },
        ApplyFailureCase {
            name: "missing_web_index",
            mode: MockReleaseMode::Good {
                tag: "v9.9.9".into(),
                archive: missing_web_archive,
                redirect_asset: false,
            },
            expected_check_can_apply: Some(true),
            expected_apply_status: StatusCode::BAD_REQUEST,
        },
        ApplyFailureCase {
            name: "redirect_ssrf_external_host",
            mode: MockReleaseMode::RedirectSsrf {
                tag: "v9.9.9".into(),
                archive: valid_archive.clone(),
                redirect_target: "https://evil.example.com/payload.zip".into(),
            },
            expected_check_can_apply: Some(true),
            expected_apply_status: StatusCode::BAD_REQUEST,
        },
        ApplyFailureCase {
            name: "redirect_ssrf_metadata_ip",
            mode: MockReleaseMode::RedirectSsrf {
                tag: "v9.9.9".into(),
                archive: valid_archive,
                redirect_target: "http://169.254.169.254/latest/meta-data".into(),
            },
            expected_check_can_apply: Some(true),
            expected_apply_status: StatusCode::BAD_REQUEST,
        },
    ];

    for case in cases {
        *gh_state.mode.lock().unwrap() = case.mode;

        let check_resp = send_json::<()>(
            &client,
            reqwest::Method::POST,
            &format!("{}/api/v1/system/update/check", srv.base_url),
            OWNER_TOKEN,
            None,
        )
        .await;
        assert_eq!(
            check_resp.status(),
            StatusCode::OK,
            "case `{}` check failed",
            case.name
        );
        let check_info: ServerUpdateInfo = parse_json(check_resp).await;
        if let Some(expected_can_apply) = case.expected_check_can_apply {
            assert_eq!(
                check_info.can_apply, expected_can_apply,
                "case `{}` can_apply mismatch",
                case.name
            );
        }

        let apply_resp = send_json(
            &client,
            reqwest::Method::POST,
            &format!("{}/api/v1/system/update/apply", srv.base_url),
            OWNER_TOKEN,
            Some(&ApplyServerUpdateRequest {
                defer_restart: true,
            }),
        )
        .await;
        assert_eq!(
            apply_resp.status(),
            case.expected_apply_status,
            "case `{}` apply status mismatch",
            case.name
        );

        // Existing binary, web/index.html, and parent directory must remain completely untouched
        assert_eq!(
            std::fs::read(&target_bin).unwrap(),
            sentinel_bin,
            "case `{}` corrupted target_bin",
            case.name
        );
        assert_eq!(
            std::fs::read(web_dir.join("index.html")).unwrap(),
            sentinel_web,
            "case `{}` corrupted target_web",
            case.name
        );
        assert!(
            !bin_dir.join("evil.txt").exists() && !dir.path().join("evil.txt").exists(),
            "case `{}` wrote traversal file",
            case.name
        );
    }

    // Upstream GitHub 429 rate-limit and 500 error return safe error JSON without crashing
    for (mode, expected_status, expected_code) in [
        (
            MockReleaseMode::RateLimit429,
            StatusCode::TOO_MANY_REQUESTS,
            ApiErrorCode::LimitExceeded,
        ),
        (
            MockReleaseMode::Upstream500,
            StatusCode::INTERNAL_SERVER_ERROR,
            ApiErrorCode::Internal,
        ),
    ] {
        *gh_state.mode.lock().unwrap() = mode;
        let check_resp = send_json::<()>(
            &client,
            reqwest::Method::POST,
            &format!("{}/api/v1/system/update/check", srv.base_url),
            OWNER_TOKEN,
            None,
        )
        .await;
        assert_eq!(check_resp.status(), expected_status);
        let err: ApiError = parse_json(check_resp).await;
        assert_eq!(err.code, expected_code);

        let st_resp = send_json::<()>(
            &client,
            reqwest::Method::GET,
            &format!("{}/api/v1/system/update/status", srv.base_url),
            OWNER_TOKEN,
            None,
        )
        .await;
        assert_eq!(st_resp.status(), StatusCode::OK);
        let st: ServerUpdateInfo = parse_json(st_resp).await;
        assert_eq!(st.state, ServerUpdateState::Failed);
        assert!(st.error.is_some());

        // Server remains healthy
        let health = client
            .get(format!("{}/healthz", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn server_update_real_process_respawn_replaces_binary_and_serves_updated_web() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let bin_dir = dir.path().join("bin");
    let web_dir = dir.path().join("web");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&web_dir).unwrap();

    let real_bin = Path::new(env!("CARGO_BIN_EXE_om-server"));
    let target_bin = bin_dir.join(server_bin_filename());
    std::fs::copy(real_bin, &target_bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&target_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(web_dir.join("index.html"), "<html>before-respawn</html>").unwrap();

    let bin_bytes = std::fs::read(real_bin).unwrap();
    let archive = build_platform_archive(
        "v9.9.9",
        Some(&bin_bytes),
        Some("<html>after-respawn-v9.9.9</html>"),
        None,
        true,
    );

    let (_gh_state, gh_url) = start_mock_github(MockReleaseMode::Good {
        tag: "v9.9.9".into(),
        archive,
        redirect_asset: true,
    })
    .await;

    let _srv = ServerProcess::spawn(
        &target_bin,
        &data_dir,
        &gh_url,
        None,
        Some(&target_bin),
        Some(&web_dir),
        Some(&web_dir),
        false,
        true,
    );
    let base_url = _srv.base_url.clone();
    let client = http_client();

    let initial_html = client
        .get(format!("{base_url}/index.html"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(initial_html, "<html>before-respawn</html>");

    let checked_resp = send_json::<()>(
        &client,
        reqwest::Method::POST,
        &format!("{base_url}/api/v1/system/update/check"),
        OWNER_TOKEN,
        None,
    )
    .await;
    assert_eq!(checked_resp.status(), StatusCode::OK);
    let checked: ServerUpdateInfo = parse_json(checked_resp).await;
    assert!(checked.can_apply);

    let apply_resp = send_json(
        &client,
        reqwest::Method::POST,
        &format!("{base_url}/api/v1/system/update/apply"),
        OWNER_TOKEN,
        Some(&ApplyServerUpdateRequest {
            defer_restart: false,
        }),
    )
    .await;
    assert_eq!(apply_resp.status(), StatusCode::ACCEPTED);
    let applied: ApplyServerUpdateResponse = parse_json(apply_resp).await;
    assert_eq!(applied.state, ServerUpdateState::Restarting);
    assert!(applied.self_restarting);

    // Wait for the respawned om-server process to come back on the exact same port
    // and serve the newly swapped web/index.html.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut recovered = false;
    while Instant::now() < deadline {
        if let Ok(res) = client.get(format!("{base_url}/index.html")).send().await
            && res.status().is_success()
            && let Ok(body) = res.text().await
            && body == "<html>after-respawn-v9.9.9</html>"
        {
            let health = client.get(format!("{base_url}/healthz")).send().await;
            if health.is_ok_and(|r| r.status().is_success()) {
                recovered = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(
        recovered,
        "respawned om-server did not recover on {base_url} serving updated web/index.html"
    );
}
