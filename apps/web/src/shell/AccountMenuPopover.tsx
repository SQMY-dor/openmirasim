import {
  BarChart3,
  BookOpen,
  Bot,
  ChevronRight,
  Layers,
  LayoutList,
  Lightbulb,
  LogOut,
  Puzzle,
  Settings,
  SlidersHorizontal,
} from "lucide-react";
import { useEffect, useRef } from "react";
import type { SettingsSectionId } from "../settings/types";

export interface AccountMenuPopoverProps {
  open: boolean;
  displayName: string;
  subtitle?: string;
  docsUrl?: string;
  onClose: () => void;
  onOpenSettings: (section: SettingsSectionId) => void;
  onOpenShortcuts: () => void;
  onOpenDocs?: () => void;
  onDisconnect: () => void;
}

const DEFAULT_DOCS_URL = "https://github.com/openmira/openmirasim";

function avatarInitial(name: string): string {
  const trimmed = name.trim();
  if (!trimmed) return "U";
  return Array.from(trimmed)[0]?.toUpperCase() || "U";
}

export function AccountMenuPopover({
  open,
  displayName,
  subtitle,
  docsUrl = DEFAULT_DOCS_URL,
  onClose,
  onOpenSettings,
  onOpenShortcuts,
  onOpenDocs,
  onDisconnect,
}: AccountMenuPopoverProps) {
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

  const jumpSettings = (section: SettingsSectionId) => {
    onClose();
    onOpenSettings(section);
  };

  const handleOpenDocs = () => {
    onClose();
    if (onOpenDocs) {
      onOpenDocs();
      return;
    }
    window.open(docsUrl, "_blank", "noopener,noreferrer");
  };

  return (
    <div
      ref={popoverRef}
      className="rail-popover rail-popover--bottom rail-popover--account"
      id="account-menu-popover"
      role="dialog"
      aria-label="账号与设置菜单"
    >
      <button
        type="button"
        className="rail-account-header"
        onClick={() => jumpSettings("account")}
      >
        <span className="rail-account-avatar" aria-hidden="true">
          {avatarInitial(displayName)}
        </span>
        <span className="rail-account-info">
          <span className="rail-account-name">{displayName || "当前成员"}</span>
          {subtitle && <span className="rail-account-sub">{subtitle}</span>}
        </span>
        <span className="rail-popover-row-meta" aria-hidden="true">
          <ChevronRight size={14} />
        </span>
      </button>

      <div className="rail-popover-divider" role="separator" />

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("agents")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Bot size={15} />
        </span>
        <span className="rail-popover-row-label">智能体</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("models")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Layers size={15} />
        </span>
        <span className="rail-popover-row-label">模型</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("plugins")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Puzzle size={15} />
        </span>
        <span className="rail-popover-row-label">插件</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("usage")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <BarChart3 size={15} />
        </span>
        <span className="rail-popover-row-label">用量</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("appearance")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <SlidersHorizontal size={15} />
        </span>
        <span className="rail-popover-row-label">外观与语言</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("app")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Settings size={15} />
        </span>
        <span className="rail-popover-row-label">应用与更新</span>
      </button>

      <div className="rail-popover-divider" role="separator" />

      <button
        type="button"
        className="rail-popover-row"
        onClick={handleOpenDocs}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <BookOpen size={15} />
        </span>
        <span className="rail-popover-row-label">使用文档</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => {
          onClose();
          onOpenShortcuts();
        }}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <Lightbulb size={15} />
        </span>
        <span className="rail-popover-row-label">小技巧</span>
      </button>

      <button
        type="button"
        className="rail-popover-row"
        onClick={() => jumpSettings("space")}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <LayoutList size={15} />
        </span>
        <span className="rail-popover-row-label">布置空间</span>
      </button>

      <div className="rail-popover-divider" role="separator" />

      <button
        type="button"
        id="disconnect-btn"
        className="rail-popover-row rail-popover-row--danger"
        onClick={() => {
          onClose();
          onDisconnect();
        }}
      >
        <span className="rail-popover-row-icon" aria-hidden="true">
          <LogOut size={15} />
        </span>
        <span className="rail-popover-row-label">退出登录</span>
      </button>
    </div>
  );
}
