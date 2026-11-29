import { ArrowUpRight, Bot, Check, Pencil, Plus, Trash2, X } from "lucide-react";
import { useState, type FormEvent } from "react";
import type { SaveTeamAssistant, TeamAssistant, TeamClient, TeamOverview } from "../protocol/teamClient";
import { describeHarness, type HarnessDescriptor, type WorkspaceSummary } from "../protocol/types";

interface AssistantProps {
  api: TeamClient; space: TeamOverview; manage: boolean; canWrite: boolean;
  harnesses: HarnessDescriptor[]; workspaces: WorkspaceSummary[];
  refresh: () => void; openChat: (id: string) => void;
}

export function TeamAssistants({ api, space, manage, canWrite, harnesses, workspaces, refresh, openChat }: AssistantProps) {
  const [editing, setEditing] = useState<TeamAssistant | "new" | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const blank = (): SaveTeamAssistant => ({
    name: "", description: "", instructions: "", harness_id: harnesses[0]?.id ?? "",
  });
  const [form, setForm] = useState<SaveTeamAssistant>(blank);
  function edit(assistant: TeamAssistant | "new") {
    setEditing(assistant); setRemoving(null); setError("");
    if (assistant === "new") setForm(blank());
    else {
      const { name, description, instructions, harness_id, model, workspace_id } = assistant;
      setForm({ name, description, instructions, harness_id, model, workspace_id });
    }
  }
  async function change(action: () => Promise<unknown>) {
    setBusy(true); setError("");
    try { await action(); refresh(); return true; }
    catch (err) { setError(err instanceof Error ? err.message : "保存助手设置失败"); return false; }
    finally { setBusy(false); }
  }
  async function save(event: FormEvent) {
    event.preventDefault();
    if (!editing) return;
    const saved = await change(() => api.saveAssistant({
      ...form, name: form.name.trim(), description: form.description.trim(),
      model: form.model?.trim() || undefined, workspace_id: form.workspace_id || undefined,
    }, editing === "new" ? undefined : editing.id));
    if (saved) setEditing(null);
  }
  return <div className="team-settings" id="team-assistants">
    {error && <div className="error-banner" role="alert">{error}</div>}
    {manage && <section>
      <h3>Mira Bot 的协调助手</h3>
      <label className="team-form">接收发给 Mira Bot 的消息
        <select className="select" value={space.coordinator_id ?? ""} disabled={busy}
          onChange={e => void change(() => api.setCoordinator(e.target.value || null))}>
          <option value="">使用默认分配</option>
          {space.assistants.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
        </select>
      </label>
    </section>}
    <section>
      <div className="team-section-title"><h3>空间助手 <small>{space.assistants.length}</small></h3>
        {manage && <button className="btn btn-sm" disabled={busy} onClick={() => edit("new")}><Plus size={14} />新建助手</button>}
      </div>
      {editing && manage && <form className="team-form assistant-form" onSubmit={save}>
        <div className="team-section-title"><h4>{editing === "new" ? "新建助手" : "编辑助手"}</h4>
          <button type="button" className="icon-btn" aria-label="取消编辑助手" onClick={() => setEditing(null)}><X size={15} /></button>
        </div>
        <label>助手名称<input className="input" id="assistant-name" required value={form.name} onChange={e => setForm({ ...form, name: e.target.value })} /></label>
        <label>职责说明<input className="input" id="assistant-description" value={form.description} onChange={e => setForm({ ...form, description: e.target.value })} /></label>
        <div className="team-form-grid">
          <label>执行工具<select className="select" id="assistant-harness" required value={form.harness_id} onChange={e => setForm({ ...form, harness_id: e.target.value })}>
            {!harnesses.some(h => h.id === form.harness_id) && <option value={form.harness_id}>{form.harness_id || "无可用执行工具"}</option>}
            {harnesses.map(h => <option key={h.id} value={h.id}>{describeHarness(h).label}</option>)}
          </select></label>
          <label>模型（可选）<input className="input" id="assistant-model" placeholder="使用工具默认模型" value={form.model ?? ""} onChange={e => setForm({ ...form, model: e.target.value })} /></label>
          <label>工作区<select className="select" id="assistant-workspace" value={form.workspace_id ?? ""} onChange={e => setForm({ ...form, workspace_id: e.target.value || undefined })}>
            <option value="">服务器默认目录</option>
            {workspaces.map(w => <option key={w.id} value={w.id}>{w.name}</option>)}
          </select></label>
        </div>
        <label>工作指令<textarea className="input" rows={4} id="assistant-instructions" value={form.instructions ?? ""} onChange={e => setForm({ ...form, instructions: e.target.value })} /></label>
        <button className="btn btn-primary" type="submit" disabled={busy || !form.name.trim() || !form.harness_id}><Check size={14} />保存助手</button>
      </form>}
      {space.assistants.map(assistant => <article className="team-assistant-row" key={assistant.id}>
        <div className="team-avatar bot"><Bot size={18} /></div>
        <div className="team-assistant-intro">
          <strong>{assistant.name}</strong><p>{assistant.description}</p>
          <small>{[assistant.harness_id, assistant.model, workspaces.find(w => w.id === assistant.workspace_id)?.name].filter(Boolean).join(" · ")}</small>
          {removing === assistant.id && <div className="team-actions">
            <span>从空间移除这位助手？</span>
            <button className="btn btn-sm btn-danger" disabled={busy} onClick={async () => { if (await change(() => api.removeAssistant(assistant.id))) { setRemoving(null); setEditing(null); } }}>确认移除</button>
            <button className="btn btn-sm" onClick={() => setRemoving(null)}>取消</button>
          </div>}
        </div>
        <div className="team-actions">
          {canWrite && <button className="btn btn-sm" onClick={() => openChat(assistant.id)}>私聊<ArrowUpRight size={13} /></button>}
          {manage && <>
            <button className="icon-btn" aria-label={`编辑 ${assistant.name}`} onClick={() => edit(assistant)}><Pencil size={14} /></button>
            <button className="icon-btn" aria-label={`移除 ${assistant.name}`} onClick={() => setRemoving(assistant.id)}><Trash2 size={14} /></button>
          </>}
        </div>
      </article>)}
      {!space.assistants.length && !editing && <p className="team-muted">{manage ? "新建助手并选定执行工具，即可在聊天中派发任务。" : "空间还没有配置助手。"}</p>}
    </section>
  </div>;
}
