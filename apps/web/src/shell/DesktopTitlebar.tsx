import {
  Bell,
  ChevronDown,
  Info,
  LogOut,
  RefreshCw,
  Search,
  Server,
  Settings,
  SlidersHorizontal,
  Square,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  errorText,
  getLocalServerConfig,
  getLocalServerStatus,
  listServerProfiles,
  LOCAL_PROFILE_ID,
  restartLocalServer,
  startLocalServer,
  stopLocalServer,
  windowCloseOrHide,
  windowIsMaximized,
  windowMinimize,
  windowToggleMaximize,
  type DesktopCapabilities,
  type LocalServerConfig,
  type LocalServerInfo,
} from "../desktop/tauriBridge";
import type { ServerProfile } from "../protocol/types";
import type { SettingsSectionId } from "../settings/types";

export interface DesktopTitlebarProps {
  capabilities: DesktopCapabilities;
  connected: boolean;
  spaceLabel?: string;
  serverUrl?: string;
  pendingApprovals?: number;
  onOpenCommandPalette?: () => void;
  onOpenAttention?: () => void;
  onOpenSettings?: (section: SettingsSectionId) => void;
  onConnectLocal?: (serverUrl: string, token: string) => Promise<void>;
  onSwitchProfile?: (profile: ServerProfile) => Promise<void>;
  onDisconnect?: () => void;
}

function portFromUrl(url: string): string {
  try {
    const parsed = new URL(url);
    return parsed.port ? `:${parsed.port}` : parsed.host;
  } catch {
    return url;
  }
}

export function DesktopTitlebar({
  capabilities,
  connected,
  spaceLabel,
  serverUrl,
  pendingApprovals = 0,
  onOpenCommandPalette,
  onOpenAttention,
  onOpenSettings,
  onConnectLocal,
  onSwitchProfile,
  onDisconnect,
}: DesktopTitlebarProps) {
  const [maximized, setMaximized] = useState(false);
  const [openMenu, setOpenMenu] = useState<"space" | "local" | null>(null);
  const [profiles, setProfiles] = useState<ServerProfile[]>([]);
  const [localInfo, setLocalInfo] = useState<LocalServerInfo | null>(null);
  const [localConfig, setLocalConfig] = useState<LocalServerConfig | null>(null);
  const [localBusy, setLocalBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const headerRef = useRef<HTMLElement | null>(null);

  const refreshLocal = useCallback(async () => {
    const status = await getLocalServerStatus();
    setLocalInfo(status);
  }, []);

  useEffect(() => {
    void refreshLocal();
  }, [connected, serverUrl, refreshLocal]);

  useEffect(() => {
    let active = true;
    const syncMax = () => {
      void windowIsMaximized().then((m) => {
        if (active) setMaximized(m);
      });
    };
    const syncFocus = () => {
      document.documentElement.dataset.windowFocused = document.hasFocus()
        ? "true"
        : "false";
    };
    syncMax();
    syncFocus();
    void refreshLocal();
    const timer = window.setInterval(() => {
      void refreshLocal();
    }, 15_000);

    window.addEventListener("resize", syncMax);
    window.addEventListener("focus", syncFocus);
    window.addEventListener("blur", syncFocus);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener("resize", syncMax);
      window.removeEventListener("focus", syncFocus);
      window.removeEventListener("blur", syncFocus);
    };
  }, [refreshLocal]);

  useEffect(() => {
    if (!openMenu) return;
    const onPointerDown = (e: MouseEvent) => {
      if (headerRef.current && !headerRef.current.contains(e.target as Node)) {
        setOpenMenu(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpenMenu(null);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openMenu]);

  const toggleSpaceMenu = async () => {
    if (openMenu === "space") {
      setOpenMenu(null);
      return;
    }
    setOpenMenu("space");
    try {
      setProfiles(await listServerProfiles());
    } catch {
      setProfiles([]);
    }
  };

  const toggleLocalMenu = async () => {
    if (openMenu === "local") {
      setOpenMenu(null);
      return;
    }
    setOpenMenu("local");
    setLocalError(null);
    await refreshLocal();
    const cfg = await getLocalServerConfig();
    if (cfg) {
      setLocalConfig(cfg);
    }
  };

  const handleStartLocal = async () => {
    setLocalBusy(true);
    setLocalError(null);
    try {
      const { info, token } = await startLocalServer();
      setLocalInfo(info);
      if (onConnectLocal) {
        await onConnectLocal(info.serverUrl, token);
      }
    } catch (err) {
      setLocalError(errorText(err, "启动本机服务端失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleRestartLocal = async () => {
    setLocalBusy(true);
    setLocalError(null);
    try {
      const info = await restartLocalServer();
      setLocalInfo(info);
    } catch (err) {
      setLocalError(errorText(err, "重启本机服务端失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleStopLocal = async () => {
    setLocalBusy(true);
    setLocalError(null);
    try {
      await stopLocalServer();
      setLocalInfo(null);
    } catch (err) {
      setLocalError(errorText(err, "停止本机服务端失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleToggleMaximize = async () => {
    const next = await windowToggleMaximize();
    setMaximized(next);
  };

  const localStateClass = localError
    ? "err"
    : localInfo?.needsUpgrade
      ? "warn"
      : localBusy
        ? "warn"
        : localInfo?.bindMode === "lan"
          ? "ok lan"
          : localInfo
            ? "ok"
            : "idle";

  const localLabel = localError
    ? "本机异常"
    : localBusy
      ? "启动中"
      : localInfo?.needsUpgrade
        ? "需升级 API"
        : localInfo
          ? localInfo.bindMode === "lan"
            ? `运行中 :${localInfo.port} · 局域网`
            : `运行中 ${portFromUrl(localInfo.serverUrl)}`
          : "已停止";

  const bindMode = localInfo?.bindMode ?? localConfig?.bindMode ?? "loopback";
  const displayPort = localInfo?.port ?? localConfig?.port ?? 4939;

  return (
    <header
      ref={headerRef}
      className="desktop-titlebar"
      id="desktop-titlebar"
      aria-label="窗口标题栏"
    >
      {/* Left interactive controls: NEVER put data-tauri-drag-region on buttons/pills */}
      <div className="titlebar-left">
        <span className="titlebar-brand-mark" aria-hidden="true">
          OM
        </span>

        {connected ? (
          <div style={{ position: "relative" }}>
            <button
              type="button"
              className="titlebar-space-pill"
              onClick={() => void toggleSpaceMenu()}
              aria-expanded={openMenu === "space"}
              title={serverUrl || spaceLabel}
            >
              <span>{spaceLabel || "OpenMirasim"}</span>
              <ChevronDown size={12} />
            </button>

            {openMenu === "space" && (
              <div className="desktop-popover" role="dialog" aria-label="空间切换">
                <div className="desktop-popover-head">
                  <strong>{spaceLabel || "当前空间"}</strong>
                  {serverUrl && <span className="desktop-popover-sub">{serverUrl}</span>}
                </div>

                {onOpenSettings && (
                  <div className="desktop-popover-list">
                    <button
                      type="button"
                      className="desktop-popover-item"
                      onClick={() => {
                        setOpenMenu(null);
                        onOpenSettings("space");
                      }}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <SlidersHorizontal size={13} />
                        <span>空间设置</span>
                      </span>
                    </button>
                    <button
                      type="button"
                      className="desktop-popover-item"
                      onClick={() => {
                        setOpenMenu(null);
                        onOpenSettings("app");
                      }}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <Info size={13} />
                        <span>版本与更新</span>
                      </span>
                    </button>
                  </div>
                )}

                {profiles.length > 0 && (
                  <div className="desktop-popover-list">
                    {profiles.map((p) => (
                      <button
                        key={p.id}
                        type="button"
                        className="desktop-popover-item"
                        onClick={() => {
                          setOpenMenu(null);
                          if (onSwitchProfile) {
                            void onSwitchProfile(p);
                          }
                        }}
                      >
                        <Server size={13} />
                        <span className="desktop-popover-item-text">
                          <span>{p.name}</span>
                          <small>{p.id === LOCAL_PROFILE_ID ? "本机托管" : p.serverUrl}</small>
                        </span>
                      </button>
                    ))}
                  </div>
                )}

                {onDisconnect && (
                  <div className="desktop-popover-foot">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        setOpenMenu(null);
                        onDisconnect();
                      }}
                    >
                      <LogOut size={12} />
                      <span>切换服务器 / 断开</span>
                    </button>
                  </div>
                )}
              </div>
            )}
          </div>
        ) : (
          <span className="titlebar-space-pill" aria-label="OpenMirasim">
            OpenMirasim
          </span>
        )}

        <div style={{ position: "relative" }}>
          <button
            type="button"
            className={`local-server-pill ${localStateClass}`}
            onClick={() => void toggleLocalMenu()}
            aria-expanded={openMenu === "local"}
            title="本机 om-server 状态与快捷控制"
          >
            <span className="local-server-dot" aria-hidden="true" />
            <span>{localLabel}</span>
          </button>

          {openMenu === "local" && (
            <div className="desktop-popover" role="dialog" aria-label="本机服务端状态">
              <div className="desktop-popover-head">
                <strong>本机 om-server</strong>
                <span className="desktop-popover-sub">
                  {localBusy
                    ? "启动中…"
                    : localInfo
                      ? `运行中 · v${localInfo.version}`
                      : localConfig?.hasBundledBinary === false
                        ? "未检测到二进制"
                        : "已停止"}
                </span>
              </div>

              {localError && (
                <div className="error-banner" role="alert" style={{ margin: "2px 0" }}>
                  {localError}
                </div>
              )}

              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  padding: "8px 10px",
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--surface-card)",
                  fontSize: 12,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ color: "var(--ink-muted)" }}>地址</span>
                  <code style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>
                    {localInfo?.serverUrl ?? "未运行"}
                  </code>
                </div>
                <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ color: "var(--ink-muted)" }}>模式</span>
                  <span>
                    {bindMode === "lan" ? "局域网 (0.0.0.0)" : "仅本机 (127.0.0.1)"}
                  </span>
                </div>
                <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ color: "var(--ink-muted)" }}>端口</span>
                  <code style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}>
                    {displayPort}
                  </code>
                </div>
              </div>

              <div className="desktop-popover-actions">
                {localInfo ? (
                  <>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={localBusy}
                      onClick={() => void handleRestartLocal()}
                    >
                      <RefreshCw size={12} />
                      <span>重启</span>
                    </button>
                    <button
                      type="button"
                      className="btn btn-danger btn-sm"
                      disabled={localBusy}
                      onClick={() => void handleStopLocal()}
                    >
                      <Square size={11} />
                      <span>停止</span>
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    disabled={localBusy}
                    onClick={() => void handleStartLocal()}
                  >
                    <Server size={12} />
                    <span>{localBusy ? "启动中…" : "启动本机服务端"}</span>
                  </button>
                )}
              </div>

              {onOpenSettings && (
                <button
                  type="button"
                  className="btn btn-sm"
                  style={{ width: "100%", justifyContent: "center" }}
                  onClick={() => {
                    setOpenMenu(null);
                    onOpenSettings("app");
                  }}
                >
                  <Settings size={12} />
                  <span>在设置中配置服务端…</span>
                </button>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Empty drag spacer: ONLY empty spacers carry `data-tauri-drag-region` */}
      <div
        className="titlebar-drag-spacer"
        data-tauri-drag-region
        onDoubleClick={() => void handleToggleMaximize()}
      />

      {connected && onOpenCommandPalette && (
        <button
          type="button"
          className="titlebar-cmd-trigger"
          onClick={onOpenCommandPalette}
          aria-label="打开命令面板"
          title="搜索会话、支柱或动作 (Ctrl+K)"
        >
          <Search size={12} />
          <span>搜索会话或命令…</span>
          <kbd>Ctrl+K</kbd>
        </button>
      )}

      <div
        className="titlebar-drag-spacer"
        data-tauri-drag-region
        onDoubleClick={() => void handleToggleMaximize()}
      />

      {/* Right controls + Win11 native window control triplet */}
      <div className="titlebar-right">
        {connected && onOpenAttention && (
          <button
            type="button"
            className="titlebar-bell-btn"
            onClick={onOpenAttention}
            aria-label={
              pendingApprovals > 0
                ? `${pendingApprovals} 项待审批`
                : "待处理通知"
            }
            title="待处理与审批"
          >
            <Bell size={13} />
            {pendingApprovals > 0 && (
              <span className="titlebar-bell-badge">
                {pendingApprovals > 99 ? "99+" : pendingApprovals}
              </span>
            )}
          </button>
        )}

        <div className="titlebar-win-controls">
          <button
            type="button"
            className="titlebar-win-btn"
            aria-label="最小化"
            onClick={() => void windowMinimize()}
          >
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
              <path d="M1 5h8" stroke="currentColor" strokeWidth="1" fill="none" />
            </svg>
          </button>
          <button
            type="button"
            className="titlebar-win-btn"
            aria-label={maximized ? "还原窗口" : "最大化"}
            onClick={() => void handleToggleMaximize()}
          >
            {maximized ? (
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <path
                  d="M2.5 3.5h4.5v4.5h-4.5zM3.5 3.5V2h4.5v4.5H7"
                  stroke="currentColor"
                  strokeWidth="1"
                  fill="none"
                />
              </svg>
            ) : (
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <rect
                  x="1.5"
                  y="1.5"
                  width="7"
                  height="7"
                  stroke="currentColor"
                  strokeWidth="1"
                  fill="none"
                />
              </svg>
            )}
          </button>
          <button
            type="button"
            className="titlebar-win-btn close"
            aria-label={capabilities.closeToTray ? "最小化到托盘" : "关闭窗口"}
            onClick={() => void windowCloseOrHide()}
          >
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
              <path
                d="M1.5 1.5l7 7M8.5 1.5l-7 7"
                stroke="currentColor"
                strokeWidth="1.1"
                fill="none"
              />
            </svg>
          </button>
        </div>
      </div>
    </header>
  );
}
