import { ChevronRight, GitFork, RotateCcw, X } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import type { BranchMode } from "../generated/BranchMode";
import type { CreateSessionBranch } from "../generated/CreateSessionBranch";
import type { SessionBranches as Lineage } from "../generated/SessionBranches";
import type { TeamClient } from "../protocol/teamClient";
import type { HarnessDescriptor, SessionSummary } from "../protocol/types";
import "./session-branches.css";

export interface BranchTarget {
  sessionId: string;
  turnId: string;
  mode: BranchMode;
}

interface Props {
  api: TeamClient;
  session: SessionSummary;
  harnesses: HarnessDescriptor[];
  target: BranchTarget | null;
  onDismiss: () => void;
  onSession: (id: string, turnId?: string) => Promise<void>;
}

const path = (id: string) => `/sessions/${encodeURIComponent(id)}/branches`;
const failure = (error: unknown) => error instanceof Error ? error.message : String(error);

function BranchDialog({ api, session, harnesses, target, onDismiss, onSession }: Props & { target: BranchTarget }) {
  const fork = target.mode === "fork";
  const dialog = useRef<HTMLDialogElement>(null);
  const active = useRef(false);
  const submitting = useRef(false);
  const lastRequest = useRef<{ signature: string; key: string } | null>(null);
  const [title, setTitle] = useState("");
  const [agent, setAgent] = useState(session.config.harness_id);
  const [model, setModel] = useState(session.config.model ?? "");
  const [instruction, setInstruction] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [created, setCreated] = useState<string | null>(null);
  const canSetModel = harnesses.find(h => h.id === agent)?.supports_model_override === true;
  const agents = harnesses.some(h => h.id === session.config.harness_id)
    ? harnesses : [{ id: session.config.harness_id, display_name: session.config.harness_id }, ...harnesses];
  useEffect(() => {
    active.current = true;
    const el = dialog.current;
    el?.showModal();
    return () => { active.current = false; el?.close(); };
  }, []);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (submitting.current) return;
    submitting.current = true;
    setBusy(true);
    setError("");
    try {
      let next = created;
      if (!next) {
        const body: Omit<CreateSessionBranch, "request_id"> = { mode: target.mode, turn_id: target.turnId };
        if (fork) {
          if (title.trim()) body.title = title.trim();
          if (agent !== session.config.harness_id) body.harness_id = agent;
          if (canSetModel && model.trim()) body.model = model.trim();
          if (instruction.trim()) body.instruction = instruction;
        }
        const signature = JSON.stringify(body);
        if (lastRequest.current?.signature !== signature) {
          const bytes = crypto.getRandomValues(new Uint8Array(16));
          lastRequest.current = { signature, key: Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("") };
        }
        const child = await api.request<SessionSummary>(path(session.id), {
          method: "POST", body: JSON.stringify({ ...body, request_id: lastRequest.current.key }),
        });
        if (!active.current) return;
        next = child.id;
        setCreated(next);
      }
      await onSession(next);
      if (active.current) onDismiss();
    } catch (err) {
      if (active.current) setError(failure(err));
    } finally {
      submitting.current = false;
      if (active.current) setBusy(false);
    }
  }

  return <dialog ref={dialog} className="branch-dialog" aria-labelledby="branch-dialog-title"
    onCancel={event => { event.preventDefault(); if (!busy) onDismiss(); }}>
    <form onSubmit={submit}>
      <div className="branch-dialog-head">
        {fork ? <GitFork size={20} /> : <RotateCcw size={20} />}
        <h2 id="branch-dialog-title">{fork ? "从这里分叉" : "重跑本轮"}</h2>
        <button type="button" className="icon-btn" disabled={busy} aria-label="关闭" onClick={onDismiss}><X size={17} /></button>
      </div>
      <p>{fork ? "新会话带入截至这条回复的对话记录。" : "沿用原来的 Agent 和模型配置，在独立会话里再次发送本轮原问题。新会话带入提问之前的对话记录。"}
        原会话的后续记录和运行进度都会保留。</p>
      <p className="branch-note">{session.config.workspace_id
        ? "代码从原工作目录创建时的 Git 提交开始。原目录后来的改动留在原处。"
        : "新会话使用独立的空工作目录。"} 新会话仅你可见。</p>
      {fork ? <fieldset disabled={busy || !!created} className="branch-fields">
        <label>会话名称<input value={title} onChange={e => setTitle(e.target.value)}
          maxLength={160} placeholder="留空则按来源和轮次命名" /></label>
        <div className="branch-field-pair">
          <label>Agent<select value={agent} onChange={e => {
            setAgent(e.target.value);
            setModel(e.target.value === session.config.harness_id ? session.config.model ?? "" : "");
          }}>{agents.map(h => <option key={h.id} value={h.id}>{h.display_name || h.id}</option>)}</select></label>
          <label>模型<input disabled={!canSetModel} value={canSetModel ? model : ""} maxLength={256} onChange={e => setModel(e.target.value)}
            placeholder={!canSetModel ? "由 Agent 自身配置决定" : agent === session.config.harness_id && session.config.model ? session.config.model : "Agent 默认模型"} /></label>
        </div>
        <label>第一条指令<textarea value={instruction} maxLength={16384} rows={3}
          onChange={e => setInstruction(e.target.value)} placeholder="留空可稍后发送" /></label>
      </fieldset> : <p className="branch-model">{session.config.harness_id} · {canSetModel ? session.config.model || "Agent 默认模型" : "由 Agent 自身配置决定"}</p>}
      {error && <div className="error-banner" role="alert">{created && "会话已创建，打开时出错。"}{error}</div>}
      <div className="branch-dialog-actions"><button type="button" className="btn" disabled={busy} onClick={onDismiss}>取消</button>
        <button type="submit" className="btn btn-primary" disabled={busy}>
          {busy ? "正在打开…" : created ? "打开已创建的会话" : fork ? "创建分叉" : "开始重跑"}
        </button></div>
    </form>
  </dialog>;
}

export function SessionBranches(props: Props) {
  const { api, session, target, onSession } = props;
  const [data, setData] = useState<Lineage | null>(null);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    setData(null);
    setError("");
    api.request<Lineage>(path(session.id), { signal: controller.signal }).then(result => {
      if (!controller.signal.aborted) setData(result);
    }).catch(err => { if (!controller.signal.aborted) setError(failure(err)); });
    return () => controller.abort();
  }, [api, session.id, refresh]);

  const origin = data?.origin;
  const children = data?.children ?? [];
  const openSession = (id: string, turn?: string) => {
    setError("");
    onSession(id, turn).catch(err => setError(failure(err)));
  };
  return <>
    {data && (origin || children.length > 0) && <details className="branch-lineage">
      <summary><GitFork size={14} /><span>{origin ? `来自「${origin.title}」第 ${origin.turn_number} 轮` : "会话分支"}
        {children.length > 0 && ` · ${children.length} 个分支`}</span><ChevronRight size={14} /></summary>
      <div className="branch-links">
        {origin && <>
          <button className="branch-link" onClick={() => openSession(origin.session_id, origin.turn_id)}>
            <span>打开原会话 · 第 {origin.turn_number} 轮{origin.mode === "fork" ? "之后分叉" : "重跑"}</span><ChevronRight size={13} />
          </button>
          <p className="branch-note">{origin.base_commit ? `工作目录基于原仓库起始提交 ${origin.base_commit.slice(0, 12)}。` : "工作目录从独立空目录开始。"}
            对话通过已保存的记录接续。{origin.history_truncated && "记录较长，已保留最近的部分。"}</p>
          {data.history.length > 0 && <details className="branch-history"><summary>查看带入的对话记录</summary>
            {data.history.map((line, index) => <div key={index}><b>{line.role === "assistant" ? "Agent" : "成员"}
              {line.member_id && ` · ${line.member_id}`}</b><p>{line.text}</p></div>)}</details>}
        </>}
        {children.map(child => <button className="branch-link" key={child.session_id} onClick={() => openSession(child.session_id)}>
          <span>{child.title}<small>第 {child.turn_number} 轮{child.mode === "fork" ? "分叉" : "重跑"}</small></span><ChevronRight size={13} />
        </button>)}
      </div>
    </details>}
    {error && <div className="branch-load-error" role="alert">分支记录 · {error}
      <button className="btn btn-sm" type="button" onClick={() => setRefresh(v => v + 1)}>重试</button></div>}
    {target?.sessionId === session.id && <BranchDialog {...props} key={target.turnId + target.mode} target={target} />}
  </>;
}
