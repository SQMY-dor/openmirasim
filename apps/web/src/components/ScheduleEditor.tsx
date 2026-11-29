import { Check, X } from "lucide-react";
import { useState, type FormEvent } from "react";
import type { Weekday } from "../generated/Weekday";
import type { HarnessDescriptor, NewSchedule, SandboxMode, Schedule, ScheduleSpec, SessionSummary, WorkspaceSummary } from "../protocol/types";
import { nextScheduleAt } from "../protocol/scheduleTime";
import { browserZone, clockLabel, dayNames, localInput, localStamp, offsetLabel, weekdays } from "./automationView";
import { sessionDisplayTitle } from "./Sidebar";

interface EditorProps {
  schedule?: Schedule;
  compact: boolean;
  sessions: SessionSummary[];
  activeSessionId?: string | null;
  harnesses: HarnessDescriptor[];
  workspaces: WorkspaceSummary[];
  busy: boolean;
  onSave: (req: NewSchedule) => Promise<void>;
  onCancel?: () => void;
}

export function ScheduleEditor({schedule, compact, sessions, activeSessionId, harnesses, workspaces, busy, onSave, onCancel}: EditorProps) {
  const target = schedule?.target;
  const fresh = target?.kind === "new_session" ? target.config : undefined;
  const existing = sessions.filter(s => s.status !== "closed");
  const template = sessions.find(s => s.id === activeSessionId) ?? existing[0];
  const spec = schedule?.spec;
  const id = (suffix: string) => compact ? suffix : `team-${suffix}`;
  const [name, setName] = useState(schedule?.name ?? "");
  const [blocks, setBlocks] = useState<NewSchedule["target"]["prompt"]["content"]>(target?.prompt.content ?? [{type: "text", text: ""}]);
  const [kind, setKind] = useState<ScheduleSpec["kind"]>(spec?.kind ?? (compact ? "every" : "daily"));
  const [interval, setIntervalText] = useState(String(spec?.kind === "every" ? spec.interval_secs : 3600));
  const [anchor, setAnchor] = useState(spec?.kind === "every" ? localInput(spec.start_at) : "");
  const [once, setOnce] = useState(spec?.kind === "once" ? localInput(spec.at) : "");
  const [clock, setClock] = useState(clockLabel(spec?.kind === "daily" ? spec.minute_of_day : 540));
  const [days, setDays] = useState<Weekday[]>(spec?.kind === "daily" ? spec.weekdays ?? [] : []);
  const browserOffset = -new Date().getTimezoneOffset();
  const [offset, setOffset] = useState(spec?.kind === "daily" ? spec.utc_offset_minutes ?? 0 : browserOffset);
  const [targetKind, setTargetKind] = useState<"session" | "new_session">(target?.kind ?? (compact && existing.length ? "session" : "new_session"));
  const [sessionId, setSessionId] = useState(target?.kind === "session" ? target.session_id : template?.id ?? "");
  const [harness, setHarness] = useState(fresh?.harness_id ?? template?.config.harness_id ?? harnesses[0]?.id ?? "");
  const [workspace, setWorkspace] = useState(fresh ? fresh.workspace_id ?? "" : template?.config.workspace_id ?? workspaces[0]?.id ?? "");
  const [cwd, setCwd] = useState(fresh?.cwd ?? (template?.config.workspace_id ? "" : template?.config.cwd) ?? "");
  const [sandbox, setSandbox] = useState<SandboxMode>(fresh?.sandbox ?? template?.config.sandbox ?? "bwrap");
  const [model, setModel] = useState(fresh?.model ?? "");
  const [missed, setMissed] = useState<Schedule["missed"]>(schedule?.missed ?? (compact ? "run_once" : "skip"));
  const [overlap, setOverlap] = useState<Schedule["overlap"]>(schedule?.overlap ?? "skip");
  const [validation, setValidation] = useState("");
  const since = Date.now();
  const fallbackIntervalStart = since + Number(interval) * 1000;

  function timetable(): ScheduleSpec {
    if (kind === "once") return {kind, at: spec?.kind === "once" && once === localInput(spec.at) ? spec.at : new Date(once).getTime()};
    if (kind === "every") {
      // Keep exact epoch even for the repeated hour at a daylight-saving transition.
      const original = spec?.kind === kind && localInput(spec.start_at) === anchor ? spec.start_at : undefined;
      return {kind, interval_secs: Number(interval), start_at: original ?? (anchor ? new Date(anchor).getTime() : fallbackIntervalStart)};
    }
    const [hour, minute] = clock.split(":").map(Number);
    return {kind, minute_of_day: hour * 60 + minute, weekdays: days, utc_offset_minutes: offset};
  }
  const previewSpec = timetable();
  const preview = nextScheduleAt(previewSpec, since);
  const availableHarness = harness || harnesses[0]?.id || "";
  const effectiveSession = sessionId || existing[0]?.id || "";
  const repo = workspaces.find(w => w.id === workspace);
  async function submit(e: FormEvent) {
    e.preventDefault();
    setValidation("");
    if (!name.trim() || !blocks.some(b => b.type !== "text" || b.text.trim())) { setValidation("请填写名称和指令。"); return; }
    if (previewSpec.kind === "every" && (!Number.isSafeInteger(previewSpec.interval_secs) || previewSpec.interval_secs < 60 || previewSpec.interval_secs > 366 * 86_400)) {
      setValidation("间隔须为 60 至 31622400 秒的整数。"); return;
    }
    if (!Number.isFinite(preview)) { setValidation("请选择将来的触发时间。"); return; }
    if (targetKind === "new_session" && (!availableHarness || (!workspace && sandbox === "direct" && !cwd.trim()))) {
      setValidation("请选择执行工具，并填写服务器上的工作目录。"); return;
    }
    if (targetKind === "session" && !effectiveSession) { setValidation("请选择接收指令的会话。"); return; }
    const prompt = {content: blocks};
    await onSave({
      name: name.trim(), enabled: schedule?.enabled ?? true, missed, overlap,
      spec: previewSpec,
      target: targetKind === "session"
        ? {kind: targetKind, session_id: effectiveSession, prompt, mode: target?.kind === "session" ? target.mode ?? "queue" : "queue"}
        : {kind: targetKind, config: {harness_id: availableHarness, cwd: repo?.repo_path ?? cwd.trim(), sandbox,
            ...(workspace ? {workspace_id: workspace} : {}), ...(model.trim() ? {model: model.trim()} : {}),
            ...(fresh?.title ? {title: fresh.title} : {})}, prompt},
    });
  }
  return <form className="schedule-editor" onSubmit={e => void submit(e)}>
    <div className="schedule-form-head"><h3>{schedule ? "编辑定时任务" : "新建定时任务"}</h3>
      {onCancel && <button type="button" className="icon-btn" onClick={onCancel} aria-label="关闭任务编辑"><X size={15}/></button>}</div>
    <label>任务名称<input id={id("sched-name-input")} className="input" value={name} required maxLength={120} autoFocus={!compact}
      placeholder="例如 每日构建巡检" onChange={e => setName(e.target.value)}/></label>
    <div className="schedule-form-prompt">{blocks.map((block, index) => block.type === "text" ? <label key={index}>{index ? "后续指令" : "执行指令"}
      <textarea id={index ? undefined : id("sched-prompt-input")} className="input" rows={compact ? 1 : 3}
        placeholder="触发时要智能体做什么？" value={block.text}
        onChange={e => setBlocks(blocks.map((b, i) => i === index ? {...block, text: e.target.value} : b))}/></label>
      : <p className="schedule-note" key={index}>附带资源 · {block.name}</p>)}</div>
    <div className="schedule-fields"><label>重复方式<select className="select" id={id("sched-frequency")} value={kind} onChange={e => setKind(e.target.value as typeof kind)}>
      <option value="daily">按星期和时间</option><option value="every">固定间隔</option><option value="once">仅运行一次</option>
    </select></label>
    {kind === "every" && <label>间隔（秒）<input id={id("sched-interval-input")} className="input" type="number" min={60} max={31622400} step={1}
      required value={interval} onChange={e => setIntervalText(e.target.value)}/></label>}
    {kind === "daily" && <label>执行时刻<input id={id("sched-time")} type="time" step={60} className="input" required value={clock} onChange={e => setClock(e.target.value)}/></label>}
    {kind === "once" && <label>执行日期与时间<input id={id("sched-once")} type="datetime-local" step="any" className="input" required value={once} onChange={e => setOnce(e.target.value)}/></label>}</div>
    {kind === "every" && <label>首次触发（留空则从一个间隔后开始）<input id={id("sched-start")} type="datetime-local" step="any" className="input" value={anchor} onChange={e => setAnchor(e.target.value)}/></label>}
    {kind === "daily" && <>
      <div className="schedule-weekdays" role="group" aria-label="执行日期">
        <button type="button" aria-pressed={!days.length || days.length === 7} onClick={() => setDays([])}>每天</button>
        <button type="button" aria-pressed={days.length === 5 && weekdays.slice(0, 5).every(d => days.includes(d))} onClick={() => setDays(weekdays.slice(0, 5))}>工作日</button>
        {weekdays.map(d => <button type="button" key={d} aria-pressed={days.includes(d)} onClick={() => setDays(days.includes(d) ? days.filter(day => day !== d) : [...days, d])}>{dayNames[d]}</button>)}
      </div>
      <p className="schedule-note">执行时差固定为 {offsetLabel(offset)}。{offset !== browserOffset &&
        <button type="button" className="schedule-text-button" onClick={() => setOffset(browserOffset)}>改用本地 {offsetLabel(browserOffset)}</button>}</p>
    </>}
    <p className="schedule-preview">{Number.isFinite(preview) ? `预计下次 · ${localStamp(preview!)}` : "暂无可用的下次触发时间"} <span>({browserZone})</span></p>
    <div className="schedule-fields"><label>执行位置<select className="select" id={id("sched-target-kind")} value={targetKind} onChange={e => setTargetKind(e.target.value as typeof targetKind)}>
      <option value="new_session">每次新建会话</option><option value="session">发送到已有会话</option>
    </select></label>
    {targetKind === "session" ? <label>目标会话<select id={id("sched-target-session")} className="select" value={effectiveSession} required onChange={e => setSessionId(e.target.value)}>
      {!existing.some(s => s.id === effectiveSession) && <option value={effectiveSession}>{effectiveSession || "无可用会话"}</option>}
      {existing.map(s => <option key={s.id} value={s.id}>{sessionDisplayTitle(s)}</option>)}</select></label>
    : <label>执行工具<select className="select" id={id("sched-harness")} value={availableHarness} required onChange={e => setHarness(e.target.value)}>
      {!harnesses.some(h => h.id === availableHarness) && <option value={availableHarness}>{availableHarness || "无可用执行工具"}</option>}
      {harnesses.map(h => <option key={h.id} value={h.id}>{h.display_name ?? h.id}</option>)}</select></label>}</div>
    {targetKind === "new_session" && <>
      <div className="schedule-fields"><label>工作区<select className="select" value={workspace} onChange={e => setWorkspace(e.target.value)}>
        <option value="">不绑定 Git 工作区</option>{workspace && !repo && <option value={workspace}>{workspace}</option>}
        {workspaces.map(w => <option key={w.id} value={w.id}>{w.name}</option>)}</select></label>
        <label>运行环境<select className="select" value={sandbox} onChange={e => setSandbox(e.target.value as SandboxMode)}>
          <option value="bwrap">隔离环境（bwrap）</option><option value="direct">服务器本机（direct）</option></select></label></div>
      {!workspace && sandbox === "direct" && <label>服务器工作目录<input className="input" id={id("sched-cwd")} value={cwd} required onChange={e => setCwd(e.target.value)}/></label>}
      <label>模型（可选）<input className="input" value={model} onChange={e => setModel(e.target.value)} placeholder="使用执行工具的默认模型"/></label>
    </>}
    <div className="schedule-fields"><label>服务离线错过触发<select className="select" value={missed} onChange={e => setMissed(e.target.value as typeof missed)}>
      <option value="skip">跳过，等待下次计划</option><option value="run_once">恢复后补跑一次</option></select></label>
      {targetKind === "new_session" && <label>上次运行仍在执行<select className="select" value={overlap} onChange={e => setOverlap(e.target.value as typeof overlap)}>
        <option value="skip">跳过本次</option><option value="allow">并行开启新会话</option></select></label>}</div>
    {validation && <p role="alert" className="error-banner">{validation}</p>}
    <div className="schedule-form-actions">{onCancel && <button type="button" className="btn btn-sm" disabled={busy} onClick={onCancel}>取消</button>}
      <button id={id("confirm-create-schedule-btn")} type="submit" className="btn btn-primary btn-sm" disabled={busy}><Check size={14}/>
        {schedule ? "保存修改" : "创建定时任务"}</button></div>
  </form>;
}
