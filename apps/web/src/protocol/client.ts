import type { BoardClient } from "./boardClient";
import type { DiscussionsClient } from "./discussionsClient";
import type { FilesClient } from "./filesClient";
import type { TeamClient } from "./teamClient";
import type {
  ApplyServerUpdateRequest,
  ApplyServerUpdateResponse,
  ApprovalDecision,
  ApprovalId,
  ApprovalRuleView,
  AuditEntry,
  ConnectionState,
  CreateMcpServerRequest,
  CreateSessionRequest,
  CreateSkillRequest,
  DeviceTokenRecord,
  Dispatch,
  EffectiveHubResponse,
  Goal,
  GoalId,
  HarnessDescriptor,
  HubScopeLevel,
  IssuedToken,
  McpProbeResult,
  McpServerRecord,
  MemberId,
  MemberRecord,
  NewDispatch,
  NewGoal,
  NewSchedule,
  Principal,
  ProviderInfo,
  ProxyStats,
  PushConfigResponse,
  PushSubscriptionRecord,
  PushTestResponse,
  QueuedPromptId,
  RegisterPushSubscriptionRequest,
  RemoteScreenResponse,
  Role,
  Schedule,
  ScheduleId,
  ScheduleRun,
  ServerHealthzResponse,
  ServerInfo,
  ServerUpdateInfo,
  SessionEvent,
  SessionId,
  SessionSummary,
  SkillRecord,
  SubmitMode,
  SubmitOutcome,
  SubmitPromptResponse,
  TokenId,
  UpdateMcpServerRequest,
  UpdateSkillRequest,
  WorkspaceId,
  WorkspaceSummary,
  WorktreeDiff,
  WorktreeEntry,
  WorktreeFileContent,
  WorktreeInfo,
} from "./types";

export interface EventSubscriptionHandlers {
  onEvent: (record: SessionEvent) => void;
  onStateChange: (state: ConnectionState, error?: string | null) => void;
  onHeadSeq?: (headSeq: number) => void;
  onReconnectAttempt?: (attempt: number) => void;
  onResync?: () => void;
  onResetCursor?: () => void;
}

export interface EventSubscription {
  close: () => void;
  resync?: () => void;
}

export interface OpenMirasimClient {
  readonly mode: "http" | "mock";
  readonly serverUrl: string;
  readonly team?: TeamClient;
  readonly discussions?: DiscussionsClient;
  readonly board?: BoardClient;
  readonly files?: FilesClient;

  /** Verify token against the server and return server metadata. */
  connect(): Promise<ServerInfo>;

  /** Fetch server `/healthz` metadata (`GET /healthz`). */
  checkHealthz(): Promise<ServerHealthzResponse>;

  /** Read cached/current server self-update status (`GET /api/v1/system/update/status`). */
  getServerUpdateStatus(): Promise<ServerUpdateInfo>;

  /** Check GitHub Releases for a newer server version (`POST /api/v1/system/update/check`). */
  checkServerUpdate(): Promise<ServerUpdateInfo>;

  /** Trigger server self-update download, verify, swap and optional restart (`POST /api/v1/system/update/apply`). */
  applyServerUpdate(req?: ApplyServerUpdateRequest): Promise<ApplyServerUpdateResponse>;

  /** Return the authenticated member principal (`GET /api/v1/me`). */
  getMe(): Promise<Principal>;

  /** List team members in the active space (`GET /api/v1/members`). */
  listMembers(): Promise<MemberRecord[]>;

  /** Add a team member (`POST /api/v1/members`). */
  addMember(displayName: string, role: Role): Promise<MemberRecord>;

  /** Change a member's role (`PATCH /api/v1/members/:id`). */
  changeMemberRole(memberId: MemberId, role: Role): Promise<MemberRecord>;

  /** Disable a member and revoke their tokens (`DELETE /api/v1/members/:id`). */
  disableMember(memberId: MemberId): Promise<MemberRecord>;

  /** List device tokens for a member (`GET /api/v1/members/:id/tokens`). */
  listMemberTokens(memberId: MemberId): Promise<DeviceTokenRecord[]>;

  /** Issue a new device token (`POST /api/v1/members/:id/tokens`). */
  issueMemberToken(
    memberId: MemberId,
    label: string,
    ttlSecs?: number
  ): Promise<IssuedToken>;

  /** Revoke a device token (`DELETE /api/v1/tokens/:id`). */
  revokeToken(tokenId: TokenId): Promise<DeviceTokenRecord>;

  /** Query space audit logs (`GET /api/v1/audit`, Admin/Owner). */
  listAudit(target?: string, limit?: number): Promise<AuditEntry[]>;

  /** List configured KeyProxy upstream providers (`GET /api/v1/providers`). */
  listProviders(): Promise<ProviderInfo[]>;

  /** Fetch per-session KeyProxy request counters (`GET /api/v1/sessions/:id/proxy/stats`). */
  getSessionProxyStats(sessionId: SessionId): Promise<ProxyStats>;

  /** Fetch remote GUI takeover screen metadata (`GET /api/v1/sessions/:id/remote-screen`). */
  getRemoteScreen(sessionId: SessionId): Promise<RemoteScreenResponse>;

  /** Fetch PWA Web Push configuration (`GET /api/v1/push/config`). */
  getPushConfig(): Promise<PushConfigResponse>;

  /** List current member's Web Push subscriptions (`GET /api/v1/push/subscriptions`). */
  listPushSubscriptions(): Promise<PushSubscriptionRecord[]>;

  /** Register a Web Push subscription (`POST /api/v1/push/subscriptions`). */
  registerPushSubscription(
    req: RegisterPushSubscriptionRequest
  ): Promise<PushSubscriptionRecord>;

  /** Delete a Web Push subscription (`DELETE /api/v1/push/subscriptions/:id`). */
  deletePushSubscription(subId: string): Promise<void>;

  /** Trigger a Web Push test check (`POST /api/v1/push/test`). */
  testPush(): Promise<PushTestResponse>;

  /** List registered harnesses and their capabilities (`GET /api/v1/harnesses`). */
  listHarnesses(): Promise<HarnessDescriptor[]>;

  /** List registered Git workspaces (`GET /api/v1/workspaces`). */
  listWorkspaces(): Promise<WorkspaceSummary[]>;

  /** Register a local Git repository as a workspace (`POST /api/v1/workspaces`). */
  registerWorkspace(name: string, repoPath: string): Promise<WorkspaceSummary>;

  /** List all persisted sessions (`GET /api/v1/sessions`). */
  listSessions(): Promise<SessionSummary[]>;

  /** Create a new session (`POST /api/v1/sessions`). */
  createSession(req: CreateSessionRequest): Promise<SessionSummary>;

  /** Close a session permanently (`DELETE /api/v1/sessions/:id`). */
  closeSession(sessionId: SessionId): Promise<void>;

  /** Fetch all historical events strictly after `afterSeq` (`GET /api/v1/sessions/:id/events`). */
  fetchEvents(sessionId: SessionId, afterSeq: number): Promise<SessionEvent[]>;

  /** Submit a prompt (`POST /api/v1/sessions/:id/prompts`, supports optional W2-3 `mode`). */
  submitPrompt(
    sessionId: SessionId,
    text: string,
    mode?: SubmitMode
  ): Promise<SubmitPromptResponse | SubmitOutcome>;

  /** Cancel an in-flight turn (`POST /api/v1/sessions/:id/cancel`). */
  cancelSession(sessionId: SessionId): Promise<void>;

  /** Resume a failed session (`POST /api/v1/sessions/:id/resume`). */
  resumeSession(sessionId: SessionId): Promise<SessionSummary>;

  /** Resolve a pending approval (`POST /api/v1/approvals/:id/resolve`). */
  resolveApproval(
    approvalId: ApprovalId,
    decision: ApprovalDecision
  ): Promise<void>;

  /** Withdraw a queued prompt (`DELETE /api/v1/sessions/:id/queue/:qid`). */
  withdrawQueued(sessionId: SessionId, queuedId: QueuedPromptId): Promise<void>;

  /** Move a queued prompt to `position` (`POST /api/v1/sessions/:id/queue/:qid/move`). */
  moveQueued(
    sessionId: SessionId,
    queuedId: QueuedPromptId,
    position: number
  ): Promise<void>;

  /** Resume a paused queue (`POST /api/v1/sessions/:id/queue/resume`). */
  resumeQueue(sessionId: SessionId): Promise<void>;

  /** Read the session checkout's branch, base commit and removal status. */
  getWorktree(sessionId: SessionId): Promise<WorktreeInfo>;

  /** Fetch live Git diff for a session's worktree (`GET /api/v1/sessions/:id/diff`). */
  getWorktreeDiff(sessionId: SessionId): Promise<WorktreeDiff>;

  /** List files in a session's worktree (`GET /api/v1/sessions/:id/files`). */
  listWorktreeFiles(sessionId: SessionId): Promise<WorktreeEntry[]>;

  /** Read a relative file inside a session's worktree (`GET /api/v1/sessions/:id/file`). */
  readWorktreeFile(
    sessionId: SessionId,
    path: string
  ): Promise<WorktreeFileContent>;

  /** List remembered approval rules on a session (`GET /api/v1/sessions/:id/approval-rules`). */
  listApprovalRules(sessionId: SessionId): Promise<ApprovalRuleView[]>;

  /** Clear remembered approval rules on a session (`DELETE /api/v1/sessions/:id/approval-rules`). */
  clearApprovalRules(sessionId: SessionId): Promise<number>;

  /** Fetch native PTY status and recording size (`GET /api/v1/sessions/:id/pty`). */
  getPtyStatus(sessionId: SessionId): Promise<import("./types").PtyStatus>;

  /** Terminate active PTY process (`DELETE /api/v1/sessions/:id/pty`). */
  killPty(sessionId: SessionId): Promise<void>;

  /** Download raw asciicast v2 (`.cast`) recording text (`GET /api/v1/sessions/:id/pty/recording`). */
  fetchPtyRecording(sessionId: SessionId): Promise<string>;

  /** Build authenticated `/ws/pty/:id` WebSocket URL (`null` in local mock mode). */
  buildPtyWsUrl(sessionId: SessionId, cols: number, rows: number): string | null;

  // --- Phase 4: Schedules, Goals & Session-to-Session Dispatches ---

  listSchedules(): Promise<Schedule[]>;
  createSchedule(req: NewSchedule): Promise<Schedule>;
  updateSchedule(scheduleId: ScheduleId, req: NewSchedule): Promise<Schedule>;
  setScheduleEnabled(scheduleId: ScheduleId, enabled: boolean): Promise<Schedule>;
  triggerSchedule(scheduleId: ScheduleId): Promise<ScheduleRun>;
  listScheduleRuns(scheduleId: ScheduleId, limit?: number): Promise<ScheduleRun[]>;
  deleteSchedule(scheduleId: ScheduleId): Promise<void>;

  listGoals(sessionId: SessionId): Promise<Goal[]>;
  setGoal(sessionId: SessionId, req: NewGoal): Promise<Goal>;
  stopGoal(goalId: GoalId): Promise<Goal>;

  listDispatches(sessionId: SessionId, limit?: number): Promise<Dispatch[]>;
  createDispatch(req: NewDispatch): Promise<Dispatch>;

  // --- Phase 4: Two-tier Space / Workspace MCP Hub & Skills Lifecycle ---

  listMcpServers(
    scope?: HubScopeLevel,
    workspaceId?: WorkspaceId
  ): Promise<McpServerRecord[]>;
  createMcpServer(req: CreateMcpServerRequest): Promise<McpServerRecord>;
  updateMcpServer(
    id: string,
    req: UpdateMcpServerRequest
  ): Promise<McpServerRecord>;
  deleteMcpServer(id: string): Promise<void>;
  probeMcpServer(id: string): Promise<McpProbeResult>;

  listSkills(
    scope?: HubScopeLevel,
    workspaceId?: WorkspaceId
  ): Promise<SkillRecord[]>;
  createSkill(req: CreateSkillRequest): Promise<SkillRecord>;
  updateSkill(id: string, req: UpdateSkillRequest): Promise<SkillRecord>;
  deleteSkill(id: string): Promise<void>;

  getEffectiveHub(workspaceId?: WorkspaceId): Promise<EffectiveHubResponse>;

  /**
   * Subscribe to `/ws/events` using the `Hello -> Welcome -> Subscribe { last_seq }` handshake.
   */
  subscribeSession(
    sessionId: SessionId,
    getLastSeq: () => number,
    handlers: EventSubscriptionHandlers
  ): EventSubscription;

  /** Optional local demo helper to simulate network disconnect + `last_seq` catchup. */
  simulateNetworkDrop?(sessionId: SessionId): Promise<void>;
}

export function computeBackoffMs(attempt: number): number {
  const base = 600;
  const max = 12_000;
  return Math.min(max, Math.round(base * Math.pow(1.6, Math.max(0, attempt - 1))));
}
