import {
  Activity,
  AlertCircle,
  Bell,
  BellRing,
  Columns2,
  GitCompare,
  Menu,
  MessageSquare,
  Monitor,
  Terminal as TermIcon,
  Wifi,
  WifiOff,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { AutomationConsole } from "./components/AutomationConsole";
import { useAttentionBadge } from "./components/AttentionInbox";
import { Composer } from "./components/Composer";
import { ConnectView } from "./components/ConnectView";
import { EventInspector } from "./components/EventInspector";
import { HubConsole } from "./components/HubConsole";
import { MobileNav, type MobileTab } from "./components/MobileNav";
import {
  applyDeviceInfo,
  readDeviceInfo,
  syncSystemBars,
  useAndroidBackStack,
  useDeviceTheme,
} from "./desktop/device";
import { NewSessionModal } from "./components/NewSessionModal";
import { SessionStream } from "./components/SessionStream";
import { SessionBranches, type BranchTarget } from "./components/SessionBranches";
import { subscribeSessionFeed } from "./components/sessionFeed";
import { sessionDraft } from "./components/sessionDraft";
import { SplitWorkbench } from "./components/SplitWorkbench";
import { readSplitLayout, saveSplitLayout, sessionPreferenceKey, visibleSplitSessions } from "./components/splitLayout";
import { sessionDisplayTitle, Sidebar } from "./components/Sidebar";
import { TeamConsole } from "./components/TeamConsole";
import { hasJoinInProgress, invitationCode } from "./components/JoinSpace";
import { SessionSharing, useSessionAccess } from "./components/SessionSharing";
import { useTeamUpdates } from "./components/teamUpdates";
import { TeamWorkspace, type WorkspaceEntry } from "./components/TeamWorkspace";
import { TerminalPanel } from "./components/TerminalPanel";
import { WorktreeDrawer } from "./components/WorktreeDrawer";
import {
  computeProfileId,
  getDesktopCapabilities,
  isConnectCode,
  isTauriDesktop,
  isTauriMobile,
  listServerProfiles,
  loadProfileTokenFromKeychain,
  LOCAL_PROFILE_ID,
  openGateway,
  sendNativeDesktopNotification,
  setWindowTheme,
  startLocalServer,
  updateTrayBadge,
  type DesktopCapabilities,
} from "./desktop/tauriBridge";
import { parseRoute, scrubLegacyQueryParams, serializeRoute } from "./router/routes";
import { CommandPalette } from "./shell/CommandPalette";
import { DesktopTitlebar } from "./shell/DesktopTitlebar";
import { TopPillNav } from "./shell/TopPillNav";
import { useKeybindings } from "./shell/useKeybindings";
import type { OpenMirasimClient } from "./protocol/client";
import { HttpOpenMirasimClient } from "./protocol/httpClient";
import { MockOpenMirasimClient } from "./protocol/mockClient";
import type { SessionProjection } from "./protocol/reducer";
import {
  isSafeHttpUrl,
  roleCan,
  type ApprovalDecision,
  type ApprovalId,
  type ConnectionState,
  type CreateSessionRequest,
  type HarnessDescriptor,
  type Principal,
  type QueuedPromptId,
  type RemoteScreenInfo,
  type ServerInfo,
  type ServerProfile,
  type SessionEvent,
  type SessionSummary,
  type SubmitMode,
  type WorkspaceSummary,
} from "./protocol/types";
import {
  disableApprovalPush,
  enableApprovalPush,
  notifyPendingApproval,
  readPushPreference,
  registerServiceWorker,
  subscribeServiceWorkerActions,
} from "./pwa/push";

const AUTH_STORAGE_KEY = "openmirasim.auth.v1";
/** The theme the member picked; without one the app follows the device. */
const THEME_STORAGE_KEY = "openmirasim.theme_choice.v2";
const ACTIVE_SESSION_KEY = "openmirasim.active_session.v1";

interface SavedAuth {
  mode: "http" | "mock";
  serverUrl: string;
  token: string;
}

function readSavedAuth(): SavedAuth | null {
  try {
    const raw = window.localStorage.getItem(AUTH_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as SavedAuth;
    if (parsed && (parsed.mode === "http" || parsed.mode === "mock")) {
      return parsed;
    }
  } catch {
    // ignore storage failures
  }
  return null;
}

function readSavedTheme(): "dark" | "light" | null {
  try {
    const saved = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore
  }
  return null;
}

function connectionBadge(state: ConnectionState, lastSeq: number): {
  label: string;
  cls: "ok" | "warn" | "err" | "";
} {
  switch (state) {
    case "connected":
      return { label: `seq #${lastSeq} · 已同步`, cls: "ok" };
    case "catching_up":
      return { label: `seq #${lastSeq} · 补齐中…`, cls: "warn" };
    case "reconnecting":
      return { label: `seq #${lastSeq} · 重连中…`, cls: "warn" };
    case "error":
      return { label: "连接错误", cls: "err" };
    default:
      return { label: "未连接", cls: "" };
  }
}

export function App() {
  // Follows the device's light or dark mode until the member picks one.
  const deviceTheme = useDeviceTheme();
  const [themeChoice, setThemeChoice] = useState<"dark" | "light" | null>(readSavedTheme);
  const theme = themeChoice ?? deviceTheme;
  const [client, setClient] = useState<OpenMirasimClient | null>(null);
  const [serverInfo, setServerInfo] = useState<ServerInfo | null>(null);
  const [principal, setPrincipal] = useState<Principal | null>(null);
  const [connecting, setConnecting] = useState(false);
  const [connectError, setConnectError] = useState<string | null>(null);

  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [harnesses, setHarnesses] = useState<HarnessDescriptor[]>([]);
  const [workspaces, setWorkspaces] = useState<WorkspaceSummary[]>([]);
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(null);
  const [projection, setProjection] = useState<SessionProjection | null>(null);
  const [connectionState, setConnectionState] =
    useState<ConnectionState>("disconnected");
  const [headSeq, setHeadSeq] = useState(0);
  const [streamError, setStreamError] = useState<string | null>(null);
  const [reconnectCount, setReconnectCount] = useState(0);
  const [resyncCount, setResyncCount] = useState(0);

  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [worktreeOpen, setWorktreeOpen] = useState(false);
  const [teamConsoleOpen, setTeamConsoleOpen] = useState(false);
  const [workspaceEntry, setWorkspaceEntry] = useState<WorkspaceEntry | null>(null);
  const [workspaceNavSeq, setWorkspaceNavSeq] = useState(0);
  const [automationConsoleOpen, setAutomationConsoleOpen] = useState(false);
  const [hubConsoleOpen, setHubConsoleOpen] = useState(false);
  const [newModalOpen, setNewModalOpen] = useState(false);
  const [creatingSession, setCreatingSession] = useState(false);
  const [mobileSidebarOpen, setMobileSidebarOpen] = useState(false);
  const [simulatingDrop, setSimulatingDrop] = useState(false);
  const [remoteScreen, setRemoteScreen] = useState<RemoteScreenInfo | null>(null);
  const [pushEnabled, setPushEnabled] = useState<boolean>(readPushPreference);
  const [stageView, setStageView] = useState<"chat" | "terminal" | "split">("chat");
  const [streamRetry, setStreamRetry] = useState(0);
  const [highlightedApprovalId, setHighlightedApprovalId] = useState<string | null>(null);
  const [highlightedTurn, setHighlightedTurn] = useState<{ sessionId: string; turnId: string } | null>(null);
  const [branchTarget, setBranchTarget] = useState<BranchTarget | null>(null);
  const [desktopCaps, setDesktopCaps] = useState<DesktopCapabilities | null>(null);
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);

  const liveConnectedRef = useRef(false);
  const bootstrapGenRef = useRef(0);
  const remoteScreenGenRef = useRef(0);
  const canPromptRef = useRef(false);
  const teamDrawerToggleRef = useRef<(() => void) | null>(null);
  const teamBackHandlerRef = useRef<(() => boolean) | null>(null);
  const { revision: teamRevision, reconnecting: teamReconnecting } = useTeamUpdates(client?.team);
  const { actionable: attentionCount, refresh: refreshAttention } = useAttentionBadge(client?.team, teamRevision);
  const { access, accessError, reloadAccess } = useSessionAccess(client?.team, selectedSessionId, teamRevision);

  const canManageSession = Boolean(
    principal && roleCan(principal.role, "create_session")
  );
  const canPrompt = Boolean(
    principal && roleCan(principal.role, "prompt_session") && (!client?.team || access?.can_control)
  );
  const canResolveApproval = Boolean(
    principal && roleCan(principal.role, "resolve_approval") && (!client?.team || access?.can_approve)
  );
  const canManageApprovalRules = Boolean(
    principal && roleCan(principal.role, "manage_approval_rules") && (!client?.team || access?.can_approve)
  );
  const canManageWorkspaces = Boolean(
    principal && roleCan(principal.role, "manage_workspaces")
  );

  useEffect(() => {
    canPromptRef.current = canPrompt;
  }, [canPrompt]);

  const splitKey = client && principal ? sessionPreferenceKey("split", client.serverUrl, principal) : null;
  const activeKey = client && principal ? sessionPreferenceKey("active", client.serverUrl, principal) : null;
  const openSingleSession = useCallback((id: string) => {
    if (splitKey && stageView === "split") saveSplitLayout(splitKey, { ...readSplitLayout(splitKey), open: false });
    setStageView("chat");
    setSelectedSessionId(id);
    setHighlightedApprovalId(null);
    setHighlightedTurn(null);
    setBranchTarget(null);
  }, [splitKey, stageView]);

  const openWorkspaceSession = useCallback(async (id: string, turnId?: string, approvalId?: string) => {
    if (!client) throw new Error("当前未连接工作区。");
    const list = await client.listSessions();
    if (!list.some(session => session.id === id)) throw new Error("此工作会话不可见，或已被移除。");
    setSessions(list);
    openSingleSession(id);
    setWorkspaceEntry(null);
    setAutomationConsoleOpen(false);
    if (approvalId) setHighlightedApprovalId(approvalId);
    else if (turnId) setHighlightedTurn({ sessionId: id, turnId });
  }, [client, openSingleSession]);

  const enterWorkspace = useCallback((entry: WorkspaceEntry) => {
    setWorkspaceEntry(entry);
    setWorkspaceNavSeq((n) => n + 1);
    setWorktreeOpen(false);
    setInspectorOpen(false);
    setBranchTarget(null);
    if (entry === "attention") refreshAttention();
  }, [refreshAttention]);

  useEffect(() => {
    void registerServiceWorker();
  }, []);

  useEffect(() => {
    if (!isTauriDesktop()) return;
    let active = true;
    void getDesktopCapabilities().then((caps) => {
      if (!active || !caps) return;
      setDesktopCaps(caps);
      if (caps.platform) {
        document.documentElement.dataset.platform = caps.platform;
      }
      if (caps.backdrop) {
        document.documentElement.dataset.winBackdrop = caps.backdrop;
      }
    });
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    applyDeviceInfo(readDeviceInfo(), document.documentElement, theme);
    syncSystemBars(theme);
    void setWindowTheme(theme);
  }, [theme]);

  useEffect(() => {
    try {
      if (themeChoice) window.localStorage.setItem(THEME_STORAGE_KEY, themeChoice);
      else window.localStorage.removeItem(THEME_STORAGE_KEY);
    } catch {
      // ignore
    }
  }, [themeChoice]);

  // Switching to the device's own mode goes back to following the device.
  const toggleTheme = useCallback(() => {
    const next = theme === "dark" ? "light" : "dark";
    setThemeChoice(next === deviceTheme ? null : next);
  }, [theme, deviceTheme]);

  const bootstrapClient = useCallback(
    async (nextClient: OpenMirasimClient, authToPersist: SavedAuth): Promise<boolean> => {
      const gen = ++bootstrapGenRef.current;
      setConnecting(true);
      setConnectError(null);
      try {
        const info = await nextClient.connect();
        const [me, sessionList, harnessList, workspaceList] = await Promise.all([
          nextClient.getMe().catch(() => null),
          nextClient.listSessions(),
          nextClient.listHarnesses().catch(() => []),
          nextClient.listWorkspaces().catch(() => []),
        ]);
        if (gen !== bootstrapGenRef.current) return false;
        const parsedLoc = parseRoute(window.location);
        const chatRoute = parsedLoc.route?.pillar === "chat" ? parsedLoc.route : null;
        const linkedId =
          chatRoute?.sessionId ?? new URLSearchParams(window.location.search).get("session");
        let rememberedId: string | null = null;
        try {
          if (me) {
            rememberedId = localStorage.getItem(sessionPreferenceKey("active", nextClient.serverUrl, me));
            const previous = readSavedAuth();
            if (!rememberedId && previous?.mode === authToPersist.mode && previous.serverUrl === authToPersist.serverUrl
              && (previous.mode === "mock" || Boolean(previous.token && previous.token === authToPersist.token))) {
              rememberedId = localStorage.getItem(ACTIVE_SESSION_KEY);
            }
            localStorage.removeItem(ACTIVE_SESSION_KEY);
          }
          // Inside Tauri desktop shell, bearer tokens live exclusively in the OS Keychain;
          // never persist plaintext tokens in WebView `localStorage`.
          const safePersist: SavedAuth = isTauriDesktop()
            ? { ...authToPersist, token: "" }
            : authToPersist;
          window.localStorage.setItem(
            AUTH_STORAGE_KEY,
            JSON.stringify(safePersist)
          );
        } catch {
          // ignore
        }
        setClient(nextClient);
        setServerInfo(info);
        setPrincipal(me);
        const hasSessionLink = Boolean(linkedId);
        const savedSplit = me ? readSplitLayout(sessionPreferenceKey("split", nextClient.serverUrl, me)) : null;
        const restored = me && savedSplit?.open && !hasSessionLink && !hasJoinInProgress()
          ? visibleSplitSessions(savedSplit.sessions, sessionList, me.space_id) : [];
        const routeView = chatRoute?.view;
        setStageView(routeView ?? (restored.length ? "split" : "chat"));
        const initialWorkspace: WorkspaceEntry | null =
          nextClient.team && me && !hasSessionLink
            ? parsedLoc.route?.pillar === "home"
              ? "attention"
              : parsedLoc.route?.pillar === "projects" || hasJoinInProgress()
                ? "room"
                : null
            : null;
        setWorkspaceEntry(initialWorkspace);
        setHighlightedApprovalId(chatRoute?.approvalId ?? null);
        setHarnesses(harnessList);
        setWorkspaces(workspaceList);
        setSessions(sessionList);
        const preferredId = linkedId || restored[0] || rememberedId;
        const activeId = sessionList.find(s => s.id === preferredId)?.id ?? sessionList[0]?.id ?? null;
        setSelectedSessionId(activeId);
        setHighlightedTurn(chatRoute?.turnId && !chatRoute.approvalId && activeId && (!linkedId || activeId === linkedId)
          ? { sessionId: activeId, turnId: chatRoute.turnId }
          : null);
        return true;
      } catch (err) {
        if (gen === bootstrapGenRef.current) {
          setConnectError(
            err instanceof Error ? err.message : "无法连接到 OpenMirasim 中心服务器"
          );
        }
        return false;
      } finally {
        if (gen === bootstrapGenRef.current) {
          setConnecting(false);
        }
      }
    },
    []
  );

  // Auto-restore saved connection on browser reload or desktop keychain cold start
  useEffect(() => {
    if (hasJoinInProgress()) return;
    const saved = readSavedAuth();
    if (!saved) return;
    if (saved.mode === "mock") {
      void bootstrapClient(new MockOpenMirasimClient(), saved);
      return;
    }
    if (saved.serverUrl && saved.token && !isTauriDesktop()) {
      void bootstrapClient(
        new HttpOpenMirasimClient(saved.serverUrl, saved.token),
        saved
      );
      return;
    }
    if (saved.serverUrl && isTauriDesktop()) {
      let active = true;
      void (async () => {
        try {
          const profiles = await listServerProfiles();
          const matched = profiles.find((p) => p.serverUrl === saved.serverUrl);
          if (matched?.id === LOCAL_PROFILE_ID && !isTauriMobile()) {
            const { info, token } = await startLocalServer();
            if (!active || info.needsUpgrade) return;
            await bootstrapClient(new HttpOpenMirasimClient(info.serverUrl, token), {
              mode: "http",
              serverUrl: info.serverUrl,
              token,
            });
            return;
          }
          const profileId = matched?.id ?? (await computeProfileId(saved.serverUrl));
          const secret = await loadProfileTokenFromKeychain(profileId);
          if (!active || !secret) return;
          const targetUrl = isConnectCode(saved.serverUrl)
            ? await openGateway(saved.serverUrl)
            : saved.serverUrl;
          if (!active) return;
          await bootstrapClient(new HttpOpenMirasimClient(targetUrl, secret), {
            mode: "http",
            serverUrl: saved.serverUrl,
            token: secret,
          });
        } catch {
          // Fall back cleanly to ConnectView when keychain or server is unavailable.
        }
      })();
      return () => {
        active = false;
      };
    }
  }, [bootstrapClient]);

  const handleConnectServer = useCallback(
    async (serverUrl: string, token: string): Promise<boolean> => {
      const next = new HttpOpenMirasimClient(serverUrl, token);
      return await bootstrapClient(next, { mode: "http", serverUrl, token });
    },
    [bootstrapClient]
  );

  const handleEnterDemo = useCallback(async () => {
    const next = new MockOpenMirasimClient();
    await bootstrapClient(next, {
      mode: "mock",
      serverUrl: next.serverUrl,
      token: "",
    });
  }, [bootstrapClient]);

  const handleDisconnect = useCallback(() => {
    bootstrapGenRef.current += 1;
    remoteScreenGenRef.current += 1;
    try {
      window.localStorage.removeItem(AUTH_STORAGE_KEY);
      window.localStorage.removeItem(ACTIVE_SESSION_KEY);
      if (activeKey) window.localStorage.removeItem(activeKey);
    } catch {
      // ignore
    }
    setClient(null);
    setServerInfo(null);
    setPrincipal(null);
    setSessions([]);
    setWorkspaces([]);
    setSelectedSessionId(null);
    setWorktreeOpen(false);
    setInspectorOpen(false);
    setTeamConsoleOpen(false);
    setWorkspaceEntry(null);
    setAutomationConsoleOpen(false);
    setHubConsoleOpen(false);
    setCommandPaletteOpen(false);
    setNewModalOpen(false);
    setStageView("chat");
    setHighlightedApprovalId(null);
    setHighlightedTurn(null);
    setBranchTarget(null);
    setRemoteScreen(null);
    setProjection(null);
    setConnectionState("disconnected");
    setStreamError(null);
    setReconnectCount(0);
    setResyncCount(0);
    setHeadSeq(0);
  }, [activeKey]);

  const selectedSession = useMemo(
    () => sessions.find((s) => s.id === selectedSessionId) ?? null,
    [sessions, selectedSessionId]
  );

  useEffect(() => {
    if (!client?.team || !teamRevision) return;
    let active = true;
    client.listSessions().then(list => {
      if (!active) return;
      setSessions(list);
      setSelectedSessionId(current => current && list.some(s => s.id === current) ? current : list[0]?.id ?? null);
    }).catch(() => {});
    return () => { active = false; };
  }, [client, teamRevision]);

  useEffect(() => {
    try {
      if (activeKey && selectedSessionId) {
        window.localStorage.setItem(activeKey, selectedSessionId);
      }
    } catch {
      // ignore
    }
  }, [activeKey, selectedSessionId]);

  // Handle PWA notification click actions via Service Worker postMessage or safe URL deep-link.
  // Never auto-resolve approvals from URL query parameters (prevents CSRF / clickjacking);
  // instead focus the target session and highlight the approval card for explicit user review.
  useEffect(() => {
    if (!client) return;
    const unsubscribe = subscribeServiceWorkerActions({
      onFocusSession: (sid) => {
        if (sid) { setWorkspaceEntry(null); openSingleSession(sid); }
      },
      onApprovalAction: ({ approvalId, sessionId, optionId }) => {
        if (sessionId && sessionId !== selectedSessionId) {
          setWorkspaceEntry(null);
          openSingleSession(sessionId);
          // Do not resolve across sessions using the previous session's permissions;
          // focus the target session and highlight the approval for explicit review.
          setHighlightedApprovalId(approvalId);
          return;
        }
        if (sessionId) { setWorkspaceEntry(null); openSingleSession(sessionId); }
        if (!canResolveApproval) {
          setHighlightedApprovalId(approvalId);
          return;
        }
        void client
          .resolveApproval(approvalId, {
            outcome: "selected",
            option_id: optionId,
          })
          .catch((err) => {
            setStreamError(
              err instanceof Error ? err.message : "通过推送通知处理审批失败"
            );
          });
      },
    });

    try {
      const parsed = parseRoute(window.location);
      if (parsed.route?.pillar === "chat" && parsed.route.approvalId) {
        setHighlightedApprovalId(parsed.route.approvalId);
        setStageView("chat");
      }
      if (parsed.hadLegacyParams) {
        const nextSearch = scrubLegacyQueryParams(window.location.search);
        window.history.replaceState(
          null,
          "",
          `${window.location.pathname}${nextSearch}${window.location.hash}`
        );
      }
    } catch {
      // ignore
    }

    const onHashChange = () => {
      const parsed = parseRoute(window.location);
      if (parsed.joinInvite || !parsed.route) return;
      const r = parsed.route;
      if (r.pillar === "home") {
        if (client.team && principal) enterWorkspace("attention");
      } else if (r.pillar === "projects") {
        if (client.team && principal) enterWorkspace("room");
      } else {
        const targetId = r.sessionId ?? selectedSessionId;
        setWorkspaceEntry(null);
        if (r.action === "new" && canManageSession) {
          setNewModalOpen(true);
        }
        if (r.sessionId) {
          openSingleSession(r.sessionId);
          if (r.view === "terminal") setStageView("terminal");
        } else if (r.view === "split" && principal) {
          setInspectorOpen(false);
          setWorktreeOpen(false);
          setStageView("split");
        }
        setHighlightedApprovalId(r.approvalId ?? null);
        setHighlightedTurn(
          !r.approvalId && r.turnId && targetId
            ? { sessionId: targetId, turnId: r.turnId }
            : null
        );
        if (r.drawer === "worktree") {
          setWorktreeOpen(true);
          setInspectorOpen(false);
        } else if (r.drawer === "inspector") {
          setInspectorOpen(true);
          setWorktreeOpen(false);
        }
      }
    };
    window.addEventListener("hashchange", onHashChange);

    return () => {
      unsubscribe();
      window.removeEventListener("hashchange", onHashChange);
    };
  }, [client, principal, canManageSession, canResolveApproval, enterWorkspace, openSingleSession, selectedSessionId]);

  // Fetch remote-screen takeover metadata only for members permitted to control sessions.
  const refreshRemoteScreen = useCallback(
    async (sid: string) => {
      if (!client || !canPromptRef.current) {
        setRemoteScreen(null);
        return;
      }
      const gen = ++remoteScreenGenRef.current;
      try {
        const res = await client.getRemoteScreen(sid);
        if (gen !== remoteScreenGenRef.current) return;
        if (
          res.available &&
          res.screen &&
          isSafeHttpUrl(res.screen.takeover_url)
        ) {
          setRemoteScreen(res.screen);
        } else {
          setRemoteScreen(null);
        }
      } catch {
        if (gen === remoteScreenGenRef.current) {
          setRemoteScreen(null);
        }
      }
    },
    [client]
  );

  useEffect(() => {
    if (!client || !selectedSessionId || !canPrompt) {
      setRemoteScreen(null);
      return;
    }
    void refreshRemoteScreen(selectedSessionId);
  }, [client, selectedSessionId, canPrompt, refreshRemoteScreen]);

  // Subscribe to selected session with `Hello -> Welcome -> Subscribe { last_seq }`
  useEffect(() => {
    if (!client || !selectedSessionId) {
      setProjection(null);
      setConnectionState("disconnected");
      return;
    }

    const initialStatus =
      sessions.find((s) => s.id === selectedSessionId)?.status ?? "idle";
    liveConnectedRef.current = false;
    setReconnectCount(0);
    setResyncCount(0);
    setHeadSeq(0);
    setStreamError(null);

    const handleEvent = (record: SessionEvent) => {
      setHeadSeq((prev) => Math.max(prev, record.seq));

      if (
        record.payload.type === "harness_ready" &&
        record.payload.capabilities.remote_screen &&
        canPromptRef.current
      ) {
        void refreshRemoteScreen(record.session_id);
      }

      if (
        record.payload.type === "approval_requested" &&
        liveConnectedRef.current
      ) {
        const approvalRoute = serializeRoute({
          pillar: "chat",
          sessionId: record.session_id,
          view: "chat",
          approvalId: record.payload.approval.id,
        });
        if (isTauriDesktop()) {
          void sendNativeDesktopNotification(
            "OpenMirasim 审批请求",
            record.payload.approval.title,
            approvalRoute
          );
        } else {
          void notifyPendingApproval(record.session_id, record.payload.approval);
        }
      }

      setSessions((prev) =>
        prev.map((s) => {
          if (s.id !== record.session_id) return s;
          const ev = record.payload;
          const status = ev.type === "status_changed" ? ev.to : s.status;
          return {
            ...s,
            status,
            head_seq: Math.max(s.head_seq, record.seq),
            updated_at: record.ts,
          };
        })
      );
    };

    return subscribeSessionFeed(
      client, selectedSessionId, initialStatus,
      {
        onProjection: setProjection,
        onAcceptedEvent: handleEvent,
        onHeadSeq: (seq) => setHeadSeq((prev) => Math.max(prev, seq)),
        onStateChange: (state, err) => {
          liveConnectedRef.current = state === "connected";
          setConnectionState(state);
          if (err !== undefined) {
            setStreamError(err);
          }
        },
        onReconnectAttempt: () => {
          setReconnectCount((c) => c + 1);
        },
        onResync: () => {
          setResyncCount((c) => c + 1);
        },
        onResetCursor: () => {
          setHeadSeq(0);
        },
      }
    );
    // Summary updates for incoming events must not recreate the subscription.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, selectedSessionId, streamRetry]);

  const handleRegisterWorkspace = useCallback(
    async (name: string, repoPath: string): Promise<WorkspaceSummary> => {
      if (!client) {
        throw new Error("未连接到服务器");
      }
      const created = await client.registerWorkspace(name, repoPath);
      setWorkspaces((prev) => {
        const filtered = prev.filter((w) => w.id !== created.id);
        return [created, ...filtered];
      });
      return created;
    },
    [client]
  );

  const handleCreateSession = useCallback(
    async (req: CreateSessionRequest): Promise<boolean> => {
      if (!client) return false;
      setCreatingSession(true);
      setStreamError(null);
      try {
        const created = client.team ? await client.team.createSession({ ...req, shared: false }) : await client.createSession(req);
        setWorkspaceEntry(null);
        setSessions((prev) => [created, ...prev]);
        if (stageView === "split") openSingleSession(created.id);
        else setSelectedSessionId(created.id);
        return true;
      } catch (err) {
        setStreamError(err instanceof Error ? err.message : "创建会话失败");
        return false;
      } finally {
        setCreatingSession(false);
      }
    },
    [client, openSingleSession, stageView]
  );

  const handleSendPrompt = useCallback(
    async (text: string, mode?: SubmitMode): Promise<boolean> => {
      if (!client || !selectedSessionId) return false;
      setStreamError(null);
      try {
        await client.submitPrompt(selectedSessionId, text, mode);
        return true;
      } catch (err) {
        setStreamError(err instanceof Error ? err.message : "发送指令失败");
        return false;
      }
    },
    [client, selectedSessionId]
  );

  const handleWithdrawQueued = useCallback(
    async (queuedId: QueuedPromptId) => {
      if (!client || !selectedSessionId) return;
      setStreamError(null);
      try {
        await client.withdrawQueued(selectedSessionId, queuedId);
      } catch (err) {
        setStreamError(err instanceof Error ? err.message : "撤回排队指令失败");
      }
    },
    [client, selectedSessionId]
  );

  const handleMoveQueued = useCallback(
    async (queuedId: QueuedPromptId, position: number) => {
      if (!client || !selectedSessionId) return;
      setStreamError(null);
      try {
        await client.moveQueued(selectedSessionId, queuedId, position);
      } catch (err) {
        setStreamError(err instanceof Error ? err.message : "调整队列顺序失败");
      }
    },
    [client, selectedSessionId]
  );

  const handleResumeQueue = useCallback(async () => {
    if (!client || !selectedSessionId) return;
    setStreamError(null);
    try {
      await client.resumeQueue(selectedSessionId);
    } catch (err) {
      setStreamError(err instanceof Error ? err.message : "恢复队列失败");
    }
  }, [client, selectedSessionId]);

  const handleCancel = useCallback(async () => {
    if (!client || !selectedSessionId) return;
    try {
      await client.cancelSession(selectedSessionId);
    } catch (err) {
      setStreamError(err instanceof Error ? err.message : "中断回合失败");
    }
  }, [client, selectedSessionId]);

  const handleResume = useCallback(async () => {
    if (!client || !selectedSessionId) return;
    setStreamError(null);
    try {
      await client.resumeSession(selectedSessionId);
    } catch (err) {
      setStreamError(err instanceof Error ? err.message : "恢复会话失败");
    }
  }, [client, selectedSessionId]);

  const handleCloseSession = useCallback(async () => {
    if (!client || !selectedSessionId) return;
    setStreamError(null);
    try {
      await client.closeSession(selectedSessionId);
      setRemoteScreen(null);
    } catch (err) {
      setStreamError(err instanceof Error ? err.message : "关闭会话失败");
    }
  }, [client, selectedSessionId]);

  const handleResolveApproval = useCallback(
    async (approvalId: ApprovalId, decision: ApprovalDecision) => {
      if (!client) return;
      try {
        await client.resolveApproval(approvalId, decision);
        refreshAttention();
      } catch (err) {
        setStreamError(err instanceof Error ? err.message : "提交审批失败");
      }
    },
    [client, refreshAttention]
  );

  const handleTogglePush = useCallback(async () => {
    if (!client) return;
    if (pushEnabled) {
      const res = await disableApprovalPush(client);
      setPushEnabled(false);
      if (!res.ok) {
        setStreamError(res.detail);
      }
      return;
    }
    const res = await enableApprovalPush(client);
    setPushEnabled(res.ok);
    if (!res.ok) {
      setStreamError(res.detail);
    }
  }, [client, pushEnabled]);

  const handleSimulateDrop = useCallback(async () => {
    if (!client?.simulateNetworkDrop || !selectedSessionId || simulatingDrop) {
      return;
    }
    setSimulatingDrop(true);
    try {
      await client.simulateNetworkDrop(selectedSessionId);
    } finally {
      setSimulatingDrop(false);
    }
  }, [client, selectedSessionId, simulatingDrop]);

  const pendingApprovalCount = useMemo(
    () =>
      projection?.items.reduce((acc, it) => {
        if (it.kind !== "assistant") return acc;
        return acc + it.approvals.filter((a) => a.status === "pending").length;
      }, 0) ?? 0,
    [projection?.items]
  );

  useEffect(() => {
    void updateTrayBadge(pendingApprovalCount);
  }, [pendingApprovalCount]);

  const teamTabs = Boolean(client?.team && principal);

  const selectPillar = useCallback(
    (tab: MobileTab) => {
      if (tab === "chat") {
        setWorkspaceEntry(null);
      } else if (teamTabs) {
        enterWorkspace(tab === "home" ? "attention" : "room");
      }
    },
    [teamTabs, enterWorkspace]
  );

  const toggleSplitView = useCallback(() => {
    if (!selectedSessionId || !principal) return;
    setWorkspaceEntry(null);
    if (stageView === "split") {
      openSingleSession(selectedSessionId);
    } else {
      setInspectorOpen(false);
      setWorktreeOpen(false);
      setStageView("split");
    }
  }, [selectedSessionId, principal, stageView, openSingleSession]);

  const toggleTerminalView = useCallback(() => {
    if (!selectedSessionId) return;
    setWorkspaceEntry(null);
    setStageView((prev) => (prev === "terminal" ? "chat" : "terminal"));
  }, [selectedSessionId]);

  const toggleWorktreeDrawer = useCallback(() => {
    if (!selectedSessionId) return;
    setWorkspaceEntry(null);
    setWorktreeOpen((v) => {
      const next = !v;
      if (next) setInspectorOpen(false);
      return next;
    });
  }, [selectedSessionId]);

  const toggleInspectorDrawer = useCallback(() => {
    setWorkspaceEntry(null);
    setInspectorOpen((v) => {
      const next = !v;
      if (next) setWorktreeOpen(false);
      return next;
    });
  }, []);

  const handleSwitchProfile = useCallback(
    async (profile: ServerProfile) => {
      if (profile.id === LOCAL_PROFILE_ID && isTauriDesktop() && !isTauriMobile()) {
        try {
          const { info, token } = await startLocalServer();
          if (!info.needsUpgrade) {
            await handleConnectServer(info.serverUrl, token);
            return;
          }
        } catch {
          // fall through to ConnectView
        }
      } else if (isTauriDesktop()) {
        try {
          const secret = await loadProfileTokenFromKeychain(profile.id);
          if (secret) {
            const target = isConnectCode(profile.serverUrl)
              ? await openGateway(profile.serverUrl)
              : profile.serverUrl;
            const ok = await bootstrapClient(new HttpOpenMirasimClient(target, secret), {
              mode: "http",
              serverUrl: profile.serverUrl,
              token: secret,
            });
            if (ok) return;
          }
        } catch {
          // fall through to ConnectView
        }
      }
      handleDisconnect();
    },
    [bootstrapClient, handleConnectServer, handleDisconnect]
  );

  useKeybindings({
    enabled: Boolean(client && serverInfo),
    onCommandPalette: () => setCommandPaletteOpen((v) => !v),
    onPillar: selectPillar,
    onToggleSplit: toggleSplitView,
    onToggleTerminal: toggleTerminalView,
    onToggleSidebar: () => setSidebarCollapsed((v) => !v),
    onToggleWorktree: toggleWorktreeDrawer,
    onToggleInspector: toggleInspectorDrawer,
  });

  useAndroidBackStack(() => {
    if (commandPaletteOpen) {
      setCommandPaletteOpen(false);
      return true;
    }
    if (newModalOpen) {
      setNewModalOpen(false);
      return true;
    }
    if (teamConsoleOpen) {
      setTeamConsoleOpen(false);
      return true;
    }
    if (automationConsoleOpen) {
      setAutomationConsoleOpen(false);
      return true;
    }
    if (hubConsoleOpen) {
      setHubConsoleOpen(false);
      return true;
    }
    if (branchTarget) {
      setBranchTarget(null);
      return true;
    }
    if (worktreeOpen) {
      setWorktreeOpen(false);
      return true;
    }
    if (inspectorOpen) {
      setInspectorOpen(false);
      return true;
    }
    if (mobileSidebarOpen) {
      setMobileSidebarOpen(false);
      return true;
    }
    if (workspaceEntry && teamBackHandlerRef.current?.()) {
      return true;
    }
    if (stageView !== "chat") {
      if (selectedSessionId && stageView === "split") {
        openSingleSession(selectedSessionId);
      } else {
        setStageView("chat");
      }
      return true;
    }
    if (workspaceEntry !== null) {
      setWorkspaceEntry(null);
      return true;
    }
    return false;
  });

  const wrapDesktopFrame = (content: ReactNode, scrollable = false) => {
    if (!desktopCaps?.customTitlebar) return content;
    return (
      <div
        className="desktop-window-frame"
        style={{
          display: "flex",
          flexDirection: "column",
          height: "100%",
          width: "100%",
          overflow: "hidden",
        }}
      >
        <DesktopTitlebar
          capabilities={desktopCaps}
          connected={Boolean(client && serverInfo)}
          spaceLabel={serverInfo?.spaceLabel}
          serverUrl={client?.serverUrl}
          pendingApprovals={pendingApprovalCount + attentionCount}
          onOpenCommandPalette={
            client && serverInfo ? () => setCommandPaletteOpen(true) : undefined
          }
          onOpenAttention={
            teamTabs ? () => enterWorkspace("attention") : undefined
          }
          onConnectLocal={async (url, token) => {
            await handleConnectServer(url, token);
          }}
          onSwitchProfile={handleSwitchProfile}
          onDisconnect={client ? handleDisconnect : undefined}
        />
        <div
          style={{
            flex: 1,
            minHeight: 0,
            display: "flex",
            flexDirection: "column",
            overflow: scrollable ? "auto" : "hidden",
          }}
        >
          {content}
        </div>
      </div>
    );
  };

  if (!client || !serverInfo) {
    const saved = readSavedAuth();
    const defaultUrl =
      !invitationCode() && saved?.mode === "http" && saved.serverUrl
        ? saved.serverUrl
        : window.location.port === "5173"
          ? "http://127.0.0.1:4939"
          : isTauriDesktop()
            // The shell's own origin (tauri.localhost) is not a server.
            ? ""
            : window.location.origin;

    return wrapDesktopFrame(
      <ConnectView
        initialServerUrl={defaultUrl}
        initialToken={
          saved?.mode === "http" && !isTauriDesktop() ? saved.token : ""
        }
        theme={theme}
        connecting={connecting}
        error={connectError}
        onToggleTheme={toggleTheme}
        onConnectServer={handleConnectServer}
        onEnterDemo={handleEnterDemo}
      />,
      true
    );
  }

  const activeSeq = projection?.lastSeq ?? selectedSession?.head_seq ?? 0;
  const activeStatus = projection?.status ?? selectedSession?.status ?? "idle";
  const badge = connectionBadge(connectionState, activeSeq);

  const mobileTab: MobileTab = !workspaceEntry ? "chat" : workspaceEntry === "attention" ? "home" : "projects";

  const desktopTopNav = (
    <TopPillNav
      variant="desktop"
      active={mobileTab}
      displayName={principal?.display_name ?? null}
      teamTabs={teamTabs}
      attentionCount={attentionCount}
      onSelect={selectPillar}
      onAvatar={() => setTeamConsoleOpen(true)}
      onOpenCommandPalette={() => setCommandPaletteOpen(true)}
    />
  );

  return wrapDesktopFrame(
    <div className="workbench">
      <MobileNav
        active={mobileTab}
        displayName={principal?.display_name ?? null}
        teamTabs={teamTabs}
        attentionCount={attentionCount}
        menuLabel={workspaceEntry ? "打开空间导航" : "打开会话列表"}
        onSelect={selectPillar}
        onMenu={() => {
          if (workspaceEntry && teamDrawerToggleRef.current) {
            teamDrawerToggleRef.current();
          } else {
            setMobileSidebarOpen((v) => !v);
          }
        }}
        onAvatar={() => setTeamConsoleOpen(true)}
      />
      {workspaceEntry && client.team && principal ? <TeamWorkspace
        api={client.team} client={client} principal={principal} harnesses={harnesses}
        workspaces={workspaces} sessions={sessions} revision={teamRevision} reconnecting={teamReconnecting}
        theme={theme} spaceLabel={serverInfo.spaceLabel} initialView={workspaceEntry} navSeq={workspaceNavSeq}
        onViewChange={setWorkspaceEntry}
        drawerToggleRef={teamDrawerToggleRef}
        backHandlerRef={teamBackHandlerRef}
        desktopTopNav={desktopTopNav}
        onOpenHub={() => setHubConsoleOpen(true)}
        onWorkbench={() => setWorkspaceEntry(null)} onSession={openWorkspaceSession}
        attentionCount={attentionCount} onAttentionChange={refreshAttention}
        onSecurity={() => setTeamConsoleOpen(true)} onDisconnect={handleDisconnect} onToggleTheme={toggleTheme}
      /> : <>
      <Sidebar
        serverInfo={serverInfo}
        serverUrl={client.serverUrl}
        mode={client.mode}
        principal={principal}
        sessions={sessions}
        selectedSessionId={selectedSessionId}
        theme={theme}
        mobileOpen={mobileSidebarOpen}
        collapsed={sidebarCollapsed}
        onSelectSession={stageView === "split" ? openSingleSession : setSelectedSessionId}
        onNewSession={() => setNewModalOpen(true)}
        onOpenTeamConsole={() => setTeamConsoleOpen(true)}
        onOpenWorkspace={client.team && principal ? () => enterWorkspace("room") : undefined}
        onOpenAttention={client.team && principal ? () => enterWorkspace("attention") : undefined}
        attentionCount={attentionCount}
        onOpenAutomationConsole={() => setAutomationConsoleOpen(true)}
        onOpenHubConsole={() => setHubConsoleOpen(true)}
        onOpenCommandPalette={() => setCommandPaletteOpen(true)}
        onToggleTheme={toggleTheme}
        onDisconnect={handleDisconnect}
        onCloseMobile={() => setMobileSidebarOpen(false)}
      />

      <main className="stage">
        {desktopTopNav}
        {stageView === "split" && selectedSession && principal && splitKey ? (
          <SplitWorkbench key={splitKey} storageKey={splitKey} client={client} principal={principal}
            sessions={sessions} pinned={selectedSession} revision={teamRevision}
            primaryFeed={{
              projection: projection?.sessionId === selectedSession.id ? projection : null,
              connection: projection?.sessionId === selectedSession.id ? connectionState : "connecting",
              error: streamError, retry: () => setStreamRetry(n => n + 1),
              canRead: !client.team || Boolean(access), canPrompt, canApprove: canResolveApproval,
              accessError, retryAccess: reloadAccess,
            }}
            onFocus={openSingleSession} onOpenSidebar={() => setMobileSidebarOpen(true)} />
        ) : <>
        <header className="stage-header">
          <div className="stage-header-left">
            <button
              type="button"
              className="icon-btn mobile-only"
              onClick={() => setMobileSidebarOpen(true)}
              aria-label="打开会话列表"
            >
              <Menu size={17} />
            </button>
            <div className="stage-title-group">
              <div className="stage-title" id="active-session-title">
                {selectedSession
                  ? sessionDisplayTitle(selectedSession)
                  : "请选择或新建会话"}
              </div>
              {selectedSession && (
                <div className="stage-cwd">
                  {selectedSession.config.harness_id} ·{" "}
                  {selectedSession.config.sandbox} · {selectedSession.config.cwd}
                </div>
              )}
            </div>
          </div>

          <div className="stage-header-right">
            {projection && projection.queue.length > 0 && (
              <span className="chip warn" id="queue-count-chip">
                队列 {projection.queue.length}
                {projection.queuePaused ? "（已暂停）" : ""}
              </span>
            )}

            {projection?.goal && projection.goal.status === "active" && (
              <span className="chip warn" id="active-goal-chip">
                目标 {projection.goal.turns_used}/{projection.goal.max_turns}
              </span>
            )}

            {selectedSession && (
              <div className="view-switch" role="tablist" aria-label="视图切换">
                <button
                  type="button"
                  role="tab"
                  id="view-mode-chat"
                  aria-selected={stageView === "chat"}
                  className={`view-switch-btn ${stageView === "chat" ? "active" : ""}`}
                  onClick={() => setStageView("chat")}
                >
                  <MessageSquare size={12} />
                  <span>对话流</span>
                </button>
                {principal && <button
                  type="button" role="tab" id="view-mode-split" aria-selected={false}
                  className="view-switch-btn" onClick={() => {
                    setInspectorOpen(false); setWorktreeOpen(false); setStageView("split");
                  }}
                >
                  <Columns2 size={13} /><span>分屏</span>
                </button>}
                <button
                  type="button"
                  role="tab"
                  id="view-mode-terminal"
                  aria-selected={stageView === "terminal"}
                  className={`view-switch-btn ${stageView === "terminal" ? "active" : ""}`}
                  onClick={() => setStageView("terminal")}
                >
                  <TermIcon size={12} />
                  <span>终端 (PTY)</span>
                </button>
              </div>
            )}

            {canPrompt &&
              remoteScreen &&
              remoteScreen.available &&
              isSafeHttpUrl(remoteScreen.takeover_url) && (
              <a
                id="open-remote-screen-btn"
                className="btn btn-primary btn-sm"
                href={remoteScreen.takeover_url}
                target="_blank"
                rel="noopener noreferrer"
                title={`隔离显示 ${remoteScreen.display} (${remoteScreen.driver})`}
              >
                <Monitor size={13} />
                <span>接管 GUI (noVNC)</span>
              </a>
            )}

            {selectedSession && (
              <span className={`chip ${badge.cls}`} id="sync-status-chip">
                {connectionState === "connected" ? (
                  <Wifi size={12} />
                ) : (
                  <WifiOff size={12} />
                )}
                <span>{badge.label}</span>
              </span>
            )}

            {selectedSession && activeStatus === "failed" && canPrompt && (
              <button
                type="button"
                id="resume-session-btn"
                className="btn btn-primary btn-sm"
                onClick={() => void handleResume()}
              >
                恢复会话
              </button>
            )}

            {selectedSession && activeStatus !== "closed" && canPrompt && (
              <button
                type="button"
                id="close-session-btn"
                className="btn btn-sm"
                onClick={() => void handleCloseSession()}
                title="永久关闭此会话并释放 Agent 进程"
              >
                关闭会话
              </button>
            )}

            {client.mode === "mock" && selectedSession && (
              <button
                type="button"
                id="simulate-drop-btn"
                className="btn btn-sm"
                disabled={simulatingDrop}
                onClick={() => void handleSimulateDrop()}
                title="模拟网络短暂中断并验证按 last_seq 自动追平"
              >
                {simulatingDrop ? "断网续传中…" : "模拟断网"}
              </button>
            )}

            <button
              type="button"
              id="toggle-push-btn"
              className={`icon-btn ${pushEnabled ? "active" : ""}`}
              onClick={() => void handleTogglePush()}
              aria-label="切换 PWA 审批推送提醒"
              title={
                pushEnabled
                  ? "PWA 审批推送提醒已开启（点击关闭）"
                  : "开启 PWA 审批推送提醒"
              }
            >
              {pushEnabled ? <BellRing size={16} /> : <Bell size={16} />}
            </button>

            {selectedSession && (
              <button
                type="button"
                id="toggle-worktree-btn"
                className={`icon-btn ${worktreeOpen ? "active" : ""}`}
                onClick={() => {
                  setWorktreeOpen((v) => {
                    const next = !v;
                    if (next) setInspectorOpen(false);
                    return next;
                  });
                }}
                aria-label="切换 Worktree Diff / 文件树 / 审批规则面板"
                title="Worktree Diff · Files · Approval Rules"
              >
                <GitCompare size={16} />
              </button>
            )}

            <button
              type="button"
              id="toggle-inspector-btn"
              className={`icon-btn ${inspectorOpen ? "active" : ""}`}
              onClick={() => {
                setInspectorOpen((v) => {
                  const next = !v;
                  if (next) setWorktreeOpen(false);
                  return next;
                });
              }}
              aria-label="切换事件流诊断面板"
              title="Event Stream Inspector"
            >
              <Activity size={16} />
            </button>
          </div>
        </header>

        {client.team && selectedSession && <>
          <SessionSharing key={"sharing-" + selectedSession.id} client={client} api={client.team}
            session={selectedSession.id} access={access} error={accessError} principal={principal} refresh={reloadAccess} />
          <SessionBranches key={"branches-" + selectedSession.id} api={client.team} session={selectedSession} harnesses={harnesses}
            target={branchTarget?.sessionId === selectedSession.id ? branchTarget : null}
            onDismiss={() => setBranchTarget(null)} onSession={openWorkspaceSession} />
        </>}

        {streamError && (
          <div className="stream-error-wrap" style={{ padding: "10px 20px 0" }}>
            <div className="error-banner" role="alert" style={{ marginBottom: 0 }}>
              <AlertCircle size={15} style={{ flexShrink: 0, marginTop: 2 }} />
              <span>{streamError}</span>
            </div>
          </div>
        )}

        {selectedSession ? (
          stageView === "terminal" ? (
            <TerminalPanel
              key={selectedSession.id + String(canPrompt)}
              sessionId={selectedSession.id}
              client={client}
              theme={theme}
              writable={canPrompt && activeStatus !== "closed"}
            />
          ) : (
            <>
              <SessionStream
                harnessId={selectedSession.config.harness_id}
                items={projection?.items ?? []}
                canResolveApproval={canResolveApproval}
                highlightedApprovalId={highlightedApprovalId}
                highlightedTurnId={highlightedTurn?.sessionId === selectedSession.id ? highlightedTurn.turnId : null}
                onBranch={client.team && canManageSession && canPrompt
                  ? (turnId, mode) => setBranchTarget({ sessionId: selectedSession.id, turnId, mode })
                  : undefined}
                onResolveApproval={handleResolveApproval}
              />
              {canPrompt ? (
                <Composer
                  key={selectedSession.id}
                  draft={sessionDraft(client, selectedSession.id)}
                  sessionTitle={sessionDisplayTitle(selectedSession)}
                  status={activeStatus}
                  disabled={
                    connectionState === "disconnected" || activeStatus === "closed"
                  }
                  queue={projection?.queue ?? []}
                  queuePaused={projection?.queuePaused ?? false}
                  onSend={handleSendPrompt}
                  onCancel={handleCancel}
                  onWithdrawQueued={handleWithdrawQueued}
                  onMoveQueued={handleMoveQueued}
                  onResumeQueue={handleResumeQueue}
                  onOpenWorktree={toggleWorktreeDrawer}
                  onToggleTerminal={toggleTerminalView}
                  onToggleSplit={principal ? toggleSplitView : undefined}
                  onOpenAutomation={() => setAutomationConsoleOpen(true)}
                  onOpenInspector={toggleInspectorDrawer}
                />
              ) : (
                <div className="composer-wrap">
                  <div className="viewer-composer-banner" id="viewer-composer-banner">
                    {principal?.role === "viewer" ? <><strong>Viewer（只读观察者）</strong> 可以查看会话输出、文件树与 Git Diff。</>
                      : access ? "当前为只读模式。打开上方会话权限可查看操作范围。" : accessError || "正在读取会话权限…"}
                  </div>
                </div>
              )}
            </>
          )
        ) : (
          <div className="empty-stage">
            <h2>欢迎来到 OpenMirasim</h2>
            <p>
              {canManageSession
                ? "创建一个新的 Agent 会话开始工作，或从左侧列表恢复历史会话。"
                : "从左侧列表选择任意会话以只读模式实时观摩协作流。"}
            </p>
            {canManageSession && (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setNewModalOpen(true)}
              >
                新建会话
              </button>
            )}
          </div>
        )}
        </>}
      </main>
      </>}

      <WorktreeDrawer
        open={worktreeOpen}
        sessionId={selectedSessionId}
        client={client}
        canManageRules={canManageApprovalRules}
        onClose={() => setWorktreeOpen(false)}
      />

      <EventInspector
        open={inspectorOpen}
        diagnostics={{
          connectionState,
          lastSeq: activeSeq,
          headSeq: Math.max(headSeq, activeSeq),
          reconnectCount,
          resyncCount,
          dedupedCount: projection?.dedupedCount ?? 0,
          gapDetectedCount: projection?.gapDetectedCount ?? 0,
          lastError: streamError,
        }}
        rawEvents={projection?.rawEvents ?? []}
        onClose={() => setInspectorOpen(false)}
      />

      <NewSessionModal
        open={newModalOpen}
        creating={creatingSession}
        harnesses={harnesses}
        workspaces={workspaces}
        canManageWorkspaces={canManageWorkspaces}
        onRegisterWorkspace={handleRegisterWorkspace}
        onClose={() => setNewModalOpen(false)}
        onCreate={handleCreateSession}
      />

      <TeamConsole
        open={teamConsoleOpen}
        revision={teamRevision}
        client={client}
        principal={principal}
        onClose={() => setTeamConsoleOpen(false)}
        onPushStateChanged={setPushEnabled}
        onSelfTokenRevoked={handleDisconnect}
      />

      <AutomationConsole
        open={automationConsoleOpen}
        client={client}
        principal={principal}
        sessions={sessions}
        harnesses={harnesses}
        workspaces={workspaces}
        activeSessionId={selectedSessionId}
        onSession={openWorkspaceSession}
        onClose={() => setAutomationConsoleOpen(false)}
        onRefreshSessions={async () => {
          const list = await client.listSessions();
          setSessions(list);
        }}
      />

      <HubConsole
        open={hubConsoleOpen}
        client={client}
        principal={principal}
        workspaces={workspaces}
        onClose={() => setHubConsoleOpen(false)}
      />

      <CommandPalette
        open={commandPaletteOpen}
        theme={theme}
        teamTabs={teamTabs}
        canCreateSession={canManageSession}
        hasSelectedSession={Boolean(selectedSessionId)}
        sessions={sessions}
        selectedSessionId={selectedSessionId}
        onClose={() => setCommandPaletteOpen(false)}
        onSelectPillar={selectPillar}
        onSelectSession={(id) => {
          setWorkspaceEntry(null);
          openSingleSession(id);
        }}
        onNewSession={() => setNewModalOpen(true)}
        onToggleSplit={toggleSplitView}
        onToggleTerminal={toggleTerminalView}
        onToggleWorktree={toggleWorktreeDrawer}
        onToggleInspector={toggleInspectorDrawer}
        onOpenHubConsole={() => setHubConsoleOpen(true)}
        onOpenAutomationConsole={() => setAutomationConsoleOpen(true)}
        onOpenTeamConsole={() => setTeamConsoleOpen(true)}
        onToggleTheme={toggleTheme}
        onSelectProfile={(p) => void handleSwitchProfile(p)}
      />
    </div>
  );
}
