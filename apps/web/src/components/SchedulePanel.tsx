import { ArrowUpRight, CalendarClock, Clock3, History, Pause, Pencil, Play, Plus, RefreshCw, Trash2, Zap } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import { roleCan, type HarnessDescriptor, type NewSchedule, type Principal, type Schedule, type ScheduleRun, type SessionSummary, type WorkspaceSummary } from "../protocol/types";
import { browserZone, localStamp, runFailure, runStatus, scheduleLabel, schedulePrompt } from "./automationView";
import { ScheduleEditor } from "./ScheduleEditor";
import { sessionDisplayTitle } from "./Sidebar";
import "./schedules.css";

export interface TeamAutomationsProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  sessions: SessionSummary[];
  harnesses: HarnessDescriptor[];
  workspaces: WorkspaceSummary[];
  onSession?: (id: string) => void | Promise<void>;
}

interface PanelProps extends TeamAutomationsProps {
  compact?: boolean;
  activeSessionId?: string | null;
  revision?: number;
  onCount?: (count: number) => void;
}

export function TeamAutomations(props: TeamAutomationsProps) {
  return <SchedulePanel key={JSON.stringify([props.client.serverUrl, props.principal?.space_id, props.principal?.token_id, props.principal?.role])} {...props}/>;
}

const explain = (error: unknown) => error instanceof Error ? error.message : "读取自动化数据失败";

function upcoming(schedule: Schedule) {
  if (!schedule.enabled) return "已暂停";
  return schedule.next_run_at === undefined ? "计划已结束" : localStamp(schedule.next_run_at);
}

function Countdown({at}: {at: number}) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    let timer: number;
    function tick() {
      const time = Date.now();
      setNow(time);
      if (time < at) timer = window.setTimeout(tick, at - time < 60_000 ? 1_000 : Math.min(60_000, at - time - 59_000));
    }
    tick();
    return () => window.clearTimeout(timer);
  }, [at]);
  const seconds = Math.ceil((at - now) / 1000);
  if (seconds <= 0) return <>等待服务器触发</>;
  if (seconds < 60) return <>还有 {seconds} 秒</>;
  if (seconds < 3600) return <>还有 {Math.ceil(seconds / 60)} 分钟</>;
  if (seconds < 86_400) return <>还有 {Math.floor(seconds / 3600)} 小时 {Math.floor(seconds % 3600 / 60)} 分钟</>;
  return <>还有 {Math.floor(seconds / 86_400)} 天 {Math.floor(seconds % 86_400 / 3600)} 小时</>;
}

export function SchedulePanel({client, principal, sessions, harnesses, workspaces, onSession, compact = false, activeSessionId, revision = 0, onCount}: PanelProps) {
  const [schedules, setSchedules] = useState<Schedule[]>([]);
  const [selectedId, select] = useState<string | null>(null);
  const [history, setHistory] = useState<{id: string; runs: ScheduleRun[]}>();
  const [editing, setEditing] = useState<Schedule | "new" | null>(compact ? "new" : null);
  const [draftKey, setDraftKey] = useState(0);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const acting = useRef(false);
  const [loaded, setLoaded] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [historyError, setHistoryError] = useState("");
  const [actionError, setActionError] = useState("");
  const [notice, setNotice] = useState("");
  const [version, setVersion] = useState(0);
  const refresh = useCallback(() => setVersion(v => v + 1), []);
  const canWrite = !!principal && roleCan(principal.role, "prompt_session");
  const manages = (s: Schedule) => canWrite && !!principal && (s.created_by === principal.member_id || roleCan(principal.role, "manage_members"));
  const selected = schedules.find(s => s.id === selectedId);
  const runs = history?.id === selectedId ? history.runs : undefined;
  const nearest = schedules.filter(s => s.enabled && s.next_run_at !== undefined)
    .sort((a, b) => a.next_run_at! - b.next_run_at!)[0];

  useEffect(() => {
    let live = true;
    let timer: number;
    async function load() {
      let delay = 30_000;
      try {
        const rows = await client.listSchedules();
        if (!live) return;
        setSchedules(rows);
        onCount?.(rows.length);
        select(id => rows.some(s => s.id === id) ? id : compact ? null : rows[0]?.id ?? null);
        const next = Math.min(...rows.flatMap(s => s.enabled && s.next_run_at !== undefined ? [s.next_run_at] : []));
        delay = Math.max(1_500, Math.min(delay, next - Date.now() + 400));
        setLoadError("");
      } catch (err) { if (live) { setSchedules([]); select(null); setLoadError(explain(err)); } }
      finally {
        if (live) { setLoaded(true); timer = window.setTimeout(load, delay); }
      }
    }
    void load();
    return () => { live = false; window.clearTimeout(timer); };
  }, [client, version, revision, compact, onCount]);

  useEffect(() => {
    setHistoryError("");
    if (!selectedId) return;
    let live = true;
    let timer: number;
    const id = selectedId;
    async function load() {
      let delay = 12_000;
      try {
        const results = await client.listScheduleRuns(id, 20);
        if (!live) return;
        setHistory({id, runs: results});
        setHistoryError("");
        if (results.some(r => r.execution && ["queued", "running", "waiting_approval"].includes(r.execution.state))) delay = 1_500;
      } catch (err) {
        if (live) { setHistory(undefined); setHistoryError(explain(err)); }
      } finally {
        if (live) timer = window.setTimeout(load, delay);
      }
    }
    void load();
    return () => { live = false; window.clearTimeout(timer); };
  }, [client, selectedId, version, revision]);

  async function action(work: () => Promise<void>) {
    if (acting.current) return;
    acting.current = true;
    setBusy(true); setActionError(""); setNotice("");
    try { await work(); refresh(); }
    catch (err) { setActionError(explain(err)); }
    finally { acting.current = false; setBusy(false); }
  }
  async function save(req: NewSchedule) {
    await action(async () => {
      const previous = editing && editing !== "new" ? editing : undefined;
      const result = previous ? await client.updateSchedule(previous.id, req) : await client.createSchedule(req);
      setSchedules(prev => [...prev.filter(s => s.id !== result.id), result]);
      select(result.id);
      setEditing(compact ? "new" : null);
      setDraftKey(v => v + 1);
      setNotice(`已${previous ? "更新" : "创建"}「${result.name}」`);
    });
  }
  function trigger(s: Schedule) {
    void action(async () => {
      const run = await client.triggerSchedule(s.id);
      select(s.id);
      setHistory(prev => ({id: s.id, runs: [run, ...(prev?.id === s.id ? prev.runs.filter(r => r.id !== run.id) : [])].slice(0, 20)}));
      setNotice(`已手动触发「${s.name}」 · ${runStatus(run)}`);
    });
  }
  function toggle(s: Schedule) {
    void action(async () => {
      const updated = await client.setScheduleEnabled(s.id, !s.enabled);
      setSchedules(prev => prev.map(row => row.id === s.id ? updated : row));
      setNotice(`已${updated.enabled ? "恢复" : "暂停"}「${s.name}」`);
    });
  }
  function remove(s: Schedule) {
    void action(async () => {
      await client.deleteSchedule(s.id);
      setSchedules(prev => prev.filter(row => row.id !== s.id));
      if (selectedId === s.id) select(null);
      if (editing && editing !== "new" && editing.id === s.id) setEditing(compact ? "new" : null);
      setDeleting(null); setNotice(`已删除「${s.name}」`);
    });
  }
  async function openSession(id: string) {
    try { await onSession?.(id); } catch (err) { setActionError(explain(err)); }
  }
  function targetName(s: Schedule) {
    const target = s.target;
    if (target.kind === "new_session") return `每次新建 · ${target.config.harness_id}`;
    const session = sessions.find(item => item.id === target.session_id);
    return session ? sessionDisplayTitle(session) : target.session_id;
  }
  const editForm = canWrite && editing && <ScheduleEditor key={typeof editing === "object" ? editing.id : `new-${draftKey}`}
    schedule={typeof editing === "object" ? editing : undefined} compact={compact} activeSessionId={activeSessionId}
    sessions={sessions} harnesses={harnesses} workspaces={workspaces} busy={busy} onSave={save}
    onCancel={!compact || editing !== "new" ? () => setEditing(compact ? "new" : null) : undefined}/>;

  return <section className={`schedules-pane${compact ? " compact" : ""}`} aria-label="定时自动化" id={compact ? undefined : "team-automations"}>
    {!compact && <div className="schedule-overview"><div className="schedule-next-icon"><CalendarClock size={22}/></div>
      <div className="schedule-next"><small>下一次计划运行</small>{nearest
        ? <><strong>{localStamp(nearest.next_run_at!)}</strong><span>{nearest.name} · <Countdown at={nearest.next_run_at!}/> · {browserZone}</span></>
        : <><strong>{loaded ? "暂无待触发任务" : "正在读取计划…"}</strong><span>{browserZone}</span></>}</div>
      <div className="schedule-toolbar"><button className="btn btn-sm" type="button" onClick={refresh} aria-label="刷新自动化"><RefreshCw size={14}/></button>
        {canWrite && <button className="btn btn-primary btn-sm" type="button" id="team-new-automation" onClick={() => {setEditing("new"); setDraftKey(v => v + 1); setActionError("");}}>
          <Plus size={14}/>新建定时任务</button>}</div></div>}
    {(actionError || loadError) && <div role="alert" className="error-banner">{actionError || loadError}</div>}
    {notice && <div role="status" className="hub-notice">{notice}</div>}
    {editForm}
    <div className="schedule-table" id={compact ? "schedules-list" : "team-schedules-list"}>
      {!compact && <div className="schedule-table-title"><h3>任务计划</h3><small>{schedules.length} 项</small></div>}
      {!schedules.length && <div className="schedule-empty">{loadError ? "无法读取定时任务" : loaded ? "暂无定时任务" : "正在加载定时任务…"}</div>}
      {schedules.map(s => <article key={s.id} className={`schedule-row${selectedId === s.id ? " selected" : ""}`} data-schedule-id={s.id}>
        <div className="schedule-info"><div className="schedule-title"><strong>{s.name}</strong><span className={`schedule-state ${s.enabled && s.next_run_at !== undefined ? "enabled" : ""}`}>
          {!s.enabled ? "已暂停" : s.next_run_at !== undefined ? "已启用" : "计划已结束"}</span></div>
          <p>{scheduleLabel(s.spec)} <span>· {targetName(s)}</span></p>
          <small className="schedule-next-label"><Clock3 size={12}/>下次触发 · {upcoming(s)}</small></div>
        <div className="schedule-actions">
          {manages(s) && <><button type="button" disabled={busy} className="btn btn-sm" data-trigger-schedule={s.id} onClick={() => trigger(s)}><Zap size={13}/>立即触发</button>
            <button type="button" disabled={busy} className="btn btn-sm" aria-label={`${s.enabled ? "暂停" : "恢复"} ${s.name}`} title={s.enabled ? "暂停" : "恢复"} onClick={() => toggle(s)}>
              {s.enabled ? <Pause size={13}/> : <Play size={13}/>}</button>
            <button type="button" disabled={busy} className="btn btn-sm" aria-label={`编辑 ${s.name}`} title="编辑" onClick={() => {setEditing(s); setActionError("");}}><Pencil size={13}/></button>
            <button type="button" disabled={busy} className="btn btn-sm" aria-label={`删除定时任务 ${s.name}`} title="删除" onClick={() => setDeleting(s.id)}><Trash2 size={13}/></button></>}
          <button type="button" className="btn btn-sm" data-view-runs={s.id} aria-pressed={selectedId === s.id} onClick={() => {select(s.id); refresh();}}><History size={13}/>运行记录</button>
        </div>
        {deleting === s.id && <div className="schedule-delete">删除任务及其运行记录？
          <button type="button" className="btn btn-sm" onClick={() => setDeleting(null)}>取消</button>
          <button type="button" className="btn btn-sm" disabled={busy} onClick={() => remove(s)}>确认删除</button></div>}
      </article>)}
    </div>
    {selected && <section className="schedule-history" id={compact ? "schedule-runs-list" : "team-schedule-runs"}>
      <div className="schedule-table-title"><h3>最近运行 · {selected.name}</h3><small>{browserZone}</small></div>
      <p className="schedule-instruction">{schedulePrompt(selected) || "指令包含资源附件"}</p>
      {historyError ? <div className="error-banner" role="alert">{historyError}</div>
        : !runs?.length ? <div className="schedule-empty">{runs ? "尚无运行记录" : "正在读取运行记录…"}</div>
        : runs.map(run => {
          const session = run.outcome.outcome !== "skipped" ? run.outcome.session_id : undefined;
          const error = runFailure(run);
          const finished = run.execution?.state === "finished" || run.execution?.state === "queue_ended" ? run.execution.finished_at : undefined;
          return <article key={run.id} className="schedule-run" data-schedule-run={run.id}><div className="schedule-run-info">
            <strong>{runStatus(run)}</strong><small>{run.manual ? "手动" : "定时"} · {localStamp(run.fired_at)}</small>
            {finished !== undefined && <small>结束于 {localStamp(finished)}</small>}
            {compact && <small>{run.outcome.outcome}</small>}{error && <p className="schedule-failure">{error}</p>}</div>
            {session && onSession && <button type="button" className="btn btn-sm" data-run-session={session} onClick={() => void openSession(session)}>打开会话<ArrowUpRight size={13}/></button>}
          </article>;
        })}
    </section>}
  </section>;
}
