import type { BoardClient } from "./boardClient";
import {
  computeBackoffMs,
  type EventSubscription,
  type EventSubscriptionHandlers,
  type OpenMirasimClient,
} from "./client";
import type { DiscussionsClient } from "./discussionsClient";
import type { FilesClient } from "./filesClient";
import { readJson, TeamClient } from "./teamClient";
import {
  WIRE_PROTOCOL_VERSION,
  type ApiError,
  type ApplyServerUpdateRequest,
  type ApplyServerUpdateResponse,
  type ApprovalDecision,
  type ApprovalId,
  type ApprovalRuleView,
  type AuditEntry,
  type ClearApprovalRulesResponse,
  type ClientMessage,
  type CreateMcpServerRequest,
  type CreateSessionRequest,
  type CreateSkillRequest,
  type DeviceTokenRecord,
  type Dispatch,
  type EffectiveHubResponse,
  type Goal,
  type GoalId,
  type HarnessDescriptor,
  type HubScopeLevel,
  type IssuedToken,
  type ListApprovalRulesResponse,
  type ListAuditResponse,
  type ListDispatchesResponse,
  type ListEventsResponse,
  type ListGoalsResponse,
  type ListMembersResponse,
  type ListProvidersResponse,
  type ListScheduleRunsResponse,
  type ListSchedulesResponse,
  type ListSessionsResponse,
  type ListTokensResponse,
  type ListWorkspacesResponse,
  type ListWorktreeFilesResponse,
  type McpProbeResult,
  type McpServerRecord,
  type MemberId,
  type MemberRecord,
  type NewDispatch,
  type NewGoal,
  type NewSchedule,
  type Principal,
  type ProviderInfo,
  type ProxyStats,
  type PushConfigResponse,
  type PushSubscriptionRecord,
  type PushTestResponse,
  type QueuedPromptId,
  type RegisterPushSubscriptionRequest,
  type RemoteScreenResponse,
  type ResolveApprovalRequest,
  type Role,
  type Schedule,
  type ScheduleId,
  type ScheduleRun,
  type ServerHealthzResponse,
  type ServerInfo,
  type ServerMessage,
  type ServerUpdateInfo,
  type SessionEvent,
  type SessionId,
  type SessionSummary,
  type SkillRecord,
  type SubmitMode,
  type SubmitOutcome,
  type SubmitPromptResponse,
  type TokenId,
  type UpdateMcpServerRequest,
  type UpdateSkillRequest,
  type WorkspaceId,
  type WorkspaceSummary,
  type WorktreeDiff,
  type WorktreeEntry,
  type WorktreeFileContent,
  type WorktreeInfo,
} from "./types";

const WS_PING_INTERVAL_MS = 25_000;
const WS_PONG_TIMEOUT_MS = 10_000;
const MAX_FETCH_EVENT_PAGES = 500;

interface ListHarnessesResponse {
  harnesses: HarnessDescriptor[];
}

interface ListPushSubscriptionsResponse {
  subscriptions: PushSubscriptionRecord[];
}

export class HttpOpenMirasimClient implements OpenMirasimClient {
  readonly mode = "http" as const;
  readonly serverUrl: string;
  private readonly token: string;
  team?: TeamClient;
  discussions?: DiscussionsClient;
  board?: BoardClient;
  files?: FilesClient;

  constructor(serverUrl: string, token: string) {
    this.serverUrl = serverUrl.replace(/\/+$/, "");
    this.token = token.trim();
  }

  private async request<T>(path: string, init?: RequestInit): Promise<T> {
    const headers: Record<string, string> = {
      Authorization: `Bearer ${this.token}`,
    };
    if (init?.body !== undefined) {
      headers["Content-Type"] = "application/json";
    }
    const res = await fetch(`${this.serverUrl}${path}`, {
      ...init,
      headers: {
        ...headers,
        ...(init?.headers as Record<string, string> | undefined),
      },
    });

    return readJson<T>(res);
  }

  async connect(): Promise<ServerInfo> {
    await this.getMe();
    const team = new TeamClient(
      (path, init) => this.request(`/api/v1${path}`, init),
      this.serverUrl,
      this.token,
    );
    const overview = await team.overview().catch(() => null);
    this.team = overview && Array.isArray(overview.rooms) ? team : undefined;
    this.discussions = this.team?.discussions;
    this.board = this.team?.board;
    this.files = this.team?.files;
    let serverVersion = "0.1.0";
    try {
      const health = await this.checkHealthz();
      if (health.version) {
        serverVersion = health.version;
      }
    } catch {
      // ignore optional healthz metadata fetch failure
    }
    return {
      serverVersion,
      spaceLabel: overview?.name || "OpenMirasim Space",
    };
  }

  async checkHealthz(): Promise<ServerHealthzResponse> {
    const res = await fetch(`${this.serverUrl}/healthz`, {
      cache: "no-store",
    });
    if (!res.ok) {
      throw new Error(`HTTP ${res.status} ${res.statusText}`);
    }
    const body = (await res.json()) as Partial<ServerHealthzResponse>;
    if (!body || typeof body.status !== "string" || typeof body.version !== "string") {
      throw new Error("Invalid /healthz payload");
    }
    return {
      status: body.status,
      version: body.version,
      ...(typeof body.api === "number" ? { api: body.api } : {}),
    };
  }

  async getServerUpdateStatus(): Promise<ServerUpdateInfo> {
    return this.request<ServerUpdateInfo>("/api/v1/system/update/status");
  }

  async checkServerUpdate(): Promise<ServerUpdateInfo> {
    return this.request<ServerUpdateInfo>("/api/v1/system/update/check", {
      method: "POST",
    });
  }

  async applyServerUpdate(
    req: ApplyServerUpdateRequest = { defer_restart: false }
  ): Promise<ApplyServerUpdateResponse> {
    return this.request<ApplyServerUpdateResponse>("/api/v1/system/update/apply", {
      method: "POST",
      body: JSON.stringify({ defer_restart: Boolean(req.defer_restart) }),
    });
  }

  async getMe(): Promise<Principal> {
    return this.request<Principal>("/api/v1/me");
  }

  async listMembers(): Promise<MemberRecord[]> {
    const res = await this.request<ListMembersResponse>("/api/v1/members");
    return res.members;
  }

  async addMember(displayName: string, role: Role): Promise<MemberRecord> {
    return this.request<MemberRecord>("/api/v1/members", {
      method: "POST",
      body: JSON.stringify({ display_name: displayName, role }),
    });
  }

  async changeMemberRole(
    memberId: MemberId,
    role: Role
  ): Promise<MemberRecord> {
    return this.request<MemberRecord>(
      `/api/v1/members/${encodeURIComponent(memberId)}`,
      {
        method: "PATCH",
        body: JSON.stringify({ role }),
      }
    );
  }

  async disableMember(memberId: MemberId): Promise<MemberRecord> {
    return this.request<MemberRecord>(
      `/api/v1/members/${encodeURIComponent(memberId)}`,
      { method: "DELETE" }
    );
  }

  async listMemberTokens(memberId: MemberId): Promise<DeviceTokenRecord[]> {
    const res = await this.request<ListTokensResponse>(
      `/api/v1/members/${encodeURIComponent(memberId)}/tokens`
    );
    return res.tokens;
  }

  async issueMemberToken(
    memberId: MemberId,
    label: string,
    ttlSecs?: number
  ): Promise<IssuedToken> {
    return this.request<IssuedToken>(
      `/api/v1/members/${encodeURIComponent(memberId)}/tokens`,
      {
        method: "POST",
        body: JSON.stringify({
          label,
          ...(ttlSecs !== undefined ? { ttl_secs: ttlSecs } : {}),
        }),
      }
    );
  }

  async revokeToken(tokenId: TokenId): Promise<DeviceTokenRecord> {
    return this.request<DeviceTokenRecord>(
      `/api/v1/tokens/${encodeURIComponent(tokenId)}`,
      { method: "DELETE" }
    );
  }

  async listAudit(target?: string, limit = 100): Promise<AuditEntry[]> {
    const params = new URLSearchParams({ limit: String(limit) });
    if (target?.trim()) {
      params.set("target", target.trim());
    }
    const res = await this.request<ListAuditResponse>(
      `/api/v1/audit?${params.toString()}`
    );
    return res.entries;
  }

  async listProviders(): Promise<ProviderInfo[]> {
    const res = await this.request<ListProvidersResponse>("/api/v1/providers");
    return res.providers;
  }

  async getSessionProxyStats(sessionId: SessionId): Promise<ProxyStats> {
    return this.request<ProxyStats>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/proxy/stats`
    );
  }

  async getRemoteScreen(sessionId: SessionId): Promise<RemoteScreenResponse> {
    return this.request<RemoteScreenResponse>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/remote-screen`
    );
  }

  async getPushConfig(): Promise<PushConfigResponse> {
    return this.request<PushConfigResponse>("/api/v1/push/config");
  }

  async listPushSubscriptions(): Promise<PushSubscriptionRecord[]> {
    const res = await this.request<ListPushSubscriptionsResponse>(
      "/api/v1/push/subscriptions"
    );
    return res.subscriptions;
  }

  async registerPushSubscription(
    req: RegisterPushSubscriptionRequest
  ): Promise<PushSubscriptionRecord> {
    return this.request<PushSubscriptionRecord>("/api/v1/push/subscriptions", {
      method: "POST",
      body: JSON.stringify(req),
    });
  }

  async deletePushSubscription(subId: string): Promise<void> {
    await this.request<void>(
      `/api/v1/push/subscriptions/${encodeURIComponent(subId)}`,
      { method: "DELETE" }
    );
  }

  async testPush(): Promise<PushTestResponse> {
    return this.request<PushTestResponse>("/api/v1/push/test", {
      method: "POST",
    });
  }

  async listHarnesses(): Promise<HarnessDescriptor[]> {
    const res = await this.request<ListHarnessesResponse>("/api/v1/harnesses");
    return res.harnesses;
  }

  async listWorkspaces(): Promise<WorkspaceSummary[]> {
    const res = await this.request<ListWorkspacesResponse>("/api/v1/workspaces");
    return res.workspaces;
  }

  async registerWorkspace(
    name: string,
    repoPath: string
  ): Promise<WorkspaceSummary> {
    return this.request<WorkspaceSummary>("/api/v1/workspaces", {
      method: "POST",
      body: JSON.stringify({ name, repo_path: repoPath }),
    });
  }

  async listSessions(): Promise<SessionSummary[]> {
    const res = await this.request<ListSessionsResponse>("/api/v1/sessions");
    return res.sessions;
  }

  async createSession(req: CreateSessionRequest): Promise<SessionSummary> {
    return this.request<SessionSummary>("/api/v1/sessions", {
      method: "POST",
      body: JSON.stringify(req),
    });
  }

  async closeSession(sessionId: SessionId): Promise<void> {
    await this.request<void>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}`,
      { method: "DELETE" }
    );
  }

  async fetchEvents(
    sessionId: SessionId,
    afterSeq: number
  ): Promise<SessionEvent[]> {
    const collected: SessionEvent[] = [];
    let cursor = afterSeq;
    let hasMore = true;
    let pages = 0;

    while (hasMore && pages < MAX_FETCH_EVENT_PAGES) {
      pages += 1;
      const params = new URLSearchParams({ after_seq: String(cursor) });
      const page = await this.request<ListEventsResponse>(
        `/api/v1/sessions/${encodeURIComponent(sessionId)}/events?${params.toString()}`
      );
      if (page.events.length === 0) {
        break;
      }
      const nextCursor = page.events[page.events.length - 1].seq;
      if (nextCursor <= cursor) {
        break;
      }
      collected.push(...page.events);
      cursor = nextCursor;
      hasMore = page.has_more;
    }

    return collected;
  }

  async submitPrompt(
    sessionId: SessionId,
    text: string,
    mode?: SubmitMode
  ): Promise<SubmitPromptResponse | SubmitOutcome> {
    const body = {
      prompt: { content: [{ type: "text", text }] },
      ...(mode ? { mode } : {}),
    };
    return this.request<SubmitPromptResponse | SubmitOutcome>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/prompts`,
      {
        method: "POST",
        body: JSON.stringify(body),
      }
    );
  }

  async cancelSession(sessionId: SessionId): Promise<void> {
    await this.request<void>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/cancel`,
      { method: "POST" }
    );
  }

  async resumeSession(sessionId: SessionId): Promise<SessionSummary> {
    return this.request<SessionSummary>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/resume`,
      { method: "POST" }
    );
  }

  async resolveApproval(
    approvalId: ApprovalId,
    decision: ApprovalDecision
  ): Promise<void> {
    const body: ResolveApprovalRequest = { decision };
    await this.request<void>(
      `/api/v1/approvals/${encodeURIComponent(approvalId)}/resolve`,
      {
        method: "POST",
        body: JSON.stringify(body),
      }
    );
  }

  async withdrawQueued(
    sessionId: SessionId,
    queuedId: QueuedPromptId
  ): Promise<void> {
    await this.request<void>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/queue/${encodeURIComponent(queuedId)}`,
      { method: "DELETE" }
    );
  }

  async moveQueued(
    sessionId: SessionId,
    queuedId: QueuedPromptId,
    position: number
  ): Promise<void> {
    await this.request<void>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/queue/${encodeURIComponent(queuedId)}/move`,
      {
        method: "POST",
        body: JSON.stringify({ position }),
      }
    );
  }

  async resumeQueue(sessionId: SessionId): Promise<void> {
    await this.request<void>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/queue/resume`,
      { method: "POST" }
    );
  }

  async getWorktree(sessionId: SessionId): Promise<WorktreeInfo> {
    return this.request<WorktreeInfo>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/worktree`
    );
  }

  async getWorktreeDiff(sessionId: SessionId): Promise<WorktreeDiff> {
    return this.request<WorktreeDiff>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/diff`
    );
  }

  async listWorktreeFiles(sessionId: SessionId): Promise<WorktreeEntry[]> {
    const res = await this.request<ListWorktreeFilesResponse>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/files`
    );
    return res.entries;
  }

  async readWorktreeFile(
    sessionId: SessionId,
    path: string
  ): Promise<WorktreeFileContent> {
    const params = new URLSearchParams({ path });
    return this.request<WorktreeFileContent>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/file?${params.toString()}`
    );
  }

  async listApprovalRules(sessionId: SessionId): Promise<ApprovalRuleView[]> {
    const res = await this.request<ListApprovalRulesResponse>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/approval-rules`
    );
    return res.rules;
  }

  async clearApprovalRules(sessionId: SessionId): Promise<number> {
    const res = await this.request<ClearApprovalRulesResponse>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/approval-rules`,
      { method: "DELETE" }
    );
    return res.cleared;
  }

  async getPtyStatus(
    sessionId: SessionId
  ): Promise<import("./types").PtyStatus> {
    return this.request<import("./types").PtyStatus>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/pty`
    );
  }

  async killPty(sessionId: SessionId): Promise<void> {
    await this.request<void>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/pty`,
      { method: "DELETE" }
    );
  }

  async fetchPtyRecording(sessionId: SessionId): Promise<string> {
    const res = await fetch(
      `${this.serverUrl}/api/v1/sessions/${encodeURIComponent(sessionId)}/pty/recording`,
      {
        headers: {
          Authorization: `Bearer ${this.token}`,
        },
      }
    );
    if (!res.ok) {
      let detail = `获取终端录制失败 (HTTP ${res.status})`;
      try {
        const body = (await res.json()) as Partial<ApiError>;
        if (body.message) {
          detail = body.code ? `[${body.code}] ${body.message}` : body.message;
        }
      } catch {
        // ignore non-JSON body
      }
      throw new Error(detail);
    }
    return await res.text();
  }

  buildPtyWsUrl(sessionId: SessionId, cols: number, rows: number): string {
    const wsBase = this.serverUrl.replace(/^http(s?):\/\//i, "ws$1://");
    const params = new URLSearchParams({
      token: this.token,
      cols: String(cols),
      rows: String(rows),
    });
    return `${wsBase}/ws/pty/${encodeURIComponent(sessionId)}?${params.toString()}`;
  }

  // --- Phase 4: Schedules, Goals & Session-to-Session Dispatches ---

  async listSchedules(): Promise<Schedule[]> {
    const res = await this.request<ListSchedulesResponse>("/api/v1/schedules");
    return res.schedules;
  }

  async createSchedule(req: NewSchedule): Promise<Schedule> {
    return this.request<Schedule>("/api/v1/schedules", {
      method: "POST",
      body: JSON.stringify(req),
    });
  }

  async updateSchedule(scheduleId: ScheduleId, req: NewSchedule): Promise<Schedule> {
    return this.request<Schedule>(`/api/v1/schedules/${encodeURIComponent(scheduleId)}`, {
      method: "PUT",
      body: JSON.stringify(req),
    });
  }

  async setScheduleEnabled(
    scheduleId: ScheduleId,
    enabled: boolean
  ): Promise<Schedule> {
    return this.request<Schedule>(
      `/api/v1/schedules/${encodeURIComponent(scheduleId)}/enabled`,
      {
        method: "POST",
        body: JSON.stringify({ enabled }),
      }
    );
  }

  async triggerSchedule(scheduleId: ScheduleId): Promise<ScheduleRun> {
    return this.request<ScheduleRun>(
      `/api/v1/schedules/${encodeURIComponent(scheduleId)}/trigger`,
      { method: "POST" }
    );
  }

  async listScheduleRuns(
    scheduleId: ScheduleId,
    limit = 30
  ): Promise<ScheduleRun[]> {
    const res = await this.request<ListScheduleRunsResponse>(
      `/api/v1/schedules/${encodeURIComponent(scheduleId)}/runs?limit=${limit}`
    );
    return res.runs;
  }

  async deleteSchedule(scheduleId: ScheduleId): Promise<void> {
    await this.request<void>(
      `/api/v1/schedules/${encodeURIComponent(scheduleId)}`,
      { method: "DELETE" }
    );
  }

  async listGoals(sessionId: SessionId): Promise<Goal[]> {
    const res = await this.request<ListGoalsResponse>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/goals`
    );
    return res.goals;
  }

  async setGoal(sessionId: SessionId, req: NewGoal): Promise<Goal> {
    return this.request<Goal>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/goals`,
      {
        method: "POST",
        body: JSON.stringify(req),
      }
    );
  }

  async stopGoal(goalId: GoalId): Promise<Goal> {
    return this.request<Goal>(
      `/api/v1/goals/${encodeURIComponent(goalId)}/stop`,
      { method: "POST" }
    );
  }

  async listDispatches(sessionId: SessionId, limit = 50): Promise<Dispatch[]> {
    const res = await this.request<ListDispatchesResponse>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/dispatches?limit=${limit}`
    );
    return res.dispatches;
  }

  async createDispatch(req: NewDispatch): Promise<Dispatch> {
    return this.request<Dispatch>("/api/v1/dispatches", {
      method: "POST",
      body: JSON.stringify(req),
    });
  }

  // --- Phase 4: Two-tier Space / Workspace MCP Hub & Skills Lifecycle ---

  async listMcpServers(
    scope?: HubScopeLevel,
    workspaceId?: WorkspaceId
  ): Promise<McpServerRecord[]> {
    const params = new URLSearchParams();
    if (scope) params.set("scope", scope);
    if (workspaceId) params.set("workspace_id", workspaceId);
    const qs = params.toString() ? `?${params.toString()}` : "";
    const res = await this.request<{ servers: McpServerRecord[] }>(
      `/api/v1/mcp/servers${qs}`
    );
    return res.servers;
  }

  async createMcpServer(req: CreateMcpServerRequest): Promise<McpServerRecord> {
    return this.request<McpServerRecord>("/api/v1/mcp/servers", {
      method: "POST",
      body: JSON.stringify(req),
    });
  }

  async updateMcpServer(
    id: string,
    req: UpdateMcpServerRequest
  ): Promise<McpServerRecord> {
    return this.request<McpServerRecord>(
      `/api/v1/mcp/servers/${encodeURIComponent(id)}`,
      {
        method: "PATCH",
        body: JSON.stringify(req),
      }
    );
  }

  async deleteMcpServer(id: string): Promise<void> {
    await this.request<void>(`/api/v1/mcp/servers/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async probeMcpServer(id: string): Promise<McpProbeResult> {
    return this.request<McpProbeResult>(
      `/api/v1/mcp/servers/${encodeURIComponent(id)}/probe`,
      { method: "POST" }
    );
  }

  async listSkills(
    scope?: HubScopeLevel,
    workspaceId?: WorkspaceId
  ): Promise<SkillRecord[]> {
    const params = new URLSearchParams();
    if (scope) params.set("scope", scope);
    if (workspaceId) params.set("workspace_id", workspaceId);
    const qs = params.toString() ? `?${params.toString()}` : "";
    const res = await this.request<{ skills: SkillRecord[] }>(
      `/api/v1/skills${qs}`
    );
    return res.skills;
  }

  async createSkill(req: CreateSkillRequest): Promise<SkillRecord> {
    return this.request<SkillRecord>("/api/v1/skills", {
      method: "POST",
      body: JSON.stringify(req),
    });
  }

  async updateSkill(
    id: string,
    req: UpdateSkillRequest
  ): Promise<SkillRecord> {
    return this.request<SkillRecord>(
      `/api/v1/skills/${encodeURIComponent(id)}`,
      {
        method: "PATCH",
        body: JSON.stringify(req),
      }
    );
  }

  async deleteSkill(id: string): Promise<void> {
    await this.request<void>(`/api/v1/skills/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async getEffectiveHub(workspaceId?: WorkspaceId): Promise<EffectiveHubResponse> {
    const qs = workspaceId
      ? `?workspace_id=${encodeURIComponent(workspaceId)}`
      : "";
    return this.request<EffectiveHubResponse>(`/api/v1/hub/effective${qs}`);
  }

  subscribeSession(
    sessionId: SessionId,
    getLastSeq: () => number,
    handlers: EventSubscriptionHandlers
  ): EventSubscription {
    let closed = false;
    let fatalError = false;
    let ws: WebSocket | null = null;
    let retryTimer: number | null = null;
    let pingTimer: number | null = null;
    let pongTimer: number | null = null;
    let pingNonce = 1;
    let attempt = 0;
    let expectedHeadSeq = 0;
    let caughtUp = false;
    let didResetCursor = false;
    let awaitingSubscription = true;

    const clearPong = () => {
      if (pongTimer !== null) {
        window.clearTimeout(pongTimer);
        pongTimer = null;
      }
    };

    const clearPing = () => {
      if (pingTimer !== null) {
        window.clearInterval(pingTimer);
        pingTimer = null;
      }
      clearPong();
    };

    const sendFrame = (socket: WebSocket, msg: ClientMessage) => {
      if (socket.readyState === WebSocket.OPEN) {
        socket.send(JSON.stringify(msg));
      }
    };

    const buildWsUrl = (): string => {
      const wsBase = this.serverUrl.replace(/^http(s?):\/\//i, "ws$1://");
      const params = new URLSearchParams({ token: this.token });
      return `${wsBase}/ws/events?${params.toString()}`;
    };

    const resync = () => {
      if (closed || fatalError || awaitingSubscription || !ws || ws.readyState !== WebSocket.OPEN) {
        return;
      }
      awaitingSubscription = true;
      caughtUp = false;
      handlers.onResync?.();
      handlers.onStateChange("catching_up", null);
      sendFrame(ws, {
        type: "subscribe",
        session_id: sessionId,
        last_seq: getLastSeq(),
      });
    };

    const scheduleReconnect = (reason: string) => {
      if (closed || fatalError) return;
      attempt += 1;
      handlers.onReconnectAttempt?.(attempt);
      handlers.onStateChange("reconnecting", reason);
      const delay = computeBackoffMs(attempt);
      retryTimer = window.setTimeout(() => {
        retryTimer = null;
        openSocket();
      }, delay);
    };

    const openSocket = () => {
      if (closed || fatalError) return;
      caughtUp = false;
      didResetCursor = false;
      awaitingSubscription = true;
      handlers.onStateChange(
        attempt === 0 ? "connecting" : "reconnecting",
        null
      );

      let socket: WebSocket;
      try {
        socket = new WebSocket(buildWsUrl());
      } catch (err) {
        scheduleReconnect(
          err instanceof Error ? `WebSocket 初始化失败: ${err.message}` : "WebSocket 初始化失败"
        );
        return;
      }
      ws = socket;

      socket.onopen = () => {
        if (closed || ws !== socket) {
          socket.close();
          return;
        }
        handlers.onStateChange("catching_up", null);
        sendFrame(socket, {
          type: "hello",
          protocol_version: WIRE_PROTOCOL_VERSION,
        });
        clearPing();
        pingTimer = window.setInterval(() => {
          if (closed || ws !== socket || socket.readyState !== WebSocket.OPEN) {
            return;
          }
          clearPong();
          sendFrame(socket, { type: "ping", nonce: pingNonce++ });
          pongTimer = window.setTimeout(() => {
            if (closed || ws !== socket) return;
            socket.close(4000, "ping timeout");
          }, WS_PONG_TIMEOUT_MS);
        }, WS_PING_INTERVAL_MS);
      };

      socket.onmessage = (raw) => {
        if (closed || ws !== socket || typeof raw.data !== "string") return;
        let msg: ServerMessage;
        try {
          msg = JSON.parse(raw.data) as ServerMessage;
        } catch {
          return;
        }

        switch (msg.type) {
          case "welcome": {
            sendFrame(socket, {
              type: "subscribe",
              session_id: sessionId,
              last_seq: getLastSeq(),
            });
            break;
          }
          case "subscribed": {
            if (msg.session_id !== sessionId) return;
            attempt = 0;
            awaitingSubscription = false;
            expectedHeadSeq = msg.head_seq;
            handlers.onHeadSeq?.(msg.head_seq);
            if (getLastSeq() >= msg.head_seq) {
              caughtUp = true;
              handlers.onStateChange("connected", null);
            } else {
              caughtUp = false;
              handlers.onStateChange("catching_up", null);
            }
            break;
          }
          case "event": {
            if (msg.event.session_id !== sessionId) return;
            handlers.onEvent(msg.event);
            if (!awaitingSubscription && !caughtUp && getLastSeq() >= expectedHeadSeq) {
              caughtUp = true;
              handlers.onStateChange("connected", null);
            }
            break;
          }
          case "resync": {
            if (msg.session_id === sessionId) resync();
            break;
          }
          case "error": {
            if (msg.error.code === "invalid_input" && !didResetCursor && getLastSeq() > 0) {
              // Recover cleanly when client `last_seq` exceeds server `head_seq` (e.g., DB reset).
              didResetCursor = true;
              awaitingSubscription = true;
              caughtUp = false;
              handlers.onResetCursor?.();
              handlers.onResync?.();
              handlers.onStateChange("catching_up", null);
              sendFrame(socket, {
                type: "subscribe",
                session_id: sessionId,
                last_seq: 0,
              });
              break;
            }
            const isFatal =
              msg.error.code === "not_found" ||
              msg.error.code === "unauthorized" ||
              msg.error.code === "forbidden" ||
              msg.error.code === "unsupported";
            if (isFatal) {
              fatalError = true;
              clearPing();
              socket.close();
            }
            handlers.onStateChange(
              "error",
              `[${msg.error.code}] ${msg.error.message}`
            );
            break;
          }
          case "pong": {
            clearPong();
            break;
          }
        }
      };

      socket.onerror = () => {
        if (closed || fatalError || ws !== socket) return;
        handlers.onStateChange("reconnecting", "WebSocket 连接异常，正在重连");
      };

      socket.onclose = () => {
        if (ws !== socket) return;
        clearPing();
        if (closed || fatalError) return;
        scheduleReconnect("连接已断开，等待自动重连");
      };
    };

    openSocket();

    return {
      close: () => {
        closed = true;
        clearPing();
        if (retryTimer !== null) {
          window.clearTimeout(retryTimer);
          retryTimer = null;
        }
        if (ws) {
          sendFrame(ws, { type: "unsubscribe", session_id: sessionId });
          ws.onopen = null;
          ws.onmessage = null;
          ws.onerror = null;
          ws.onclose = null;
          ws.close();
          ws = null;
        }
        handlers.onStateChange("disconnected", null);
      },
      resync,
    };
  }
}
