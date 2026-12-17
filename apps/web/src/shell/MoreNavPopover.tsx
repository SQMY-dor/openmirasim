import {
  Bell,
  Clock,
  FileText,
  FolderKanban,
  LayoutGrid,
  ListTodo,
  MessageCircle,
  Pin,
  RotateCcw,
  SquareTerminal,
  Users,
} from "lucide-react";
import { useEffect, useRef } from "react";
import { ALL_RAIL_ITEMS } from "../settings/settingsPrefs";
import type { RailItemId, RailPreferences } from "../settings/types";

export interface MoreNavPopoverProps {
  open: boolean;
  activeNav: RailItemId | null;
  railPrefs: RailPreferences;
  onClose: () => void;
  onSelectNav: (id: RailItemId) => void;
  onTogglePin: (id: RailItemId) => void;
  onToggleReminders: (enabled: boolean) => void;
  onResetRail: () => void;
}

export function renderRailItemIcon(id: RailItemId, size = 16) {
  switch (id) {
    case "messages":
      return <MessageCircle size={size} />;
    case "sessions":
      return <SquareTerminal size={size} />;
    case "members":
      return <Users size={size} />;
    case "issues":
      return <ListTodo size={size} />;
    case "plugins":
      return <LayoutGrid size={size} />;
    case "workspaces":
      return <FolderKanban size={size} />;
    case "files":
      return <FileText size={size} />;
    case "automation":
      return <Clock size={size} />;
  }
}

export function MoreNavPopover({
  open,
  activeNav,
  railPrefs,
  onClose,
  onSelectNav,
  onTogglePin,
  onToggleReminders,
  onResetRail,
}: MoreNavPopoverProps) {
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

  const primaryItems = ALL_RAIL_ITEMS.filter((item) => item.section === "primary");
  const secondaryItems = ALL_RAIL_ITEMS.filter(
    (item) => item.section === "secondary"
  );

  return (
    <div
      ref={popoverRef}
      className="rail-popover rail-popover--mid rail-popover--more"
      id="more-nav-popover"
      role="dialog"
      aria-label="更多导航与侧栏配置"
    >
      {primaryItems.map((item) => {
        const isPinned = railPrefs.pinned.includes(item.id);
        const isActive = activeNav === item.id;
        return (
          <div
            key={item.id}
            className={`rail-more-item${isActive ? " active" : ""}`}
          >
            <button
              type="button"
              className="rail-more-nav-btn"
              onClick={() => {
                onClose();
                onSelectNav(item.id);
              }}
            >
              <span className="rail-popover-row-icon" aria-hidden="true">
                {renderRailItemIcon(item.id, 15)}
              </span>
              <span className="rail-popover-row-label">{item.label}</span>
            </button>
            {item.pinnable && (
              <button
                type="button"
                className={`rail-pin-btn${isPinned ? " pinned" : ""}`}
                aria-label={isPinned ? `取消固定${item.label}` : `固定${item.label}到导航栏`}
                aria-pressed={isPinned}
                title={isPinned ? "取消固定" : "固定到左侧栏"}
                onClick={(e) => {
                  e.stopPropagation();
                  onTogglePin(item.id);
                }}
              >
                <Pin size={13} fill={isPinned ? "currentColor" : "none"} />
              </button>
            )}
          </div>
        );
      })}

      <div className="rail-popover-divider" role="separator" />

      {secondaryItems.map((item) => (
        <button
          key={item.id}
          type="button"
          className="rail-popover-row"
          onClick={() => {
            onClose();
            onSelectNav(item.id);
          }}
        >
          <span className="rail-popover-row-icon" aria-hidden="true">
            {renderRailItemIcon(item.id, 15)}
          </span>
          <span className="rail-popover-row-label">{item.label}</span>
        </button>
      ))}

      <div className="rail-popover-divider" role="separator" />

      <div className="rail-switch-row">
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Bell size={15} />
        </span>
        <span className="rail-popover-row-label">显示提醒</span>
        <button
          type="button"
          role="switch"
          aria-checked={railPrefs.showReminders}
          aria-label="显示提醒"
          className="rail-switch"
          onClick={() => onToggleReminders(!railPrefs.showReminders)}
        >
          <span className="rail-switch-thumb" aria-hidden="true" />
        </button>
      </div>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => onResetRail()}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <RotateCcw size={15} />
        </span>
        <span className="rail-popover-row-label">恢复默认</span>
      </button>
    </div>
  );
}
