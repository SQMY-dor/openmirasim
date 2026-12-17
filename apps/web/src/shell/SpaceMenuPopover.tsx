import {
  ChevronDown,
  ChevronRight,
  Crown,
  Info,
  LayoutGrid,
  Monitor,
  Server,
  Shield,
  SlidersHorizontal,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { LOCAL_PROFILE_ID } from "../desktop/tauriBridge";
import type { Role, ServerProfile } from "../protocol/types";
import type { SettingsSectionId } from "../settings/types";

export interface SpaceMenuPopoverProps {
  open: boolean;
  spaceName: string;
  hostSubtitle?: string;
  role?: Role | string | null;
  version?: string;
  currentServerUrl?: string;
  profiles: ServerProfile[];
  onClose: () => void;
  onOpenSettings: (section: SettingsSectionId) => void;
  onSelectProfile: (profile: ServerProfile) => void;
  onManageSpaces: () => void;
}

function formatRoleLabel(role?: Role | string | null): string | null {
  if (!role) return null;
  switch (role) {
    case "owner":
      return "所有者";
    case "admin":
      return "管理员";
    case "member":
      return "成员";
    case "viewer":
      return "访客";
    default:
      return role;
  }
}

function formatHostSubtitle(raw?: string): string {
  if (!raw) return "本机空间";
  try {
    const parsed = new URL(raw);
    return parsed.host || raw;
  } catch {
    return raw;
  }
}

function normalizeUrlKey(url?: string): string {
  return (url ?? "").trim().replace(/\/+$/, "").toLowerCase();
}

export function SpaceMenuPopover({
  open,
  spaceName,
  hostSubtitle,
  role,
  version,
  currentServerUrl,
  profiles,
  onClose,
  onOpenSettings,
  onSelectProfile,
  onManageSpaces,
}: SpaceMenuPopoverProps) {
  const [recentExpanded, setRecentExpanded] = useState(true);
  const popoverRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      const slot = popoverRef.current?.parentElement;
      if (slot && slot.contains(target)) return;
      onClose();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open, onClose]);

  if (!open) return null;

  const roleLabel = formatRoleLabel(role);
  const subtitle = formatHostSubtitle(hostSubtitle ?? currentServerUrl);
  const versionBadge = version
    ? version.startsWith("v")
      ? version
      : `v${version}`
    : "v0.1";
  const currentUrlKey = normalizeUrlKey(currentServerUrl);
  const totalSpacesCount = Math.max(profiles.length, 1);

  return (
    <div
      ref={popoverRef}
      className="rail-popover rail-popover--top rail-popover--space"
      id="space-menu-popover"
      role="dialog"
      aria-label="空间菜单"
    >
      <div className="rail-space-header">
        <span className="rail-space-icon-box" aria-hidden="true">
          <Monitor size={16} />
        </span>
        <div className="rail-space-identity">
          <div className="rail-space-name" title={spaceName}>
            {spaceName || "本机"}
          </div>
          <div className="rail-space-sub" title={subtitle}>
            {subtitle}
          </div>
        </div>
        {roleLabel && (
          <span className="rail-role-pill">
            {role === "owner" ? <Crown size={11} /> : <Shield size={11} />}
            <span>{roleLabel}</span>
          </span>
        )}
      </div>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => {
          onClose();
          onOpenSettings("space");
        }}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <SlidersHorizontal size={15} />
        </span>
        <span className="rail-popover-row-label">空间设置</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => {
          onClose();
          onOpenSettings("app");
        }}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Info size={15} />
        </span>
        <span className="rail-popover-row-label">版本</span>
        <span className="rail-popover-row-meta">
          <span className="rail-version-pill">{versionBadge}</span>
          <ChevronRight size={14} />
        </span>
      </button>

      <div className="rail-popover-divider" role="separator" />

      <button
        type="button"
        className="rail-section-toggle"
        aria-expanded={recentExpanded}
        onClick={() => setRecentExpanded((prev) => !prev)}
      >
        <span>最近</span>
        {recentExpanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
      </button>

      {recentExpanded && (
        <div className="rail-recent-list">
          {profiles.length > 0 ? (
            profiles.map((profile) => {
              const isCurrent =
                currentUrlKey !== "" &&
                normalizeUrlKey(profile.serverUrl) === currentUrlKey;
              return (
                <button
                  key={profile.id}
                  type="button"
                  className="rail-popover-row"
                  title={profile.serverUrl}
                  onClick={() => {
                    onClose();
                    onSelectProfile(profile);
                  }}
                >
                  <span className="rail-popover-row-icon" aria-hidden="true">
                    {profile.id === LOCAL_PROFILE_ID ? (
                      <Monitor size={14} />
                    ) : (
                      <Server size={14} />
                    )}
                  </span>
                  <span className="rail-popover-row-label">{profile.name}</span>
                  <span
                    className={`rail-status-dot${isCurrent ? " active" : ""}`}
                    aria-label={isCurrent ? "当前已连接" : "已保存空间"}
                  />
                </button>
              );
            })
          ) : (
            <div className="rail-recent-empty">暂无最近访问空间</div>
          )}
        </div>
      )}

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => {
          onClose();
          onManageSpaces();
        }}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <LayoutGrid size={15} />
        </span>
        <span className="rail-popover-row-label">所有空间</span>
        <span className="rail-popover-row-meta">
          <span>{totalSpacesCount}</span>
          <ChevronRight size={14} />
        </span>
      </button>
    </div>
  );
}
