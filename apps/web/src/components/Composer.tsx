import {
  Activity,
  ArrowUp,
  ArrowUpToLine,
  CalendarClock,
  Columns2,
  GitCompare,
  Play,
  Plus,
  Sparkles,
  Square,
  Terminal as TermIcon,
  X,
} from "lucide-react";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import {
  renderContentBlocks,
  type QueuedPrompt,
  type QueuedPromptId,
  type SessionStatus,
  type SubmitMode,
} from "../protocol/types";
import type { SessionDraft } from "./sessionDraft";

interface ComposerProps {
  draft: SessionDraft;
  idPrefix?: string;
  textareaLabel?: string;
  sessionTitle?: string;
  status: SessionStatus;
  disabled: boolean;
  queue: QueuedPrompt[];
  queuePaused: boolean;
  onSend: (text: string, mode?: SubmitMode) => Promise<boolean>;
  onCancel: () => Promise<void>;
  onWithdrawQueued: (queuedId: QueuedPromptId) => Promise<void>;
  onMoveQueued: (queuedId: QueuedPromptId, position: number) => Promise<void>;
  onResumeQueue: () => Promise<void>;
  onOpenWorktree?: () => void;
  onToggleTerminal?: () => void;
  onToggleSplit?: () => void;
  onOpenAutomation?: () => void;
  onOpenInspector?: () => void;
}

const MODE_LABELS: { id: SubmitMode; label: string; title: string }[] = [
  { id: "queue", label: "Queue", title: "排队：按顺序追加到队列末尾" },
  { id: "next", label: "Next", title: "插队：在当前回合后优先执行" },
  { id: "steer", label: "Steer", title: "转向：立即向运行中的回合注入指导" },
];

export function Composer({
  draft,
  idPrefix = "",
  textareaLabel,
  sessionTitle,
  status,
  disabled,
  queue,
  queuePaused,
  onSend,
  onCancel,
  onWithdrawQueued,
  onMoveQueued,
  onResumeQueue,
  onOpenWorktree,
  onToggleTerminal,
  onToggleSplit,
  onOpenAutomation,
  onOpenInspector,
}: ComposerProps) {
  const { text, sending } = useSyncExternalStore(draft.subscribe, draft.getSnapshot);
  const [mode, setMode] = useState<SubmitMode>("queue");
  const [plusOpen, setPlusOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  const isActive = status === "running" || status === "waiting_approval";
  // When prompts are queued (even if status is idle with a paused queue), we must submit with
  // an explicit queue mode so `om-server` routes through `Orchestrator::send_prompt` instead of
  // rejecting with 400.
  const useQueueMode = isActive || queue.length > 0;
  const cannotSend =
    disabled ||
    status === "starting" ||
    status === "failed" ||
    status === "closed";

  // Keep `--composer-h` synced to the real composer height (including multiline growth and
  // queue strip) so mobile stream padding and the scroll-to-bottom FAB never collide.
  useEffect(() => {
    if (idPrefix) return;
    const el = wrapRef.current;
    if (!el) return;
    const writeHeight = (h: number) => {
      if (h > 0) {
        document.documentElement.style.setProperty("--composer-h", `${Math.ceil(h)}px`);
      }
    };
    writeHeight(el.getBoundingClientRect().height);
    if (typeof ResizeObserver === "undefined") {
      return () => {
        document.documentElement.style.removeProperty("--composer-h");
      };
    }
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const height =
          entry.borderBoxSize?.[0]?.blockSize ??
          entry.contentRect.height ??
          el.getBoundingClientRect().height;
        writeHeight(height);
      }
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      document.documentElement.style.removeProperty("--composer-h");
    };
  }, [idPrefix]);

  // Close quick-action popover on outside click or Escape.
  useEffect(() => {
    if (!plusOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setPlusOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setPlusOpen(false);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [plusOpen]);

  // Ensure mode isn't stuck on `steer` when no turn is actively running.
  useEffect(() => {
    if (!isActive && mode === "steer") {
      setMode("queue");
    }
  }, [isActive, mode]);

  useLayoutEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = text ? `${Math.min(180, Math.max(38, el.scrollHeight))}px` : "";
  }, [text]);

  const submit = async () => {
    if (cannotSend) return;
    setPlusOpen(false);
    await draft.send(message => onSend(message, useQueueMode ? mode : undefined));
  };

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    void submit();
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing) return;
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void submit();
    }
  };

  const insertSnippet = (snippet: string) => {
    const current = draft.getSnapshot().text;
    draft.edit(current.trim() ? `${current.trimEnd()}\n${snippet}` : snippet);
    setPlusOpen(false);
    window.requestAnimationFrame(() => textareaRef.current?.focus());
  };

  const placeholder =
    status === "starting"
      ? "Agent 正在启动中，请稍候…"
      : status === "failed"
        ? "会话已中断，请点击顶部「恢复会话」重新启动 Agent…"
        : status === "closed"
          ? "会话已关闭"
          : status === "waiting_approval"
            ? "等待审批中，也可直接输入后续指令加入队列（Queue / Steer）…"
            : isActive
              ? "Agent 正在执行中，可输入指令排队或 Steer 转向…"
              : `给 ${sessionTitle?.trim() || "助手"} 发消息…`;

  const sendLabel = isActive ? (mode === "steer" ? "Steer" : "入队") : "发送";
  const availableModes = isActive
    ? MODE_LABELS
    : MODE_LABELS.filter((m) => m.id !== "steer");

  return (
    <div className="composer-wrap" ref={wrapRef}>
      {(queue.length > 0 || queuePaused) && (
        <div className="queue-strip" id={idPrefix + "prompt-queue-strip"}>
          <div className="queue-strip-head">
            <span>
              待执行队列（{queue.length}）{queuePaused ? " · 已暂停" : ""}
            </span>
            {queuePaused && (
              <button
                type="button"
                id={idPrefix + "resume-queue-btn"}
                disabled={disabled}
                className="btn btn-primary btn-sm"
                onClick={() => void onResumeQueue()}
              >
                <Play size={11} />
                <span>恢复队列</span>
              </button>
            )}
          </div>
          {queue.map((item, idx) => (
            <div key={item.id} className="queue-item" data-queued-id={item.id}>
              <span className="queue-item-text">
                <span className="chip">#{idx + 1}</span>
                <span>{renderContentBlocks(item.prompt.content)}</span>
              </span>
              <span style={{ display: "inline-flex", gap: 4 }}>
                {idx > 0 && (
                  <button
                    type="button"
                    className="icon-btn"
                    title="置顶优先执行"
                    disabled={disabled}
                    onClick={() => void onMoveQueued(item.id, 0)}
                  >
                    <ArrowUpToLine size={12} />
                  </button>
                )}
                <button
                  type="button"
                  className="icon-btn"
                  title="撤回"
                  disabled={disabled}
                  onClick={() => void onWithdrawQueued(item.id)}
                >
                  <X size={12} />
                </button>
              </span>
            </div>
          ))}
        </div>
      )}

      {plusOpen && (
        <div className="composer-plus-menu" role="menu" aria-label="快捷操作">
          {onOpenWorktree && (
            <button
              type="button"
              role="menuitem"
              className="composer-plus-item"
              onClick={() => {
                setPlusOpen(false);
                onOpenWorktree();
              }}
            >
              <GitCompare size={14} />
              <span>Worktree Diff 与文件树</span>
            </button>
          )}
          {onToggleTerminal && (
            <button
              type="button"
              role="menuitem"
              className="composer-plus-item"
              onClick={() => {
                setPlusOpen(false);
                onToggleTerminal();
              }}
            >
              <TermIcon size={14} />
              <span>切换原生 PTY 终端</span>
            </button>
          )}
          {onToggleSplit && (
            <button
              type="button"
              role="menuitem"
              className="composer-plus-item"
              onClick={() => {
                setPlusOpen(false);
                onToggleSplit();
              }}
            >
              <Columns2 size={14} />
              <span>切换多会话分屏</span>
            </button>
          )}
          {onOpenAutomation && (
            <button
              type="button"
              role="menuitem"
              className="composer-plus-item"
              onClick={() => {
                setPlusOpen(false);
                onOpenAutomation();
              }}
            >
              <CalendarClock size={14} />
              <span>自动化编排 (Goals / Schedules)</span>
            </button>
          )}
          {onOpenInspector && (
            <button
              type="button"
              role="menuitem"
              className="composer-plus-item"
              onClick={() => {
                setPlusOpen(false);
                onOpenInspector();
              }}
            >
              <Activity size={14} />
              <span>事件流诊断</span>
            </button>
          )}
          <button
            type="button"
            role="menuitem"
            className="composer-plus-item"
            onClick={() => insertSnippet("检查当前 git status 与主要改动摘要")}
          >
            <Sparkles size={14} />
            <span>插入：检查 Git 改动摘要</span>
          </button>
          <button
            type="button"
            role="menuitem"
            className="composer-plus-item"
            onClick={() => insertSnippet("运行测试套件并汇报结果")}
          >
            <Sparkles size={14} />
            <span>插入：运行测试并汇报</span>
          </button>
        </div>
      )}

      <form className="composer-box" onSubmit={handleSubmit}>
        <textarea
          ref={textareaRef}
          id={idPrefix + "prompt-textarea"}
          aria-label={textareaLabel}
          className="composer-textarea"
          rows={1}
          value={text}
          disabled={cannotSend}
          placeholder={placeholder}
          onChange={(e) => draft.edit(e.target.value)}
          onKeyDown={handleKeyDown}
        />

        <div className="composer-footer">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <button
              type="button"
              className={`icon-btn composer-plus-btn ${plusOpen ? "active" : ""}`}
              aria-label="快捷操作"
              aria-expanded={plusOpen}
              title="快捷操作与常用指令"
              disabled={cannotSend}
              onClick={() => setPlusOpen((v) => !v)}
            >
              <Plus size={15} />
            </button>
            <span className="composer-hint">Ctrl/Cmd + Enter 发送</span>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            {useQueueMode && (
              <div
                id={idPrefix + "submit-mode-select"}
                className="composer-mode-pills"
                role="group"
                aria-label="运行中提交模式"
              >
                {availableModes.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    className={`composer-mode-pill ${mode === m.id ? "active" : ""}`}
                    aria-pressed={mode === m.id}
                    title={m.title}
                    onClick={() => setMode(m.id)}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
            )}

            {isActive && (
              <button
                id={idPrefix + "cancel-turn-btn"}
                disabled={disabled}
                type="button"
                className="btn btn-danger btn-sm composer-stop-btn"
                aria-label="中断回合"
                title="中断回合"
                onClick={() => void onCancel()}
              >
                <Square size={12} />
                <span>中断回合</span>
              </button>
            )}

            <button
              id={idPrefix + "send-prompt-btn"}
              type="submit"
              className="btn btn-primary btn-sm composer-send-btn"
              aria-label={sendLabel}
              title={sendLabel}
              disabled={cannotSend || sending || !text.trim()}
            >
              <ArrowUp size={15} />
              <span>{sendLabel}</span>
            </button>
          </div>
        </div>
      </form>
    </div>
  );
}
