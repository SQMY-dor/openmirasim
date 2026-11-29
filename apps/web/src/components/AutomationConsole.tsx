import {
  CalendarClock,
  RefreshCw,
  Send,
  Square,
  Target,
  X,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import {
  roleCan,
  type Dispatch,
  type Goal,
  type Principal,
  type Role,
  type HarnessDescriptor,
  type WorkspaceSummary,
  type SessionId,
  type SessionSummary,
  type SubmitMode,
} from "../protocol/types";
import { sessionDisplayTitle } from "./Sidebar";
import { SchedulePanel } from "./SchedulePanel";
export { TeamAutomations } from "./SchedulePanel";

interface AutomationConsoleProps {
  open: boolean;
  client: OpenMirasimClient;
  principal: Principal | null;
  sessions: SessionSummary[];
  activeSessionId: SessionId | null;
  onClose: () => void;
  onRefreshSessions?: () => Promise<void>;
  onSession?: (id: string) => void | Promise<void>;
  harnesses?: HarnessDescriptor[];
  workspaces?: WorkspaceSummary[];
}

type AutoTab = "schedules" | "goals" | "dispatches";

function formatTs(ts: number): string {
  try {
    return new Date(ts).toLocaleString();
  } catch {
    return String(ts);
  }
}

export function AutomationConsole({
  open,
  client,
  principal,
  sessions,
  activeSessionId,
  onClose,
  onRefreshSessions,
  onSession,
  harnesses = [],
  workspaces = [],
}: AutomationConsoleProps) {
  const [tab, setTab] = useState<AutoTab>("schedules");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [scheduleCount, setScheduleCount] = useState(0);
  const [scheduleRevision, setScheduleRevision] = useState(0);

  // Goals
  const [goals, setGoals] = useState<Goal[]>([]);
  const [goalObjective, setGoalObjective] = useState("");
  const [goalMaxTurns, setGoalMaxTurns] = useState("5");

  // Dispatches
  const [dispatches, setDispatches] = useState<Dispatch[]>([]);
  const [dispatchTargetSession, setDispatchTargetSession] = useState("");
  const [dispatchMode, setDispatchMode] = useState<SubmitMode>("queue");
  const [dispatchPrompt, setDispatchPrompt] = useState("");


  const role: Role = principal?.role ?? "viewer";
  const canPrompt = roleCan(role, "prompt_session");
  const otherSessions = sessions.filter((s) => s.id !== activeSessionId);

  useEffect(() => {
    const valid = otherSessions.some((s) => s.id === dispatchTargetSession);
    if (!valid) {
      setDispatchTargetSession(otherSessions[0]?.id ?? "");
    }
  }, [otherSessions, dispatchTargetSession]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  const loadAll = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      if (activeSessionId) {
        const [goalList, dispList] = await Promise.all([
          client.listGoals(activeSessionId),
          client.listDispatches(activeSessionId, 50),
        ]);
        setGoals(goalList);
        setDispatches(dispList);
      } else {
        setGoals([]);
        setDispatches([]);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "加载编排数据失败");
    } finally {
      setLoading(false);
    }
  }, [client, activeSessionId]);

  useEffect(() => {
    if (open) {
      setNotice(null);
    }
  }, [open]);

  useEffect(() => {
    if (open) {
      void loadAll();
    }
  }, [open, loadAll]);

  if (!open) return null;

  const handleSetGoal = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeSessionId || !goalObjective.trim()) return;
    setError(null);
    setNotice(null);
    const maxTurns = Math.min(
      50,
      Math.max(1, Number.parseInt(goalMaxTurns, 10) || 5)
    );
    try {
      const g = await client.setGoal(activeSessionId, {
        objective: goalObjective.trim(),
        max_turns: maxTurns,
      });
      setGoalObjective("");
      setNotice(`目标循环已启动（最多 ${g.max_turns} 轮，完成标记 ${g.done_marker}）`);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : "启动目标循环失败");
    }
  };

  const handleStopGoal = async (goalId: string) => {
    setError(null);
    try {
      await client.stopGoal(goalId);
      setNotice("目标循环已停止");
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : "停止目标失败");
    }
  };

  const handleSendDispatch = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeSessionId || !dispatchTargetSession || !dispatchPrompt.trim()) {
      return;
    }
    setError(null);
    setNotice(null);
    try {
      const d = await client.createDispatch({
        from_session: activeSessionId,
        target: {
          kind: "session",
          session_id: dispatchTargetSession,
          mode: dispatchMode,
        },
        prompt: { content: [{ type: "text", text: dispatchPrompt.trim() }] },
      });
      setDispatchPrompt("");
      setNotice(`已派发指令至会话 ${d.to_session.slice(0, 12)}（depth=${d.depth}）`);
      await loadAll();
      if (onRefreshSessions) {
        await onRefreshSessions();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "跨会话派发失败");
    }
  };

  const activeSession = sessions.find((s) => s.id === activeSessionId) ?? null;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="automation-console-title"
      id="automation-console-modal"
      onClick={onClose}
    >
      <div
        className="modal-card team-console-card automation-console-card"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <CalendarClock size={17} />
            <h2 id="automation-console-title">
              自动化编排（Schedules / Goals / Dispatch）
            </h2>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <button
              type="button"
              className="icon-btn"
              onClick={() => { setScheduleRevision(v => v + 1); void loadAll(); }}
              disabled={loading}
              aria-label="刷新编排状态"
            >
              <RefreshCw size={14} className={loading ? "spin" : undefined} />
            </button>
            <button
              type="button"
              className="icon-btn"
              onClick={onClose}
              aria-label="关闭自动化编排面板"
            >
              <X size={16} />
            </button>
          </div>
        </div>

        <div className="drawer-tabs" role="tablist">
          <button
            type="button"
            role="tab"
            id="tab-auto-schedules"
            aria-selected={tab === "schedules"}
            className={`drawer-tab ${tab === "schedules" ? "active" : ""}`}
            onClick={() => setTab("schedules")}
          >
            <CalendarClock size={13} />
            <span>定时任务 ({scheduleCount})</span>
          </button>
          <button
            type="button"
            role="tab"
            id="tab-auto-goals"
            aria-selected={tab === "goals"}
            className={`drawer-tab ${tab === "goals" ? "active" : ""}`}
            onClick={() => setTab("goals")}
          >
            <Target size={13} />
            <span>目标循环 ({goals.length})</span>
          </button>
          <button
            type="button"
            role="tab"
            id="tab-auto-dispatches"
            aria-selected={tab === "dispatches"}
            className={`drawer-tab ${tab === "dispatches" ? "active" : ""}`}
            onClick={() => setTab("dispatches")}
          >
            <Send size={13} />
            <span>跨会话派发 ({dispatches.length})</span>
          </button>
        </div>

        {error && (
          <div className="error-banner" role="alert" style={{ marginTop: 10 }}>
            {error}
          </div>
        )}
        {notice && (
          <div className="hub-notice" role="status" style={{ marginTop: 10 }}>
            {notice}
          </div>
        )}

        <div className="team-console-body">
          {tab === "schedules" && <SchedulePanel key={principal?.token_id} compact client={client} principal={principal}
            sessions={sessions} activeSessionId={activeSessionId} harnesses={harnesses} workspaces={workspaces}
            revision={scheduleRevision} onCount={setScheduleCount} onSession={onSession}/>}

          {tab === "goals" && (
            <div className="team-section">
              {!activeSession ? (
                <div className="muted-empty">请先在左侧选择一个会话</div>
              ) : (
                <>
                  <div className="hub-context-bar">
                    当前会话：<strong>{sessionDisplayTitle(activeSession)}</strong>
                    （Agent 输出 <code>[[goal:done]]</code> 即自动收敛完成）
                  </div>

                  {canPrompt && (
                    <form
                      className="hub-form-stack"
                      onSubmit={(e) => void handleSetGoal(e)}
                    >
                      <div className="hub-form-row">
                        <input
                          id="goal-objective-input"
                          className="input"
                          placeholder="输入目标描述（如：修复所有单元测试并确认 clippy 零警告）"
                          value={goalObjective}
                          onChange={(e) => setGoalObjective(e.target.value)}
                          required
                        />
                        <input
                          id="goal-max-turns-input"
                          className="input input-mono"
                          type="number"
                          min={1}
                          max={50}
                          value={goalMaxTurns}
                          onChange={(e) => setGoalMaxTurns(e.target.value)}
                          style={{ maxWidth: 100 }}
                          title="最大迭代轮数 (1-50)"
                        />
                        <button
                          type="submit"
                          id="confirm-set-goal-btn"
                          className="btn btn-primary btn-sm"
                        >
                          <Target size={13} />
                          <span>启动目标循环</span>
                        </button>
                      </div>
                    </form>
                  )}

                  <div className="team-list" id="goals-list">
                    {goals.length === 0 ? (
                      <div className="muted-empty">该会话暂无目标循环记录</div>
                    ) : (
                      goals.map((g) => (
                        <div key={g.id} className="team-row" data-goal-row={g.id}>
                          <div className="team-row-main">
                            <div className="team-row-title">
                              <span>{g.objective}</span>
                              <span
                                className={`chip ${
                                  g.status === "achieved"
                                    ? "ok"
                                    : g.status === "active"
                                      ? "warn"
                                      : ""
                                }`}
                              >
                                {g.status}
                              </span>
                            </div>
                            <div className="team-row-sub">
                              <span>
                                轮次: {g.turns_used} / {g.max_turns}
                              </span>
                              {g.ended_reason && (
                                <span>结束原因: {g.ended_reason}</span>
                              )}
                              <span>{formatTs(g.created_at)}</span>
                            </div>
                          </div>
                          {canPrompt && g.status === "active" && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              data-stop-goal={g.id}
                              onClick={() => void handleStopGoal(g.id)}
                            >
                              <Square size={11} />
                              <span>停止</span>
                            </button>
                          )}
                        </div>
                      ))
                    )}
                  </div>
                </>
              )}
            </div>
          )}

          {tab === "dispatches" && (
            <div className="team-section">
              {!activeSession ? (
                <div className="muted-empty">请先在左侧选择一个源会话</div>
              ) : (
                <>
                  <div className="hub-context-bar">
                    源会话：<strong>{sessionDisplayTitle(activeSession)}</strong>
                    （权限按当前成员身份校验，链深度上限 3 跳）
                  </div>

                  {canPrompt && (
                    <form
                      className="hub-form-stack"
                      onSubmit={(e) => void handleSendDispatch(e)}
                    >
                      <div className="hub-form-row">
                        <select
                          id="dispatch-target-session"
                          className="input"
                          value={dispatchTargetSession}
                          onChange={(e) => setDispatchTargetSession(e.target.value)}
                        >
                          {otherSessions.length === 0 ? (
                            <option value="">（无其他目标会话）</option>
                          ) : (
                            otherSessions.map((s) => (
                              <option key={s.id} value={s.id}>
                                派发至: {sessionDisplayTitle(s)}
                              </option>
                            ))
                          )}
                        </select>
                        <select
                          id="dispatch-mode-select"
                          className="input"
                          value={dispatchMode}
                          onChange={(e) =>
                            setDispatchMode(e.target.value as SubmitMode)
                          }
                          style={{ maxWidth: 140 }}
                        >
                          <option value="queue">排队 (Queue)</option>
                          <option value="next">插队 (Next)</option>
                          <option value="steer">转向 (Steer)</option>
                        </select>
                      </div>
                      <div className="hub-form-row">
                        <input
                          id="dispatch-prompt-input"
                          className="input"
                          placeholder="要派发给目标会话的协同任务指令…"
                          value={dispatchPrompt}
                          onChange={(e) => setDispatchPrompt(e.target.value)}
                          required
                        />
                        <button
                          type="submit"
                          id="confirm-send-dispatch-btn"
                          className="btn btn-primary btn-sm"
                          disabled={otherSessions.length === 0}
                        >
                          <Send size={13} />
                          <span>立即派发</span>
                        </button>
                      </div>
                    </form>
                  )}

                  <div className="team-list" id="dispatches-list">
                    {dispatches.length === 0 ? (
                      <div className="muted-empty">该会话暂无跨会话派发记录</div>
                    ) : (
                      dispatches.map((d) => (
                        <div key={d.id} className="team-row" data-dispatch-row={d.id}>
                          <div className="team-row-main">
                            <div className="team-row-title">
                              <span className="input-mono">
                                {d.from_session.slice(0, 10)} →{" "}
                                {d.to_session.slice(0, 10)}
                              </span>
                              <span className="chip ok">depth {d.depth}</span>
                              <span className="chip">{d.submit.outcome}</span>
                            </div>
                            <div className="team-row-sub">
                              <span>执行身份: {d.member_id.slice(0, 12)}</span>
                              <span>{formatTs(d.created_at)}</span>
                            </div>
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                </>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
