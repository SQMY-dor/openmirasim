import { Search } from "lucide-react";

export type NavPillar = "home" | "chat" | "projects";

const PILLARS: { id: NavPillar; label: string }[] = [
  { id: "home", label: "主页" },
  { id: "chat", label: "聊天" },
  { id: "projects", label: "项目" },
];

/** Staggered three-bar menu icon matching the Midnight Glass floating navigation. */
function StaggeredMenuIcon() {
  return (
    <svg
      width="20"
      height="20"
      viewBox="0 0 20 20"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M3 5.5H17M3 10H13.5M3 14.5H9.5"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
      />
    </svg>
  );
}

function avatarInitials(displayName: string | null): string {
  const trimmed = displayName?.trim();
  if (!trimmed) return "我";
  const chars = Array.from(trimmed);
  if (chars.length >= 2 && /^[a-zA-Z]$/.test(chars[0]) && /^[a-zA-Z]$/.test(chars[1])) {
    return chars[0].toUpperCase() + chars[1].toLowerCase();
  }
  return chars[0].toUpperCase();
}

export interface TopPillNavProps {
  variant?: "mobile" | "desktop";
  active: NavPillar;
  displayName: string | null;
  /** Home and projects require a team server; without one only the chat tab is shown. */
  teamTabs: boolean;
  attentionCount?: number;
  menuLabel?: string;
  onSelect: (tab: NavPillar) => void;
  onMenu?: () => void;
  onAvatar: () => void;
  onOpenCommandPalette?: () => void;
}

/**
 * Unified Midnight Glass 3-pillar floating pill navigation (`主页` / `聊天` / `项目`).
 *
 * - `variant="mobile"`: fixed below `--sa-top-safe` alongside `.mobile-top-scrim` with the
 *   staggered-bars circular menu button on the left and circular emerald avatar on the right.
 * - `variant="desktop"`: centered floating `.top-pill-desktop` bar inside the desktop stage /
 *   workspace so Web, Windows, and Mobile share the exact same signature pill navigation.
 */
export function TopPillNav({
  variant = "mobile",
  active,
  displayName,
  teamTabs,
  attentionCount = 0,
  menuLabel = "打开会话列表",
  onSelect,
  onMenu,
  onAvatar,
  onOpenCommandPalette,
}: TopPillNavProps) {
  const initials = avatarInitials(displayName);
  const tabs = teamTabs ? PILLARS : PILLARS.filter((t) => t.id === "chat");

  if (variant === "desktop") {
    return (
      <nav className="top-pill-desktop" aria-label="桌面主导航">
        <div className="top-pill-nav" role="tablist" aria-label="主支柱切换">
          {tabs.map((t) => {
            const selected = active === t.id;
            return (
              <button
                key={t.id}
                type="button"
                role="tab"
                id={`desktop-tab-${t.id}`}
                aria-selected={selected}
                className={`mobile-nav-tab ${selected ? "active" : ""}`}
                onClick={() => onSelect(t.id)}
              >
                <span>{t.label}</span>
                {t.id === "home" && attentionCount > 0 && (
                  <span
                    className="nav-attention-dot"
                    aria-label={`${attentionCount} 项待处理`}
                  />
                )}
              </button>
            );
          })}
        </div>

        <div className="top-pill-desktop-actions">
          {onOpenCommandPalette && (
            <button
              type="button"
              className="titlebar-cmd-trigger"
              onClick={onOpenCommandPalette}
              aria-label="打开命令面板"
              title="搜索会话或命令 (Ctrl+K)"
            >
              <Search size={13} />
              <kbd>Ctrl+K</kbd>
            </button>
          )}
          <button
            type="button"
            className={`mobile-nav-avatar top-pill-avatar ${
              attentionCount > 0 ? "has-attention" : ""
            }`}
            onClick={onAvatar}
            aria-label={displayName ? `${displayName} 的账号与设置` : "账号与设置"}
            title={displayName ? `${displayName} · 账号与设置` : "账号与设置"}
          >
            {initials}
          </button>
        </div>
      </nav>
    );
  }

  return (
    <>
      <div className="mobile-top-scrim" aria-hidden="true" />
      <nav className="mobile-nav" aria-label="主导航">
        <button
          type="button"
          className="mobile-nav-round"
          onClick={onMenu}
          aria-label={menuLabel}
        >
          <StaggeredMenuIcon />
        </button>
        <div className="mobile-nav-tabs" role="tablist">
          {tabs.map((t) => {
            const selected = active === t.id;
            return (
              <button
                key={t.id}
                type="button"
                role="tab"
                id={`mobile-tab-${t.id}`}
                aria-selected={selected}
                className={`mobile-nav-tab ${selected ? "active" : ""}`}
                onClick={() => onSelect(t.id)}
              >
                <span>{t.label}</span>
                {t.id === "home" && attentionCount > 0 && (
                  <span
                    className="nav-attention-dot"
                    aria-label={`${attentionCount} 项待处理`}
                  />
                )}
              </button>
            );
          })}
        </div>
        <button
          type="button"
          className={`mobile-nav-avatar ${attentionCount > 0 ? "has-attention" : ""}`}
          onClick={onAvatar}
          aria-label={displayName ? `${displayName} 的账号与设置` : "账号与设置"}
          title="打开设置与账号"
        >
          {initials}
        </button>
      </nav>
    </>
  );
}
