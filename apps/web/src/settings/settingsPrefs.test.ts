import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  ALL_RAIL_ITEMS,
  DEFAULT_PINNED_RAIL_ITEMS,
  LANGUAGE_STORAGE_KEY,
  RAIL_PREFS_STORAGE_KEY,
  SETTINGS_SECTION_GROUPS,
  SETTINGS_SECTIONS,
  isSettingsSectionId,
  loadLanguagePreference,
  loadRailPreferences,
  resetRailPreferences,
  saveLanguagePreference,
  saveRailPreferences,
  togglePinnedRailItem,
} from "./settingsPrefs";

class MemoryStorage implements Storage {
  private store = new Map<string, string>();

  get length(): number {
    return this.store.size;
  }

  clear(): void {
    this.store.clear();
  }

  getItem(key: string): string | null {
    return this.store.has(key) ? this.store.get(key)! : null;
  }

  key(index: number): string | null {
    return Array.from(this.store.keys())[index] ?? null;
  }

  removeItem(key: string): void {
    this.store.delete(key);
  }

  setItem(key: string, value: string): void {
    this.store.set(key, String(value));
  }
}

describe("settingsPrefs", () => {
  const originalLocalStorage = Object.getOwnPropertyDescriptor(
    globalThis,
    "localStorage"
  );
  let memoryStorage: MemoryStorage;

  beforeEach(() => {
    memoryStorage = new MemoryStorage();
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      writable: true,
      value: memoryStorage,
    });
  });

  afterEach(() => {
    if (originalLocalStorage) {
      Object.defineProperty(globalThis, "localStorage", originalLocalStorage);
    } else {
      delete (globalThis as { localStorage?: Storage }).localStorage;
    }
  });

  it("defines all 8 unified settings sections across 3 groups", () => {
    expect(SETTINGS_SECTION_GROUPS.map((g) => g.id)).toEqual([
      "account",
      "ai",
      "general",
    ]);
    expect(SETTINGS_SECTIONS.map((s) => s.id)).toEqual([
      "account",
      "space",
      "agents",
      "models",
      "plugins",
      "usage",
      "appearance",
      "app",
    ]);

    for (const section of SETTINGS_SECTIONS) {
      expect(isSettingsSectionId(section.id)).toBe(true);
    }
    expect(isSettingsSectionId("unknown")).toBe(false);
    expect(isSettingsSectionId("")).toBe(false);
    expect(isSettingsSectionId(null)).toBe(false);
    expect(isSettingsSectionId(undefined)).toBe(false);
  });

  it("defines rail items matching the reference navigation layout", () => {
    expect(DEFAULT_PINNED_RAIL_ITEMS).toEqual([
      "messages",
      "sessions",
      "issues",
      "members",
    ]);
    const primary = ALL_RAIL_ITEMS.filter((i) => i.section === "primary");
    const secondary = ALL_RAIL_ITEMS.filter((i) => i.section === "secondary");
    expect(primary.map((i) => i.id)).toEqual([
      "messages",
      "sessions",
      "members",
      "issues",
      "plugins",
      "workspaces",
      "files",
    ]);
    expect(primary.every((i) => i.pinnable)).toBe(true);
    expect(secondary.map((i) => i.id)).toEqual(["automation"]);
    expect(secondary.every((i) => !i.pinnable)).toBe(true);
  });

  it("loads defaults when storage is empty or corrupted", () => {
    expect(loadRailPreferences()).toEqual({
      pinned: ["messages", "sessions", "issues", "members"],
      showReminders: true,
    });

    memoryStorage.setItem(RAIL_PREFS_STORAGE_KEY, "{not-valid-json");
    expect(loadRailPreferences()).toEqual({
      pinned: ["messages", "sessions", "issues", "members"],
      showReminders: true,
    });
  });

  it("saves, loads, sanitizes, and resets rail preferences", () => {
    saveRailPreferences({
      pinned: ["messages", "plugins", "messages", "automation" as never],
      showReminders: false,
    });

    expect(loadRailPreferences()).toEqual({
      pinned: ["messages", "plugins"],
      showReminders: false,
    });

    // Explicit empty pinned list should be respected.
    saveRailPreferences({ pinned: [], showReminders: false });
    expect(loadRailPreferences()).toEqual({
      pinned: [],
      showReminders: false,
    });

    const reset = resetRailPreferences();
    expect(reset).toEqual({
      pinned: ["messages", "sessions", "issues", "members"],
      showReminders: true,
    });
    expect(loadRailPreferences()).toEqual(reset);
  });

  it("toggles pinnable rail items immutably and ignores non-pinnable items", () => {
    const initial = {
      pinned: [...DEFAULT_PINNED_RAIL_ITEMS],
      showReminders: true,
    };

    const added = togglePinnedRailItem(initial, "plugins");
    expect(added.pinned).toEqual([
      "messages",
      "sessions",
      "issues",
      "members",
      "plugins",
    ]);
    expect(initial.pinned).toEqual(DEFAULT_PINNED_RAIL_ITEMS);

    const removed = togglePinnedRailItem(added, "sessions");
    expect(removed.pinned).toEqual(["messages", "issues", "members", "plugins"]);

    const unchanged = togglePinnedRailItem(removed, "automation");
    expect(unchanged.pinned).toEqual(removed.pinned);
    expect(unchanged.showReminders).toBe(true);
  });

  it("persists and loads language preferences safely", () => {
    expect(loadLanguagePreference()).toBe("zh-CN");

    saveLanguagePreference("en");
    expect(loadLanguagePreference()).toBe("en");

    saveLanguagePreference("zh-CN");
    expect(loadLanguagePreference()).toBe("zh-CN");

    memoryStorage.setItem(LANGUAGE_STORAGE_KEY, "fr");
    expect(loadLanguagePreference()).toBe("zh-CN");
  });
});
