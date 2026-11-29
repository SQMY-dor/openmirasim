import type { Principal, SessionSummary } from "../protocol/types";

export type SplitDirection = "columns" | "rows";
export interface SplitLayout {
  open: boolean;
  direction: SplitDirection;
  sessions: string[];
}

export const MAX_SPLIT_PANES = 4;

export function sessionPreferenceKey(view: "split" | "active", serverUrl: string, principal: Principal) {
  return "openmirasim." + view + ".v1:" + JSON.stringify([serverUrl, principal.space_id, principal.member_id]);
}

export function readSplitLayout(key: string): SplitLayout {
  try {
    const value = JSON.parse(localStorage.getItem(key) ?? "{}");
    if (value && typeof value === "object") {
      return {
        open: value.open === true,
        direction: value.direction === "rows" ? "rows" : "columns",
        sessions: Array.isArray(value.sessions)
          ? value.sessions.filter((id: unknown): id is string => typeof id === "string").slice(0, MAX_SPLIT_PANES)
          : [],
      };
    }
  } catch {
    // Storage can be disabled in a private browser window.
  }
  return { open: false, direction: "columns", sessions: [] };
}

export function saveSplitLayout(key: string, layout: SplitLayout) {
  try {
    localStorage.setItem(key, JSON.stringify(layout));
  } catch {
    // The current layout still works in memory.
  }
}

export function visibleSplitSessions(ids: string[], sessions: SessionSummary[], spaceId: string) {
  const visible = new Set(sessions.filter(s => s.space_id === spaceId).map(s => s.id));
  return [...new Set(ids)].filter(id => visible.has(id)).slice(0, MAX_SPLIT_PANES);
}
