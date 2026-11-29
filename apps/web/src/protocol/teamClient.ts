import type { ClaimTeamJoin } from "../generated/ClaimTeamJoin";
import type { CreateTeamInvite } from "../generated/CreateTeamInvite";
import type { CreateTeamSession } from "../generated/CreateTeamSession";
import type { IssuedTeamInvite } from "../generated/IssuedTeamInvite";
import type { PostTeamMessage } from "../generated/PostTeamMessage";
import type { SaveTeamAssistant } from "../generated/SaveTeamAssistant";
import type { SessionAccess } from "../generated/SessionAccess";
import type { SubmitTeamJoin } from "../generated/SubmitTeamJoin";
import type { TeamAssistant } from "../generated/TeamAssistant";
import type { TeamInvites } from "../generated/TeamInvites";
import type { TeamJoinClaim } from "../generated/TeamJoinClaim";
import type { TeamJoinReceipt } from "../generated/TeamJoinReceipt";
import type { TeamMessage } from "../generated/TeamMessage";
import type { TeamMessagePage } from "../generated/TeamMessagePage";
import type { TeamOverview } from "../generated/TeamOverview";
import type { TeamRoom } from "../generated/TeamRoom";
import type { TeamTask } from "../generated/TeamTask";
import type { SessionSummary } from "./types";

export type { CreateTeamInvite, PostTeamMessage, SaveTeamAssistant, SessionAccess, TeamAssistant,
  TeamInvites, TeamMessage, TeamMessagePage, TeamOverview, TeamRoom, TeamTask };

const id = encodeURIComponent;
const json = (method: string, body: unknown): RequestInit => ({ method, body: JSON.stringify(body) });

export async function readJson<T>(response: Response): Promise<T> {
  if (!response.ok) {
    const failure = await response.json().catch(() => null);
    const detail = failure?.code ? `[${failure.code}] ${failure.message}` : failure?.message;
    throw new Error(detail || `HTTP ${response.status} ${response.statusText}`);
  }
  if (response.status === 204) return undefined as T;
  return response.json() as Promise<T>;
}

export class TeamClient {
  constructor(readonly request: <T>(path: string, init?: RequestInit) => Promise<T>) {}

  overview(signal?: AbortSignal) {
    return this.request<TeamOverview>("/team", { signal });
  }
  changes(after: number, signal: AbortSignal) {
    return this.request<{ seq: number }>(`/team/changes?after=${after}`, { signal });
  }
  createChannel(name: string) {
    return this.request<TeamRoom>("/team/rooms", json("POST", { name }));
  }
  direct(member_id: string) {
    return this.request<TeamRoom>("/team/direct", json("POST", { member_id }));
  }
  mira(assistant_id?: string) {
    return this.request<TeamRoom>("/team/mira", json("POST", { assistant_id }));
  }
  messages(room: string, thread?: string, before?: string, signal?: AbortSignal) {
    const query = new URLSearchParams();
    if (thread) query.set("thread_id", thread);
    if (before) query.set("before", before);
    const qs = query.toString();
    return this.request<TeamMessagePage>(`/team/rooms/${id(room)}/messages${qs ? "?" + qs : ""}`, { signal });
  }
  post(room: string, body: PostTeamMessage) {
    return this.request<TeamMessage>(`/team/rooms/${id(room)}/messages`, json("POST", body));
  }
  tasks(signal?: AbortSignal) {
    return this.request<TeamTask[]>("/team/tasks", { signal });
  }
  followUp(task: string, text: string) {
    return this.request<TeamTask>(`/team/tasks/${id(task)}/follow-up`, json("POST", { text }));
  }
  archive(task: string, archived: boolean) {
    return this.request<TeamTask>(`/team/tasks/${id(task)}`, json("PATCH", { archived }));
  }
  saveAssistant(body: SaveTeamAssistant, assistant?: string) {
    const path = assistant ? `/team/assistants/${id(assistant)}` : "/team/assistants";
    return this.request<TeamAssistant>(path, json(assistant ? "PUT" : "POST", body));
  }
  removeAssistant(assistant: string) {
    return this.request<void>(`/team/assistants/${id(assistant)}`, { method: "DELETE" });
  }
  setCoordinator(coordinator_id: string | null) {
    return this.request<TeamOverview>("/team/mira/settings", json("PUT", { coordinator_id }));
  }
  invites(signal?: AbortSignal) {
    return this.request<TeamInvites>("/team/invites", { signal });
  }
  issueInvite(body: CreateTeamInvite) {
    return this.request<IssuedTeamInvite>("/team/invites", json("POST", body));
  }
  revokeInvite(invite: string) {
    return this.request<unknown>(`/team/invites/${id(invite)}`, { method: "DELETE" });
  }
  decideJoin(request: string, approve: boolean) {
    return this.request<unknown>(`/team/join-requests/${id(request)}/decide`, json("POST", { approve }));
  }
  createSession(body: CreateTeamSession) {
    return this.request<SessionSummary>("/team/sessions", json("POST", body));
  }
  access(session: string, signal?: AbortSignal) {
    return this.request<SessionAccess>(`/sessions/${id(session)}/access`, { signal });
  }
  setShared(session: string, shared: boolean) {
    return this.request<SessionAccess>(`/sessions/${id(session)}/access`, json("PATCH", { shared }));
  }
  requestControl(session: string) {
    return this.request<SessionAccess>(`/sessions/${id(session)}/access/requests`, json("POST", {}));
  }
  decideControl(session: string, member: string, granted: boolean) {
    return this.request<SessionAccess>(`/sessions/${id(session)}/access/requests/${id(member)}`, json("PATCH", { granted }));
  }
}

async function publicJoin<T>(server: string, path: string, body: unknown, signal?: AbortSignal) {
  const response = await fetch(`${server}/api/v1/team/join${path}`, {
    ...json("POST", body), signal, credentials: "omit", redirect: "error",
    headers: { "Content-Type": "application/json" },
  });
  return readJson<T>(response);
}

export function submitJoin(server: string, body: SubmitTeamJoin, signal?: AbortSignal) {
  return publicJoin<TeamJoinReceipt>(server, "", body, signal);
}

export function claimJoin(server: string, body: ClaimTeamJoin, signal?: AbortSignal) {
  return publicJoin<TeamJoinClaim>(server, "/claim", body, signal);
}
