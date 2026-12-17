import {
  AlertCircle,
  Check,
  Copy,
  Download,
  ExternalLink,
  FolderOpen,
  Globe,
  Info,
  Power,
  RefreshCw,
  Server,
  Square,
  Terminal,
  Wifi,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { PushNotificationPanel } from "../components/TeamConsole";
import {
  copyTextToClipboard,
  errorText,
  getLocalServerConfig,
  getLocalServerStatus,
  isTauriDesktop,
  isTauriMobile,
  loadProfileTokenFromKeychain,
  openLocalDataDir,
  quitApp,
  readLocalServerLogs,
  restartLocalServer,
  saveLocalServerConfig,
  setCloseBehavior,
  startLocalServer,
  stopLocalServer,
  type DesktopCapabilities,
  type LocalServerBindMode,
  type LocalServerConfig,
  type LocalServerInfo,
} from "../desktop/tauriBridge";
import type { OpenMirasimClient } from "../protocol/client";
import {
  isSafeHttpUrl,
  roleCan,
  type ConnectionState,
  type Principal,
  type ServerInfo,
} from "../protocol/types";
import {
  createInitialServerUpdateModel,
  formatVersionLabel,
  getApplyButtonDisabledReason,
  getServerUpdateChip,
  getTrackedServerUpdateSnapshot,
  hydrateTrackedServerUpdate,
  isCheckButtonDisabled,
  markPostUpdateRecovery,
  shouldShowApplyButton,
  startTrackedApplyServerUpdate,
  startTrackedCheckServerUpdate,
  subscribeServerUpdate,
  type ServerUpdateModel,
} from "./serverUpdate";

export interface LocalServerSettingsPanelProps {
  client: OpenMirasimClient;
  principal?: Principal | null;
  serverInfo: ServerInfo | null;
  connectionState?: ConnectionState;
  desktopCapabilities?: DesktopCapabilities | null;
  onCloseToTrayChanged?: (enabled: boolean) => void;
  pushEnabled?: boolean;
  onPushStateChanged?: (enabled: boolean) => void;
  onConnectLocal?: (serverUrl: string, token: string) => Promise<void>;
  onServerVersionUpdated?: (serverVersion: string) => void;
  initialUpdateModel?: ServerUpdateModel;
  clientVersion?: string;
  revision?: number;
}

function formatPublishedAt(raw?: string | null): string | null {
  if (!raw) return null;
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return raw;
  return date.toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function connectionStateLabel(state?: ConnectionState): {
  label: string;
  tone: "ok" | "warn" | "err" | "";
} {
  switch (state) {
    case "connected":
      return { label: "已连接", tone: "ok" };
    case "catching_up":
      return { label: "补齐事件中", tone: "warn" };
    case "reconnecting":
      return { label: "重连中", tone: "warn" };
    case "connecting":
      return { label: "连接中", tone: "warn" };
    case "error":
      return { label: "连接异常", tone: "err" };
    default:
      return { label: "在线会话", tone: "ok" };
  }
}

export function LocalServerSettingsPanel({
  client,
  principal,
  serverInfo,
  connectionState,
  desktopCapabilities,
  onCloseToTrayChanged,
  pushEnabled,
  onPushStateChanged,
  onConnectLocal,
  onServerVersionUpdated,
  initialUpdateModel,
  clientVersion = "0.1.0",
  revision = 0,
}: LocalServerSettingsPanelProps) {
  const desktopHosted = isTauriDesktop() && !isTauriMobile();
  const canManageSpace = Boolean(
    principal && roleCan(principal.role, "manage_space")
  );

  const [updateModel, setUpdateModel] = useState<ServerUpdateModel>(() => {
    if (initialUpdateModel) return initialUpdateModel;
    return (
      getTrackedServerUpdateSnapshot(client.serverUrl)?.model ??
      createInitialServerUpdateModel()
    );
  });
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const [localInfo, setLocalInfo] = useState<LocalServerInfo | null>(null);
  const [localConfig, setLocalConfig] = useState<LocalServerConfig | null>(null);
  const [localBusy, setLocalBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [localNotice, setLocalNotice] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const [cfgBindMode, setCfgBindMode] = useState<LocalServerBindMode>("loopback");
  const [cfgPort, setCfgPort] = useState("4939");
  const [cfgSpaceName, setCfgSpaceName] = useState("default");
  const [cfgAutoStart, setCfgAutoStart] = useState(false);
  const [cfgAllowWebUi, setCfgAllowWebUi] = useState(true);
  const [cfgGatewayUrl, setCfgGatewayUrl] = useState("");
  const [cfgGatewaySecret, setCfgGatewaySecret] = useState("");
  const [cfgClearGatewaySecret, setCfgClearGatewaySecret] = useState(false);
  const [cfgGatewayTicket, setCfgGatewayTicket] = useState("");

  const [logs, setLogs] = useState<string[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [closeToTray, setCloseToTray] = useState(
    desktopCapabilities?.closeToTray ?? true
  );

  useEffect(() => {
    if (desktopCapabilities) {
      setCloseToTray(desktopCapabilities.closeToTray);
    }
  }, [desktopCapabilities]);

  const syncConfigDraft = useCallback((cfg: LocalServerConfig) => {
    setLocalConfig(cfg);
    setCfgBindMode(cfg.bindMode);
    setCfgPort(String(cfg.port));
    setCfgSpaceName(cfg.spaceName);
    setCfgAutoStart(cfg.autoStart);
    setCfgAllowWebUi(cfg.allowWebUi);
    setCfgGatewayUrl(cfg.gatewayUrl ?? "");
    setCfgGatewayTicket(cfg.gatewayClientTicket ?? "");
    setCfgGatewaySecret("");
    setCfgClearGatewaySecret(false);
  }, []);

  const refreshLocal = useCallback(async () => {
    if (!desktopHosted) return;
    const [status, cfg] = await Promise.all([
      getLocalServerStatus(),
      getLocalServerConfig(),
    ]);
    setLocalInfo(status);
    if (cfg) {
      syncConfigDraft(cfg);
    }
  }, [desktopHosted, syncConfigDraft]);

  useEffect(() => {
    void refreshLocal();
  }, [refreshLocal, revision]);

  useEffect(() => {
    if (initialUpdateModel) return;
    let active = true;
    const unsubscribe = subscribeServerUpdate(client.serverUrl, (nextModel) => {
      if (active && mountedRef.current) {
        setUpdateModel(nextModel);
      }
    });
    const tracked = getTrackedServerUpdateSnapshot(client.serverUrl);
    if (tracked && (tracked.inFlight || tracked.postUpdateRecovery)) {
      setUpdateModel(tracked.model);
    }
    void hydrateTrackedServerUpdate(client, createInitialServerUpdateModel()).then(
      (hydrated) => {
        if (active && mountedRef.current) {
          setUpdateModel(hydrated);
        }
      }
    );
    return () => {
      active = false;
      unsubscribe();
    };
  }, [client, initialUpdateModel]);

  const handleCheckServerUpdate = async () => {
    const next = await startTrackedCheckServerUpdate(client, updateModel);
    if (mountedRef.current) {
      setUpdateModel(next);
    }
  };

  const handleApplyServerUpdate = async () => {
    if (!canManageSpace) return;
    const next = await startTrackedApplyServerUpdate(client, updateModel, {
      desktopHosted,
      localInfo,
      restartLocalServer,
      loadProfileTokenFromKeychain,
      onConnectLocal,
      onLocalInfoUpdated: (info) => {
        if (mountedRef.current) {
          setLocalInfo(info);
        }
      },
      onServerVersionUpdated,
    });
    if (mountedRef.current) {
      setUpdateModel(next);
    }
  };

  const handleCopyText = async (key: string, text: string) => {
    const ok = await copyTextToClipboard(text);
    if (!ok) {
      setLocalError("复制失败，请手动选中复制");
      return;
    }
    setCopiedKey(key);
    window.setTimeout(() => {
      setCopiedKey((prev) => (prev === key ? null : prev));
    }, 1800);
  };

  const handleSaveServerConfig = async (applyRestart: boolean) => {
    setLocalBusy(true);
    setLocalError(null);
    setLocalNotice(null);
    try {
      const parsedPort = Number.parseInt(cfgPort.trim() || "4939", 10);
      if (Number.isNaN(parsedPort) || parsedPort < 0 || parsedPort > 65535) {
        setLocalError("监听端口必须是 0–65535 之间的整数");
        return;
      }
      const saved = await saveLocalServerConfig({
        bindMode: cfgBindMode,
        port: parsedPort,
        spaceName: cfgSpaceName.trim() || "default",
        autoStart: cfgAutoStart,
        allowWebUi: cfgAllowWebUi,
        gatewayUrl: cfgGatewayUrl.trim() || null,
        gatewayClientTicket: cfgGatewayTicket.trim() || null,
        gatewaySecret: cfgGatewaySecret.trim() || null,
        clearGatewaySecret: cfgClearGatewaySecret,
      });
      syncConfigDraft(saved);

      if (applyRestart) {
        const info = localInfo
          ? await restartLocalServer()
          : (await startLocalServer()).info;
        setLocalInfo(info);
        if (onConnectLocal) {
          const token = await loadProfileTokenFromKeychain(info.profileId);
          if (token) {
            await onConnectLocal(info.serverUrl, token);
          }
        }
        if (showLogs) {
          setLogs(await readLocalServerLogs(80));
        }
        setLocalNotice(
          info.bindMode === "lan"
            ? `已启用局域网服务端模式（${info.listenAddr}）`
            : `已重启本机服务端（${info.listenAddr}）`
        );
      } else {
        setLocalNotice("服务端配置已保存（重启本机服务端后生效）");
      }
    } catch (err) {
      setLocalError(errorText(err, "保存服务端配置失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleStartLocal = async () => {
    setLocalBusy(true);
    setLocalError(null);
    setLocalNotice(null);
    try {
      const { info, token } = await startLocalServer();
      setLocalInfo(info);
      if (onConnectLocal) {
        await onConnectLocal(info.serverUrl, token);
      }
      setLocalNotice(`已启动本机服务端（${info.listenAddr}）`);
    } catch (err) {
      setLocalError(errorText(err, "启动本机服务端失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleRestartLocal = async () => {
    setLocalBusy(true);
    setLocalError(null);
    setLocalNotice(null);
    try {
      const info = await restartLocalServer();
      setLocalInfo(info);
      if (updateModel.uiState === "restart_required") {
        const recovered: ServerUpdateModel = {
          ...updateModel,
          uiState: "up_to_date",
          info: updateModel.info
            ? {
                ...updateModel.info,
                current_version: info.version,
                latest_version: info.version,
                state: "up_to_date",
                update_available: false,
                can_apply: false,
                checked_at: Date.now(),
              }
            : null,
          error: null,
          errorPhase: null,
          notice: `服务端已更新至 ${formatVersionLabel(info.version)} 并重启生效`,
          hasChecked: true,
        };
        markPostUpdateRecovery(client.serverUrl, recovered);
        setUpdateModel(recovered);
      }
      if (onConnectLocal) {
        const token = await loadProfileTokenFromKeychain(info.profileId);
        if (token) {
          await onConnectLocal(info.serverUrl, token);
        }
      }
      onServerVersionUpdated?.(info.version);
      if (showLogs) {
        setLogs(await readLocalServerLogs(80));
      }
      setLocalNotice(`已重启本机服务端（${info.listenAddr}）`);
    } catch (err) {
      setLocalError(errorText(err, "重启本机服务端失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleStopLocal = async () => {
    setLocalBusy(true);
    setLocalError(null);
    setLocalNotice(null);
    try {
      await stopLocalServer();
      setLocalInfo(null);
      setLocalNotice("已停止本机服务端");
    } catch (err) {
      setLocalError(errorText(err, "停止本机服务端失败"));
    } finally {
      setLocalBusy(false);
    }
  };

  const handleToggleLogs = async () => {
    const next = !showLogs;
    setShowLogs(next);
    if (next) {
      setLogs(await readLocalServerLogs(80));
    }
  };

  const handleRefreshLogs = async () => {
    setLogs(await readLocalServerLogs(80));
  };

  const handleToggleCloseBehavior = async () => {
    const next = !closeToTray;
    setCloseToTray(next);
    await setCloseBehavior(next);
    onCloseToTrayChanged?.(next);
  };

  const conn = connectionStateLabel(connectionState);
  const updateChip = getServerUpdateChip(updateModel);
  const showApplyBtn = shouldShowApplyButton(updateModel);
  const applyDisabledReason = getApplyButtonDisabledReason(
    updateModel,
    canManageSpace
  );
  const checkDisabled = isCheckButtonDisabled(updateModel);
  const releaseTag =
    updateModel.info?.latest_tag ||
    formatVersionLabel(updateModel.info?.latest_version);
  const publishedLabel = formatPublishedAt(updateModel.info?.published_at);

  return (
    <div className="settings-section-stack" id="settings-app-panel">
      {/* 1. Connection status & version */}
      <div className="settings-card" id="settings-version-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <Info size={15} />
              <span>连接与版本信息</span>
            </h3>
            <p className="settings-card-desc">
              当前客户端、所连空间服务端与通信协议状态概览。
            </p>
          </div>
          <div className="settings-card-chips">
            <span id="server-update-chip" className={`chip ${updateChip.tone}`}>
              {updateChip.label}
            </span>
            <span className={`chip ${conn.tone}`}>
              <Wifi size={11} style={{ marginRight: 4, verticalAlign: "-1px" }} />
              {conn.label}
            </span>
          </div>
        </div>

        <div className="settings-kv-grid">
          <div className="settings-kv-item">
            <span>客户端版本</span>
            <strong className="input-mono">
              v{clientVersion} ({desktopHosted ? "桌面端" : isTauriMobile() ? "移动端" : "Web"})
            </strong>
          </div>
          <div className="settings-kv-item">
            <span>服务端版本</span>
            <strong className="input-mono">
              {serverInfo?.serverVersion
                ? serverInfo.serverVersion.startsWith("v")
                  ? serverInfo.serverVersion
                  : `v${serverInfo.serverVersion}`
                : "未知"}
            </strong>
          </div>
          <div className="settings-kv-item">
            <span>当前连接主机</span>
            <strong className="input-mono">{client.serverUrl || "本地 Mock"}</strong>
          </div>
          <div className="settings-kv-item">
            <span>空间标识 / 模式</span>
            <strong>
              {serverInfo?.spaceLabel || "OpenMirasim"} ·{" "}
              {client.mode === "mock" ? "Mock 演示" : "HTTP/WS"}
            </strong>
          </div>
        </div>

        <div className="server-update-panel">
          {updateModel.hasChecked &&
            updateModel.info &&
            (releaseTag || updateModel.info.release_url || publishedLabel) && (
              <div className="server-update-meta" id="server-update-meta">
                {releaseTag && (
                  <span className="server-update-meta-tag input-mono">
                    最新版本：{releaseTag}
                  </span>
                )}
                {publishedLabel && (
                  <span className="server-update-meta-time">
                    发布时间：{publishedLabel}
                  </span>
                )}
                {isSafeHttpUrl(updateModel.info.release_url) && (
                  <a
                    className="server-update-release-link"
                    href={updateModel.info.release_url}
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    <span>GitHub Release</span>
                    <ExternalLink size={11} />
                  </a>
                )}
              </div>
            )}

          <div className="settings-action-row">
            <button
              type="button"
              id="check-server-update-btn"
              className="btn btn-sm"
              disabled={checkDisabled}
              onClick={() => void handleCheckServerUpdate()}
            >
              <RefreshCw
                size={12}
                className={updateModel.uiState === "checking" ? "spin" : undefined}
              />
              <span>检查更新</span>
            </button>

            {showApplyBtn && (
              <button
                type="button"
                id="apply-server-update-btn"
                className="btn btn-primary btn-sm"
                disabled={Boolean(applyDisabledReason)}
                title={
                  applyDisabledReason ??
                  "从 GitHub Release 下载校验更新包并重启生效"
                }
                onClick={() => void handleApplyServerUpdate()}
              >
                <Download size={12} />
                <span>更新服务端</span>
              </button>
            )}

            {updateModel.uiState === "restart_required" &&
              desktopHosted &&
              localInfo && (
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  disabled={localBusy}
                  onClick={() => void handleRestartLocal()}
                >
                  <RefreshCw size={12} />
                  <span>立即重启生效</span>
                </button>
              )}
          </div>

          {showApplyBtn &&
            applyDisabledReason &&
            updateModel.uiState !== "updating" &&
            updateModel.uiState !== "restarting" && (
              <p className="server-update-hint" id="server-update-blocker-hint">
                {applyDisabledReason}
              </p>
            )}

          {updateModel.error && (
            <div
              id="server-update-error"
              className="error-banner"
              role="alert"
            >
              <AlertCircle
                size={14}
                style={{ flexShrink: 0, marginTop: 1 }}
              />
              <span>{updateModel.error}</span>
            </div>
          )}

          {updateModel.notice && !updateModel.error && (
            <div
              id="server-update-notice"
              className="settings-notice-banner"
              role="status"
            >
              <span>{updateModel.notice}</span>
            </div>
          )}
        </div>
      </div>

      {/* 2. PWA Push notifications */}
      <div className="settings-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <span>审批通知与推送</span>
            </h3>
            <p className="settings-card-desc">
              当 Agent 需要人工审批或任务异常时，通过浏览器通知或 Web Push 推送提醒。
            </p>
          </div>
        </div>
        <PushNotificationPanel
          client={client}
          pushEnabled={pushEnabled}
          onPushStateChanged={onPushStateChanged}
          revision={revision}
        />
      </div>

      {/* 3. Desktop local om-server hosting & lifecycle */}
      {desktopHosted ? (
        <div className="settings-card" id="settings-local-server-card">
          <div className="settings-card-head">
            <div>
              <h3 className="settings-card-title">
                <Server size={15} />
                <span>
                  {localInfo?.bindMode === "lan"
                    ? "本机服务端 · 局域网模式"
                    : "本机 om-server 托管"}
                </span>
              </h3>
              <p className="settings-card-desc">
                {localInfo
                  ? `${localInfo.listenAddr} · v${localInfo.version}`
                  : localConfig?.hasBundledBinary === false
                    ? "未检测到内置 om-server 可执行文件"
                    : "本机服务端当前未启动"}
              </p>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
              {localInfo?.needsUpgrade && (
                <span className="chip warn">需升级 API</span>
              )}
              <span className={`chip ${localInfo ? "ok" : ""}`}>
                {localInfo ? "运行中" : "已停止"}
              </span>
              <button
                type="button"
                className="icon-btn"
                onClick={() => void refreshLocal()}
                disabled={localBusy}
                aria-label="刷新本机服务端状态"
              >
                <RefreshCw size={13} className={localBusy ? "spin" : undefined} />
              </button>
            </div>
          </div>

          {localError && (
            <div className="error-banner" role="alert">
              <span>{localError}</span>
            </div>
          )}
          {localNotice && (
            <div className="settings-notice-banner" role="status">
              <span>{localNotice}</span>
            </div>
          )}

          {/* Shareable LAN URLs & gateway connect code */}
          {localInfo && (localInfo.lanUrls.length > 0 || localInfo.connectCode) && (
            <div className="server-share-box">
              {localInfo.lanUrls.length > 0 && (
                <div className="server-share-group">
                  <div className="server-share-label">
                    <Globe size={12} />
                    <span>
                      局域网访问地址
                      {localInfo.webUiEnabled ? "（浏览器打开即用 Web 端）" : ""}
                    </span>
                  </div>
                  {localInfo.lanUrls.map((url) => (
                    <div key={url} className="server-share-row">
                      <code>{url}</code>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => void handleCopyText(`lan:${url}`, url)}
                      >
                        {copiedKey === `lan:${url}` ? <Check size={12} /> : <Copy size={12} />}
                        <span>{copiedKey === `lan:${url}` ? "已复制" : "复制"}</span>
                      </button>
                    </div>
                  ))}
                  <p className="server-share-hint">
                    手机或同事电脑同局域网打开上述地址，或在「空间设置 → 成员邀请」生成邀请链接加入；若无法连接请在 Windows 防火墙放行 TCP {localInfo.port} 端口。
                  </p>
                </div>
              )}

              {localInfo.connectCode && (
                <div className="server-share-group">
                  <div className="server-share-label">
                    <span>公网中继连接码（手机客户端可用）</span>
                  </div>
                  <div className="server-share-row">
                    <code className="truncate-code">{localInfo.connectCode}</code>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() =>
                        void handleCopyText("code", localInfo.connectCode || "")
                      }
                    >
                      {copiedKey === "code" ? <Check size={12} /> : <Copy size={12} />}
                      <span>{copiedKey === "code" ? "已复制" : "复制"}</span>
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}

          {/* Lifecycle action bar */}
          <div className="settings-action-row">
            {localInfo ? (
              <>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={localBusy}
                  onClick={() => void handleRestartLocal()}
                >
                  <RefreshCw size={12} />
                  <span>重启服务端</span>
                </button>
                <button
                  type="button"
                  className="btn btn-danger btn-sm"
                  disabled={localBusy}
                  onClick={() => void handleStopLocal()}
                >
                  <Square size={11} />
                  <span>停止服务端</span>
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

            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void openLocalDataDir()}
            >
              <FolderOpen size={12} />
              <span>打开数据目录</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void handleToggleLogs()}
            >
              <Terminal size={12} />
              <span>{showLogs ? "隐藏日志" : "查看日志"}</span>
            </button>
            {showLogs && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void handleRefreshLogs()}
              >
                <RefreshCw size={12} />
                <span>刷新日志</span>
              </button>
            )}
          </div>

          {showLogs && (
            <pre className="settings-logs-viewer">
              {logs.length > 0 ? logs.join("\n") : "暂无日志输出"}
            </pre>
          )}

          {/* Local server config form */}
          <div className="server-config-form">
            <div className="server-config-row">
              <span className="server-config-label">监听范围</span>
              <div className="local-host-mode" role="group" aria-label="监听范围">
                <button
                  type="button"
                  aria-pressed={cfgBindMode === "loopback"}
                  onClick={() => setCfgBindMode("loopback")}
                >
                  仅本机 (127.0.0.1)
                </button>
                <button
                  type="button"
                  aria-pressed={cfgBindMode === "lan"}
                  onClick={() => setCfgBindMode("lan")}
                >
                  局域网 (0.0.0.0)
                </button>
              </div>
            </div>

            <div className="server-config-grid">
              <label className="server-config-field">
                <span>监听端口</span>
                <input
                  className="input input-mono"
                  type="number"
                  min={0}
                  max={65535}
                  value={cfgPort}
                  onChange={(e) => setCfgPort(e.target.value)}
                />
              </label>
              <label className="server-config-field">
                <span>空间名称</span>
                <input
                  className="input"
                  type="text"
                  maxLength={64}
                  value={cfgSpaceName}
                  onChange={(e) => setCfgSpaceName(e.target.value)}
                />
              </label>
            </div>

            <label className="desktop-popover-toggle">
              <input
                type="checkbox"
                checked={cfgAllowWebUi}
                onChange={(e) => setCfgAllowWebUi(e.target.checked)}
              />
              <span>托管内置 Web 前端（供局域网浏览器访问）</span>
            </label>
            <label className="desktop-popover-toggle">
              <input
                type="checkbox"
                checked={cfgAutoStart}
                onChange={(e) => setCfgAutoStart(e.target.checked)}
              />
              <span>启动桌面客户端时自动拉起本机服务端</span>
            </label>

            <details className="server-gateway-details">
              <summary>可选：公网中继网关（手机外网连回家中电脑）</summary>
              <div className="server-gateway-fields">
                <label className="server-config-field">
                  <span>Gateway URL</span>
                  <input
                    className="input input-mono"
                    type="text"
                    placeholder="wss://gw.example.com"
                    value={cfgGatewayUrl}
                    onChange={(e) => setCfgGatewayUrl(e.target.value)}
                  />
                </label>
                <label className="server-config-field">
                  <span>
                    Gateway Secret
                    {localConfig?.hasGatewaySecret ? "（已存钥匙串）" : ""}
                  </span>
                  <input
                    className="input input-mono"
                    type="password"
                    placeholder={
                      localConfig?.hasGatewaySecret
                        ? "留空保持已保存密钥不变"
                        : "输入中继网关注册密钥"
                    }
                    value={cfgGatewaySecret}
                    onChange={(e) => setCfgGatewaySecret(e.target.value)}
                  />
                </label>
                {localConfig?.hasGatewaySecret && (
                  <label className="desktop-popover-toggle">
                    <input
                      type="checkbox"
                      checked={cfgClearGatewaySecret}
                      onChange={(e) => setCfgClearGatewaySecret(e.target.checked)}
                    />
                    <span>清除已保存的 Gateway Secret</span>
                  </label>
                )}
                <label className="server-config-field">
                  <span>Client Ticket（可选）</span>
                  <input
                    className="input input-mono"
                    type="text"
                    placeholder="如网关要求客户端票据则填写"
                    value={cfgGatewayTicket}
                    onChange={(e) => setCfgGatewayTicket(e.target.value)}
                  />
                </label>
              </div>
            </details>

            <div className="server-config-actions">
              <button
                type="button"
                className="btn btn-sm"
                disabled={localBusy}
                onClick={() => void handleSaveServerConfig(false)}
              >
                仅保存
              </button>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={localBusy}
                onClick={() => void handleSaveServerConfig(true)}
              >
                {localBusy
                  ? "应用中…"
                  : localInfo
                    ? "保存并重启生效"
                    : "保存并启动服务端"}
              </button>
            </div>
          </div>

          {/* Desktop tray & quit behavior */}
          <div className="settings-desktop-foot">
            <label className="desktop-popover-toggle">
              <input
                type="checkbox"
                checked={closeToTray}
                onChange={() => void handleToggleCloseBehavior()}
              />
              <span>点击窗口关闭按钮时最小化到系统托盘</span>
            </label>
            <button
              type="button"
              className="btn btn-danger btn-sm"
              onClick={() => void quitApp()}
              title="彻底退出 OpenMirasim 并停止本机服务"
            >
              <Power size={12} />
              <span>彻底退出应用</span>
            </button>
          </div>
        </div>
      ) : (
        <div className="settings-card">
          <div className="settings-card-head">
            <div>
              <h3 className="settings-card-title">
                <Server size={15} />
                <span>本机服务端托管</span>
              </h3>
              <p className="settings-card-desc">
                当前运行在 Web / 移动浏览器环境中。如需一键启停本机 `om-server`、配置局域网共享或最小化托盘，请使用桌面端应用。
              </p>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
