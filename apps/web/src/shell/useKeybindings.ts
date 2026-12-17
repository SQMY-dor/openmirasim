import { useEffect, useRef } from "react";
import type { NavPillar } from "./TopPillNav";

export type KeybindingAction =
  | "commandPalette"
  | "openSettings"
  | "pillarHome"
  | "pillarChat"
  | "pillarProjects"
  | "toggleSplit"
  | "toggleTerminal"
  | "toggleSidebar"
  | "toggleWorktree"
  | "toggleInspector";

export interface KeybindingHandlers {
  enabled?: boolean;
  onCommandPalette: () => void;
  onOpenSettings?: () => void;
  onPillar: (pillar: NavPillar) => void;
  onToggleSplit: () => void;
  onToggleTerminal: () => void;
  onToggleSidebar: () => void;
  onToggleWorktree: () => void;
  onToggleInspector: () => void;
}

export interface KeyEventLike {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  isComposing?: boolean;
  keyCode?: number;
  target?: EventTarget | null;
}

/** True when the event originates from an xterm.js terminal canvas or helper textarea. */
export function isXtermFocused(target: EventTarget | null | undefined): boolean {
  if (!target || typeof (target as Element).closest !== "function") return false;
  const el = target as Element;
  return Boolean(
    el.classList?.contains("xterm-helper-textarea") || el.closest(".xterm")
  );
}

/**
 * Resolves a keyboard event into a workspace shortcut action, safely ignoring IME
 * composition and passing terminal keystrokes through to `xterm.js` (only allowing
 * `Ctrl+Shift+*` escape shortcuts when a terminal has focus).
 */
export function matchKeybinding(e: KeyEventLike): KeybindingAction | null {
  if (e.isComposing || e.keyCode === 229) return null;
  if (e.altKey) return null;
  const mod = e.ctrlKey || e.metaKey;
  if (!mod) return null;

  const key = e.key.toLowerCase();
  const inXterm = isXtermFocused(e.target);

  if (e.shiftKey) {
    if (key === "d") return "toggleWorktree";
    if (key === "i") return "toggleInspector";
    return null;
  }

  // While xterm.js has focus, let non-Shift Ctrl shortcuts reach the shell (e.g. Ctrl+K, Ctrl+B, Ctrl+J).
  if (inXterm) return null;

  if (key === "k") return "commandPalette";
  if (key === ",") return "openSettings";
  if (key === "1") return "pillarHome";
  if (key === "2") return "pillarChat";
  if (key === "3") return "pillarProjects";
  if (key === "\\") return "toggleSplit";
  if (key === "j") return "toggleTerminal";
  if (key === "b") return "toggleSidebar";
  return null;
}

/**
 * Registers global workspace keyboard shortcuts:
 * `Ctrl+K`, `Ctrl+1/2/3`, `Ctrl+\`, `Ctrl+J`, `Ctrl+B`, `Ctrl+Shift+D`, `Ctrl+Shift+I`.
 */
export function useKeybindings(handlers: KeybindingHandlers): void {
  const ref = useRef(handlers);
  ref.current = handlers;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const h = ref.current;
      if (h.enabled === false) return;
      const action = matchKeybinding(e);
      if (!action) return;
      e.preventDefault();
      switch (action) {
        case "commandPalette":
          h.onCommandPalette();
          break;
        case "openSettings":
          h.onOpenSettings?.();
          break;
        case "pillarHome":
          h.onPillar("home");
          break;
        case "pillarChat":
          h.onPillar("chat");
          break;
        case "pillarProjects":
          h.onPillar("projects");
          break;
        case "toggleSplit":
          h.onToggleSplit();
          break;
        case "toggleTerminal":
          h.onToggleTerminal();
          break;
        case "toggleSidebar":
          h.onToggleSidebar();
          break;
        case "toggleWorktree":
          h.onToggleWorktree();
          break;
        case "toggleInspector":
          h.onToggleInspector();
          break;
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
}
