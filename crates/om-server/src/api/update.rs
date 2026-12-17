//! Self-update check, verification, atomic swap, rollback, and restart engine (`R2`).
//!
//! Endpoints (mounted under authenticated `/api/v1`):
//! - `GET  /api/v1/system/update/status` (`Action::ViewSessions`)
//! - `POST /api/v1/system/update/check`  (`Action::ViewSessions`)
//! - `POST /api/v1/system/update/apply`  (`Action::ManageSpace`, Owner-only)

use super::push::validate_external_url;
use super::{ApiResult, GatewayState, HttpApiError};
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use flate2::read::GzDecoder;
use om_core::api::{
    ApiError, ApiErrorCode, ApplyServerUpdateRequest, ApplyServerUpdateResponse, ServerUpdateInfo,
    ServerUpdateState,
};
use om_core::auth::{Action, Principal};
use om_core::now_ms;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read as _;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::io::AsyncWriteExt as _;

const DEFAULT_GITHUB_REPO: &str = "SQMY-dor/openmirasim";
const DEFAULT_GITHUB_API_URL: &str = "https://api.github.com";

const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const RESTART_FLUSH_DELAY: Duration = Duration::from_millis(150);

const MAX_REDIRECT_HOPS: usize = 5;
const MAX_CHECKSUM_BYTES: usize = 1024 * 1024; // 1 MiB
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
const MAX_ARCHIVE_ENTRIES: usize = 2048;
const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
const MAX_RELEASE_NOTES_CHARS: usize = 4096;

/// Channel payload notifying `main.rs` that a self-update swap succeeded and the server
/// should gracefully drain and respawn using the given executable path.
pub type RestartSender = tokio::sync::watch::Sender<Option<PathBuf>>;
pub type RestartReceiver = tokio::sync::watch::Receiver<Option<PathBuf>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    TarGz,
    Zip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LoopbackOrigin {
    scheme: String,
    host: String,
    port: u16,
}

#[derive(Debug, Clone)]
pub struct UpdateConfig {
    pub github_repo: String,
    pub github_api_url: String,
    pub github_token: Option<String>,
    pub target_bin: Option<PathBuf>,
    pub target_web_dir: Option<PathBuf>,
}

impl UpdateConfig {
    pub fn from_env(default_static_dir: Option<&Path>) -> Self {
        let env_non_empty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        Self {
            github_repo: env_non_empty("OM_UPDATE_GITHUB_REPO")
                .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string()),
            github_api_url: env_non_empty("OM_UPDATE_GITHUB_API_URL")
                .unwrap_or_else(|| DEFAULT_GITHUB_API_URL.to_string()),
            github_token: env_non_empty("OM_UPDATE_GITHUB_TOKEN"),
            target_bin: env_non_empty("OM_UPDATE_TARGET_BIN").map(PathBuf::from),
            target_web_dir: env_non_empty("OM_UPDATE_TARGET_WEB_DIR")
                .map(PathBuf::from)
                .or_else(|| default_static_dir.map(Path::to_path_buf)),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedReleaseMeta {
    latest_version: String,
    latest_tag: String,
    release_url: Option<String>,
    release_notes: Option<String>,
    published_at: Option<String>,
    asset_name: Option<String>,
    asset_size: Option<u64>,
    asset_download_url: Option<String>,
    checksum_download_url: Option<String>,
    archive_kind: Option<ArchiveKind>,
    checksum_available: bool,
    update_available: bool,
    paths_writable: bool,
    platform_blocker: Option<String>,
    writability_blocker: Option<String>,
}

#[derive(Debug, Clone)]
struct UpdateRuntime {
    state: ServerUpdateState,
    cached: Option<CachedReleaseMeta>,
    target_version: Option<String>,
    error: Option<String>,
    checked_at: i64,
}

impl Default for UpdateRuntime {
    fn default() -> Self {
        Self {
            state: ServerUpdateState::UpToDate,
            cached: None,
            target_version: None,
            error: None,
            checked_at: 0,
        }
    }
}

#[derive(Clone)]
pub struct UpdateService {
    runtime: Arc<tokio::sync::Mutex<UpdateRuntime>>,
    in_flight: Arc<AtomicBool>,
    default_static_dir: Option<PathBuf>,
    restart_tx: Option<RestartSender>,
    config_override: Option<UpdateConfig>,
}

impl UpdateService {
    pub fn new(default_static_dir: Option<PathBuf>, restart_tx: Option<RestartSender>) -> Self {
        Self {
            runtime: Arc::new(tokio::sync::Mutex::new(UpdateRuntime::default())),
            in_flight: Arc::new(AtomicBool::new(false)),
            default_static_dir,
            restart_tx,
            config_override: None,
        }
    }

    #[cfg(test)]
    pub fn with_config(config: UpdateConfig, restart_tx: Option<RestartSender>) -> Self {
        Self {
            runtime: Arc::new(tokio::sync::Mutex::new(UpdateRuntime::default())),
            in_flight: Arc::new(AtomicBool::new(false)),
            default_static_dir: config.target_web_dir.clone(),
            restart_tx,
            config_override: Some(config),
        }
    }

    fn effective_config(&self) -> UpdateConfig {
        self.config_override
            .clone()
            .unwrap_or_else(|| UpdateConfig::from_env(self.default_static_dir.as_deref()))
    }
}

struct InFlightGuard {
    flag: Arc<AtomicBool>,
}

impl InFlightGuard {
    fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self { flag: flag.clone() })
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    #[allow(dead_code)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

fn current_platform_label() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn expected_asset_for_platform(tag: &str) -> Option<(String, ArchiveKind)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some((
            format!("openmirasim-{tag}-linux-x86_64.tar.gz"),
            ArchiveKind::TarGz,
        )),
        ("windows", "x86_64") => Some((
            format!("OpenMirasim-{tag}-windows-x64-portable.zip"),
            ArchiveKind::Zip,
        )),
        _ => None,
    }
}

fn parse_semver(raw: &str) -> Result<semver::Version, HttpApiError> {
    let trimmed = raw.trim().trim_start_matches('v');
    semver::Version::parse(trimmed).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: format!("版本号格式无效: `{raw}`"),
        })
    })
}

fn validate_github_repo(repo: &str) -> Result<(String, String), HttpApiError> {
    let trimmed = repo.trim();
    let Some((owner, name)) = trimmed.split_once('/') else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "GitHub 仓库格式无效（应为 owner/repo）".into(),
        }));
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if !valid_part(owner) || !valid_part(name) || name.contains('/') {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "GitHub 仓库格式无效（应为 owner/repo）".into(),
        }));
    }
    Ok((owner.to_string(), name.to_string()))
}

fn normalize_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn is_loopback_host(host: &str) -> bool {
    let norm = normalize_host(host);
    if norm == "localhost" || norm.ends_with(".localhost") {
        return true;
    }
    norm.parse::<IpAddr>().is_ok_and(|ip| match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|m| m.is_loopback()),
    })
}

fn is_allowed_github_domain(host: &str) -> bool {
    let norm = normalize_host(host);
    if norm.parse::<IpAddr>().is_ok() {
        return false;
    }
    norm == "github.com"
        || norm.ends_with(".github.com")
        || norm.ends_with(".githubusercontent.com")
}

fn parse_api_base(raw: &str) -> Result<(reqwest::Url, Option<LoopbackOrigin>), HttpApiError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "OM_UPDATE_GITHUB_API_URL 不是合法的 URL".into(),
        })
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "OM_UPDATE_GITHUB_API_URL 不允许包含内嵌凭据".into(),
        }));
    }
    let Some(host) = url.host_str() else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "OM_UPDATE_GITHUB_API_URL 缺少主机名".into(),
        }));
    };
    if is_loopback_host(host) {
        if url.scheme() != "http" && url.scheme() != "https" {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "OM_UPDATE_GITHUB_API_URL 必须使用 http 或 https".into(),
            }));
        }
        let Some(port) = url.port_or_known_default() else {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "OM_UPDATE_GITHUB_API_URL 缺少有效端口".into(),
            }));
        };
        return Ok((
            url.clone(),
            Some(LoopbackOrigin {
                scheme: url.scheme().to_string(),
                host: normalize_host(host),
                port,
            }),
        ));
    }

    validate_external_url(trimmed, "GitHub API URL", true, false).map_err(HttpApiError::from)?;
    if !is_allowed_github_domain(host) {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "OM_UPDATE_GITHUB_API_URL 仅允许官方 GitHub 域名或本地回环测试地址".into(),
        }));
    }
    Ok((url, None))
}

fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    let ha = a.host_str().map(normalize_host);
    let hb = b.host_str().map(normalize_host);
    a.scheme() == b.scheme()
        && ha.is_some()
        && ha == hb
        && a.port_or_known_default() == b.port_or_known_default()
}

fn validate_outbound_url(
    raw: &str,
    loopback_origin: Option<&LoopbackOrigin>,
) -> Result<reqwest::Url, HttpApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新下载地址无效或超出长度限制".into(),
        }));
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新下载地址不是合法的 URL".into(),
        })
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新下载地址不允许包含内嵌凭据".into(),
        }));
    }
    let Some(host) = url.host_str() else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新下载地址缺少主机名".into(),
        }));
    };

    if let Some(origin) = loopback_origin
        && url.scheme() == origin.scheme
        && normalize_host(host) == origin.host
        && url.port_or_known_default() == Some(origin.port)
    {
        return Ok(url);
    }

    validate_external_url(trimmed, "更新下载地址", true, false).map_err(HttpApiError::from)?;
    if !is_allowed_github_domain(host) {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新下载地址域名不在允许的 GitHub 白名单内".into(),
        }));
    }
    Ok(url)
}

fn build_http_client() -> Result<reqwest::Client, HttpApiError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("openmirasim-server/{}", crate::server_version()))
        .build()
        .map_err(|e| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: format!("创建 HTTP 客户端失败: {}", e.without_url()),
            })
        })
}

async fn send_get_with_validated_redirects(
    client: &reqwest::Client,
    initial_url: &str,
    accept: Option<&str>,
    bearer_token: Option<&str>,
    api_base_url: &reqwest::Url,
    loopback_origin: Option<&LoopbackOrigin>,
    timeout: Duration,
) -> Result<reqwest::Response, HttpApiError> {
    let mut current_url = validate_outbound_url(initial_url, loopback_origin)?;

    for hop in 0..=MAX_REDIRECT_HOPS {
        let mut req = client.get(current_url.clone()).timeout(timeout);
        if let Some(acc) = accept {
            req = req.header(reqwest::header::ACCEPT, acc);
        }
        if let Some(token) = bearer_token
            && hop == 0
            && same_origin(&current_url, api_base_url)
        {
            req = req.bearer_auth(token);
        }

        let resp = req.send().await.map_err(|e| {
            let detail = if e.is_timeout() {
                "请求超时".to_string()
            } else if e.is_connect() {
                "无法连接到上游服务器".to_string()
            } else {
                e.without_url().to_string()
            };
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: format!("GitHub Release 请求失败: {detail}"),
            })
        })?;

        if resp.status().is_redirection() {
            if hop == MAX_REDIRECT_HOPS {
                return Err(HttpApiError(ApiError {
                    code: ApiErrorCode::Internal,
                    message: "GitHub Release 请求失败: 重定向次数过多".into(),
                }));
            }
            let Some(location) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(HttpApiError(ApiError {
                    code: ApiErrorCode::Internal,
                    message: "GitHub Release 请求失败: 重定向缺少 Location".into(),
                }));
            };
            let next_url = current_url.join(location).map_err(|_| {
                HttpApiError(ApiError {
                    code: ApiErrorCode::InvalidInput,
                    message: "GitHub 重定向地址无效".into(),
                })
            })?;
            current_url = validate_outbound_url(next_url.as_str(), loopback_origin)?;
            continue;
        }

        return Ok(resp);
    }

    Err(HttpApiError(ApiError {
        code: ApiErrorCode::Internal,
        message: "GitHub Release 请求失败: 重定向次数过多".into(),
    }))
}

fn map_github_error_status(status: StatusCode) -> HttpApiError {
    match status {
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => HttpApiError(ApiError {
            code: ApiErrorCode::LimitExceeded,
            message: "GitHub API 请求受限（速率限制），请稍后重试或配置 OM_UPDATE_GITHUB_TOKEN"
                .into(),
        }),
        StatusCode::NOT_FOUND => HttpApiError(ApiError {
            code: ApiErrorCode::NotFound,
            message: "未找到对应的 GitHub Release".into(),
        }),
        _ => HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: format!("GitHub Release 请求失败: HTTP {}", status.as_u16()),
        }),
    }
}

fn absolutize_path(path: &Path) -> std::io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn resolve_target_paths(
    cfg: &UpdateConfig,
) -> Result<(PathBuf, Option<PathBuf>), HttpApiError> {
    let raw_bin = match &cfg.target_bin {
        Some(p) => p.clone(),
        None => std::env::current_exe().map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "无法解析当前服务端可执行文件路径".into(),
            })
        })?,
    };
    let abs_bin = absolutize_path(&raw_bin).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "无法解析服务端可执行文件绝对路径".into(),
        })
    })?;
    let abs_web = cfg
        .target_web_dir
        .as_deref()
        .map(absolutize_path)
        .transpose()
        .map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "无法解析静态资源目录绝对路径".into(),
            })
        })?;
    Ok((abs_bin, abs_web))
}

fn probe_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    match tempfile::Builder::new()
        .prefix(".om-write-probe-")
        .tempfile_in(dir)
    {
        Ok(f) => {
            let _ = f.close();
            true
        }
        Err(_) => false,
    }
}

fn check_targets_writable(target_bin: &Path, target_web_dir: Option<&Path>) -> (bool, Option<String>) {
    let Some(bin_parent) = target_bin.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return (
            false,
            Some("无法确定服务端可执行文件所在目录，无法执行就地更新".into()),
        );
    };
    if !probe_dir_writable(bin_parent) {
        return (
            false,
            Some("服务端可执行文件目录不可写（请检查文件权限或使用安装脚本升级）".into()),
        );
    }
    if let Some(web_dir) = target_web_dir {
        let Some(web_parent) = web_dir.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return (
                false,
                Some("无法确定前端静态资源上级目录，无法执行就地更新".into()),
            );
        };
        if !probe_dir_writable(web_parent) {
            return (
                false,
                Some("前端静态资源目录不可写（请检查文件权限或使用安装脚本升级）".into()),
            );
        }
    }
    (true, None)
}

fn build_server_update_info(
    runtime: &UpdateRuntime,
    can_manage_space: bool,
) -> ServerUpdateInfo {
    let current_version = crate::server_version().to_string();
    let platform = current_platform_label();
    let platform_supported = expected_asset_for_platform("v0.0.0").is_some();

    let Some(cached) = &runtime.cached else {
        let blocker_reason = if !platform_supported {
            Some("当前服务器平台暂不支持自动更新，请从 GitHub Release 手动升级".into())
        } else {
            None
        };
        return ServerUpdateInfo {
            current_version,
            latest_version: None,
            latest_tag: None,
            release_url: None,
            release_notes: None,
            published_at: None,
            state: runtime.state,
            update_available: false,
            can_apply: false,
            platform,
            asset_name: None,
            asset_size: None,
            checksum_available: false,
            blocker_reason,
            target_version: runtime.target_version.clone(),
            error: runtime.error.clone(),
            checked_at: runtime.checked_at,
        };
    };

    let mut blocker_reason = None;
    if let Some(reason) = &cached.platform_blocker {
        blocker_reason = Some(reason.clone());
    } else if cached.update_available {
        if cached.asset_name.is_none() {
            blocker_reason = Some(format!("最新 Release 缺少适用于 {platform} 的更新包"));
        } else if !cached.checksum_available {
            blocker_reason = Some("最新 Release 缺少 SHA256SUMS.txt 校验文件，无法安全更新".into());
        } else if !cached.paths_writable {
            blocker_reason = cached.writability_blocker.clone();
        } else if !can_manage_space {
            blocker_reason = Some("仅空间所有者（Owner）可执行服务端更新".into());
        }
    }

    let can_apply = cached.update_available
        && can_manage_space
        && cached.asset_name.is_some()
        && cached.checksum_available
        && cached.paths_writable
        && !matches!(
            runtime.state,
            ServerUpdateState::Updating
                | ServerUpdateState::RestartRequired
                | ServerUpdateState::Restarting
        );

    ServerUpdateInfo {
        current_version,
        latest_version: Some(cached.latest_version.clone()),
        latest_tag: Some(cached.latest_tag.clone()),
        release_url: cached.release_url.clone(),
        release_notes: cached.release_notes.clone(),
        published_at: cached.published_at.clone(),
        state: runtime.state,
        update_available: cached.update_available,
        can_apply,
        platform,
        asset_name: cached.asset_name.clone(),
        asset_size: cached.asset_size,
        checksum_available: cached.checksum_available,
        blocker_reason,
        target_version: runtime.target_version.clone(),
        error: runtime.error.clone(),
        checked_at: runtime.checked_at,
    }
}

async fn fetch_and_evaluate_latest(cfg: &UpdateConfig) -> Result<CachedReleaseMeta, HttpApiError> {
    let (owner, repo) = validate_github_repo(&cfg.github_repo)?;
    let (api_base_url, loopback_origin) = parse_api_base(&cfg.github_api_url)?;
    let endpoint = format!(
        "{}/repos/{owner}/{repo}/releases/latest",
        api_base_url.as_str().trim_end_matches('/')
    );

    let client = build_http_client()?;
    let resp = send_get_with_validated_redirects(
        &client,
        &endpoint,
        Some("application/vnd.github+json"),
        cfg.github_token.as_deref(),
        &api_base_url,
        loopback_origin.as_ref(),
        METADATA_TIMEOUT,
    )
    .await?;

    if !resp.status().is_success() {
        return Err(map_github_error_status(resp.status()));
    }

    let body_bytes = read_bounded_bytes(resp, MAX_CHECKSUM_BYTES).await?;
    let release: GitHubRelease = serde_json::from_slice(&body_bytes).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "GitHub Release 元数据解析失败".into(),
        })
    })?;

    if release.draft {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Unsupported,
            message: "最新 GitHub Release 为草稿版本，暂不可用".into(),
        }));
    }

    let latest_tag = release.tag_name.trim().to_string();
    let latest_semver = parse_semver(&latest_tag)?;
    let current_semver = parse_semver(crate::server_version())?;
    let update_available = latest_semver > current_semver;

    let release_notes = release.body.and_then(|b| {
        let trimmed = b.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.chars().take(MAX_RELEASE_NOTES_CHARS).collect())
        }
    });

    let release_url = release
        .html_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|u| validate_outbound_url(u, loopback_origin.as_ref()).ok())
        .map(|u| u.to_string());

    let (asset_name, asset_size, asset_download_url, archive_kind, platform_blocker) =
        match expected_asset_for_platform(&latest_tag) {
            None => (
                None,
                None,
                None,
                None,
                Some("当前服务器平台暂不支持自动更新，请从 GitHub Release 手动升级".into()),
            ),
            Some((expected_name, kind)) => {
                if let Some(asset) = release.assets.iter().find(|a| a.name == expected_name) {
                    let valid_url = validate_outbound_url(
                        &asset.browser_download_url,
                        loopback_origin.as_ref(),
                    )?;
                    (
                        Some(asset.name.clone()),
                        Some(asset.size),
                        Some(valid_url.to_string()),
                        Some(kind),
                        None,
                    )
                } else {
                    (None, None, None, Some(kind), None)
                }
            }
        };

    let checksum_download_url = match release.assets.iter().find(|a| a.name == "SHA256SUMS.txt") {
        Some(asset) => {
            let valid_url =
                validate_outbound_url(&asset.browser_download_url, loopback_origin.as_ref())?;
            Some(valid_url.to_string())
        }
        None => None,
    };
    let checksum_available = checksum_download_url.is_some();

    let (paths_writable, writability_blocker) = match resolve_target_paths(cfg) {
        Ok((bin, web)) => check_targets_writable(&bin, web.as_deref()),
        Err(err) => (false, Some(err.0.message)),
    };

    Ok(CachedReleaseMeta {
        latest_version: latest_semver.to_string(),
        latest_tag,
        release_url,
        release_notes,
        published_at: release.published_at,
        asset_name,
        asset_size,
        asset_download_url,
        checksum_download_url,
        archive_kind,
        checksum_available,
        update_available,
        paths_writable,
        platform_blocker,
        writability_blocker,
    })
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, HttpApiError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: format!("读取上游响应失败: {}", e.without_url()),
        })
    })? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "上游响应内容超过大小限制".into(),
            }));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn download_and_hash_archive(
    mut resp: reqwest::Response,
    dest_path: &Path,
) -> Result<String, HttpApiError> {
    let mut file = tokio::fs::File::create(dest_path).await.map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "创建临时下载文件失败".into(),
        })
    })?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;

    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: format!("下载更新包失败: {}", e.without_url()),
        })
    })? {
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_ARCHIVE_BYTES {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包体积超过 256 MiB 安全上限".into(),
            }));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "写入临时更新包失败".into(),
            })
        })?;
    }

    file.flush().await.map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "刷新临时更新包失败".into(),
        })
    })?;
    file.sync_all().await.map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "同步临时更新包失败".into(),
        })
    })?;

    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn parse_sha256sums(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    for line in content.lines() {
        let trimmed = line.trim().trim_start_matches('\u{FEFF}').trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(rest) = parts.next() else {
            continue;
        };
        if hash_raw.len() != 64 || !hash_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let filename = rest.trim().trim_start_matches('*').trim_start_matches("./");
        if !filename.is_empty() {
            map.insert(filename.to_string(), hash_raw.to_ascii_lowercase());
        }
    }
    map
}

fn verify_sha256_hex(actual_hex: &str, expected_hex: &str) -> bool {
    let a = actual_hex.as_bytes();
    let b = expected_hex.as_bytes();
    a.len() == 64 && b.len() == 64 && bool::from(a.ct_eq(b))
}

fn sanitize_archive_rel_path(raw: &str) -> Result<PathBuf, HttpApiError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新包包含非法路径条目".into(),
        }));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新包不允许包含绝对路径条目".into(),
        }));
    }
    let normalized = raw.replace('\\', "/");
    let mut rel = PathBuf::new();
    for (idx, seg) in normalized.split('/').enumerate() {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包包含非法父级目录跳转（..）".into(),
            }));
        }
        if idx == 0 && seg.contains(':') {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包不允许包含驱动器盘符路径".into(),
            }));
        }
        rel.push(seg);
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HttpApiError(ApiError {
                    code: ApiErrorCode::InvalidInput,
                    message: "更新包包含非法路径组件".into(),
                }));
            }
        }
    }
    Ok(rel)
}

fn extract_tar_gz_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), HttpApiError> {
    let file = std::fs::File::open(archive_path).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "无法打开下载的 tar.gz 更新包".into(),
        })
    })?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let mut entry_count: usize = 0;
    let mut total_uncompressed: u64 = 0;

    let entries = archive.entries().map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新包 tar.gz 格式损坏".into(),
        })
    })?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包 tar.gz 条目读取失败".into(),
            })
        })?;
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包条目数量超过安全上限".into(),
            }));
        }

        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink()
            || entry_type.is_hard_link()
            || (!entry_type.is_file() && !entry_type.is_dir())
        {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包包含不允许的符号链接、硬链接或特殊设备条目".into(),
            }));
        }

        let raw_path = entry
            .path()
            .map_err(|_| {
                HttpApiError(ApiError {
                    code: ApiErrorCode::InvalidInput,
                    message: "更新包包含无效路径编码".into(),
                })
            })?
            .to_string_lossy()
            .into_owned();
        let rel = sanitize_archive_rel_path(&raw_path)?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dest_dir.join(&rel);

        if entry_type.is_dir() {
            std::fs::create_dir_all(&target).map_err(|_| {
                HttpApiError(ApiError {
                    code: ApiErrorCode::Internal,
                    message: "解压创建目录失败".into(),
                })
            })?;
            continue;
        }

        let declared_size = entry.header().size().unwrap_or(0);
        if total_uncompressed.saturating_add(declared_size) > MAX_UNCOMPRESSED_BYTES {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包解压总大小超过 512 MiB 安全上限".into(),
            }));
        }

        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| {
                HttpApiError(ApiError {
                    code: ApiErrorCode::Internal,
                    message: "解压创建父目录失败".into(),
                })
            })?;
        }

        let remaining = MAX_UNCOMPRESSED_BYTES - total_uncompressed;
        let mut out = std::fs::File::create(&target).map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "解压写入文件失败".into(),
            })
        })?;
        let mut limited = (&mut entry).take(remaining.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out).map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包文件内容损坏".into(),
            })
        })?;
        total_uncompressed = total_uncompressed.saturating_add(copied);
        if total_uncompressed > MAX_UNCOMPRESSED_BYTES {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包解压总大小超过 512 MiB 安全上限".into(),
            }));
        }
        let _ = out.sync_all();

        #[cfg(unix)]
        if let Ok(mode) = entry.header().mode() {
            use std::os::unix::fs::PermissionsExt;
            let perm = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(perm));
        }
    }

    Ok(())
}

fn extract_zip_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), HttpApiError> {
    let file = std::fs::File::open(archive_path).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "无法打开下载的 zip 更新包".into(),
        })
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新包 zip 格式损坏".into(),
        })
    })?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新包条目数量超过安全上限".into(),
        }));
    }

    let mut total_uncompressed: u64 = 0;
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包 zip 条目读取失败".into(),
            })
        })?;

        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包包含不允许的符号链接条目".into(),
            }));
        }

        if entry.enclosed_name().is_none() {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包包含非法路径条目".into(),
            }));
        }

        let rel = sanitize_archive_rel_path(entry.name())?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dest_dir.join(&rel);

        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|_| {
                HttpApiError(ApiError {
                    code: ApiErrorCode::Internal,
                    message: "解压创建目录失败".into(),
                })
            })?;
            continue;
        }

        if total_uncompressed.saturating_add(entry.size()) > MAX_UNCOMPRESSED_BYTES {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包解压总大小超过 512 MiB 安全上限".into(),
            }));
        }

        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| {
                HttpApiError(ApiError {
                    code: ApiErrorCode::Internal,
                    message: "解压创建父目录失败".into(),
                })
            })?;
        }

        let remaining = MAX_UNCOMPRESSED_BYTES - total_uncompressed;
        let mut out = std::fs::File::create(&target).map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "解压写入文件失败".into(),
            })
        })?;
        let mut limited = (&mut entry).take(remaining.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out).map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包文件内容损坏".into(),
            })
        })?;
        total_uncompressed = total_uncompressed.saturating_add(copied);
        if total_uncompressed > MAX_UNCOMPRESSED_BYTES {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包解压总大小超过 512 MiB 安全上限".into(),
            }));
        }
        let _ = out.sync_all();
    }

    Ok(())
}

struct ExtractedPayload {
    server_bin: PathBuf,
    sibling_bins: Vec<(String, PathBuf)>,
    web_dir: Option<PathBuf>,
}

fn is_non_empty_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_file() && m.len() > 0)
        .unwrap_or(false)
}

fn locate_extracted_payload(
    extract_dir: &Path,
    kind: ArchiveKind,
    require_web: bool,
) -> Result<ExtractedPayload, HttpApiError> {
    let mut candidate_roots = vec![extract_dir.to_path_buf()];
    if let Ok(read_dir) = std::fs::read_dir(extract_dir) {
        let mut subdirs: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();
        candidate_roots.extend(subdirs);
    }

    for root in candidate_roots {
        let (bin_dir, server_bin_path) = match kind {
            ArchiveKind::TarGz => {
                let b = root.join("bin");
                let s = b.join("om-server");
                (b, s)
            }
            ArchiveKind::Zip => {
                let direct = root.join("om-server.exe");
                if is_non_empty_regular_file(&direct) {
                    (root.clone(), direct)
                } else {
                    let b = root.join("bin");
                    let s = b.join("om-server.exe");
                    (b, s)
                }
            }
        };

        if !is_non_empty_regular_file(&server_bin_path) {
            continue;
        }

        let web_dir = root.join("web");
        let has_web = is_non_empty_regular_file(&web_dir.join("index.html"));
        if require_web && !has_web {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::InvalidInput,
                message: "更新包缺少必需的 web/index.html 静态资源".into(),
            }));
        }

        let mut sibling_bins = Vec::new();
        if kind == ArchiveKind::TarGz {
            for name in ["om-cli", "om-gateway", "om-gui-bridge"] {
                let candidate = bin_dir.join(name);
                if is_non_empty_regular_file(&candidate) {
                    sibling_bins.push((name.to_string(), candidate));
                }
            }
        }

        return Ok(ExtractedPayload {
            server_bin: server_bin_path,
            sibling_bins,
            web_dir: if has_web { Some(web_dir) } else { None },
        });
    }

    Err(HttpApiError(ApiError {
        code: ApiErrorCode::InvalidInput,
        message: "更新包中未找到有效的 om-server 可执行文件".into(),
    }))
}

fn copy_file_synced(src: &Path, dst: &Path, executable: bool) -> std::io::Result<()> {
    let mut reader = std::fs::File::open(src)?;
    let mut writer = {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(if executable { 0o755 } else { 0o644 });
        }
        #[cfg(not(unix))]
        let _ = executable;
        opts.open(dst)?
    };
    std::io::copy(&mut reader, &mut writer)?;
    writer.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn copy_dir_recursive_synced(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "refusing to copy symlink in web assets",
            ));
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive_synced(&entry.path(), &target)?;
        } else if file_type.is_file() {
            copy_file_synced(&entry.path(), &target, false)?;
        }
    }
    Ok(())
}

struct SwappedFile {
    target: PathBuf,
    backup: Option<PathBuf>,
}

fn rollback_files(swapped: &[SwappedFile]) {
    for item in swapped.iter().rev() {
        match &item.backup {
            Some(bak) => {
                if std::fs::rename(bak, &item.target).is_err() {
                    let _ = std::fs::remove_file(&item.target);
                    let _ = std::fs::rename(bak, &item.target);
                }
            }
            None => {
                let _ = std::fs::remove_file(&item.target);
            }
        }
    }
}

fn swap_one_binary(
    target: &Path,
    staged_src: &Path,
    label: &str,
    swap_id: &str,
    swapped: &mut Vec<SwappedFile>,
) -> Result<(), HttpApiError> {
    let parent = target.parent().ok_or_else(|| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "目标可执行文件缺少父目录".into(),
        })
    })?;
    let new_path = parent.join(format!(".{label}.new.{swap_id}"));
    let bak_path = parent.join(format!(".{label}.bak.{swap_id}"));

    if copy_file_synced(staged_src, &new_path, true).is_err() {
        let _ = std::fs::remove_file(&new_path);
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "写入新版本可执行文件失败，已保持原版本不变".into(),
        }));
    }

    let had_target = target.symlink_metadata().is_ok();
    let backup = if had_target {
        if std::fs::rename(target, &bak_path).is_err() {
            let _ = std::fs::remove_file(&new_path);
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "备份当前可执行文件失败，已中止更新".into(),
            }));
        }
        Some(bak_path)
    } else {
        None
    };

    if std::fs::rename(&new_path, target).is_err() {
        let _ = std::fs::remove_file(&new_path);
        if let Some(bak) = &backup {
            let _ = std::fs::rename(bak, target);
        }
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "替换服务端可执行文件失败，已回滚原版本".into(),
        }));
    }

    swapped.push(SwappedFile {
        target: target.to_path_buf(),
        backup,
    });
    Ok(())
}

fn perform_atomic_swap(
    target_bin: &Path,
    target_web_dir: Option<&Path>,
    payload: &ExtractedPayload,
) -> Result<(), HttpApiError> {
    let swap_id = uuid::Uuid::now_v7().simple().to_string();
    let bin_parent = target_bin.parent().ok_or_else(|| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "无法定位目标可执行文件目录".into(),
        })
    })?;

    let mut swapped_files: Vec<SwappedFile> = Vec::new();

    if let Err(err) = swap_one_binary(
        target_bin,
        &payload.server_bin,
        "om-server",
        &swap_id,
        &mut swapped_files,
    ) {
        rollback_files(&swapped_files);
        return Err(err);
    }

    for (name, staged_path) in &payload.sibling_bins {
        let sibling_target = bin_parent.join(name);
        if sibling_target.symlink_metadata().is_ok()
            && let Err(err) =
                swap_one_binary(&sibling_target, staged_path, name, &swap_id, &mut swapped_files)
        {
            rollback_files(&swapped_files);
            return Err(err);
        }
    }

    if let (Some(web_target), Some(staged_web)) = (target_web_dir, payload.web_dir.as_deref()) {
        let web_parent = web_target.parent().ok_or_else(|| {
            rollback_files(&swapped_files);
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "无法定位前端静态资源目录".into(),
            })
        })?;
        if !web_parent.is_dir() {
            rollback_files(&swapped_files);
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "前端静态资源上级目录不存在，已完整回滚".into(),
            }));
        }
        let web_new = web_parent.join(format!(".web.new.{swap_id}"));
        let web_bak = web_parent.join(format!(".web.bak.{swap_id}"));

        if copy_dir_recursive_synced(staged_web, &web_new).is_err() {
            let _ = std::fs::remove_dir_all(&web_new);
            rollback_files(&swapped_files);
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "暂存新版前端静态资源失败，已完整回滚".into(),
            }));
        }

        let had_web = web_target.symlink_metadata().is_ok();
        if had_web && std::fs::rename(web_target, &web_bak).is_err() {
            let _ = std::fs::remove_dir_all(&web_new);
            rollback_files(&swapped_files);
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "备份旧版前端静态资源失败，已完整回滚".into(),
            }));
        }

        if std::fs::rename(&web_new, web_target).is_err() {
            let _ = std::fs::remove_dir_all(&web_new);
            if had_web {
                let _ = std::fs::rename(&web_bak, web_target);
            }
            rollback_files(&swapped_files);
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "切换新版前端静态资源失败，已完整回滚".into(),
            }));
        }

        if had_web {
            let _ = std::fs::remove_dir_all(&web_bak);
        }
    }

    // Best-effort cleanup of binary backups (on Windows the currently-running .exe.bak
    // remains locked until process exit and is cleaned up on next startup).
    for item in &swapped_files {
        if let Some(bak) = &item.backup {
            let _ = std::fs::remove_file(bak);
        }
    }

    Ok(())
}

/// Best-effort cleanup of stale `.om-*.bak.*` backup files next to `exe_path` left over
/// from a previous self-update (primarily on Windows where running binaries stay locked
/// until exit).
pub fn cleanup_stale_backups_near(exe_path: &Path) {
    let Some(parent) = exe_path.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let is_update_bak = name_str.starts_with(".om-server.bak.")
            || name_str.starts_with(".om-cli.bak.")
            || name_str.starts_with(".om-gateway.bak.")
            || name_str.starts_with(".om-gui-bridge.bak.");
        if is_update_bak && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Best-effort startup cleanup for `current_exe()` and `OM_UPDATE_TARGET_BIN` (if set).
pub fn cleanup_stale_update_backups() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_stale_backups_near(&exe);
    }
    if let Some(raw) = std::env::var_os("OM_UPDATE_TARGET_BIN")
        && !raw.is_empty()
    {
        cleanup_stale_backups_near(Path::new(&raw));
    }
}

// ------------------------------------------------------------------ Axum handlers

pub(super) async fn get_status(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
) -> ApiResult<Json<ServerUpdateInfo>> {
    gw.auth.require(&principal, Action::ViewSessions)?;
    let rt = gw.update.runtime.lock().await;
    Ok(Json(build_server_update_info(
        &rt,
        principal.can(Action::ManageSpace),
    )))
}

pub(super) async fn check_update(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
) -> ApiResult<Json<ServerUpdateInfo>> {
    gw.auth.require(&principal, Action::ViewSessions)?;

    if gw.update.in_flight.load(Ordering::SeqCst) {
        let rt = gw.update.runtime.lock().await;
        return Ok(Json(build_server_update_info(
            &rt,
            principal.can(Action::ManageSpace),
        )));
    }
    {
        let rt = gw.update.runtime.lock().await;
        if matches!(
            rt.state,
            ServerUpdateState::RestartRequired | ServerUpdateState::Restarting
        ) {
            return Ok(Json(build_server_update_info(
                &rt,
                principal.can(Action::ManageSpace),
            )));
        }
    }

    let cfg = gw.update.effective_config();
    match fetch_and_evaluate_latest(&cfg).await {
        Ok(meta) => {
            let mut rt = gw.update.runtime.lock().await;
            rt.state = if meta.update_available {
                ServerUpdateState::UpdateAvailable
            } else {
                ServerUpdateState::UpToDate
            };
            rt.target_version = if meta.update_available {
                Some(meta.latest_version.clone())
            } else {
                None
            };
            rt.cached = Some(meta);
            rt.error = None;
            rt.checked_at = now_ms();
            Ok(Json(build_server_update_info(
                &rt,
                principal.can(Action::ManageSpace),
            )))
        }
        Err(err) => {
            let mut rt = gw.update.runtime.lock().await;
            rt.state = ServerUpdateState::Failed;
            rt.error = Some(err.0.message.clone());
            rt.checked_at = now_ms();
            Err(err)
        }
    }
}

pub(super) async fn apply_update(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Json(req): Json<ApplyServerUpdateRequest>,
) -> ApiResult<(StatusCode, Json<ApplyServerUpdateResponse>)> {
    gw.auth.require(&principal, Action::ManageSpace)?;

    let Some(_guard) = InFlightGuard::try_acquire(&gw.update.in_flight) else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Conflict,
            message: "服务端更新正在进行中，请勿重复提交".into(),
        }));
    };

    let cfg = gw.update.effective_config();

    // Determine target release metadata (re-checking fresh if never checked or previously failed/up-to-date).
    let cached = {
        let rt = gw.update.runtime.lock().await;
        if matches!(
            rt.state,
            ServerUpdateState::RestartRequired | ServerUpdateState::Restarting
        ) {
            return Err(HttpApiError(ApiError {
                code: ApiErrorCode::Conflict,
                message: "更新已就绪，请等待服务端重启生效".into(),
            }));
        }
        if rt.state == ServerUpdateState::UpdateAvailable {
            rt.cached.clone()
        } else {
            None
        }
    };

    let meta = match cached {
        Some(m) if m.update_available => m,
        _ => {
            let fresh = fetch_and_evaluate_latest(&cfg).await.map_err(|err| {
                // Record check failure in runtime if we had to fetch fresh.
                err
            });
            match fresh {
                Ok(m) => {
                    let mut rt = gw.update.runtime.lock().await;
                    rt.state = if m.update_available {
                        ServerUpdateState::UpdateAvailable
                    } else {
                        ServerUpdateState::UpToDate
                    };
                    rt.target_version = if m.update_available {
                        Some(m.latest_version.clone())
                    } else {
                        None
                    };
                    rt.cached = Some(m.clone());
                    rt.error = None;
                    rt.checked_at = now_ms();
                    m
                }
                Err(err) => {
                    let mut rt = gw.update.runtime.lock().await;
                    rt.state = ServerUpdateState::Failed;
                    rt.error = Some(err.0.message.clone());
                    rt.checked_at = now_ms();
                    return Err(err);
                }
            }
        }
    };

    if !meta.update_available {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Conflict,
            message: "当前已是最新版本".into(),
        }));
    }

    let (Some(asset_name), Some(asset_url), Some(archive_kind)) = (
        meta.asset_name.as_deref(),
        meta.asset_download_url.as_deref(),
        meta.archive_kind,
    ) else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Unsupported,
            message: meta
                .platform_blocker
                .unwrap_or_else(|| "当前平台缺少可用的自动化更新产物".into()),
        }));
    };

    let Some(checksum_url) = meta.checksum_download_url.as_deref() else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Unsupported,
            message: "该 Release 缺少 SHA256SUMS.txt 校验文件，无法执行自动更新".into(),
        }));
    };

    let (target_bin, target_web_dir) = resolve_target_paths(&cfg)?;
    let (writable, writability_msg) = check_targets_writable(&target_bin, target_web_dir.as_deref());
    if !writable {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::Unsupported,
            message: writability_msg
                .unwrap_or_else(|| "目标安装目录不可写，无法执行自动更新".into()),
        }));
    }

    let bin_parent = target_bin.parent().ok_or_else(|| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "无法解析目标可执行文件目录".into(),
        })
    })?;

    let previous_version = crate::server_version().to_string();
    let target_version = meta.latest_version.clone();
    let target_tag = meta.latest_tag.clone();

    {
        let mut rt = gw.update.runtime.lock().await;
        rt.state = ServerUpdateState::Updating;
        rt.target_version = Some(target_version.clone());
        rt.error = None;
    }

    let _ = gw
        .app
        .orchestrator
        .db()
        .audit(
            Some(principal.member_id.clone()),
            "system.server_update_started",
            "system/server",
            serde_json::json!({
                "previous_version": previous_version,
                "target_version": target_version,
                "target_tag": target_tag,
                "asset_name": asset_name,
                "defer_restart": req.defer_restart,
            }),
        )
        .await;

    let result = execute_download_verify_swap(
        &cfg,
        bin_parent,
        &target_bin,
        target_web_dir.as_deref(),
        asset_name,
        asset_url,
        checksum_url,
        archive_kind,
    )
    .await;

    match result {
        Ok(()) => {
            let final_state = if req.defer_restart {
                ServerUpdateState::RestartRequired
            } else {
                ServerUpdateState::Restarting
            };
            {
                let mut rt = gw.update.runtime.lock().await;
                rt.state = final_state;
                rt.target_version = Some(target_version.clone());
                rt.error = None;
            }
            let _ = gw
                .app
                .orchestrator
                .db()
                .audit(
                    Some(principal.member_id.clone()),
                    "system.server_updated",
                    "system/server",
                    serde_json::json!({
                        "previous_version": previous_version,
                        "target_version": target_version,
                        "target_tag": target_tag,
                        "defer_restart": req.defer_restart,
                    }),
                )
                .await;

            if !req.defer_restart
                && let Some(tx) = gw.update.restart_tx.clone()
            {
                let target_bin_for_restart = target_bin.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(RESTART_FLUSH_DELAY).await;
                    let _ = tx.send(Some(target_bin_for_restart));
                });
            }

            let status = if req.defer_restart {
                StatusCode::OK
            } else {
                StatusCode::ACCEPTED
            };
            let message = if req.defer_restart {
                format!("服务端已更新至 {target_tag}，等待桌面端重启生效")
            } else {
                format!("服务端已更新至 {target_tag}，正在优雅重启恢复")
            };

            Ok((
                status,
                Json(ApplyServerUpdateResponse {
                    state: final_state,
                    previous_version,
                    target_version,
                    target_tag,
                    restart_required: true,
                    self_restarting: !req.defer_restart,
                    message,
                }),
            ))
        }
        Err(err) => {
            {
                let mut rt = gw.update.runtime.lock().await;
                rt.state = ServerUpdateState::Failed;
                rt.error = Some(err.0.message.clone());
                rt.checked_at = now_ms();
            }
            let _ = gw
                .app
                .orchestrator
                .db()
                .audit(
                    Some(principal.member_id.clone()),
                    "system.server_update_failed",
                    "system/server",
                    serde_json::json!({
                        "previous_version": previous_version,
                        "target_version": target_version,
                        "target_tag": target_tag,
                        "error": err.0.message,
                    }),
                )
                .await;
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_download_verify_swap(
    cfg: &UpdateConfig,
    bin_parent: &Path,
    target_bin: &Path,
    target_web_dir: Option<&Path>,
    asset_name: &str,
    asset_url: &str,
    checksum_url: &str,
    archive_kind: ArchiveKind,
) -> Result<(), HttpApiError> {
    let (api_base_url, loopback_origin) = parse_api_base(&cfg.github_api_url)?;
    let client = build_http_client()?;

    // 1. Download SHA256SUMS.txt (never send GitHub token to asset/redirect hosts)
    let checksum_resp = send_get_with_validated_redirects(
        &client,
        checksum_url,
        None,
        None,
        &api_base_url,
        loopback_origin.as_ref(),
        METADATA_TIMEOUT,
    )
    .await?;
    if !checksum_resp.status().is_success() {
        return Err(map_github_error_status(checksum_resp.status()));
    }
    let checksum_bytes = read_bounded_bytes(checksum_resp, MAX_CHECKSUM_BYTES).await?;
    let checksum_text = std::str::from_utf8(&checksum_bytes).map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "SHA256SUMS.txt 编码无效".into(),
        })
    })?;
    let checksums = parse_sha256sums(checksum_text);
    let Some(expected_hash) = checksums.get(asset_name).cloned() else {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: format!("SHA256SUMS.txt 中缺少 `{asset_name}` 的校验和"),
        }));
    };

    // 2. Create same-filesystem staging dir & download archive
    let staging = tempfile::Builder::new()
        .prefix(".om-update-")
        .tempdir_in(bin_parent)
        .map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "创建同文件系统暂存目录失败".into(),
            })
        })?;
    let archive_path = staging.path().join(asset_name);

    let archive_resp = send_get_with_validated_redirects(
        &client,
        asset_url,
        None,
        None,
        &api_base_url,
        loopback_origin.as_ref(),
        DOWNLOAD_TIMEOUT,
    )
    .await?;
    if !archive_resp.status().is_success() {
        return Err(map_github_error_status(archive_resp.status()));
    }
    let actual_hash = download_and_hash_archive(archive_resp, &archive_path).await?;
    if !verify_sha256_hex(&actual_hash, &expected_hash) {
        return Err(HttpApiError(ApiError {
            code: ApiErrorCode::InvalidInput,
            message: "更新包 SHA-256 校验失败，已中止更新".into(),
        }));
    }

    // 3. Extract safely & validate payload in a blocking task
    let extract_dir = staging.path().join("extracted");
    let require_web = target_web_dir.is_some();
    let target_bin_owned = target_bin.to_path_buf();
    let target_web_owned = target_web_dir.map(Path::to_path_buf);

    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&extract_dir).map_err(|_| {
            HttpApiError(ApiError {
                code: ApiErrorCode::Internal,
                message: "创建解压目录失败".into(),
            })
        })?;
        match archive_kind {
            ArchiveKind::TarGz => extract_tar_gz_safe(&archive_path, &extract_dir)?,
            ArchiveKind::Zip => extract_zip_safe(&archive_path, &extract_dir)?,
        }
        let payload = locate_extracted_payload(&extract_dir, archive_kind, require_web)?;
        perform_atomic_swap(&target_bin_owned, target_web_owned.as_deref(), &payload)
    })
    .await
    .map_err(|_| {
        HttpApiError(ApiError {
            code: ApiErrorCode::Internal,
            message: "更新执行任务异常中断".into(),
        })
    })??;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::header;
    use axum::response::{IntoResponse as _, Redirect};
    use axum::routing::get;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write as _;
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn sha256_hex_bytes(data: &[u8]) -> String {
        hex_lower(&Sha256::digest(data))
    }

    fn build_valid_tar_gz(bin_bytes: &[u8], web_html: Option<&str>) -> Vec<u8> {
        let enc = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(enc);

        let mut append_file = |path: &str, data: &[u8], mode: u32| {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(mode);
            hdr.set_cksum();
            builder.append_data(&mut hdr, path, data).unwrap();
        };

        append_file("openmirasim-v9.9.9-linux-x86_64/bin/om-server", bin_bytes, 0o755);
        append_file("openmirasim-v9.9.9-linux-x86_64/bin/om-cli", b"cli-new", 0o755);
        if let Some(html) = web_html {
            append_file(
                "openmirasim-v9.9.9-linux-x86_64/web/index.html",
                html.as_bytes(),
                0o644,
            );
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn build_valid_zip(bin_bytes: &[u8], web_html: Option<&str>) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            zip.start_file("om-server.exe", opts).unwrap();
            zip.write_all(bin_bytes).unwrap();
            if let Some(html) = web_html {
                zip.start_file("web/index.html", opts).unwrap();
                zip.write_all(html.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn parse_sha256sums_supports_standard_and_binary_prefixes() {
        let h1 = "a".repeat(64);
        let h2 = "B".repeat(64);
        let content = format!(
            "# comment\n{h1}  openmirasim-v1.0.0-linux-x86_64.tar.gz\n{h2} *./OpenMirasim-v1.0.0-windows-x64-portable.zip\n"
        );
        let map = parse_sha256sums(&content);
        assert_eq!(
            map.get("openmirasim-v1.0.0-linux-x86_64.tar.gz"),
            Some(&h1)
        );
        assert_eq!(
            map.get("OpenMirasim-v1.0.0-windows-x64-portable.zip"),
            Some(&"b".repeat(64))
        );

        let bom_content = format!("\u{FEFF}{h1}  openmirasim-v1.0.0-linux-x86_64.tar.gz\r\n");
        let bom_map = parse_sha256sums(&bom_content);
        assert_eq!(
            bom_map.get("openmirasim-v1.0.0-linux-x86_64.tar.gz"),
            Some(&h1)
        );
    }

    #[test]
    fn ssrf_and_redirect_validation_rules() {
        // Production allowlist
        assert!(validate_outbound_url("https://api.github.com/repos/a/b", None).is_ok());
        assert!(validate_outbound_url("https://objects.githubusercontent.com/abc", None).is_ok());
        assert!(validate_outbound_url("https://release-assets.githubusercontent.com/x", None).is_ok());

        // Reject HTTP / non-GitHub / private IPs / metadata / embedded creds
        assert!(validate_outbound_url("http://github.com/a/b", None).is_err());
        assert!(validate_outbound_url("https://evil.example.com/a", None).is_err());
        assert!(validate_outbound_url("https://169.254.169.254/latest", None).is_err());
        assert!(validate_outbound_url("http://127.0.0.1:8080/a", None).is_err());
        assert!(validate_outbound_url("https://user:pass@github.com/a", None).is_err());

        // Loopback override only permits its own origin
        let origin = LoopbackOrigin {
            scheme: "http".into(),
            host: "127.0.0.1".into(),
            port: 18080,
        };
        assert!(validate_outbound_url("http://127.0.0.1:18080/asset.zip", Some(&origin)).is_ok());
        assert!(validate_outbound_url("http://127.0.0.1:18081/asset.zip", Some(&origin)).is_err());
        assert!(validate_outbound_url("http://10.0.0.1:18080/asset.zip", Some(&origin)).is_err());
        assert!(validate_outbound_url("https://evil.example.com/asset.zip", Some(&origin)).is_err());
    }

    #[test]
    fn zip_slip_and_tar_slip_and_symlink_are_rejected() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Zip-slip (`../escape`)
        let zip_slip_path = dir.path().join("slip.zip");
        {
            let f = std::fs::File::create(&zip_slip_path).unwrap();
            let mut zip = zip::ZipWriter::new(f);
            zip.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"pwn").unwrap();
            zip.finish().unwrap();
        }
        let out1 = dir.path().join("out1");
        std::fs::create_dir_all(&out1).unwrap();
        assert!(extract_zip_safe(&zip_slip_path, &out1).is_err());
        assert!(!dir.path().join("escape.txt").exists());

        // 2. Tar-slip (`../escape`)
        let tar_slip_path = dir.path().join("slip.tar.gz");
        {
            let f = std::fs::File::create(&tar_slip_path).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(3);
            hdr.set_cksum();
            // Write raw header bytes to bypass tar crate's builder path check.
            let name = b"../../escape.txt";
            hdr.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name);
            hdr.set_cksum();
            builder.append(&hdr, &b"pwn"[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let out2 = dir.path().join("out2");
        std::fs::create_dir_all(&out2).unwrap();
        assert!(extract_tar_gz_safe(&tar_slip_path, &out2).is_err());
        assert!(!dir.path().join("escape.txt").exists());

        // 3. Tar symlink
        let tar_sym_path = dir.path().join("sym.tar.gz");
        {
            let f = std::fs::File::create(&tar_sym_path).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(tar::EntryType::Symlink);
            hdr.set_size(0);
            hdr.set_link_name("/etc/passwd").unwrap();
            builder
                .append_link(&mut hdr, "bin/om-server", "/etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let out3 = dir.path().join("out3");
        std::fs::create_dir_all(&out3).unwrap();
        assert!(extract_tar_gz_safe(&tar_sym_path, &out3).is_err());
    }

    #[test]
    fn tar_and_zip_payload_extraction_and_atomic_swap_with_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&web_dir).unwrap();

        let target_bin = bin_dir.join("om-server");
        let sibling_cli = bin_dir.join("om-cli");
        std::fs::write(&target_bin, b"old-server").unwrap();
        std::fs::write(&sibling_cli, b"old-cli").unwrap();
        std::fs::write(web_dir.join("index.html"), b"old-web").unwrap();

        // Extract valid tar.gz and swap
        let tgz_bytes = build_valid_tar_gz(b"new-server", Some("new-web"));
        let tgz_path = dir.path().join("pkg.tar.gz");
        std::fs::write(&tgz_path, &tgz_bytes).unwrap();
        let ex1 = dir.path().join("ex1");
        std::fs::create_dir_all(&ex1).unwrap();
        extract_tar_gz_safe(&tgz_path, &ex1).unwrap();
        let payload1 = locate_extracted_payload(&ex1, ArchiveKind::TarGz, true).unwrap();
        perform_atomic_swap(&target_bin, Some(&web_dir), &payload1).unwrap();
        assert_eq!(std::fs::read(&target_bin).unwrap(), b"new-server");
        assert_eq!(std::fs::read(&sibling_cli).unwrap(), b"cli-new");
        assert_eq!(std::fs::read(web_dir.join("index.html")).unwrap(), b"new-web");

        // Extract valid zip and swap when web_dir did NOT exist beforehand
        let zip_bytes = build_valid_zip(b"zip-server", Some("zip-web"));
        let zip_path = dir.path().join("pkg.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();
        let ex2 = dir.path().join("ex2");
        std::fs::create_dir_all(&ex2).unwrap();
        extract_zip_safe(&zip_path, &ex2).unwrap();
        let payload2 = locate_extracted_payload(&ex2, ArchiveKind::Zip, true).unwrap();
        let fresh_web = dir.path().join("fresh_web");
        assert!(!fresh_web.exists());
        perform_atomic_swap(&target_bin, Some(&fresh_web), &payload2).unwrap();
        assert_eq!(std::fs::read(&target_bin).unwrap(), b"zip-server");
        assert_eq!(std::fs::read(fresh_web.join("index.html")).unwrap(), b"zip-web");

        // Rollback when web swap fails (e.g. target_web_dir parent does not exist)
        let bad_web = dir.path().join("nonexistent-parent").join("web");
        let err = perform_atomic_swap(&target_bin, Some(&bad_web), &payload1);
        assert!(err.is_err());
        assert_eq!(
            std::fs::read(&target_bin).unwrap(),
            b"zip-server",
            "binary must be rolled back when web swap fails"
        );
    }

    #[test]
    fn cleanup_stale_backups_removes_only_bak_files() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("om-server.exe");
        let bak1 = dir.path().join(".om-server.bak.123");
        let bak2 = dir.path().join(".om-cli.bak.456");
        let keep = dir.path().join("other.txt");
        std::fs::write(&exe, b"bin").unwrap();
        std::fs::write(&bak1, b"bak1").unwrap();
        std::fs::write(&bak2, b"bak2").unwrap();
        std::fs::write(&keep, b"keep").unwrap();

        cleanup_stale_backups_near(&exe);
        assert!(exe.exists());
        assert!(keep.exists());
        assert!(!bak1.exists());
        assert!(!bak2.exists());
    }

    #[tokio::test]
    async fn redirect_strips_github_token_and_rejects_disallowed_redirect_target() {
        let tag = "v9.9.9";
        let (asset_name, _) = expected_asset_for_platform(tag).unwrap();
        let archive_bytes = match std::env::consts::OS {
            "windows" => build_valid_zip(b"updated-bin", Some("updated-web")),
            _ => build_valid_tar_gz(b"updated-bin", Some("updated-web")),
        };
        let checksum_txt = format!("{}  {asset_name}\n", sha256_hex_bytes(&archive_bytes));

        let seen_asset_auth = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let seen_clone = seen_asset_auth.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let router = Router::new()
            .route(
                "/download/redirect-ok",
                get(|| async { Redirect::temporary("/download/final") }),
            )
            .route(
                "/download/final",
                get(move |headers: axum::http::HeaderMap| {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    seen_clone.lock().unwrap().push(auth);
                    async move { archive_bytes.clone() }
                }),
            )
            .route(
                "/download/redirect-evil",
                get(|| async { Redirect::temporary("https://evil.example.com/payload.zip") }),
            )
            .route(
                "/download/checksum",
                get(move || async move { checksum_txt.clone() }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let (api_base_url, loopback_origin) = parse_api_base(&base_url).unwrap();
        let client = build_http_client().unwrap();

        // 1. Metadata call sends token only to hop 0 api_base_url
        let resp = send_get_with_validated_redirects(
            &client,
            &format!("{base_url}/download/redirect-ok"),
            None,
            Some("secret-token-should-not-redirect"),
            &api_base_url,
            loopback_origin.as_ref(),
            METADATA_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(seen_asset_auth.lock().unwrap().as_slice(), &[None]);

        // 2. Redirect to external non-GitHub domain is blocked
        let err = send_get_with_validated_redirects(
            &client,
            &format!("{base_url}/download/redirect-evil"),
            None,
            None,
            &api_base_url,
            loopback_origin.as_ref(),
            METADATA_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ApiErrorCode::InvalidInput);
    }

    async fn make_test_router(
        dir: &Path,
        cfg: UpdateConfig,
        restart_tx: Option<RestartSender>,
    ) -> (Router, crate::db::Db, om_core::ids::SpaceId, String, String) {
        let db = crate::db::Db::open(dir.join("test.db")).unwrap();
        let space_id = db.ensure_space("default").await.unwrap();
        let auth = crate::auth::Auth::new(db.clone());
        let (_owner, owner_tok) = auth
            .bootstrap_owner(&space_id, "Owner", "owner-tok")
            .await
            .unwrap()
            .unwrap();
        let owner_p = auth.authenticate(&owner_tok.secret).await.unwrap();
        let admin = auth
            .add_member(&owner_p, "Admin", om_core::auth::Role::Admin)
            .await
            .unwrap();
        let admin_tok = auth
            .issue_token(&owner_p, &admin.id, "admin-tok", None)
            .await
            .unwrap();

        let registry = crate::harness::HarnessRegistry::new();
        let orchestrator = crate::orchestrator::Orchestrator::new(
            db.clone(),
            registry,
            crate::orchestrator::OrchestratorConfig {
                allow_direct_sandbox: true,
                ..Default::default()
            },
        );
        let app_state = super::super::AppState {
            orchestrator,
            config: super::super::ApiConfig {
                auth_token: String::new(),
                default_space_id: space_id.clone(),
                static_dir: cfg.target_web_dir.clone(),
                allow_cors_origin: None,
            },
        };
        let router = super::super::build_test_router_with_update(
            app_state,
            UpdateService::with_config(cfg, restart_tx),
        );
        (router, db, space_id, owner_tok.secret, admin_tok.secret)
    }

    fn auth_req(
        token: &str,
        method: &str,
        uri: &str,
        body: Option<String>,
    ) -> axum::http::Request<axum::body::Body> {
        let mut b = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        if body.is_some() {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        b.body(
            body.map(axum::body::Body::from)
                .unwrap_or_else(axum::body::Body::empty),
        )
        .unwrap()
    }

    async fn read_body_json<T: serde::de::DeserializeOwned>(res: axum::response::Response) -> T {
        let bytes = axum::body::to_bytes(res.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn test_archive_for_current_platform(bin_bytes: &[u8], web_html: Option<&str>) -> Vec<u8> {
        match std::env::consts::OS {
            "windows" => build_valid_zip(bin_bytes, web_html),
            _ => build_valid_tar_gz(bin_bytes, web_html),
        }
    }

    #[tokio::test]
    async fn end_to_end_check_rbac_checksum_failure_and_apply_with_defer_and_self_restart() {
        use tower::ServiceExt as _;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&web_dir).unwrap();
        let target_bin = bin_dir.join(if cfg!(windows) {
            "om-server.exe"
        } else {
            "om-server"
        });
        std::fs::write(&target_bin, b"v0.1.0-old-binary").unwrap();
        std::fs::write(web_dir.join("index.html"), b"old-index").unwrap();

        let tag = "v9.9.9";
        let (asset_name, _) = expected_asset_for_platform(tag).unwrap();
        let good_archive = test_archive_for_current_platform(b"v9.9.9-new-binary", Some("new-index"));
        let good_sha = sha256_hex_bytes(&good_archive);

        let mode = Arc::new(std::sync::Mutex::new("good"));
        let mode_clone = mode.clone();
        let seen_api_auth = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let seen_api_auth_c = seen_api_auth.clone();
        let seen_dl_auth = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let seen_dl_auth_c = seen_dl_auth.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let base_for_handler = base_url.clone();
        let asset_name_c = asset_name.clone();
        let archive_len = good_archive.len();

        let mock_gh = Router::new()
            .route(
                "/repos/SQMY-dor/openmirasim/releases/latest",
                get(move |headers: axum::http::HeaderMap| {
                    let m = *mode_clone.lock().unwrap();
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    seen_api_auth_c.lock().unwrap().push(auth);
                    let dl_base = base_for_handler.clone();
                    let aname = asset_name_c.clone();
                    let alen = archive_len;
                    async move {
                        match m {
                            "rate_limit" => (
                                StatusCode::FORBIDDEN,
                                axum::Json(serde_json::json!({"message": "API rate limit exceeded"})),
                            )
                                .into_response(),
                            "not_found" => (
                                StatusCode::NOT_FOUND,
                                axum::Json(serde_json::json!({"message": "Not Found"})),
                            )
                                .into_response(),
                            "draft" => axum::Json(serde_json::json!({
                                "tag_name": "v9.9.9",
                                "draft": true,
                                "assets": []
                            }))
                            .into_response(),
                            "up_to_date" => axum::Json(serde_json::json!({
                                "tag_name": format!("v{}", crate::server_version()),
                                "assets": []
                            }))
                            .into_response(),
                            _ => axum::Json(serde_json::json!({
                                "tag_name": "v9.9.9",
                                "html_url": format!("{dl_base}/releases/tag/v9.9.9"),
                                "body": "Release notes",
                                "published_at": "2026-12-17T15:30:00Z",
                                "draft": false,
                                "prerelease": false,
                                "assets": [
                                    {
                                        "name": aname,
                                        "size": alen,
                                        "browser_download_url": format!("{dl_base}/dl/archive")
                                    },
                                    {
                                        "name": "SHA256SUMS.txt",
                                        "size": 128,
                                        "browser_download_url": format!("{dl_base}/dl/sums")
                                    }
                                ]
                            }))
                            .into_response(),
                        }
                    }
                }),
            )
            .route(
                "/dl/archive",
                get({
                    let archive = good_archive.clone();
                    move |headers: axum::http::HeaderMap| {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        seen_dl_auth_c.lock().unwrap().push(auth);
                        let archive = archive.clone();
                        async move { archive }
                    }
                }),
            )
            .route(
                "/dl/sums",
                get({
                    let mode_c = mode.clone();
                    let aname = asset_name.clone();
                    move || {
                        let m = *mode_c.lock().unwrap();
                        let aname = aname.clone();
                        let sha = good_sha.clone();
                        async move {
                            if m == "bad_sum" {
                                format!("{}  {aname}\n", "0".repeat(64))
                            } else {
                                format!("{sha}  {aname}\n")
                            }
                        }
                    }
                }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_gh).await;
        });

        let (restart_tx, mut restart_rx) = tokio::sync::watch::channel::<Option<PathBuf>>(None);
        let cfg = UpdateConfig {
            github_repo: DEFAULT_GITHUB_REPO.into(),
            github_api_url: base_url.clone(),
            github_token: Some("ghp_super_secret_token".into()),
            target_bin: Some(target_bin.clone()),
            target_web_dir: Some(web_dir.clone()),
        };
        let (router, db, space_id, owner_tok, admin_tok) =
            make_test_router(dir.path(), cfg.clone(), Some(restart_tx.clone())).await;

        // 1. Initial status before check
        let res = router
            .clone()
            .oneshot(auth_req(&admin_tok, "GET", "/api/v1/system/update/status", None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let st: ServerUpdateInfo = read_body_json(res).await;
        assert_eq!(st.state, ServerUpdateState::UpToDate);
        assert_eq!(st.checked_at, 0);
        assert!(!st.can_apply);

        // 2. Upstream 403 rate-limit maps to 429 LimitExceeded and sets state=Failed
        *mode.lock().unwrap() = "rate_limit";
        let res = router
            .clone()
            .oneshot(auth_req(&owner_tok, "POST", "/api/v1/system/update/check", None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
        let err: ApiError = read_body_json(res).await;
        assert_eq!(err.code, ApiErrorCode::LimitExceeded);

        let res = router
            .clone()
            .oneshot(auth_req(&owner_tok, "GET", "/api/v1/system/update/status", None))
            .await
            .unwrap();
        let st: ServerUpdateInfo = read_body_json(res).await;
        assert_eq!(st.state, ServerUpdateState::Failed);
        assert!(st.error.is_some());

        // 3. Draft release is rejected with 422
        *mode.lock().unwrap() = "draft";
        let res = router
            .clone()
            .oneshot(auth_req(&owner_tok, "POST", "/api/v1/system/update/check", None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // 4. Good release: Admin sees update_available=true, can_apply=false; Owner sees can_apply=true
        *mode.lock().unwrap() = "good";
        let res = router
            .clone()
            .oneshot(auth_req(&admin_tok, "POST", "/api/v1/system/update/check", None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let info_admin: ServerUpdateInfo = read_body_json(res).await;
        assert_eq!(info_admin.state, ServerUpdateState::UpdateAvailable);
        assert!(info_admin.update_available);
        assert!(!info_admin.can_apply);

        let res = router
            .clone()
            .oneshot(auth_req(&owner_tok, "GET", "/api/v1/system/update/status", None))
            .await
            .unwrap();
        let info_owner: ServerUpdateInfo = read_body_json(res).await;
        assert!(info_owner.can_apply);
        assert_eq!(info_owner.latest_version.as_deref(), Some("9.9.9"));

        // 5. Non-Owner (Admin) calling /apply gets 403 Forbidden
        let res = router
            .clone()
            .oneshot(auth_req(
                &admin_tok,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":false}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        // 6. Checksum mismatch returns 400 InvalidInput and leaves live binary/web untouched
        *mode.lock().unwrap() = "bad_sum";
        let res = router
            .clone()
            .oneshot(auth_req(
                &owner_tok,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":true}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(std::fs::read(&target_bin).unwrap(), b"v0.1.0-old-binary");
        assert_eq!(std::fs::read(web_dir.join("index.html")).unwrap(), b"old-index");

        // 7. Successful apply with defer_restart=true -> 200 OK, RestartRequired, no restart signal
        *mode.lock().unwrap() = "good";
        let res = router
            .clone()
            .oneshot(auth_req(
                &owner_tok,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":true}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let apply_resp: ApplyServerUpdateResponse = read_body_json(res).await;
        assert_eq!(apply_resp.state, ServerUpdateState::RestartRequired);
        assert!(apply_resp.restart_required);
        assert!(!apply_resp.self_restarting);
        assert_eq!(std::fs::read(&target_bin).unwrap(), b"v9.9.9-new-binary");
        assert_eq!(std::fs::read(web_dir.join("index.html")).unwrap(), b"new-index");
        assert!(restart_rx.borrow().is_none());

        // Subsequent apply while RestartRequired returns 409 Conflict
        let res = router
            .clone()
            .oneshot(auth_req(
                &owner_tok,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":false}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);

        // Verify token was sent to API host and NEVER sent to asset download URLs
        assert!(
            seen_api_auth
                .lock()
                .unwrap()
                .iter()
                .all(|h| h.as_deref() == Some("Bearer ghp_super_secret_token"))
        );
        assert!(seen_dl_auth.lock().unwrap().iter().all(|h| h.is_none()));

        // Verify audit entries recorded
        let audits = db.list_audit(&space_id, None, 20).await.unwrap();
        let actions: Vec<&str> = audits.iter().map(|a| a.action.as_str()).collect();
        assert!(actions.contains(&"system.server_update_started"));
        assert!(actions.contains(&"system.server_update_failed"));
        assert!(actions.contains(&"system.server_updated"));

        // 8. Fresh router with defer_restart=false -> 202 Accepted, Restarting, fires restart_tx
        std::fs::write(&target_bin, b"v0.1.0-old-binary").unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let (router2, _, _, owner_tok2, _) =
            make_test_router(dir2.path(), cfg.clone(), Some(restart_tx)).await;
        let res = router2
            .oneshot(auth_req(
                &owner_tok2,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":false}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        let apply2: ApplyServerUpdateResponse = read_body_json(res).await;
        assert_eq!(apply2.state, ServerUpdateState::Restarting);
        assert!(apply2.self_restarting);

        tokio::time::timeout(Duration::from_secs(2), restart_rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restart_rx.borrow().as_deref(), Some(target_bin.as_path()));

        // 9. UpToDate apply -> 409 Conflict; NotFound -> 404; non-writable -> 422
        let dir3 = tempfile::tempdir().unwrap();
        let (router3, _, _, owner_tok3, _) =
            make_test_router(dir3.path(), cfg.clone(), None).await;
        *mode.lock().unwrap() = "not_found";
        let res = router3
            .clone()
            .oneshot(auth_req(&owner_tok3, "POST", "/api/v1/system/update/check", None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        *mode.lock().unwrap() = "up_to_date";
        let res = router3
            .oneshot(auth_req(
                &owner_tok3,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":true}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);

        *mode.lock().unwrap() = "good";
        let dir4 = tempfile::tempdir().unwrap();
        let non_writable_cfg = UpdateConfig {
            target_bin: Some(dir4.path().join("missing-dir").join("om-server")),
            target_web_dir: None,
            ..cfg
        };
        let (router4, _, _, owner_tok4, _) =
            make_test_router(dir4.path(), non_writable_cfg, None).await;
        let res = router4
            .oneshot(auth_req(
                &owner_tok4,
                "POST",
                "/api/v1/system/update/apply",
                Some(r#"{"defer_restart":true}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
