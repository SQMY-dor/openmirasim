//! A local `om-server` the desktop shell starts, configures, and supervises.
//!
//! The server runs as a child process, not inside the shell: a crash does not take the
//! window down, it upgrades on its own, and the same binary runs headless servers.
//!
//! - Supports both **loopback-only** (`127.0.0.1:<port>`) and **LAN Server Mode**
//!   (`0.0.0.0:<port>`, default `4939`) so other devices on the network (or remote devices
//!   via an optional `om-gateway` connection code) can connect directly to this desktop.
//! - On a new database it writes the first Owner's device token to a `0600` file
//!   (`OM_BOOTSTRAP_TOKEN_FILE`); the shell moves it into the OS keychain and deletes the
//!   file, so nobody ever types or sees the token.
//! - Its data lives under the app's data directory; optional gateway secrets live in the
//!   OS keychain rather than plaintext JSON.
//! - On exit the shell asks it to stop (SIGTERM on Unix) and kills it if it lingers.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write as _};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Profile id (and keychain entry) of the local server.
pub const LOCAL_PROFILE_ID: &str = "local";
/// Keychain entry storing the optional `OM_GATEWAY_SECRET` for the hosted local server.
pub const GATEWAY_SECRET_KEYCHAIN_ID: &str = "local_gateway_secret";
/// Default port when the desktop app runs as a local/LAN server.
pub const DEFAULT_SERVER_PORT: u16 = 4939;
/// The client-facing API version this shell speaks (`/healthz` `api`).
pub const SUPPORTED_API: u32 = 1;
/// Maximum number of local server log lines retained in memory.
pub const MAX_LOG_LINES: usize = 200;
const MAX_LOG_LINE_CHARS: usize = 1024;
const REDACT_PREFIXES: &[&str] = &["omt_", "omj_", "omag_"];
const READY_TIMEOUT: Duration = Duration::from_secs(45);
#[cfg(unix)]
const STOP_GRACE: Duration = Duration::from_secs(5);

fn default_server_port() -> u16 {
    DEFAULT_SERVER_PORT
}

fn default_space_name() -> String {
    "default".into()
}

fn default_true() -> bool {
    true
}

/// Network exposure mode for the embedded desktop `om-server`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BindMode {
    /// Listen only on `127.0.0.1` (this machine only).
    #[default]
    Loopback,
    /// Listen on `0.0.0.0` so LAN browsers and devices can connect directly.
    Lan,
}

/// Persisted non-secret configuration for the desktop-hosted `om-server`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServerConfig {
    #[serde(default)]
    pub bind_mode: BindMode,
    #[serde(default = "default_server_port")]
    pub port: u16,
    #[serde(default = "default_space_name")]
    pub space_name: String,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub allow_web_ui: bool,
    #[serde(default)]
    pub gateway_url: Option<String>,
    #[serde(default)]
    pub gateway_client_ticket: Option<String>,
}

impl Default for LocalServerConfig {
    fn default() -> Self {
        Self {
            bind_mode: BindMode::Loopback,
            port: DEFAULT_SERVER_PORT,
            space_name: default_space_name(),
            auto_start: false,
            allow_web_ui: true,
            gateway_url: None,
            gateway_client_ticket: None,
        }
    }
}

/// Config snapshot returned to the frontend (never exposes secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServerConfigPublic {
    pub bind_mode: BindMode,
    pub port: u16,
    pub space_name: String,
    pub auto_start: bool,
    pub allow_web_ui: bool,
    pub gateway_url: Option<String>,
    pub gateway_client_ticket: Option<String>,
    pub has_gateway_secret: bool,
    pub has_bundled_binary: bool,
}

impl LocalServerConfig {
    pub fn to_public(&self, has_gateway_secret: bool) -> LocalServerConfigPublic {
        LocalServerConfigPublic {
            bind_mode: self.bind_mode,
            port: self.port,
            space_name: self.space_name.clone(),
            auto_start: self.auto_start,
            allow_web_ui: self.allow_web_ui,
            gateway_url: self.gateway_url.clone(),
            gateway_client_ticket: self.gateway_client_ticket.clone(),
            has_gateway_secret,
            has_bundled_binary: server_binary().is_some(),
        }
    }

    pub fn normalized(mut self) -> Result<Self, String> {
        let space = self.space_name.trim().to_string();
        if space.chars().any(char::is_control) || space.len() > 64 {
            return Err("空间名称不能包含控制字符，且长度不能超过 64".into());
        }
        self.space_name = if space.is_empty() {
            default_space_name()
        } else {
            space
        };

        self.gateway_url = self
            .gateway_url
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty());
        if let Some(url) = &self.gateway_url
            && !(url.starts_with("wss://") || url.starts_with("ws://"))
        {
            return Err("中继网关地址必须以 wss://（或本地测试用 ws://）开头".into());
        }

        self.gateway_client_ticket = self
            .gateway_client_ticket
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        if let Some(ticket) = &self.gateway_client_ticket
            && (ticket.chars().any(char::is_control) || ticket.len() > 256)
        {
            return Err("网关客户端票据格式无效".into());
        }

        Ok(self)
    }

    pub fn bind_addr_string(&self) -> String {
        match self.bind_mode {
            BindMode::Loopback => format!("127.0.0.1:{}", self.port),
            BindMode::Lan => format!("0.0.0.0:{}", self.port),
        }
    }
}

/// Frontend payload for updating persisted local server settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveLocalServerConfigInput {
    pub bind_mode: BindMode,
    pub port: u16,
    #[serde(default = "default_space_name")]
    pub space_name: String,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub allow_web_ui: bool,
    #[serde(default)]
    pub gateway_url: Option<String>,
    #[serde(default)]
    pub gateway_client_ticket: Option<String>,
    /// Optional new gateway secret to persist in OS keychain.
    #[serde(default)]
    pub gateway_secret: Option<String>,
    /// Set to `true` to delete any stored gateway secret from OS keychain.
    #[serde(default)]
    pub clear_gateway_secret: bool,
}

impl SaveLocalServerConfigInput {
    pub fn into_config(self) -> Result<(LocalServerConfig, Option<String>, bool), String> {
        let secret = self
            .gateway_secret
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clear = self.clear_gateway_secret;
        let cfg = LocalServerConfig {
            bind_mode: self.bind_mode,
            port: self.port,
            space_name: self.space_name,
            auto_start: self.auto_start,
            allow_web_ui: self.allow_web_ui,
            gateway_url: self.gateway_url,
            gateway_client_ticket: self.gateway_client_ticket,
        }
        .normalized()?;
        Ok((cfg, secret, clear))
    }
}

/// Runtime options passed to [`LocalServer::start_with_options`].
#[derive(Debug, Clone, Default)]
pub struct LocalServerLaunchOptions {
    pub config: LocalServerConfig,
    pub gateway_secret: Option<String>,
    pub static_dir: Option<PathBuf>,
}

/// The `OM_READY` line's payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Ready {
    pub addr: String,
    pub version: String,
    pub api: u32,
    #[serde(default)]
    pub connect_code: Option<String>,
}

/// What the web UI gets back.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServerInfo {
    pub profile_id: String,
    /// Loopback URL the desktop shell itself connects to (`http://127.0.0.1:<port>`).
    pub server_url: String,
    /// Actual bound socket address reported by `om-server` (`127.0.0.1:4939` or `0.0.0.0:4939`).
    pub listen_addr: String,
    pub bind_mode: BindMode,
    pub port: u16,
    /// Reachable LAN HTTP URLs when `bind_mode == BindMode::Lan`.
    pub lan_urls: Vec<String>,
    /// Gateway `omc1.` connection code when a relay gateway is configured.
    pub connect_code: Option<String>,
    /// Whether `om-server` is serving the bundled Web UI static assets for browser clients.
    pub web_ui_enabled: bool,
    pub version: String,
    pub api: u32,
    /// The server speaks an API version this shell does not.
    pub needs_upgrade: bool,
}

/// Loads persisted local server settings, falling back to [`LocalServerConfig::default`].
pub fn load_config(path: &Path) -> LocalServerConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return LocalServerConfig::default();
    };
    serde_json::from_str::<LocalServerConfig>(&raw)
        .ok()
        .and_then(|c| c.normalized().ok())
        .unwrap_or_default()
}

/// Persists non-secret local server settings atomically (`0600` on Unix).
pub fn save_config(path: &Path, config: &LocalServerConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|e| format!("serialize local server config failed: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("write temp config failed: {e}"))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("flush temp config failed: {e}"))?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| format!("replace config file failed: {e}"))
}

/// Reads an `OM_READY {json}` line; anything else is a log line.
pub fn parse_ready_line(line: &str) -> Option<Ready> {
    let json = line.trim().strip_prefix("OM_READY ")?;
    serde_json::from_str(json).ok()
}

/// Normalizes an announced socket address into a loopback URL safe for the desktop WebView,
/// plus the resolved bound port.
pub fn client_url_and_port(bound_addr: &str) -> (String, u16) {
    if let Ok(sock) = bound_addr.parse::<SocketAddr>() {
        let port = sock.port();
        if sock.ip().is_unspecified() {
            let url = if sock.is_ipv6() {
                format!("http://[::1]:{port}")
            } else {
                format!("http://127.0.0.1:{port}")
            };
            return (url, port);
        }
        return (format!("http://{sock}"), port);
    }
    let port = bound_addr
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .unwrap_or(DEFAULT_SERVER_PORT);
    (format!("http://{bound_addr}"), port)
}

/// Discovers non-loopback local IPv4 addresses via zero-packet kernel UDP route lookups.
/// Probes default-route targets first so the primary LAN NIC ranks ahead of virtual adapters.
pub fn detect_lan_ipv4s() -> Vec<Ipv4Addr> {
    let probes = [
        "8.8.8.8:80",
        "1.1.1.1:80",
        "192.168.0.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
    ];
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    for target in probes {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        if sock.connect(target).is_err() {
            continue;
        }
        if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
            let ip = *v4.ip();
            if !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_link_local()
                && !ips.contains(&ip)
            {
                ips.push(ip);
            }
        }
    }
    ips
}

/// Formats detected local IPv4 addresses into clickable HTTP URLs for `port`.
pub fn format_lan_urls(port: u16) -> Vec<String> {
    if port == 0 {
        return Vec::new();
    }
    detect_lan_ipv4s()
        .into_iter()
        .map(|ip| format!("http://{ip}:{port}"))
        .collect()
}

/// Resolves the bundled static Web UI directory (for `OM_STATIC_DIR`) if available.
pub fn resolve_bundled_web_dir(resource_dir: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(res) = resource_dir {
        candidates.push(res.join("web"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("web"));
        candidates.push(dir.join("resources").join("web"));
    }
    candidates.push(PathBuf::from("apps/web/dist"));
    candidates
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_token_body_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// Redacts bearer, join, and agent tokens (`omt_`, `omj_`, `omag_`) from a log line.
pub fn redact_tokens(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut copied = 0;
    let mut i = 0;

    while i < bytes.len() {
        let prev_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
        let matched = if prev_ok {
            REDACT_PREFIXES
                .iter()
                .copied()
                .find(|prefix| bytes[i..].starts_with(prefix.as_bytes()))
        } else {
            None
        };

        if let Some(prefix) = matched {
            let body_start = i + prefix.len();
            let mut end = body_start;
            while end < bytes.len() && is_token_body_byte(bytes[end]) {
                end += 1;
            }
            while end > body_start && bytes[end - 1] == b'.' {
                end -= 1;
            }
            if end > body_start {
                out.push_str(&line[copied..i]);
                out.push_str(prefix);
                out.push_str("[REDACTED]");
                copied = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }

    out.push_str(&line[copied..]);
    out
}

fn push_log_line(logs: &Mutex<VecDeque<String>>, stream: &str, raw: &str) {
    let redacted = redact_tokens(raw);
    let truncated: String = redacted.chars().take(MAX_LOG_LINE_CHARS).collect();
    let entry = format!("[{stream}] {truncated}");
    let mut buf = logs.lock().unwrap_or_else(|e| e.into_inner());
    while buf.len() >= MAX_LOG_LINES {
        buf.pop_front();
    }
    buf.push_back(entry);
}

/// Ensures `<data_root>/server` exists with private permissions (`0700` on Unix) and returns it.
pub fn ensure_server_data_dir(data_root: &Path) -> Result<PathBuf, String> {
    let data_dir = data_root.join("server");
    create_private_dir(&data_dir)?;
    Ok(data_dir)
}

/// The `om-server` next to the shell's own executable (where Tauri puts an `externalBin`),
/// or `OM_SERVER_BIN` during development.
pub fn server_binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("OM_SERVER_BIN").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let candidate = exe
        .parent()?
        .join(format!("om-server{}", std::env::consts::EXE_SUFFIX));
    candidate.is_file().then_some(candidate)
}

/// Owns the child from spawn through credential import and normal operation.
/// Dropping a `std::process::Child` alone would leave the server running.
struct ServerProcess {
    child: Child,
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status();
            let deadline = Instant::now() + STOP_GRACE;
            while Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Running {
    process: ServerProcess,
    info: LocalServerInfo,
}

/// The local server's process, if it runs, plus a bounded ring buffer of recent logs.
#[derive(Default)]
pub struct LocalServer {
    running: Mutex<Option<Running>>,
    logs: Arc<Mutex<VecDeque<String>>>,
}

impl LocalServer {
    /// Starts the server using default loopback options.
    pub fn start(
        &self,
        data_root: &Path,
        save_token: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<LocalServerInfo, String> {
        let mut opts = LocalServerLaunchOptions::default();
        opts.config.port = 0;
        self.start_with_options(data_root, &opts, save_token)
    }

    /// Starts the server with explicit hosting options (loopback or LAN, fixed port,
    /// optional bundled Web UI static hosting, and optional gateway relay).
    pub fn start_with_options(
        &self,
        data_root: &Path,
        options: &LocalServerLaunchOptions,
        save_token: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<LocalServerInfo, String> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = running.as_mut() {
            match r.process.child.try_wait() {
                Ok(None) => return Ok(r.info.clone()),
                // It exited: start a new one below.
                _ => *running = None,
            }
        }
        let binary = server_binary().ok_or_else(|| {
            "当前构建未内置 om-server 服务端程序（开发模式可设置 OM_SERVER_BIN 环境变量）"
                .to_string()
        })?;
        let config = options.config.clone().normalized()?;
        let data_dir = ensure_server_data_dir(data_root)?;
        let token_file = data_root.join("owner.token");
        // Clear any leftover bootstrap token file before a brand-new database initializes
        // so `om-server`'s exclusive `create_new` write cannot fail.
        if !data_dir.join("openmirasim.db").exists() {
            let _ = std::fs::remove_file(&token_file);
        }

        let bind_addr = config.bind_addr_string();
        let mut cmd = Command::new(&binary);
        cmd.env("OM_BIND", &bind_addr)
            .env("OM_ANNOUNCE_READY", "1")
            .env("OM_DATA_DIR", &data_dir)
            .env("OM_SPACE_NAME", &config.space_name)
            .env("OM_BOOTSTRAP_TOKEN_FILE", &token_file)
            // Desktop hosts (Windows/macOS or Linux without bubblewrap) allow direct sandbox;
            // sessions still pick bubblewrap automatically where it works.
            .env("OM_ALLOW_DIRECT_SANDBOX", "1")
            // Allow local/LAN OpenAI/Anthropic-compatible relays (Ollama, vLLM, New-API) in
            // personal desktop server mode; cloud metadata & link-local IPs remain blocked.
            .env("OM_ALLOW_PRIVATE_RELAY_UPSTREAMS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if config.bind_mode == BindMode::Lan {
            cmd.env("OM_ALLOW_DIRECT_SANDBOX_LAN", "1");
        }

        let web_ui_enabled = if config.allow_web_ui
            && let Some(static_dir) = &options.static_dir
            && static_dir.join("index.html").is_file()
        {
            cmd.env("OM_STATIC_DIR", static_dir);
            true
        } else {
            false
        };

        if let Some(gw_url) = &config.gateway_url {
            let secret = options
                .gateway_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("请同时配置中继网关 Secret")?;
            cmd.env("OM_GATEWAY_URL", gw_url)
                .env("OM_GATEWAY_SECRET", secret)
                .env("OM_UNSAFE_ALLOW_DIRECT_WITH_GATEWAY", "1");
            if let Some(ticket) = &config.gateway_client_ticket {
                cmd.env("OM_GATEWAY_CLIENT_TICKET", ticket);
            }
        }

        #[cfg(debug_assertions)]
        if std::env::var_os("OM_CORS_ORIGIN").is_none() {
            cmd.env("OM_CORS_ORIGIN", "http://127.0.0.1:5173");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut process = ServerProcess {
            child: cmd
                .spawn()
                .map_err(|e| format!("failed to start {}: {e}", binary.display()))?,
        };
        let child = &mut process.child;

        // Drain stdout and stderr for the life of the process (a full pipe would stall the
        // server), handing the OM_READY line over once and buffering redacted log lines.
        let stdout = child.stdout.take().expect("stdout is piped");
        let stdout_logs = Arc::clone(&self.logs);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut tx = Some(tx);
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(ready) = parse_ready_line(&line) {
                    if let Some(tx) = tx.take() {
                        let _ = tx.send(ready);
                    }
                } else {
                    push_log_line(&stdout_logs, "stdout", &line);
                    println!("[om-server] {}", redact_tokens(&line));
                }
            }
        });
        let stderr = child.stderr.take().expect("stderr is piped");
        let stderr_logs = Arc::clone(&self.logs);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                push_log_line(&stderr_logs, "stderr", &line);
                eprintln!("[om-server] {}", redact_tokens(&line));
            }
        });
        let ready = wait_ready(&rx, child)?;

        match std::fs::read_to_string(&token_file) {
            Ok(token) => {
                let token = token.trim();
                if token.is_empty() {
                    return Err(format!("empty Owner token file: {}", token_file.display()));
                }
                save_token(token)?;
                if let Err(e) = std::fs::remove_file(&token_file)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    let warning =
                        format!("Owner token saved, but removing owner.token failed: {e}");
                    push_log_line(&self.logs, "desktop", &warning);
                    eprintln!("[openmirasim-desktop] {warning}");
                }
            }
            // An existing database normally has its Owner token in the keychain already.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("read {} failed: {e}", token_file.display())),
        }

        let (server_url, bound_port) = client_url_and_port(&ready.addr);
        let lan_urls = if config.bind_mode == BindMode::Lan {
            format_lan_urls(bound_port)
        } else {
            Vec::new()
        };

        let info = LocalServerInfo {
            profile_id: LOCAL_PROFILE_ID.into(),
            server_url,
            listen_addr: ready.addr,
            bind_mode: config.bind_mode,
            port: bound_port,
            lan_urls,
            connect_code: ready.connect_code,
            web_ui_enabled,
            version: ready.version,
            api: ready.api,
            needs_upgrade: ready.api != SUPPORTED_API,
        };
        *running = Some(Running {
            process,
            info: info.clone(),
        });
        Ok(info)
    }

    /// The running server, if any.
    pub fn status(&self) -> Option<LocalServerInfo> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        match running.as_mut().map(|r| r.process.child.try_wait()) {
            Some(Ok(None)) => running.as_ref().map(|r| r.info.clone()),
            Some(_) => {
                *running = None;
                None
            }
            None => None,
        }
    }

    /// Asks the server to shut down cleanly, then kills it after a grace period.
    pub fn stop(&self) {
        // Keep starts serialized until the previous child has released its port.
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Stops any currently running local server cleanly and starts a fresh instance.
    pub fn restart(
        &self,
        data_root: &Path,
        save_token: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<LocalServerInfo, String> {
        let mut opts = LocalServerLaunchOptions::default();
        opts.config.port = 0;
        self.restart_with_options(data_root, &opts, save_token)
    }

    /// Stops any currently running local server cleanly and starts it with `options`.
    pub fn restart_with_options(
        &self,
        data_root: &Path,
        options: &LocalServerLaunchOptions,
        save_token: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<LocalServerInfo, String> {
        self.stop();
        self.start_with_options(data_root, options, save_token)
    }

    /// Returns up to `limit` most recent captured server log lines in chronological order.
    /// Passing `0` returns all buffered lines (up to [`MAX_LOG_LINES`]).
    pub fn read_logs(&self, limit: usize) -> Vec<String> {
        let buf = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let take = if limit == 0 {
            buf.len()
        } else {
            limit.min(buf.len())
        };
        let skip = buf.len().saturating_sub(take);
        buf.iter().skip(skip).cloned().collect()
    }
}

fn wait_ready(rx: &mpsc::Receiver<Ready>, child: &mut Child) -> Result<Ready, String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(ready) => return Ok(ready),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(format!("om-server exited before it was ready ({status})"));
                }
                if Instant::now() >= deadline {
                    return Err("om-server did not become ready in time".into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("om-server closed its output before it was ready".into());
            }
        }
    }
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("create {} failed: {e}", dir.display()))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {} failed: {e}", dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_the_ready_line() {
        assert_eq!(
            parse_ready_line(r#"OM_READY {"addr":"127.0.0.1:38877","version":"0.1.0","api":1}"#),
            Some(Ready {
                addr: "127.0.0.1:38877".into(),
                version: "0.1.0".into(),
                api: 1,
                connect_code: None,
            })
        );
        assert_eq!(
            parse_ready_line(
                r#"OM_READY {"addr":"0.0.0.0:4939","version":"0.1.0","api":1,"connect_code":"omc1.abc"}"#
            ),
            Some(Ready {
                addr: "0.0.0.0:4939".into(),
                version: "0.1.0".into(),
                api: 1,
                connect_code: Some("omc1.abc".into()),
            })
        );
        assert_eq!(
            parse_ready_line("2026-11-30 INFO om-server listening"),
            None
        );
        assert_eq!(parse_ready_line("OM_READY not json"), None);
    }

    #[test]
    fn normalizes_unspecified_bind_addr_to_loopback_client_url() {
        assert_eq!(
            client_url_and_port("0.0.0.0:4939"),
            ("http://127.0.0.1:4939".into(), 4939)
        );
        assert_eq!(
            client_url_and_port("[::]:4940"),
            ("http://[::1]:4940".into(), 4940)
        );
        assert_eq!(
            client_url_and_port("[::1]:4941"),
            ("http://[::1]:4941".into(), 4941)
        );
        assert_eq!(
            client_url_and_port("127.0.0.1:38877"),
            ("http://127.0.0.1:38877".into(), 38877)
        );
    }

    #[test]
    fn config_round_trips_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local-server-config.json");
        assert_eq!(load_config(&path), LocalServerConfig::default());

        let cfg = LocalServerConfig {
            bind_mode: BindMode::Lan,
            port: 4939,
            space_name: " My Win Server ".into(),
            auto_start: true,
            allow_web_ui: true,
            gateway_url: Some(" wss://gw.example.com ".into()),
            gateway_client_ticket: Some(" ticket-1 ".into()),
        }
        .normalized()
        .unwrap();
        assert_eq!(cfg.space_name, "My Win Server");
        assert_eq!(cfg.bind_addr_string(), "0.0.0.0:4939");
        assert_eq!(cfg.gateway_url.as_deref(), Some("wss://gw.example.com"));
        save_config(&path, &cfg).unwrap();
        assert_eq!(load_config(&path), cfg);

        let bad_gw = LocalServerConfig {
            gateway_url: Some("https://not-ws.example.com".into()),
            ..Default::default()
        };
        assert!(bad_gw.normalized().is_err());
    }

    #[test]
    fn redacts_bearer_join_and_agent_tokens() {
        let bearer = redact_tokens("Authorization: Bearer omt_abc123_XYZ-9");
        assert_eq!(bearer, "Authorization: Bearer omt_[REDACTED]");

        let jwt = redact_tokens("join=omj_head.body.sig. done");
        assert_eq!(jwt, "join=omj_[REDACTED]. done");

        let multi = redact_tokens("中文 agent omag_0123456789 和 omt_secret99");
        assert_eq!(multi, "中文 agent omag_[REDACTED] 和 omt_[REDACTED]");

        let kept = redact_tokens("prefix_omt_kept bare omt_ nothing");
        assert_eq!(kept, "prefix_omt_kept bare omt_ nothing");
    }

    #[test]
    fn log_ring_buffer_caps_at_200_and_redacts() {
        let server = LocalServer::default();
        for i in 0..225 {
            let raw = format!("line {i} token=omt_secret_{i}");
            push_log_line(&server.logs, "stdout", &raw);
        }
        let all = server.read_logs(0);
        assert_eq!(all.len(), MAX_LOG_LINES);
        assert_eq!(all[0], "[stdout] line 25 token=omt_[REDACTED]");
        assert_eq!(all[199], "[stdout] line 224 token=omt_[REDACTED]");

        let tail = server.read_logs(3);
        assert_eq!(
            tail,
            vec![
                "[stdout] line 222 token=omt_[REDACTED]",
                "[stdout] line 223 token=omt_[REDACTED]",
                "[stdout] line 224 token=omt_[REDACTED]",
            ]
        );
    }

    /// The stand-in creates the token only on first boot, like the real server.
    #[cfg(unix)]
    #[test]
    fn retries_owner_token_import_and_reaps_stopped_servers() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-om-server");
        std::fs::write(
            &script,
            r#"#!/bin/sh
set -e
echo "$$" > "$OM_DATA_DIR/test-child.pid"
if [ ! -f "$OM_DATA_DIR/openmirasim.db" ]; then
    printf 'omt_secret\n' > "$OM_BOOTSTRAP_TOKEN_FILE"
    touch "$OM_DATA_DIR/openmirasim.db"
fi
echo 'starting'
echo 'OM_READY {"addr":"0.0.0.0:41234","version":"9.9.9","api":1}'
exec sleep 30
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: tests in this module are the only readers of OM_SERVER_BIN.
        unsafe { std::env::set_var("OM_SERVER_BIN", &script) };

        let server = LocalServer::default();
        let saved = Mutex::new(None);
        let opts = LocalServerLaunchOptions {
            config: LocalServerConfig {
                bind_mode: BindMode::Lan,
                port: 41234,
                ..Default::default()
            },
            gateway_secret: None,
            static_dir: None,
        };
        let assert_reaped = || {
            let pid = std::fs::read_to_string(dir.path().join("server/test-child.pid")).unwrap();
            assert!(
                !Command::new("kill")
                    .args(["-0", pid.trim()])
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success(),
                "server child {pid} was left behind"
            );
        };
        let token_file = dir.path().join("owner.token");
        let error = server
            .start_with_options(dir.path(), &opts, |_| Err("keychain locked".into()))
            .unwrap_err();
        assert_eq!(error, "keychain locked");
        assert!(server.status().is_none());
        assert_reaped();
        let original = std::fs::read(&token_file).unwrap();
        assert_eq!(original, b"omt_secret\n");

        // An unreadable credential is a startup failure too. Preserve it for recovery.
        std::fs::write(&token_file, [0xff]).unwrap();
        server
            .start_with_options(dir.path(), &opts, |_| panic!("invalid token"))
            .unwrap_err();
        assert_eq!(std::fs::read(&token_file).unwrap(), [0xff]);
        assert_reaped();
        std::fs::write(&token_file, original).unwrap();

        let info = server
            .start_with_options(dir.path(), &opts, |t| {
                assert!(token_file.is_file());
                *saved.lock().unwrap() = Some(t.to_string());
                Ok(())
            })
            .unwrap();
        assert_eq!(info.server_url, "http://127.0.0.1:41234");
        assert_eq!(info.listen_addr, "0.0.0.0:41234");
        assert_eq!(info.bind_mode, BindMode::Lan);
        assert_eq!(info.port, 41234);
        assert_eq!(info.profile_id, LOCAL_PROFILE_ID);
        assert!(!info.needs_upgrade);
        assert_eq!(saved.lock().unwrap().as_deref(), Some("omt_secret"));
        assert!(
            !dir.path().join("owner.token").exists(),
            "token file removed"
        );
        assert!(dir.path().join("server").is_dir());
        // A second start returns the running one.
        let again = server
            .start_with_options(dir.path(), &opts, |_| panic!("no new token"))
            .unwrap();
        assert_eq!(again.server_url, info.server_url);
        assert!(server.status().is_some());
        let logs = server.read_logs(10);
        assert!(logs.iter().any(|l| l == "[stdout] starting"));
        let restarted = server
            .restart_with_options(dir.path(), &opts, |_| Ok(()))
            .unwrap();
        assert_eq!(restarted.server_url, info.server_url);
        assert!(server.status().is_some());
        server.stop();
        assert!(server.status().is_none());
        assert_reaped();
        // The keychain write succeeded. A cleanup error should be observable while
        // leaving the server available and keeping the credential out of the logs.
        std::fs::write(&token_file, "omt_cleanup_fixture").unwrap();
        server
            .start_with_options(dir.path(), &opts, |token| {
                assert_eq!(token, "omt_cleanup_fixture");
                std::fs::remove_file(&token_file).unwrap();
                std::fs::create_dir(&token_file).unwrap();
                Ok(())
            })
            .unwrap();
        assert!(server.status().is_some());
        let logs = server.read_logs(0).join("\n");
        assert!(logs.contains("removing owner.token failed"));
        assert!(!logs.contains("omt_cleanup_fixture"));
        drop(server);
        assert_reaped();
        unsafe { std::env::remove_var("OM_SERVER_BIN") };
    }
}
