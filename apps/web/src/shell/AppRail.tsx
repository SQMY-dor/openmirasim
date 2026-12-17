import {
  Bell,
  BellOff,
  Bot,
  Compass,
  Gauge,
  LayoutGrid,
  Lightbulb,
  Monitor,
  MoreHorizontal,
  Network,
  SlidersHorizontal,
} from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import type { Role, ServerProfile } from "../protocol/types";
import { ALL_RAIL_ITEMS } from "../settings/settingsPrefs";
import type {
  RailItemId,
  RailPreferences,
  SettingsSectionId,
} from "../settings/types";
import "../styles/app-rail.css";
import { AccountMenuPopover } from "./AccountMenuPopover";
import { MoreNavPopover, renderRailItemIcon } from "./MoreNavPopover";
import { SpaceMenuPopover } from "./SpaceMenuPopover";

export interface AppRailProps {
  activeNav: RailItemId | null;
  railPrefs: RailPreferences;
  spaceName: string;
  hostSubtitle?: string;
  role?: Role | string | null;
  version?: string;
  currentServerUrl?: string;
  profiles: ServerProfile[];
  displayName: string;
  accountSubtitle?: string;
  unreadCount?: number;
  docsUrl?: string;
  onSelectNav: (id: RailItemId) => void;
  onTogglePin: (id: RailItemId) => void;
  onToggleReminders: (enabled: boolean) => void;
  onResetRail: () => void;
  onOpenSettings: (section: SettingsSectionId) => void;
  onSelectProfile: (profile: ServerProfile) => void;
  onManageSpaces: () => void;
  onOpenShortcuts: () => void;
  onOpenDocs?: () => void;
  onDisconnect: () => void;
  onRequestProfiles?: () => void;
}

export interface RightUtilityRailProps {
  activeNav?: RailItemId | null;
  showReminders: boolean;
  unreadCount?: number;
  onSelectNav: (id: RailItemId) => void;
  onToggleReminders: (enabled: boolean) => void;
  onOpenSettings: (section: SettingsSectionId) => void;
  onOpenShortcuts: () => void;
}

function avatarInitial(name: string): string {
  const trimmed = name.trim();
  if (!trimmed) return "U";
  return Array.from(trimmed)[0]?.toUpperCase() || "U";
}

export function AppRail({
  activeNav,
  railPrefs,
  spaceName,
  hostSubtitle,
  role,
  version,
  currentServerUrl,
  profiles,
  displayName,
  accountSubtitle,
  unreadCount = 0,
  docsUrl,
  onSelectNav,
  onTogglePin,
  onToggleReminders,
  onResetRail,
  onOpenSettings,
  onSelectProfile,
  onManageSpaces,
  onOpenShortcuts,
  onOpenDocs,
  onDisconnect,
  onRequestProfiles,
}: AppRailProps) {
  const [openMenu, setOpenMenu] = useState<"space" | "more" | "account" | null>(
    null
  );

  const closeMenu = useCallback(() => setOpenMenu(null), []);

  const itemById = useMemo(
    () => new Map(ALL_RAIL_ITEMS.map((item) => [item.id, item])),
    []
  );

  const pinnedItems = useMemo(
    () =>
      railPrefs.pinned
        .map((id) => itemById.get(id))
        .filter((item): item is (typeof ALL_RAIL_ITEMS)[number] => Boolean(item)),
    [railPrefs.pinned, itemById]
  );

  const hasUnread = railPrefs.showReminders && unreadCount > 0;
  const messagesPinned = railPrefs.pinned.includes("messages");

  return (
    <aside className="app-rail" id="app-rail" aria-label="主导航栏">
      {/* Top: Space Selector + SpaceMenuPopover */}
      <div className="app-rail-slot">
        <button
          type="button"
          id="rail-space-btn"
          className="app-rail-btn app-rail-space-btn"
          aria-label={`当前空间：${spaceName || "本机"}`}
          aria-expanded={openMenu === "space"}
          aria-haspopup="dialog"
          title={`${spaceName || "本机"} · 空间菜单`}
          onClick={() => {
            setOpenMenu((prev) => {
              const next = prev === "space" ? null : "space";
              if (next === "space") onRequestProfiles?.();
              return next;
            });
          }}
        >
          <Monitor size={17} />
        </button>

        <SpaceMenuPopover
          open={openMenu === "space"}
          spaceName={spaceName}
          hostSubtitle={hostSubtitle}
          role={role}
          version={version}
          currentServerUrl={currentServerUrl}
          profiles={profiles}
          onClose={closeMenu}
          onOpenSettings={onOpenSettings}
          onSelectProfile={onSelectProfile}
          onManageSpaces={onManageSpaces}
        />
      </div>

      {/* Middle: Pinned Modules + More (...) Popover */}
      <nav className="app-rail-nav" aria-label="固定模块">
        {pinnedItems.map((item) => {
          const isActive = activeNav === item.id;
          const showDot = hasUnread && item.id === "messages";
          return (
            <button
              key={item.id}
              type="button"
              className={`app-rail-btn${isActive ? " active" : ""}`}
              data-rail-item={item.id}
              aria-label={item.label}
              aria-current={isActive ? "page" : undefined}
              title={item.label}
              onClick={() => {
                setOpenMenu(null);
                onSelectNav(item.id);
              }}
            >
              {renderRailItemIcon(item.id, 17)}
              {showDot && <span className="app-rail-unread-dot" aria-hidden="true" />}
            </button>
          );
        })}

        <div className="app-rail-slot">
          <button
            type="button"
            id="rail-more-btn"
            className="app-rail-btn"
            aria-label="更多模块与侧栏设置"
            aria-expanded={openMenu === "more"}
            aria-haspopup="dialog"
            title="更多模块"
            onClick={() =>
              setOpenMenu((prev) => (prev === "more" ? null : "more"))
            }
          >
            <MoreHorizontal size={17} />
            {hasUnread && !messagesPinned && (
              <span className="app-rail-unread-dot" aria-hidden="true" />
            )}
          </button>

          <MoreNavPopover
            open={openMenu === "more"}
            activeNav={activeNav}
            railPrefs={railPrefs}
            onClose={closeMenu}
            onSelectNav={onSelectNav}
            onTogglePin={onTogglePin}
            onToggleReminders={onToggleReminders}
            onResetRail={onResetRail}
          />
        </div>
      </nav>

      <div className="app-rail-spacer" />

      {/* Bottom: Circular User Avatar + AccountMenuPopover */}
      <div className="app-rail-slot">
        <button
          type="button"
          id="rail-account-btn"
          className="app-rail-avatar-btn"
          aria-label={`账号与设置：${displayName || "当前成员"}`}
          aria-expanded={openMenu === "account"}
          aria-haspopup="dialog"
          title={`${displayName || "当前成员"} · 账号与设置`}
          onClick={() =>
            setOpenMenu((prev) => (prev === "account" ? null : "account"))
          }
        >
          {avatarInitial(displayName)}
        </button>

        <AccountMenuPopover
          open={openMenu === "account"}
          displayName={displayName}
          subtitle={accountSubtitle}
          docsUrl={docsUrl}
          onClose={closeMenu}
          onOpenSettings={onOpenSettings}
          onOpenShortcuts={onOpenShortcuts}
          onOpenDocs={onOpenDocs}
          onDisconnect={onDisconnect}
        />
      </div>
    </aside>
  );
}

export function RightUtilityRail({
  activeNav = null,
  showReminders,
  unreadCount = 0,
  onSelectNav,
  onToggleReminders,
  onOpenSettings,
  onOpenShortcuts,
}: RightUtilityRailProps) {
  const hasUnread = showReminders && unreadCount > 0;

  return (
    <aside
      className="right-utility-rail"
      id="right-utility-rail"
      aria-label="右侧快捷工具栏"
    >
      <div className="right-utility-group">
        <button
          type="button"
          className={`right-utility-btn${activeNav === "messages" ? " active" : ""}`}
          aria-label="Mira Bot 与消息"
          title="Mira Bot / 消息"
          onClick={() => onSelectNav("messages")}
        >
          <Bot size={16} />
        </button>
        <button
          type="button"
          className={`right-utility-btn${activeNav === "members" ? " active" : ""}`}
          aria-label="成员与助手"
          title="成员与助手"
          onClick={() => onSelectNav("members")}
        >
          <Network size={16} />
        </button>
        <button
          type="button"
          className={`right-utility-btn${activeNav === "workspaces" ? " active" : ""}`}
          aria-label="工作区"
          title="工作区"
          onClick={() => onSelectNav("workspaces")}
        >
          <Compass size={16} />
        </button>
        <button
          type="button"
          className={`right-utility-btn${activeNav === "plugins" ? " active" : ""}`}
          aria-label="插件"
          title="插件"
          onClick={() => onSelectNav("plugins")}
        >
          <LayoutGrid size={16} />
        </button>
      </div>

      <div className="app-rail-spacer" />

      <div className="right-utility-group">
        <button
          type="button"
          className="right-utility-btn"
          aria-label="用量"
          title="用量与配额"
          onClick={() => onOpenSettings("usage")}
        >
          <Gauge size={16} />
        </button>
        <button
          type="button"
          className={`right-utility-btn${!showReminders ? " muted" : ""}`}
          aria-label={showReminders ? "关闭提醒" : "开启提醒"}
          aria-pressed={showReminders}
          title={showReminders ? "提醒已开启（点击关闭）" : "提醒已关闭（点击开启）"}
          onClick={() => onToggleReminders(!showReminders)}
        >
          {showReminders ? <Bell size={16} /> : <BellOff size={16} />}
          {hasUnread && <span className="app-rail-unread-dot" aria-hidden="true" />}
        </button>
        <button
          type="button"
          id="open-settings-btn"
          className="right-utility-btn"
          aria-label="打开设置"
          title="统一设置 (Ctrl+,)"
          onClick={() => onOpenSettings("appearance")}
        >
          <SlidersHorizontal size={16} />
        </button>
        <button
          type="button"
          className="right-utility-btn"
          aria-label="小技巧与快捷键"
          title="小技巧与快捷键"
          onClick={onOpenShortcuts}
        >
          <Lightbulb size={16} />
        </button>
      </div>
    </aside>
  );
}
