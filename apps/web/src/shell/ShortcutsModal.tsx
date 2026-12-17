import { Keyboard, Lightbulb, Sparkles, X } from "lucide-react";
import { useEffect } from "react";

export interface ShortcutsModalProps {
  open: boolean;
  onClose: () => void;
}

const SHORTCUT_ITEMS: ReadonlyArray<{ keys: string[]; label: string }> = [
  { keys: ["Ctrl", "K"], label: "打开命令面板（快速搜索会话、模块与设置）" },
  { keys: ["Ctrl", ","], label: "打开统一设置面板" },
  { keys: ["Ctrl", "B"], label: "折叠或展开侧边栏" },
  { keys: ["Ctrl", "1/2/3"], label: "快速切换主页、对话与空间视图" },
  { keys: ["Ctrl", "\\"], label: "切换分屏视图" },
  { keys: ["Ctrl", "J"], label: "切换终端视图" },
  { keys: ["Ctrl", "Shift", "D"], label: "切换工作树变更面板" },
  { keys: ["Ctrl", "Shift", "I"], label: "切换会话检查器面板" },
  { keys: ["Esc"], label: "关闭当前弹窗或浮层菜单" },
];

const QUICK_TIPS: ReadonlyArray<string> = [
  "点击左侧导航栏中的「…」可自定义固定常用模块、开关提醒或一键恢复默认布局。",
  "点击左上角空间图标可快速切换已保存空间，或直达空间设置与版本更新。",
  "点击左下角头像可直达智能体、模型、插件、用量、外观与语言及应用更新等全部设置项。",
  "在右侧快捷工具栏中，可一键切换 Mira Bot、成员、工作区、插件或打开统一设置。",
];

export function ShortcutsModal({ open, onClose }: ShortcutsModalProps) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      className="modal-backdrop shortcuts-backdrop"
      id="shortcuts-modal"
      role="dialog"
      aria-modal="true"
      aria-labelledby="shortcuts-modal-title"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="shortcuts-card">
        <div className="shortcuts-head">
          <h2 className="shortcuts-title" id="shortcuts-modal-title">
            <Lightbulb size={16} />
            <span>小技巧与快捷键</span>
          </h2>
          <button
            type="button"
            className="icon-btn"
            aria-label="关闭小技巧与快捷键"
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </div>

        <div className="shortcuts-body">
          <section aria-label="键盘快捷键">
            <h3 className="shortcuts-section-title">
              <Keyboard size={12} style={{ verticalAlign: "-1px", marginRight: 5 }} />
              常用快捷键
            </h3>
            <div className="shortcuts-list">
              {SHORTCUT_ITEMS.map((item) => (
                <div key={item.label} className="shortcuts-row">
                  <span className="shortcuts-row-desc">{item.label}</span>
                  <span className="shortcuts-keys">
                    {item.keys.map((key) => (
                      <kbd key={key} className="shortcuts-kbd">
                        {key}
                      </kbd>
                    ))}
                  </span>
                </div>
              ))}
            </div>
          </section>

          <section aria-label="使用小技巧">
            <h3 className="shortcuts-section-title">使用小技巧</h3>
            <ul className="shortcuts-tips">
              {QUICK_TIPS.map((tip) => (
                <li key={tip} className="shortcuts-tip">
                  <Sparkles size={13} className="shortcuts-tip-icon" />
                  <span>{tip}</span>
                </li>
              ))}
            </ul>
          </section>
        </div>
      </div>
    </div>
  );
}
