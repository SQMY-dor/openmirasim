import { ArrowLeft, ArrowRight, ArrowUpRight, Bot, CalendarDays, Check, ChevronLeft, ChevronRight, Circle, ClipboardList, Hash, Link2, Pencil, Plus, UserRound, X } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import type { DelegateSpaceIssue } from "../generated/DelegateSpaceIssue";
import type { IssuePage } from "../generated/IssuePage";
import type { IssueSource } from "../generated/IssueSource";
import type { IssueStatus } from "../generated/IssueStatus";
import type { NewSpaceIssue } from "../generated/NewSpaceIssue";
import type { SpaceIssue } from "../generated/SpaceIssue";
import type { UpdateSpaceIssue } from "../generated/UpdateSpaceIssue";
import type { TeamAssistant, TeamClient, TeamTask } from "../protocol/teamClient";
import { roleCan, type MemberRecord, type Principal, type SessionSummary } from "../protocol/types";
import "./issues-board.css";

export type IssueDraftSource =
  | { kind: "message"; room_id: string; message_id: string; thread_id?: string; label?: string }
  | { kind: "session"; session_id: string; turn_id?: string; label?: string };

interface IssuesProps {
  api: TeamClient; principal: Principal; members: MemberRecord[]; assistants: TeamAssistant[];
  sessions: SessionSummary[]; revision: number;
  onSession: (id: string, turnId?: string) => void;
  onThread?: (roomId: string, threadId: string, title: string, messageId?: string) => void;
  source?: IssueDraftSource | null;
  onSourceConsumed?: () => void;
  initialNumber?: number;
}

const statuses: Record<IssueStatus, string> = {
  open: "待处理", in_progress: "进行中", review: "待验收", completed: "已完成",
};
const nextAction: Record<IssueStatus, [IssueStatus, string]> = {
  open: ["in_progress", "开始处理"], in_progress: ["review", "提交验收"],
  review: ["completed", "确认完成"], completed: ["open", "重新打开"],
};
const taskStatus: Record<TeamTask["status"], string> = {
  queued: "排队中", running: "执行中", waiting: "等待处理", completed: "已交付", failed: "执行失败",
};
const path = "/team/issues";
const json = (method: "POST" | "PATCH", body: unknown): RequestInit => ({ method, body: JSON.stringify(body) });
const explain = (err: unknown, message: string) => err instanceof Error ? err.message : message;

function Status({ value }: { value: IssueStatus }) {
  return <span className={`issue-status issue-status-${value}`}>
    {value === "completed" ? <Check size={13} /> : <Circle size={9} fill={value === "open" ? "none" : "currentColor"} />}
    {statuses[value]}
  </span>;
}

type Editor = { initial?: SpaceIssue; source?: IssueDraftSource };
type IssueInput = Pick<NewSpaceIssue, "title" | "body" | "assignee_id" | "due_date" | "source"> & { status: IssueStatus };

interface FormProps {
  api: TeamClient; editor: Editor; members: MemberRecord[]; sessions: SessionSummary[];
  initialAssignee: string; busy: boolean; onCancel: () => void; onSave: (input: IssueInput) => void;
}

function IssueForm({ api, editor, members, sessions, initialAssignee, busy, onCancel, onSave }: FormProps) {
  const issue = editor.initial;
  const [title, setTitle] = useState(issue?.title ?? "");
  const [body, setBody] = useState(issue?.body ?? "");
  const [assignee, setAssignee] = useState(issue ? issue.assignee_id ?? "" : initialAssignee);
  const [due, setDue] = useState(issue?.due_date ?? "");
  const [status, setStatus] = useState<IssueStatus>(issue?.status ?? "open");
  const [source, setSource] = useState<IssueDraftSource | undefined>(editor.source);
  const [publicIds, setPublicIds] = useState<string[]>([]);
  const [sourceError, setSourceError] = useState("");
  const [checkedSources, setCheckedSources] = useState(false);
  useEffect(() => {
    if (issue) return;
    const ctrl = new AbortController();
    api.request<string[]>(path + "/source-sessions", { signal: ctrl.signal }).then(ids => {
      if (!ctrl.signal.aborted) { setPublicIds(ids); setCheckedSources(true); }
    }).catch(err => { if (!ctrl.signal.aborted) setSourceError(explain(err, "读取可关联的会话失败")); });
    return () => ctrl.abort();
  }, [api, issue]);
  const eligible = members.filter(m => m.disabled_at == null && roleCan(m.role, "prompt_session"));
  const publicSessions = sessions.filter(s => publicIds.includes(s.id));
  const hiddenSource = source?.kind === "session" && checkedSources && !publicIds.includes(source.session_id);
  function submit(e: FormEvent) {
    e.preventDefault();
    if (!title.trim() || hiddenSource) return;
    let origin: IssueSource | undefined;
    if (source?.kind === "session") origin = { kind: "session", session_id: source.session_id, turn_id: source.turn_id };
    if (source?.kind === "message") origin = { kind: "message", room_id: source.room_id, message_id: source.message_id };
    onSave({ title: title.trim(), body: body.trim(), status, assignee_id: assignee || undefined, due_date: due || undefined, source: origin });
  }
  return <form className="issue-form team-form" onSubmit={submit}>
    <div className="issue-detail-heading"><h2>{issue ? `编辑事项 #${issue.number}` : "新建事项"}</h2>
      <button type="button" className="icon-btn" disabled={busy} onClick={onCancel} aria-label="取消编辑"><X size={16} /></button></div>
    <label>事项标题<input autoFocus className="input" required maxLength={160} placeholder="需要完成什么？" value={title} onChange={e => setTitle(e.target.value)} /></label>
    <label>事项说明<textarea className="input" rows={4} maxLength={8000} placeholder="写下背景、交付物或验收要求" value={body} onChange={e => setBody(e.target.value)} /></label>
    <div className="issue-form-pair">
      <label>负责人<select className="select" value={assignee} onChange={e => setAssignee(e.target.value)}>
        <option value="">未指派</option>
        {assignee && !eligible.some(m => m.id === assignee) && <option value={assignee}>原负责人（已不可指派）</option>}
        {eligible.map(m => <option key={m.id} value={m.id}>{m.display_name}</option>)}
      </select></label>
      <label>截止日期<input className="input" type="date" value={due} onChange={e => setDue(e.target.value)} /></label>
    </div>
    {issue && <label>事项状态<select className="select" value={status} onChange={e => setStatus(e.target.value as IssueStatus)}>
      {Object.entries(statuses).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
    </select></label>}
    {!issue && <div className="issue-source-field">
      {source ? <>
        <span className="issue-field-label">来源</span>
        <div className="issue-source-chip"><Link2 size={14} /><span>{source.label || (source.kind === "message" ? "频道消息" : "工作会话")}{source.kind === "session" && source.turn_id ? " · 此轮对话" : ""}</span>
          <button className="icon-btn" type="button" onClick={() => setSource(undefined)} aria-label="移除来源"><X size={13} /></button></div>
      </> : <label>关联工作会话<select className="select" value="" onChange={e => {
        const chosen = publicSessions.find(s => s.id === e.target.value);
        if (chosen) setSource({ kind: "session", session_id: chosen.id, label: chosen.config.title || "工作会话" });
      }}>
        <option value="">无关联</option>
        {publicSessions.map(s => <option key={s.id} value={s.id}>{s.config.title || s.id}</option>)}
      </select></label>}
      {hiddenSource && <p role="alert" className="error-banner">这个会话未向空间开放。移除来源后可以创建事项。</p>}
      {sourceError && <p role="alert" className="error-banner">{sourceError}</p>}
    </div>}
    <div className="issue-form-actions"><button type="button" className="btn btn-sm btn-ghost" disabled={busy} onClick={onCancel}>取消</button>
      <button className="btn btn-sm btn-primary" disabled={busy || !title.trim() || hiddenSource}>{busy ? "正在保存…" : issue ? "保存修改" : "创建事项"}</button></div>
  </form>;
}

export default function IssuesBoard({ api, principal, members, assistants, sessions, revision, onSession, onThread,
  source, onSourceConsumed, initialNumber }: IssuesProps) {
  const canWrite = roleCan(principal.role, "prompt_session");
  const [mine, setMine] = useState(false);
  const [cursors, setCursors] = useState<(number | undefined)[]>([undefined]);
  const before = cursors[cursors.length - 1];
  const [page, setPage] = useState<IssuePage | null>(null);
  const [number, setNumber] = useState<number | null>(initialNumber ?? null);
  const [details, setDetails] = useState<SpaceIssue | null>(null);
  const [editor, setEditor] = useState<Editor | null>(null);
  const [mobileDetail, setMobileDetail] = useState(initialNumber !== undefined);
  const [assistant, setAssistant] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  const selected = details?.number === number ? details : null;
  useEffect(() => {
    if (source && canWrite) {
      setEditor({ source }); setMobileDetail(true); setError("");
      onSourceConsumed?.();
    }
  }, [source, canWrite, onSourceConsumed]);
  useEffect(() => {
    const ctrl = new AbortController();
    const query = new URLSearchParams({ mine: String(mine) });
    if (before !== undefined) query.set("before", String(before));
    api.request<IssuePage>(path + "?" + query, { signal: ctrl.signal }).then(data => {
      if (ctrl.signal.aborted) return;
      setPage(data);
      setNumber(current => current === initialNumber || data.issues.some(row => row.number === current)
        ? current : data.issues[0]?.number ?? null);
    }).catch(err => { if (!ctrl.signal.aborted) setError(explain(err, "读取事项失败")); });
    return () => ctrl.abort();
  }, [api, mine, before, initialNumber, revision, refresh]);
  useEffect(() => {
    if (number == null) return;
    const ctrl = new AbortController();
    api.request<SpaceIssue>(`${path}/${number}`, { signal: ctrl.signal }).then(data => {
      if (!ctrl.signal.aborted) setDetails(data);
    }).catch(err => { if (!ctrl.signal.aborted) setError(explain(err, "读取事项详情失败")); });
    return () => ctrl.abort();
  }, [api, number, revision, refresh]);

  function person(id?: string) {
    return id ? members.find(m => m.id === id)?.display_name || "原成员" : "未指派";
  }
  function selectPage(history: (number | undefined)[]) {
    setCursors(history); setPage(null); setNumber(null); setEditor(null); setMobileDetail(false); setError("");
  }
  function selectIssue(n: number) {
    setNumber(n); setEditor(null); setMobileDetail(true); setAssistant(""); setError("");
  }
  async function mutate(run: () => Promise<SpaceIssue>, isNew = false) {
    setBusy(true); setError("");
    try {
      const result = await run();
      if (isNew) {
        setCursors([undefined]);
        if (mine && result.assignee_id !== principal.member_id) setMine(false);
      }
      setNumber(result.number); setDetails(result); setEditor(null); setMobileDetail(true); setRefresh(n => n + 1);
    } catch (err) { setError(explain(err, "保存事项失败")); }
    finally { setBusy(false); }
  }
  function save(input: IssueInput) {
    const original = editor?.initial;
    if (!original) {
      const { status: _status, ...newIssue } = input;
      void mutate(() => api.request<SpaceIssue>(path, json("POST", newIssue)), true);
      return;
    }
    const changes: UpdateSpaceIssue = { expected_version: original.version };
    if (input.title !== original.title) changes.title = input.title;
    if (input.body !== original.body) changes.body = input.body;
    if (input.status !== original.status) changes.status = input.status;
    if (input.assignee_id !== original.assignee_id) changes.assignee_id = input.assignee_id ?? null;
    if (input.due_date !== original.due_date) changes.due_date = input.due_date ?? null;
    void mutate(() => api.request<SpaceIssue>(`${path}/${original.number}`, json("PATCH", changes)));
  }
  function delegate(item: SpaceIssue) {
    const body: DelegateSpaceIssue = { assistant_id: assistant || undefined, retry_message_id: item.delegation?.message_id };
    void mutate(() => api.request<SpaceIssue>(`${path}/${item.number}/delegate`, json("POST", body)));
  }
  function openSource(item: SpaceIssue) {
    const ref = item.source;
    if (!ref) return;
    if (ref.source.kind === "session") onSession(ref.source.session_id, ref.source.turn_id);
    else onThread?.(ref.source.room_id, ref.thread_id || ref.source.message_id, ref.label, ref.source.message_id);
  }
  return <div id="space-issues" className={`issues-board ${mobileDetail ? "issue-mobile-detail" : ""}`}>
    <div className="issue-toolbar">
      <div className="issue-scope" aria-label="事项范围">
        {([false, true] as const).map(own => <button key={String(own)} className={mine === own ? "selected" : ""} aria-pressed={mine === own} disabled={busy}
          onClick={() => { if (mine !== own) { setMine(own); selectPage([undefined]); } }}>{own ? "我负责的" : "全部事项"}</button>)}
      </div>
      {canWrite && <button className="btn btn-primary btn-sm" disabled={busy} onClick={() => { setEditor({}); setMobileDetail(true); setError(""); }}>
        <Plus size={15} />新建事项</button>}
    </div>
    {error && <div className="error-banner issue-error" role="alert">{error}
      <button type="button" className="icon-btn" aria-label="关闭提示" onClick={() => setError("")}><X size={14} /></button></div>}
    <div className="issue-columns">
      <section className="issue-list" aria-label="事项列表">
        {!page ? <p className="issue-empty">正在读取事项…</p> : page.issues.length === 0 ?
          <div className="issue-empty"><ClipboardList size={23} /><p>{mine ? "你暂时没有负责的事项" : "空间还没有事项"}</p></div> :
          <ul>{page.issues.map(row => <li key={row.number}><button className={number === row.number ? "selected" : ""} aria-current={number === row.number ? "true" : undefined}
            disabled={busy} onClick={() => selectIssue(row.number)}>
            <span className="issue-row-top"><span className="issue-number">#{row.number}</span><Status value={row.status} /></span>
            <strong>{row.title}</strong>
            <span className="issue-row-meta"><span><UserRound size={12} />{person(row.assignee_id)}</span>
              {row.due_date && <time dateTime={row.due_date}><CalendarDays size={12} />{row.due_date}</time>}</span>
          </button></li>)}</ul>}
        {(cursors.length > 1 || page?.next_before != null) && <div className="issue-pages">
          <button className="btn btn-sm btn-ghost" disabled={busy || cursors.length === 1} onClick={() => selectPage(cursors.slice(0, -1))}><ChevronLeft size={14} />上一页</button>
          <button className="btn btn-sm btn-ghost" disabled={busy || page?.next_before == null} onClick={() => selectPage([...cursors, page?.next_before])}>下一页<ChevronRight size={14} /></button>
        </div>}
      </section>
      {(editor || number != null) && <section className="issue-detail" aria-label="事项详情">
        <button className="btn btn-sm btn-ghost issue-back" disabled={busy} onClick={() => { setEditor(null); setMobileDetail(false); }}><ArrowLeft size={14} />事项列表</button>
        {editor ? <IssueForm key={editor.initial ? "edit-" + editor.initial.number : editor.source ? JSON.stringify(editor.source) : "new"}
          api={api} editor={editor} members={members} sessions={sessions} initialAssignee={mine ? principal.member_id : ""} busy={busy}
          onSave={save} onCancel={() => { setEditor(null); setMobileDetail(false); setError(""); }} /> :
          !selected ? <p className="issue-empty">正在读取详情…</p> : <>
          <div className="issue-detail-meta"><span className="issue-number">事项 #{selected.number}</span><Status value={selected.status} /></div>
          <div className="issue-detail-heading"><h2>{selected.title}</h2>{canWrite && <button className="btn btn-ghost btn-sm" disabled={busy}
            onClick={() => { setEditor({ initial: selected }); setError(""); }}><Pencil size={13} />编辑</button>}</div>
          <dl className="issue-facts">
            <div><dt>负责人</dt><dd><UserRound size={13} />{person(selected.assignee_id)}</dd></div>
            <div><dt>截止日期</dt><dd>{selected.due_date || "未设置"}</dd></div>
            <div><dt>创建人</dt><dd>{person(selected.created_by)}</dd></div>
          </dl>
          {selected.body && <p className="issue-body">{selected.body}</p>}
          {selected.source && <button className="btn btn-sm btn-ghost issue-origin" disabled={selected.source.source.kind === "message" && !onThread} onClick={() => openSource(selected)}>
            <Link2 size={14} />{selected.source.source.kind === "message" ? "来源消息" : selected.source.source.turn_id ? "来源轮次" : "来源会话"} · {selected.source.label}<ArrowUpRight size={13} /></button>}
          {selected.source_unavailable && <p className="issue-muted">原始来源已不可用</p>}
          {canWrite && <div className="issue-progress"><button className="btn btn-sm" disabled={busy} onClick={() => {
            const changes: UpdateSpaceIssue = { status: nextAction[selected.status][0], expected_version: selected.version };
            void mutate(() => api.request<SpaceIssue>(`${path}/${selected.number}`, json("PATCH", changes)));
          }}>{nextAction[selected.status][1]}<ArrowRight size={14} /></button></div>}
          {(selected.delegation || (canWrite && selected.status !== "completed")) && <section className="issue-handoff">
            <h3><Bot size={16} />助手委派</h3>
            {selected.delegation && <>
              {onThread && <button className="btn btn-sm btn-ghost issue-origin" onClick={() => onThread(selected.delegation!.room_id, selected.delegation!.message_id, selected.title)}><Hash size={13} />委派话题<ArrowUpRight size={13} /></button>}
              {!selected.delegation.tasks.length && <p className="issue-muted">{selected.delegation.unstarted ? "本次委派未启动，可重新派发。" : "Mira Bot 正在分派，任务和结果会显示在这里。"}</p>}
              {selected.delegation.tasks.map(task => <article className="issue-task" key={task.id}>
                <div className="issue-task-title"><strong>{task.assistant_name}</strong><span>{taskStatus[task.status]}</span></div>
                <p>{task.title}</p>
                {task.result && <details><summary>查看执行结果</summary><p className="issue-task-result">{task.result}</p></details>}
                <div className="issue-task-links">
                  {task.session_id && <button className="btn btn-sm btn-ghost" onClick={() => onSession(task.session_id!)}>工作会话<ArrowUpRight size={13} /></button>}
                  {onThread && <button className="btn btn-sm btn-ghost" onClick={() => onThread(task.room_id, task.thread_id, task.title)}>任务话题<ArrowUpRight size={13} /></button>}
                </div>
              </article>)}
            </>}
            {canWrite && selected.status !== "completed" && (!selected.delegation || selected.delegation.unstarted) &&
              (assistants.length ? <div className="issue-delegate-controls"><select aria-label="选择委派助手" className="select" value={assistant} onChange={e => setAssistant(e.target.value)}>
                <option value="">让 Mira Bot 分派</option>{assistants.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
              </select><button className="btn btn-sm" disabled={busy} onClick={() => delegate(selected)}>{selected.delegation ? "重新委派" : "委派执行"}<ArrowRight size={13} /></button></div> :
                <p className="issue-muted">空间中还没有助手。添加助手后即可委派。</p>)}
          </section>}
        </>}
      </section>}
    </div>
  </div>;
}
