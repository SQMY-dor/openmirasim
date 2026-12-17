import {
  Bell,
  Globe,
  Laptop,
  Moon,
  PanelLeft,
  Pin,
  RotateCcw,
  Sun,
} from "lucide-react";
import {
  ALL_RAIL_ITEMS,
  resetRailPreferences,
  togglePinnedRailItem,
} from "./settingsPrefs";
import type { AppLanguage, RailPreferences } from "./types";

export interface AppearanceSettingsPanelProps {
  themeChoice: "dark" | "light" | null;
  resolvedTheme: "dark" | "light";
  onChangeTheme: (choice: "dark" | "light" | null) => void;
  language: AppLanguage;
  onChangeLanguage: (lang: AppLanguage) => void;
  railPrefs: RailPreferences;
  onChangeRailPrefs: (next: RailPreferences) => void;
  onResetRailPrefs?: () => void;
}

const THEME_OPTIONS: ReadonlyArray<{
  id: "system" | "light" | "dark";
  value: "dark" | "light" | null;
  label: string;
  hint: string;
  icon: typeof Laptop;
}> = [
  {
    id: "system",
    value: null,
    label: "跟随系统",
    hint: "自动同步操作系统深浅模式",
    icon: Laptop,
  },
  {
    id: "light",
    value: "light",
    label: "浅色",
    hint: "Ice Mist 冰雾浅色通透界面",
    icon: Sun,
  },
  {
    id: "dark",
    value: "dark",
    label: "深色",
    hint: "Midnight Glass 午夜玻璃深色界面",
    icon: Moon,
  },
];

export function AppearanceSettingsPanel({
  themeChoice,
  resolvedTheme,
  onChangeTheme,
  language,
  onChangeLanguage,
  railPrefs,
  onChangeRailPrefs,
  onResetRailPrefs,
}: AppearanceSettingsPanelProps) {
  const pinnableItems = ALL_RAIL_ITEMS.filter((item) => item.pinnable);

  const handleResetRail = () => {
    if (onResetRailPrefs) {
      onResetRailPrefs();
      return;
    }
    onChangeRailPrefs(resetRailPreferences());
  };

  return (
    <div className="settings-section-stack" id="settings-appearance-panel">
      {/* 1. Theme selector */}
      <div className="settings-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <Sun size={15} />
              <span>主题模式</span>
            </h3>
            <p className="settings-card-desc">
              {themeChoice === null
                ? `当前跟随系统（实际生效：${resolvedTheme === "dark" ? "深色" : "浅色"}）`
                : `当前已锁定为${themeChoice === "dark" ? "深色" : "浅色"}主题`}
            </p>
          </div>
        </div>

        <div className="settings-theme-grid" role="radiogroup" aria-label="主题模式">
          {THEME_OPTIONS.map((opt) => {
            const Icon = opt.icon;
            const active = themeChoice === opt.value;
            return (
              <button
                key={opt.id}
                type="button"
                id={`settings-theme-${opt.id}`}
                role="radio"
                aria-checked={active}
                className={`settings-theme-option ${active ? "active" : ""}`}
                onClick={() => onChangeTheme(opt.value)}
              >
                <span className={`settings-theme-preview ${opt.id}`} aria-hidden="true">
                  <Icon size={16} />
                </span>
                <span className="settings-theme-meta">
                  <strong>{opt.label}</strong>
                  <small>{opt.hint}</small>
                </span>
              </button>
            );
          })}
        </div>
      </div>

      {/* 2. Language selector */}
      <div className="settings-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <Globe size={15} />
              <span>界面语言</span>
            </h3>
            <p className="settings-card-desc">
              选择您的首选界面语言，配置会自动保存在本机浏览器或桌面端。
            </p>
          </div>
        </div>

        <div className="settings-row-control">
          <div className="settings-row-info">
            <strong>显示语言</strong>
            <small>简体中文 / English</small>
          </div>
          <select
            id="settings-language-select"
            className="select"
            style={{ width: 180 }}
            value={language}
            onChange={(e) => onChangeLanguage(e.target.value as AppLanguage)}
          >
            <option value="zh-CN">简体中文</option>
            <option value="en">English</option>
          </select>
        </div>

        {language === "en" && (
          <div className="settings-notice-banner" role="status">
            <span>
              语言偏好已保存为 English；当前版本界面文案仍以简体中文为主，后续版本将逐步补齐完整英文翻译。
            </span>
          </div>
        )}
      </div>

      {/* 3. Left rail navigation preferences */}
      <div className="settings-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <PanelLeft size={15} />
              <span>导航栏与提醒</span>
            </h3>
            <p className="settings-card-desc">
              自定义固定在左侧导航栏的快捷模块，或控制未读/待处理提醒角标。
            </p>
          </div>
          <button
            type="button"
            id="settings-reset-rail-btn"
            className="btn btn-sm"
            onClick={handleResetRail}
          >
            <RotateCcw size={13} />
            <span>恢复默认导航栏</span>
          </button>
        </div>

        <div className="settings-row-control">
          <div className="settings-row-info">
            <strong style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <Bell size={14} />
              <span>显示提醒</span>
            </strong>
            <small>在导航栏图标与工作区入口显示未读消息与待审批红点提示</small>
          </div>
          <button
            type="button"
            id="settings-toggle-reminders"
            role="switch"
            aria-checked={railPrefs.showReminders}
            className={`settings-switch ${railPrefs.showReminders ? "on" : ""}`}
            onClick={() =>
              onChangeRailPrefs({
                ...railPrefs,
                showReminders: !railPrefs.showReminders,
              })
            }
          >
            <span className="settings-switch-thumb" />
          </button>
        </div>

        <div className="settings-pin-block">
          <div className="settings-pin-label">左侧导航栏固定模块</div>
          <div className="settings-pin-chips">
            {pinnableItems.map((item) => {
              const pinned = railPrefs.pinned.includes(item.id);
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={pinned}
                  className={`settings-pin-chip ${pinned ? "pinned" : ""}`}
                  onClick={() =>
                    onChangeRailPrefs(togglePinnedRailItem(railPrefs, item.id))
                  }
                >
                  <Pin size={12} />
                  <span>{item.label}</span>
                </button>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
}
