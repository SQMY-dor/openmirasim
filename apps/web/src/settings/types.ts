export type SettingsSectionId =
  | "account"
  | "space"
  | "agents"
  | "models"
  | "plugins"
  | "usage"
  | "appearance"
  | "app";

export type SettingsSectionGroup = "account" | "ai" | "general";

export interface SettingsSectionMeta {
  id: SettingsSectionId;
  group: SettingsSectionGroup;
  label: string;
  description: string;
}

export type RailItemId =
  | "messages"
  | "sessions"
  | "members"
  | "issues"
  | "plugins"
  | "workspaces"
  | "files"
  | "automation";

export interface RailItemMeta {
  id: RailItemId;
  label: string;
  section: "primary" | "secondary";
  pinnable: boolean;
}

export type AppLanguage = "zh-CN" | "en";

export type ThemePreference = "system" | "light" | "dark";

export interface RailPreferences {
  pinned: RailItemId[];
  showReminders: boolean;
}
