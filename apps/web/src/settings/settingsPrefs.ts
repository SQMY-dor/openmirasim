import type {
  AppLanguage,
  RailItemId,
  RailItemMeta,
  RailPreferences,
  SettingsSectionGroup,
  SettingsSectionId,
  SettingsSectionMeta,
} from "./types";

export const RAIL_PREFS_STORAGE_KEY = "openmirasim.rail_prefs.v1";
export const LANGUAGE_STORAGE_KEY = "openmirasim.language.v1";

export const SETTINGS_SECTION_GROUPS: ReadonlyArray<{
  id: SettingsSectionGroup;
  label: string;
}> = [
  { id: "account", label: "账号与空间" },
  { id: "ai", label: "AI 与扩展" },
  { id: "general", label: "偏好与系统" },
];

export const SETTINGS_SECTIONS: ReadonlyArray<SettingsSectionMeta> = [
  {
    id: "account",
    group: "account",
    label: "账号与安全",
    description: "当前账号信息、设备 Token 签发与空间安全审计日志",
  },
  {
    id: "space",
    group: "account",
    label: "空间设置",
    description: "空间概览、成员权限、邀请链接与宿主机 Git 工作区",
  },
  {
    id: "agents",
    group: "ai",
    label: "智能体",
    description: "空间助手、Mira Bot 协调配置与外部 ACP Agent 共享",
  },
  {
    id: "models",
    group: "ai",
    label: "模型",
    description: "模型订阅池、账号导入轮换与宿主机密钥代理（KeyProxy）",
  },
  {
    id: "plugins",
    group: "ai",
    label: "插件",
    description: "两级 MCP Hub、Skills 生命周期与工作区生效视图",
  },
  {
    id: "usage",
    group: "ai",
    label: "用量",
    description: "共享额度账本、模型调用趋势与成员个人额度上限",
  },
  {
    id: "appearance",
    group: "general",
    label: "外观与语言",
    description: "主题配色、界面语言偏好与左侧导航栏展示设置",
  },
  {
    id: "app",
    group: "general",
    label: "应用与更新",
    description: "本机 om-server 托管配置、桌面托盘行为、审批推送与版本信息",
  },
];

const SETTINGS_SECTION_ID_SET = new Set<string>(
  SETTINGS_SECTIONS.map((section) => section.id)
);

export const DEFAULT_PINNED_RAIL_ITEMS: RailItemId[] = [
  "messages",
  "sessions",
  "issues",
  "members",
];

export const ALL_RAIL_ITEMS: ReadonlyArray<RailItemMeta> = [
  { id: "messages", label: "消息", section: "primary", pinnable: true },
  { id: "sessions", label: "会话", section: "primary", pinnable: true },
  { id: "members", label: "成员", section: "primary", pinnable: true },
  { id: "issues", label: "事项", section: "primary", pinnable: true },
  { id: "plugins", label: "插件", section: "primary", pinnable: true },
  { id: "workspaces", label: "工作区", section: "primary", pinnable: true },
  { id: "files", label: "文件", section: "primary", pinnable: true },
  { id: "automation", label: "自动化", section: "secondary", pinnable: false },
];

const PINNABLE_RAIL_ITEM_SET = new Set<RailItemId>(
  ALL_RAIL_ITEMS.filter((item) => item.pinnable).map((item) => item.id)
);

function getStorage(): Storage | null {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage;
    }
    if (typeof globalThis !== "undefined" && "localStorage" in globalThis && globalThis.localStorage) {
      return globalThis.localStorage;
    }
  } catch {
    // ignore storage access restrictions
  }
  return null;
}

function sanitizePinned(values: unknown): RailItemId[] {
  if (!Array.isArray(values)) {
    return [...DEFAULT_PINNED_RAIL_ITEMS];
  }
  const seen = new Set<RailItemId>();
  const result: RailItemId[] = [];
  for (const item of values) {
    if (typeof item !== "string") continue;
    const candidate = item as RailItemId;
    if (PINNABLE_RAIL_ITEM_SET.has(candidate) && !seen.has(candidate)) {
      seen.add(candidate);
      result.push(candidate);
    }
  }
  return result;
}

export function isSettingsSectionId(
  value: string | null | undefined
): value is SettingsSectionId {
  return typeof value === "string" && SETTINGS_SECTION_ID_SET.has(value);
}

export function createDefaultRailPreferences(): RailPreferences {
  return {
    pinned: [...DEFAULT_PINNED_RAIL_ITEMS],
    showReminders: true,
  };
}

export function loadRailPreferences(): RailPreferences {
  const storage = getStorage();
  if (!storage) {
    return createDefaultRailPreferences();
  }
  try {
    const raw = storage.getItem(RAIL_PREFS_STORAGE_KEY);
    if (!raw) {
      return createDefaultRailPreferences();
    }
    const parsed = JSON.parse(raw) as Partial<RailPreferences> | null;
    if (!parsed || typeof parsed !== "object") {
      return createDefaultRailPreferences();
    }
    return {
      pinned: sanitizePinned(parsed.pinned),
      showReminders:
        typeof parsed.showReminders === "boolean" ? parsed.showReminders : true,
    };
  } catch {
    return createDefaultRailPreferences();
  }
}

export function saveRailPreferences(prefs: RailPreferences): void {
  const storage = getStorage();
  if (!storage) return;
  const normalized: RailPreferences = {
    pinned: sanitizePinned(prefs.pinned),
    showReminders: Boolean(prefs.showReminders),
  };
  try {
    storage.setItem(RAIL_PREFS_STORAGE_KEY, JSON.stringify(normalized));
  } catch {
    // ignore quota / privacy mode errors
  }
}

export function resetRailPreferences(): RailPreferences {
  const defaults = createDefaultRailPreferences();
  saveRailPreferences(defaults);
  return defaults;
}

export function togglePinnedRailItem(
  prefs: RailPreferences,
  id: RailItemId
): RailPreferences {
  if (!PINNABLE_RAIL_ITEM_SET.has(id)) {
    return {
      pinned: [...prefs.pinned],
      showReminders: prefs.showReminders,
    };
  }
  const exists = prefs.pinned.includes(id);
  const pinned = exists
    ? prefs.pinned.filter((item) => item !== id)
    : [...prefs.pinned, id];
  return {
    pinned,
    showReminders: prefs.showReminders,
  };
}

export function loadLanguagePreference(): AppLanguage {
  const storage = getStorage();
  if (!storage) return "zh-CN";
  try {
    const raw = storage.getItem(LANGUAGE_STORAGE_KEY);
    if (raw === "en" || raw === "zh-CN") {
      return raw;
    }
  } catch {
    // ignore storage errors
  }
  return "zh-CN";
}

export function saveLanguagePreference(lang: AppLanguage): void {
  const storage = getStorage();
  if (!storage) return;
  try {
    storage.setItem(LANGUAGE_STORAGE_KEY, lang);
  } catch {
    // ignore storage errors
  }
}
