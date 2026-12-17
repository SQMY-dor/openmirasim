//! OpenMirasim central Linux server entry point (`om-server`).
//!
//! Environment variables:
//! - `OM_BIND`: TCP listen address (default `127.0.0.1:4939`)
//! - `OM_DATA_DIR`: directory holding `openmirasim.db`, worktrees, scratch dirs, push subscriptions, and homes (default `./data`)
//! - `OM_TOKEN`: optional static Owner bootstrap Bearer token (omit on production deployments to use pure `omt_...` RBAC device tokens)
//! - `OM_OWNER_NAME`: display name for the initial bootstrapped `Owner` member (default `Owner`)
//! - `OM_ALLOW_DIRECT_SANDBOX`: `1`/`true` to permit `SandboxMode::Direct` (refused unless `OM_BIND` is loopback)
//! - `OM_REQUIRE_BWRAP`: `1`/`true` to fail startup if `bubblewrap` probing fails (default: fail when direct is disabled)
//! - `OM_ENABLE_KEY_PROXY`: `1`/`true` to enable or `0`/`false` to disable loopback [`KeyProxy`] (default: enabled with [`PoolRouter`] so subscription pools work out of the box)
//! - `OM_CREDENTIAL_KEY`: optional 64-hex-char encryption key for subscription pool secrets (when unset, a `0600` `<OM_DATA_DIR>/credential.key` is auto-created)
//! - `OM_ALLOW_PRIVATE_RELAY_UPSTREAMS`: `1`/`true` to allow loopback/RFC1918 LAN `http(s)` OpenAI/Anthropic-compatible relays (e.g. Ollama, vLLM, New-API); cloud metadata/link-local addresses remain blocked
//! - `OM_MODEL_CREDIT_RATES_FILE`: optional JSON rates for the shared model credit pool (requires the key proxy)
//! - `OM_CGROUPS`: optional cgroups v2 mode for `bwrap` (`user` or `system`)
//! - `OM_MEMORY_MAX_MB` / `OM_CPU_QUOTA_PERCENT` / `OM_PIDS_MAX`: optional default sandbox resource limits when `OM_CGROUPS` is enabled
//! - `OM_ALLOW_LOOPBACK_PUSH`: `1`/`true` to allow loopback/localhost Web Push endpoints in local dev/test (default: disabled)
//! - `OM_GUI_BRIDGE_URL`: optional external `om-gui-bridge` URL (e.g. `http://127.0.0.1:4941`) registering the `antigravity-gui` harness
//! - `OM_GUI_BRIDGE_TOKEN`: optional Bearer token for authenticating to `om-gui-bridge`
//! - `OM_VAPID_PUBLIC_KEY`: optional VAPID public key advertised to PWA clients for Web Push
//! - `OM_STATIC_DIR`: optional compiled Web frontend directory (auto-detects `apps/web/dist` when present)
//! - `OM_ALLOWED_HOSTS`: comma-separated host names answered besides loopback ones (on a loopback bind) or instead of any (otherwise); other `Host` headers get `421`
//! - `OM_BOOTSTRAP_TOKEN_FILE`: write the first Owner's device token to this file (created `0600`, never overwritten) instead of printing it; for a desktop shell that starts the server itself
//! - `OM_ANNOUNCE_READY`: `1`/`true` to print one `OM_READY {json}` line on stdout once listening (`addr` is the bound address, so `OM_BIND` may use port 0)
//! - `OM_GATEWAY_URL`: `wss://` (or `ws://`) base URL of a private `om-gateway` to register with; clients then reach this server with its connection code (logged at startup, `GET /api/v1/connect-code`) without any open port
//! - `OM_GATEWAY_SECRET` / `OM_GATEWAY_SECRET_FILE`: the gateway registration secret
//! - `OM_GATEWAY_CLIENT_TICKET`: the gateway's client ticket, when it asks for one; it rides in the connection code
//! - `OM_CORS_ORIGIN`: optional allowed CORS origin (e.g. `http://127.0.0.1:5173`)
//! - `OM_SPACE_NAME`: default space name (default `default`)
//! - `OM_EXTERNAL_AGENTS_FILE`: host-controlled JSON list of ACP programs shared with the default space
//! - `OM_FAKE_AGENT_BIN`: optional path to `om-fake-acp-agent` to register `"fake-acp"` harness

use om_core::proxy::ProviderKind;
use om_core::sandbox::{CommandSpec, ResourceLimits};
use om_server::acp::AcpHarness;
use om_server::api::local_guard::{self, HostPolicy};
use om_server::api::{ApiConfig, ApiExtensions, AppState, build_router_with_extensions};
use om_server::auth::Auth;
use om_server::db::Db;
use om_server::harness::{
    GuiBridgeConfig, GuiBridgeHarness, HarnessRegistry, RemoteScreenRegistry,
    load_external_acp_agents,
};
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use om_server::proxy::crypto::CredentialCipher;
use om_server::proxy::pool::{PoolRouter, PoolRouterConfig};
use om_server::proxy::{CreditRates, KeyProxy, ProviderConfig, ProxyConfig};
use om_server::pty::{PtyConfig, PtyManager};
use om_server::sandbox::{BwrapConfig, BwrapSandbox, CgroupMode};
use om_server::scheduler::{Dispatcher, GoalRunner, Scheduler};
use om_server::workspace::{WorkspaceConfig, WorkspaceManager};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

fn env_flag(key: &str) -> bool {
    matches!(
        std::env::var(key).ok().as_deref(),
        Some("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

fn env_opt_bool(key: &str) -> Option<bool> {
    let raw = std::env::var(key).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn env_u64(key: &str) -> Result<Option<u64>, String> {
    let Some(raw) = env_non_empty(key) else {
        return Ok(None);
    };
    raw.parse::<u64>()
        .map(Some)
        .map_err(|e| format!("invalid {key} `{raw}`: {e}"))
}

fn resolve_static_dir() -> Option<PathBuf> {
    if let Some(trimmed) = env_non_empty("OM_STATIC_DIR") {
        return Some(PathBuf::from(trimmed));
    }
    let default_dist = PathBuf::from("apps/web/dist");
    if default_dist.join("index.html").is_file() {
        Some(default_dist)
    } else {
        None
    }
}

fn build_proxy_config_from_env() -> (ProxyConfig, bool) {
    let mut providers = Vec::new();
    let mut has_static_keys = false;

    let anthropic_upstream =
        env_non_empty("ANTHROPIC_BASE_URL").unwrap_or_else(|| "https://api.anthropic.com".into());
    if let Some(key) = env_non_empty("ANTHROPIC_API_KEY") {
        has_static_keys = true;
        providers.push(ProviderConfig::new(
            "anthropic",
            ProviderKind::Anthropic,
            anthropic_upstream,
            key,
        ));
    } else {
        providers.push(ProviderConfig::pooled(
            "anthropic",
            ProviderKind::Anthropic,
            anthropic_upstream,
        ));
    }

    let openai_upstream =
        env_non_empty("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com/v1".into());
    if let Some(key) = env_non_empty("OPENAI_API_KEY") {
        has_static_keys = true;
        providers.push(ProviderConfig::new(
            "openai",
            ProviderKind::OpenAi,
            openai_upstream,
            key,
        ));
    } else {
        providers.push(ProviderConfig::pooled(
            "openai",
            ProviderKind::OpenAi,
            openai_upstream,
        ));
    }

    let deepseek_upstream =
        env_non_empty("DEEPSEEK_BASE_URL").unwrap_or_else(|| "https://api.deepseek.com".into());
    if let Some(key) = env_non_empty("DEEPSEEK_API_KEY") {
        has_static_keys = true;
        providers.push(
            ProviderConfig::new("deepseek", ProviderKind::OpenAi, deepseek_upstream, key)
                .with_env("DEEPSEEK_BASE_URL", "DEEPSEEK_API_KEY"),
        );
    } else {
        providers.push(
            ProviderConfig::pooled("deepseek", ProviderKind::OpenAi, deepseek_upstream)
                .with_env("DEEPSEEK_BASE_URL", "DEEPSEEK_API_KEY"),
        );
    }

    let openrouter_upstream = env_non_empty("OPENROUTER_BASE_URL")
        .unwrap_or_else(|| "https://openrouter.ai/api/v1".into());
    if let Some(key) = env_non_empty("OPENROUTER_API_KEY") {
        has_static_keys = true;
        providers.push(
            ProviderConfig::new("openrouter", ProviderKind::OpenAi, openrouter_upstream, key)
                .with_env("OPENROUTER_BASE_URL", "OPENROUTER_API_KEY"),
        );
    } else {
        providers.push(
            ProviderConfig::pooled("openrouter", ProviderKind::OpenAi, openrouter_upstream)
                .with_env("OPENROUTER_BASE_URL", "OPENROUTER_API_KEY"),
        );
    }

    (
        ProxyConfig {
            providers,
            ..Default::default()
        },
        has_static_keys,
    )
}

fn build_bwrap_config_from_env() -> Result<BwrapConfig, String> {
    let mut cfg = BwrapConfig::default();
    if let Some(mode) = env_non_empty("OM_CGROUPS") {
        cfg.cgroups = match mode.to_ascii_lowercase().as_str() {
            "user" | "systemd-user" => CgroupMode::SystemdUserScope,
            "system" | "systemd-system" => CgroupMode::SystemdSystemScope,
            "off" | "disabled" | "none" => CgroupMode::Disabled,
            other => {
                return Err(format!(
                    "invalid OM_CGROUPS `{other}` (expected `user`, `system`, or `disabled`)"
                ));
            }
        };
    }
    let memory_max_bytes = env_u64("OM_MEMORY_MAX_MB")?.map(|mb| mb.saturating_mul(1024 * 1024));
    let cpu_quota_percent = env_u64("OM_CPU_QUOTA_PERCENT")?
        .map(|v| u32::try_from(v).map_err(|_| "OM_CPU_QUOTA_PERCENT out of range".to_string()))
        .transpose()?;
    let pids_max = env_u64("OM_PIDS_MAX")?
        .map(|v| u32::try_from(v).map_err(|_| "OM_PIDS_MAX out of range".to_string()))
        .transpose()?;
    cfg.default_limits = ResourceLimits {
        memory_max_bytes,
        cpu_quota_percent,
        pids_max,
    };
    Ok(cfg)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

const HELP: &str = "\
OpenMirasim central server

Usage: om-server [OPTIONS]

Run without arguments to start the server. Configure the service through environment variables.

Options:
  -h, --help       Print help
  -V, --version    Print version

Environment:
  OM_BIND          Listening address (default: 127.0.0.1:4939)
  OM_DATA_DIR      Data directory (default: ./data)";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let Some(arg) = args.next() else {
        return serve();
    };
    if args.next().is_some() {
        return Err("unexpected argument. Run `om-server --help` for usage.".into());
    }
    match arg.to_str() {
        Some("-h" | "--help") => println!("{HELP}"),
        Some("-V" | "--version") => println!("om-server {}", om_server::server_version()),
        _ => return Err("unknown argument. Run `om-server --help` for usage.".into()),
    }
    Ok(())
}

struct RespawnPlan {
    target_bin: PathBuf,
    override_bind: Option<String>,
}

fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let Some(plan) = run_server()? else {
        return Ok(());
    };

    if env_flag("OM_UPDATE_NO_RESPAWN") {
        tracing::info!("OM_UPDATE_NO_RESPAWN=1 set; skipping respawn after self-update");
        return Ok(());
    }
    if std::env::var_os("INVOCATION_ID").is_some() {
        tracing::info!("running under systemd (INVOCATION_ID set); exiting with code 75 for restart");
        std::process::exit(75);
    }

    let mut cmd = std::process::Command::new(&plan.target_bin);
    cmd.args(std::env::args_os().skip(1));
    if let Some(bind) = &plan.override_bind {
        cmd.env("OM_BIND", bind);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let err = cmd.exec();
        Err(format!(
            "failed to exec updated om-server `{}`: {err}",
            plan.target_bin.display()
        )
        .into())
    }

    #[cfg(not(unix))]
    {
        cmd.env("OM_UPDATE_RESTART_CHILD", "1");
        cmd.spawn().map_err(|err| {
            format!(
                "failed to spawn updated om-server `{}`: {err}",
                plan.target_bin.display()
            )
        })?;
        std::process::exit(0);
    }
}

async fn bind_listener_with_restart_retry(bind_addr: SocketAddr) -> std::io::Result<TcpListener> {
    let retry_addr_in_use = env_flag("OM_UPDATE_RESTART_CHILD");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match TcpListener::bind(bind_addr).await {
            Ok(listener) => return Ok(listener),
            Err(err)
                if retry_addr_in_use
                    && err.kind() == std::io::ErrorKind::AddrInUse
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[tokio::main]
async fn run_server() -> Result<Option<RespawnPlan>, Box<dyn std::error::Error>> {
    om_server::api::update::cleanup_stale_update_backups();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let bind_raw = std::env::var("OM_BIND").unwrap_or_else(|_| "127.0.0.1:4939".into());
    let bind_addr: SocketAddr = bind_raw
        .parse()
        .map_err(|e| format!("invalid OM_BIND `{bind_raw}`: {e}"))?;

    let allow_direct_sandbox = env_flag("OM_ALLOW_DIRECT_SANDBOX");
    let allow_direct_lan = env_flag("OM_ALLOW_DIRECT_SANDBOX_LAN");
    if allow_direct_sandbox && !bind_addr.ip().is_loopback() {
        if allow_direct_lan {
            tracing::warn!(
                bind = %bind_addr,
                "OM_ALLOW_DIRECT_SANDBOX_LAN=1 enabled: direct host execution is exposed to non-loopback clients (protected by HostPolicy + Bearer RBAC)"
            );
        } else {
            return Err(
                "refusing to start: OM_ALLOW_DIRECT_SANDBOX=1 is only permitted on loopback binds (set OM_ALLOW_DIRECT_SANDBOX_LAN=1 to explicitly allow LAN/host serving without bubblewrap)"
                    .into(),
            );
        }
    }

    let data_dir = PathBuf::from(std::env::var("OM_DATA_DIR").unwrap_or_else(|_| "./data".into()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !data_dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&data_dir)?;
        }
        let _ = std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&data_dir)?;
    }

    let db_path = data_dir.join("openmirasim.db");
    let db = Db::open(&db_path)?;

    let space_name = std::env::var("OM_SPACE_NAME").unwrap_or_else(|_| "default".into());
    let default_space_id = db.ensure_space(&space_name).await?;

    // Bootstrap the first Owner member & device token on a brand-new database.
    let auth_svc = Auth::new(db.clone());
    let owner_name = env_non_empty("OM_OWNER_NAME").unwrap_or_else(|| "Owner".into());
    if let Some(path) = env_non_empty("OM_BOOTSTRAP_TOKEN_FILE") {
        if let Some(owner) = auth_svc
            .bootstrap_owner_to_file(
                &default_space_id,
                &owner_name,
                "bootstrap-owner",
                Path::new(&path),
            )
            .await?
        {
            eprintln!(
                "Bootstrapped initial Owner `{}` ({}); its device token was written to {path}",
                owner.display_name, owner.id
            );
        }
    } else if let Some((owner, issued)) = auth_svc
        .bootstrap_owner(&default_space_id, &owner_name, "bootstrap-owner")
        .await?
    {
        eprintln!(
            "Bootstrapped initial Owner `{}` ({}). One-time device token (save now, never printed again):\n  {}",
            owner.display_name, owner.id, issued.secret
        );
    }

    // Static OM_TOKEN is optional: when omitted, pure RBAC device tokens (`omt_...`) are used.
    let auth_token = env_non_empty("OM_TOKEN").unwrap_or_default();

    let workspaces = WorkspaceManager::new(db.clone(), WorkspaceConfig::new(&data_dir))?;

    // Enable loopback KeyProxy + PoolRouter by default so subscription pools (Claude Code,
    // Codex, OpenAI/Anthropic-compatible relays, API keys) work out of the box without raw
    // upstream credentials entering agent subprocesses.
    let (proxy_cfg, has_upstream_keys) = build_proxy_config_from_env();
    let credit_rates = env_non_empty("OM_MODEL_CREDIT_RATES_FILE")
        .map(|path| -> Result<CreditRates, Box<dyn std::error::Error>> {
            let contents = std::fs::read(path)?;
            Ok(serde_json::from_slice(&contents)
                .map_err(|e| format!("invalid OM_MODEL_CREDIT_RATES_FILE: {e}"))?)
        })
        .transpose()?;
    let enable_key_proxy = match env_opt_bool("OM_ENABLE_KEY_PROXY") {
        Some(true) => true,
        Some(false) => {
            if has_upstream_keys && !bind_addr.ip().is_loopback() {
                return Err(
                    "refusing to start: OM_ENABLE_KEY_PROXY=0 with upstream API keys is only permitted on loopback binds"
                        .into(),
                );
            }
            if has_upstream_keys {
                tracing::warn!(
                    "OM_ENABLE_KEY_PROXY=0 explicitly set on loopback; raw upstream API keys will be forwarded to harnesses"
                );
            }
            false
        }
        None => true,
    };

    if credit_rates.is_some() && !enable_key_proxy {
        return Err(
            "OM_MODEL_CREDIT_RATES_FILE requires an enabled key proxy and provider keys".into(),
        );
    }

    let mut proxy_task = None;
    let key_proxy = if enable_key_proxy {
        let cipher = CredentialCipher::load_or_create_in_dir(&data_dir)?;
        let provider_kinds: Vec<(String, ProviderKind)> = proxy_cfg
            .providers
            .iter()
            .map(|p| (p.id.clone(), p.kind))
            .collect();
        let pool_cfg = PoolRouterConfig {
            allow_private_upstreams: env_flag("OM_ALLOW_PRIVATE_RELAY_UPSTREAMS"),
            ..Default::default()
        };
        let pool_router =
            PoolRouter::load_with_kinds(db.clone(), cipher, pool_cfg, provider_kinds).await?;
        let loopback = key_proxy_loopback_addr().await;
        let credit = credit_rates.map(|rates| (db.clone(), rates));
        let (proxy, task) =
            KeyProxy::start_full(proxy_cfg, loopback, Some(pool_router), credit).await?;
        proxy_task = Some(task);
        Some(proxy)
    } else {
        None
    };

    let registry = HarnessRegistry::with_phase1_defaults(key_proxy.is_some());
    if let Some(fake_bin) = env_non_empty("OM_FAKE_AGENT_BIN") {
        let mut fake_spec = CommandSpec::new(fake_bin);
        fake_spec.clear_env = true;
        if let Ok(path) = std::env::var("PATH") {
            fake_spec = fake_spec.env("PATH", path);
        }
        registry.register(Arc::new(AcpHarness::new("fake-acp", fake_spec)));
    }

    let remote_screens = RemoteScreenRegistry::new();
    let gui_bridge_enabled = if let Some(gui_cfg) = GuiBridgeConfig::from_env() {
        tracing::info!(url = %gui_cfg.base_url, "registering external antigravity-gui bridge harness");
        registry.register(Arc::new(GuiBridgeHarness::new(
            gui_cfg,
            remote_screens.clone(),
        )));
        true
    } else {
        false
    };

    if let Some(path) = env_non_empty("OM_EXTERNAL_AGENTS_FILE") {
        let count =
            load_external_acp_agents(std::path::Path::new(&path), &registry, &default_space_id)?;
        tracing::info!(agents = count, "registered external ACP agent programs");
    }

    let mut orchestrator = Orchestrator::new(
        db,
        registry,
        OrchestratorConfig {
            allow_direct_sandbox,
            ..Default::default()
        },
    )
    .with_workspaces(workspaces);

    if let Some(proxy) = key_proxy {
        orchestrator = orchestrator.with_key_proxy(proxy);
    }

    let bwrap_cfg = build_bwrap_config_from_env()?;
    let require_bwrap = env_flag("OM_REQUIRE_BWRAP") || !allow_direct_sandbox;
    let bwrap_enabled = match BwrapSandbox::new(bwrap_cfg).probe().await {
        Ok(sb) => {
            orchestrator = orchestrator.with_bwrap_sandbox(Arc::new(sb));
            true
        }
        Err(e) if require_bwrap => {
            return Err(format!("refusing to start without working bwrap sandbox: {e}").into());
        }
        Err(e) => {
            tracing::warn!(error = %e, "bwrap sandbox unavailable; only direct sandbox sessions will work");
            false
        }
    };

    let recovered = orchestrator.recover().await?;
    if !recovered.is_empty() {
        tracing::info!(
            count = recovered.len(),
            "recovered live sessions after restart"
        );
    }

    let scheduler = Scheduler::new(orchestrator.clone());
    let goal_runner = GoalRunner::new(orchestrator.clone());
    let dispatcher = Dispatcher::new(orchestrator.clone());
    let recovered_goals = goal_runner.recover().await?;
    if recovered_goals > 0 {
        tracing::info!(
            count = recovered_goals,
            "marked stale active goals as stopped after restart"
        );
    }
    let scheduler_task = scheduler.spawn();

    let static_dir = resolve_static_dir();
    let allow_cors_origin = env_non_empty("OM_CORS_ORIGIN");
    let vapid_public_key = env_non_empty("OM_VAPID_PUBLIC_KEY");
    let allow_loopback_push = env_flag("OM_ALLOW_LOOPBACK_PUSH");

    let state = AppState {
        orchestrator: orchestrator.clone(),
        config: ApiConfig {
            auth_token,
            default_space_id,
            static_dir: static_dir.clone(),
            allow_cors_origin,
        },
    };
    let pty_manager = PtyManager::new(PtyConfig {
        recordings_dir: Some(data_dir.join("pty")),
        ..Default::default()
    });
    let (restart_tx, mut restart_rx) = tokio::sync::watch::channel::<Option<PathBuf>>(None);
    let extensions = ApiExtensions {
        remote_screens,
        push_store_path: Some(data_dir.join("push-subscriptions.json")),
        vapid_public_key,
        allow_loopback_push,
        pty: Some(pty_manager.clone()),
        scheduler: Some(scheduler.clone()),
        goals: Some(goal_runner),
        dispatcher: Some(dispatcher),
        hub_store_path: Some(data_dir.join("hub-registry.json")),
        restart_tx: Some(restart_tx),
    };

    let allowed_hosts: Vec<String> = env_non_empty("OM_ALLOWED_HOSTS")
        .map(|v| v.split(',').map(|h| h.trim().to_owned()).collect())
        .unwrap_or_default();
    let host_policy = HostPolicy::for_bind(
        bind_addr,
        &allowed_hosts,
        env_non_empty("OM_CORS_ORIGIN").as_deref(),
    );
    let app = build_router_with_extensions(state, extensions).layer(
        axum::middleware::from_fn_with_state(host_policy, local_guard::guard),
    );
    let listener = bind_listener_with_restart_retry(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let mut announced_connect_code: Option<String> = None;
    let mut tunnel_task = None;
    if let Some(gateway) = env_non_empty("OM_GATEWAY_URL") {
        if allow_direct_sandbox && !env_flag("OM_UNSAFE_ALLOW_DIRECT_WITH_GATEWAY") {
            return Err(
                "refusing to start: OM_ALLOW_DIRECT_SANDBOX=1 with OM_GATEWAY_URL exposes unsandboxed host sessions remotely; disable direct sandbox or set OM_UNSAFE_ALLOW_DIRECT_WITH_GATEWAY=1"
                    .into(),
            );
        }
        let secret = match env_non_empty("OM_GATEWAY_SECRET_FILE") {
            Some(path) => std::fs::read_to_string(path)?.trim().to_owned(),
            None => env_non_empty("OM_GATEWAY_SECRET")
                .ok_or("OM_GATEWAY_URL needs OM_GATEWAY_SECRET or OM_GATEWAY_SECRET_FILE")?,
        };
        if !(gateway.starts_with("wss://") || gateway.starts_with("ws://")) {
            return Err("OM_GATEWAY_URL must start with wss:// (or ws:// for testing)".into());
        }
        let key = om_tunnel::HostKey::load_or_create(&data_dir.join("host.key"))?;
        let ticket = env_non_empty("OM_GATEWAY_CLIENT_TICKET");
        let code = key.connect_code_with_ticket(&gateway, ticket.as_deref());
        tracing::info!(host = %key.host_id(), gateway = %gateway, "connection code: {code}");
        announced_connect_code = Some(code.clone());
        om_server::api::set_connect_code(code);
        // The tunnel arrives on loopback matching the listener's address family when bound to an
        // unspecified address, or directly to `local_addr` otherwise.
        let target = tunnel_target_addr(local_addr);
        tunnel_task = Some(tokio::spawn(om_tunnel::serve_host(om_tunnel::HostConfig {
            gateway,
            secret,
            key,
            target,
        })));
    }
    if env_flag("OM_ANNOUNCE_READY") {
        // One machine-readable line for a desktop shell supervising this process.
        println!(
            "OM_READY {}",
            serde_json::json!({
                "addr": local_addr.to_string(),
                "version": om_server::server_version(),
                "api": om_server::api::API_VERSION,
                "connect_code": announced_connect_code,
            })
        );
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
    }
    tracing::info!(
        addr = %local_addr,
        version = om_server::server_version(),
        db = %db_path.display(),
        static_dir = ?static_dir,
        allow_direct_sandbox,
        bwrap_enabled,
        key_proxy = proxy_task.is_some(),
        gui_bridge = gui_bridge_enabled,
        "om-server listening"
    );

    let mut restart_plan: Option<RespawnPlan> = None;
    {
        let (drain_tx, mut drain_rx) = tokio::sync::watch::channel(false);
        let mut serve_fut = std::pin::pin!(std::future::IntoFuture::into_future(
            axum::serve(listener, app).with_graceful_shutdown(async move {
                while !*drain_rx.borrow() {
                    if drain_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
        ));

        tokio::select! {
            res = &mut serve_fut => {
                res?;
            }
            target_bin_opt = async {
                tokio::select! {
                    () = shutdown_signal() => None,
                    bin = async {
                        loop {
                            if let Some(bin) = restart_rx.borrow().clone() {
                                break bin;
                            }
                            if restart_rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    } => Some(bin),
                }
            } => {
                let _ = drain_tx.send(true);
                match tokio::time::timeout(std::time::Duration::from_secs(3), &mut serve_fut).await {
                    Ok(res) => res?,
                    Err(_) => {
                        tracing::warn!("graceful HTTP drain timed out after 3s; forcing shutdown");
                    }
                }
                if let Some(target_bin) = target_bin_opt {
                    restart_plan = Some(RespawnPlan {
                        target_bin,
                        override_bind: (bind_addr.port() == 0).then(|| local_addr.to_string()),
                    });
                }
            }
        }
    }

    scheduler.shutdown();
    scheduler_task.abort();
    pty_manager.shutdown_all();
    orchestrator.shutdown_all().await;
    if let Some(task) = proxy_task {
        task.abort();
    }
    if let Some(task) = tunnel_task {
        task.abort();
    }
    tracing::info!("om-server shut down cleanly");
    Ok(restart_plan)
}

/// Picks `127.0.0.1:0` for the loopback key proxy, falling back to `[::1]:0` on IPv6-only hosts
/// where IPv4 loopback binding is unavailable.
async fn key_proxy_loopback_addr() -> SocketAddr {
    let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    if TcpListener::bind(v4).await.is_ok() {
        v4
    } else {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0)
    }
}

/// Resolves the local address that `om-tunnel` connects to for reaching this server's listener.
/// Preserves the IPv4/IPv6 address family so `[::]` / `[::1]` listeners work even when
/// `IPV6_V6ONLY` is enabled or IPv4 is disabled.
fn tunnel_target_addr(local_addr: SocketAddr) -> SocketAddr {
    if local_addr.ip().is_unspecified() {
        let ip = if local_addr.is_ipv6() {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        };
        SocketAddr::new(ip, local_addr.port())
    } else {
        local_addr
    }
}

#[cfg(test)]
mod tests {
    use super::tunnel_target_addr;
    use std::net::SocketAddr;

    #[test]
    fn tunnel_target_matches_listener_address_family() {
        let check = |bound: &str, expected: &str| {
            let actual = tunnel_target_addr(bound.parse::<SocketAddr>().unwrap());
            assert_eq!(actual, expected.parse::<SocketAddr>().unwrap(), "{bound}");
        };
        check("0.0.0.0:4939", "127.0.0.1:4939");
        check("[::]:4939", "[::1]:4939");
        check("127.0.0.1:4939", "127.0.0.1:4939");
        check("127.0.0.2:4939", "127.0.0.2:4939");
        check("[::1]:4939", "[::1]:4939");
        check("192.168.1.10:4939", "192.168.1.10:4939");
        check("[2001:db8::1]:4939", "[2001:db8::1]:4939");
    }
}
