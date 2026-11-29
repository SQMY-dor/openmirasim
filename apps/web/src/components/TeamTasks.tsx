import { Archive, ArchiveRestore, ArrowUpRight, Circle, CornerDownRight, MessageSquare, Send } from "lucide-react";
import { useState, type FormEvent } from "react";
import type { TeamClient, TeamTask } from "../protocol/teamClient";

const statusLabels: Record<TeamTask["status"], string> = {
  queued: "排队中", running: "运行中", waiting: "等待处理", completed: "已完成", failed: "失败",
};
const columns: { label: string; statuses: TeamTask["status"][]; className: string }[] = [
  { label: "进行中", statuses: ["queued", "running"], className: "running" },
  { label: "等待处理", statuses: ["waiting"], className: "waiting" },
  { label: "已有结果", statuses: ["completed", "failed"], className: "results" },
];

interface TaskProps {
  api: TeamClient; tasks: TeamTask[]; memberId: string; canWrite: boolean;
  refresh: () => void; openSession: (id: string) => void; openThread: (task: TeamTask) => void;
}

export function TeamTasks({ api, tasks, memberId, canWrite, refresh, openSession, openThread }: TaskProps) {
  const [archived, setArchived] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function update(action: () => Promise<unknown>) {
    setBusy(true); setError("");
    try { await action(); refresh(); return true; }
    catch (err) { setError(err instanceof Error ? err.message : "更新任务失败"); return false; }
    finally { setBusy(false); }
  }
  async function follow(event: FormEvent, id: string) {
    event.preventDefault();
    if (text.trim() && await update(() => api.followUp(id, text.trim()))) { setEditing(null); setText(""); }
  }
  return <div className="team-task-view" id="team-task-board">
    <div className="team-task-toolbar" aria-label="任务范围">
      <button className={!archived ? "active" : ""} aria-pressed={!archived} onClick={() => setArchived(false)}>当前任务 <span>{tasks.filter(t => !t.archived).length}</span></button>
      <button className={archived ? "active" : ""} aria-pressed={archived} onClick={() => setArchived(true)}><Archive size={14} />已归档 <span>{tasks.filter(t => t.archived).length}</span></button>
    </div>
    {error && <p className="error-banner" role="alert">{error}</p>}
    <div className="team-task-columns">{columns.map(column => {
      const list = tasks.filter(t => t.archived === archived && column.statuses.includes(t.status));
      return <section key={column.className} className={`team-task-column ${column.className}`}>
        <h3><Circle size={10} fill="currentColor" />{column.label}<small>{list.length}</small></h3>
        {!list.length && <p className="team-column-empty">暂无任务</p>}
        {list.map(task => {
          const own = canWrite && memberId === task.requester_id;
          return <article key={task.id} className="team-task-card">
            <div className="team-task-meta"><span>{task.assistant_name}</span><span className={`task-state ${task.status}`}>{statusLabels[task.status]}</span></div>
            <h4>{task.title}</h4>
            {task.result && <details className="team-task-result"><summary>查看结果</summary><p>{task.result}</p></details>}
            <time dateTime={new Date(task.updated_at).toISOString()}>{new Date(task.updated_at).toLocaleString()}</time>
            <div className="team-actions">
              <button className="btn btn-sm btn-ghost" onClick={() => openThread(task)}><MessageSquare size={13} />讨论</button>
              {task.session_id && <button className="btn btn-sm btn-ghost" onClick={() => openSession(task.session_id!)}>工作会话<ArrowUpRight size={13} /></button>}
              {own && !archived && <button className="btn btn-sm btn-ghost" onClick={() => { setEditing(editing === task.id ? null : task.id); setText(""); }}><CornerDownRight size={13} />跟进</button>}
              {own && (archived || task.status === "completed" || task.status === "failed") && <button className="btn btn-sm btn-ghost" disabled={busy} onClick={() => void update(() => api.archive(task.id, !task.archived))}>
                {archived ? <ArchiveRestore size={13} /> : <Archive size={13} />}{archived ? "恢复" : "归档"}
              </button>}
            </div>
            {editing === task.id && !archived && own && <form className="team-form team-followup" onSubmit={e => void follow(e, task.id)}>
              <label>补充要求<textarea className="input" rows={2} value={text} onChange={e => setText(e.target.value)} autoFocus /></label>
              <button className="btn btn-primary btn-sm" disabled={busy || !text.trim()}><Send size={13} />发送跟进</button>
            </form>}
          </article>;
        })}
      </section>;
    })}</div>
  </div>;
}
