/**
 * Clean SPA route parser and serializer for OpenMirasim's 3-pillar IA (`home` / `chat` / `projects`).
 *
 * Security & compatibility invariants:
 * - `#join=...` invite hashes are detected first and returned untouched as `joinInvite` so
 *   `JoinSpace` can capture and scrub them without racing the router.
 * - Legacy deep-link query params (`?session=`, `?focusApproval=`, `?approve=`, `?option=`) are
 *   mapped to focus-only `chat` routes (`approvalId`) and NEVER trigger automatic approval.
 */

import { isSettingsSectionId } from "../settings/settingsPrefs";
import type { SettingsSectionId } from "../settings/types";

export type Pillar = "home" | "chat" | "projects" | "settings";

export type HomeFilter =
  | "all"
  | "actionable"
  | "activity"
  | "reply"
  | "unread"
  | "dismissed";

export type ChatStageView = "chat" | "terminal" | "split";
export type ChatDrawer = "worktree" | "inspector";

export type ProjectSection =
  | "rooms"
  | "discussions"
  | "board"
  | "files"
  | "tasks"
  | "issues"
  | "artifacts"
  | "git-review"
  | "automation";

export type AppRoute =
  | {
      pillar: "home";
      filter?: HomeFilter;
    }
  | {
      pillar: "chat";
      sessionId?: string;
      view?: ChatStageView;
      turnId?: string;
      approvalId?: string;
      drawer?: ChatDrawer;
      action?: "new";
    }
  | {
      pillar: "projects";
      section?: ProjectSection;
      roomId?: string;
      threadId?: string;
      messageId?: string;
      issueNumber?: number;
      artifactId?: string;
      tab?: string;
    }
  | {
      pillar: "settings";
      section?: SettingsSectionId;
    };

export interface LocationLike {
  pathname: string;
  search: string;
  hash: string;
}

export interface ParsedRoute {
  route: AppRoute | null;
  /** Present when `#join=...` was detected; router must not overwrite it. */
  joinInvite: string | null;
  /** True when legacy `?session=` / `?focusApproval=` / `?approve=` / `?option=` params were present. */
  hadLegacyParams: boolean;
}

const HOME_FILTERS = new Set<HomeFilter>([
  "all",
  "actionable",
  "activity",
  "reply",
  "unread",
  "dismissed",
]);

const PROJECT_SECTIONS = new Set<ProjectSection>([
  "rooms",
  "discussions",
  "board",
  "files",
  "tasks",
  "issues",
  "artifacts",
  "git-review",
  "automation",
]);

/** Legacy `#/projects/<section>` URLs redirected into the unified Settings framework. */
const LEGACY_SETTINGS_SECTIONS: Record<string, SettingsSectionId> = {
  usage: "usage",
  assistants: "agents",
  agents: "agents",
  hub: "plugins",
  invites: "space",
  security: "account",
};

const LEGACY_QUERY_KEYS = ["session", "focusApproval", "approve", "option"] as const;

function safeDecode(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

function parsePositiveInt(raw: string | null | undefined): number | undefined {
  if (!raw) return undefined;
  if (!/^\d+$/.test(raw)) return undefined;
  const n = Number(raw);
  return Number.isSafeInteger(n) && n > 0 ? n : undefined;
}

/** Extracts `#join=<code...>` if present on a hash fragment (highest priority). */
export function extractJoinInvite(hash: string): string | null {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!clean || clean.startsWith("/")) return null;
  const invite = new URLSearchParams(clean).get("join")?.trim();
  return invite || null;
}

/** Removes legacy deep-link query params (`session`, `focusApproval`, `approve`, `option`). */
export function scrubLegacyQueryParams(search: string): string {
  const raw = search.startsWith("?") ? search.slice(1) : search;
  if (!raw) return "";
  const params = new URLSearchParams(raw);
  for (const key of LEGACY_QUERY_KEYS) {
    params.delete(key);
  }
  const next = params.toString();
  return next ? `?${next}` : "";
}

function parsePathAndQuery(rawPath: string, rawSearch: string): AppRoute | null {
  const cleanedPath = rawPath.replace(/\/+$/, "") || "/";
  const segments = cleanedPath.split("/").filter(Boolean).map(safeDecode);
  if (segments.length === 0) return null;

  const params = new URLSearchParams(rawSearch.startsWith("?") ? rawSearch.slice(1) : rawSearch);
  const head = segments[0];

  if (head === "home") {
    const filterParam = params.get("filter") as HomeFilter | null;
    const filter = filterParam && HOME_FILTERS.has(filterParam) ? filterParam : undefined;
    return filter ? { pillar: "home", filter } : { pillar: "home" };
  }

  if (head === "chat") {
    const second = segments[1];
    const third = segments[2];
    const action = params.get("action") === "new" ? "new" : undefined;
    const turnId = params.get("turn")?.trim() || undefined;
    // Focus-only approval ID; never carries auto-approve option.
    const approvalId = params.get("approval")?.trim() || undefined;
    const drawerRaw = params.get("drawer");
    const drawer: ChatDrawer | undefined =
      drawerRaw === "worktree" || drawerRaw === "inspector" ? drawerRaw : undefined;

    if (second === "split") {
      return { pillar: "chat", view: "split" };
    }
    if (second) {
      const view: ChatStageView = third === "terminal" ? "terminal" : "chat";
      return {
        pillar: "chat",
        sessionId: second,
        view,
        ...(turnId ? { turnId } : {}),
        ...(approvalId ? { approvalId } : {}),
        ...(drawer ? { drawer } : {}),
        ...(action ? { action } : {}),
      };
    }
    return {
      pillar: "chat",
      ...(turnId ? { turnId } : {}),
      ...(approvalId ? { approvalId } : {}),
      ...(drawer ? { drawer } : {}),
      ...(action ? { action } : {}),
    };
  }

  if (head === "settings") {
    const second = segments[1];
    const section = isSettingsSectionId(second) ? second : undefined;
    return section ? { pillar: "settings", section } : { pillar: "settings" };
  }

  if (head === "projects") {
    const rawSecond = segments[1];
    if (rawSecond && rawSecond in LEGACY_SETTINGS_SECTIONS) {
      return {
        pillar: "settings",
        section: LEGACY_SETTINGS_SECTIONS[rawSecond],
      };
    }
    const second = rawSecond as ProjectSection | undefined;
    const section = second && PROJECT_SECTIONS.has(second) ? second : undefined;
    const third = segments[2];
    const threadId = params.get("thread")?.trim() || undefined;
    const messageId = params.get("msg")?.trim() || undefined;
    const artifactId = params.get("artifact")?.trim() || undefined;
    const tab = params.get("tab")?.trim() || undefined;
    const issueNumber =
      section === "issues"
        ? parsePositiveInt(third) ?? parsePositiveInt(params.get("issue"))
        : parsePositiveInt(params.get("issue"));

    return {
      pillar: "projects",
      ...(section ? { section } : {}),
      ...(section === "rooms" && third ? { roomId: third } : {}),
      ...(threadId ? { threadId } : {}),
      ...(messageId ? { messageId } : {}),
      ...(issueNumber !== undefined ? { issueNumber } : {}),
      ...(artifactId ? { artifactId } : {}),
      ...(tab ? { tab } : {}),
    };
  }

  return null;
}

/**
 * Parses a browser location (hash route, history route, legacy query params, or `#join=`)
 * into a normalized `ParsedRoute`.
 */
export function parseRoute(loc: LocationLike): ParsedRoute {
  const joinInvite = extractJoinInvite(loc.hash);
  if (joinInvite) {
    return { route: null, joinInvite, hadLegacyParams: false };
  }

  const searchParams = new URLSearchParams(
    loc.search.startsWith("?") ? loc.search.slice(1) : loc.search
  );
  const hadLegacyParams = LEGACY_QUERY_KEYS.some((k) => searchParams.has(k));

  // Legacy deep links (`?session=...&focusApproval=...` or `?approve=...`) take precedence over
  // empty paths, and NEVER auto-approve (the `option` query param is intentionally discarded).
  const legacySession = searchParams.get("session")?.trim() || undefined;
  const legacyApproval =
    searchParams.get("focusApproval")?.trim() ||
    searchParams.get("approve")?.trim() ||
    undefined;

  if (legacySession || legacyApproval) {
    return {
      route: {
        pillar: "chat",
        view: "chat",
        ...(legacySession ? { sessionId: legacySession } : {}),
        ...(legacyApproval ? { approvalId: legacyApproval } : {}),
      },
      joinInvite: null,
      hadLegacyParams: true,
    };
  }

  // Hash route (`#/home`, `#/chat/:id?approval=...`, `#/projects/tasks`)
  if (loc.hash.startsWith("#/")) {
    const hashBody = loc.hash.slice(1);
    const qIdx = hashBody.indexOf("?");
    const hashPath = qIdx >= 0 ? hashBody.slice(0, qIdx) : hashBody;
    const hashSearch = qIdx >= 0 ? hashBody.slice(qIdx) : "";
    const parsed = parsePathAndQuery(hashPath, hashSearch);
    return {
      route: parsed ?? { pillar: "chat" },
      joinInvite: null,
      hadLegacyParams,
    };
  }

  // History route (`/home`, `/chat/:id`, `/projects/...`)
  const parsedHistory = parsePathAndQuery(loc.pathname, loc.search);
  return {
    route: parsedHistory,
    joinInvite: null,
    hadLegacyParams,
  };
}

/** Serializes an `AppRoute` to a hash (`#/chat/...`) or history (`/chat/...`) URL string. */
export function serializeRoute(route: AppRoute, mode: "hash" | "history" = "hash"): string {
  const params = new URLSearchParams();
  let path = "/chat";

  if (route.pillar === "home") {
    path = "/home";
    if (route.filter && route.filter !== "all") {
      params.set("filter", route.filter);
    }
  } else if (route.pillar === "chat") {
    if (route.view === "split") {
      path = "/chat/split";
    } else if (route.sessionId) {
      const encodedId = encodeURIComponent(route.sessionId);
      path = route.view === "terminal" ? `/chat/${encodedId}/terminal` : `/chat/${encodedId}`;
    } else {
      path = "/chat";
    }
    if (route.turnId) params.set("turn", route.turnId);
    if (route.approvalId) params.set("approval", route.approvalId);
    if (route.drawer) params.set("drawer", route.drawer);
    if (route.action) params.set("action", route.action);
  } else if (route.pillar === "settings") {
    path = route.section ? `/settings/${encodeURIComponent(route.section)}` : "/settings";
  } else {
    const section = route.section ?? "rooms";
    if (section === "rooms" && route.roomId) {
      path = `/projects/rooms/${encodeURIComponent(route.roomId)}`;
    } else if (section === "issues" && route.issueNumber !== undefined) {
      path = `/projects/issues/${route.issueNumber}`;
    } else {
      path = `/projects/${section}`;
    }
    if (route.threadId) params.set("thread", route.threadId);
    if (route.messageId) params.set("msg", route.messageId);
    if (route.artifactId) params.set("artifact", route.artifactId);
    if (route.tab) params.set("tab", route.tab);
  }

  const qs = params.toString();
  const full = qs ? `${path}?${qs}` : path;
  return mode === "hash" ? `#${full}` : full;
}
