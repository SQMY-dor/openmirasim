import { Cable, Check, Copy, KeyRound, Link2, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useState, type FormEvent } from "react";
import type { AgentShare } from "../generated/AgentShare";
import type { CreateAgentShare } from "../generated/CreateAgentShare";
import type { IssuedAgentShare } from "../generated/IssuedAgentShare";
import type { TeamAssistant, TeamClient } from "../protocol/teamClient";
import type { HarnessDescriptor } from "../protocol/types";

interface ExternalAgentsProps {
  api: TeamClient;
  serverUrl: string;
  harnesses: HarnessDescriptor[];
  assistants: TeamAssistant[];
  manage: boolean;
  onManageAssistants: () => void;
}

export function ExternalAgents({
  api, serverUrl, harnesses, assistants, manage, onManageAssistants,
}: ExternalAgentsProps) {
  const [shares, setShares] = useState<AgentShare[]>([]);
  const [assistantId, setAssistantId] = useState("");
  const [name, setName] = useState("");
  const [duration, setDuration] = useState(24);
  const [limit, setLimit] = useState(4);
  const [issued, setIssued] = useState<IssuedAgentShare | null>(null);
  const [pendingRevoke, setPendingRevoke] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const imported = harnesses.filter(agent => agent.source === "external_acp");
  const shareableAssistants = assistants.filter(assistant =>
    harnesses.some(harness => harness.id === assistant.harness_id && !harness.capabilities.remote_screen));
  const canIssue = Boolean(name.trim() && shareableAssistants.some(assistant => assistant.id === assistantId));
  const refresh = useCallback(async (signal?: AbortSignal) => {
    const list = await api.request<AgentShare[]>("/team/agent-shares", { signal });
    if (!signal?.aborted) setShares(list);
  }, [api]);

  useEffect(() => {
    if (!manage) return;
    const req = new AbortController();
    refresh(req.signal).catch(error => {
      if (!req.signal.aborted) setError(String(error.message ?? error));
    });
    return () => req.abort();
  }, [manage, refresh]);

  async function create(event: FormEvent) {
    event.preventDefault();
    if (busy || !canIssue) return;
    setError("");
    setBusy(true);
    setCopied(false);
    try {
      const request: CreateAgentShare = {
        name: name.trim(),
        assistant_id: assistantId,
        max_sessions: limit,
        expires_in_hours: duration,
      };
      const next = await api.request<IssuedAgentShare>("/team/agent-shares", {
        method: "POST",
        body: JSON.stringify(request),
      });
      setIssued(next);
      setName("");
      await refresh();
    } catch (error) {
      setError(error instanceof Error ? error.message : "创建共享失败");
    } finally {
      setBusy(false);
    }
  }

  async function revoke(id: string) {
    setError("");
    setBusy(true);
    try {
      await api.request<void>(`/team/agent-shares/${encodeURIComponent(id)}`, { method: "DELETE" });
      if (issued?.share.id === id) setIssued(null);
      setPendingRevoke(null);
      await refresh();
    } catch (error) {
      setError(error instanceof Error ? error.message : "撤销共享失败");
    } finally {
      setBusy(false);
    }
  }

  const editorConfig = issued && JSON.stringify({
    command: "om-cli",
    args: ["acp", "--server", serverUrl],
    env: { OM_AGENT_SHARE_TOKEN: issued.secret },
  }, null, 2);

  return <div id="external-agents" className="team-settings">
    {error && <div className="error-banner" role="alert">{error}</div>}
    <section>
      <div className="team-section-title">
        <h3>团队接入的外部 Agent</h3>
        <button className="btn btn-sm" onClick={onManageAssistants}><Cable size={14} />配置空间助手</button>
      </div>
      {imported.length ? imported.map(agent => <div className="team-assistant-row" key={agent.id}>
        <div className="team-avatar bot"><Cable size={16} /></div>
        <div className="team-assistant-intro">
          <strong>{agent.display_name || agent.id}</strong>
          {agent.description && <p>{agent.description}</p>}
          <small>{agent.id} · ACP</small>
        </div>
      </div>) : <p className="team-muted">暂无注册。宿主机可用 <code>OM_EXTERNAL_AGENTS_FILE</code> 批量登记 ACP Agent。</p>}
    </section>

    {manage && <>
      <section>
        <h3>共享助手给 ACP 客户端</h3>
        {!shareableAssistants.length ? <p className="team-muted">先配置一个可在 Linux 沙箱中使用的空间助手。</p> :
          <form className="team-form" onSubmit={create}>
            <div className="team-form-grid">
              <label>共享名称<input className="input" value={name} onChange={e => setName(e.target.value)} required maxLength={72} /></label>
              <label>空间助手<select className="select" value={assistantId} onChange={e => setAssistantId(e.target.value)} required>
                <option value="">选择助手</option>
                {shareableAssistants.map(assistant => <option key={assistant.id} value={assistant.id}>{assistant.name}</option>)}
              </select></label>
              <label>有效时间（小时）<input className="input" type="number" value={duration} min={1} max={168} required onChange={e => setDuration(e.target.valueAsNumber)} /></label>
              <label>会话上限<input className="input" type="number" value={limit} min={1} max={16} required onChange={e => setLimit(e.target.valueAsNumber)} /></label>
            </div>
            <button className="btn btn-primary" disabled={busy || !canIssue}><KeyRound size={15} />生成 Agent 凭据</button>
          </form>}

        {issued && editorConfig && <div className="team-invite-link">
          <label htmlFor="acp-share-config">ACP 客户端配置</label>
          <textarea className="input input-mono" id="acp-share-config" rows={8} value={editorConfig} readOnly onFocus={e => e.currentTarget.select()} />
          <div className="team-actions">
            <button className="btn btn-sm" onClick={async () => {
              try { await navigator.clipboard.writeText(editorConfig); setCopied(true); }
              catch { setError("浏览器无法访问剪贴板，可以选中配置后复制。"); }
            }}>{copied ? <Check size={14} /> : <Copy size={14} />}{copied ? "已复制" : "复制配置"}</button>
            <button className="btn btn-sm btn-ghost" onClick={() => setIssued(null)}><X size={14} />关闭凭据</button>
          </div>
          <small>工具需要审批时，由发起共享的成员在工作会话里处理。</small>
        </div>}
      </section>
      <section>
        <div className="team-section-title">
          <h3>已创建的共享</h3>
          <button className="icon-btn" aria-label="刷新 Agent 共享" onClick={() => void refresh().catch(error => setError(String(error.message ?? error)))}><RefreshCw size={15} /></button>
        </div>
        {shares.map(share => {
          const valid = !share.revoked_at && Date.now() < share.expires_at;
          return <div key={share.id} className="team-list-line">
            <div>
              <strong>{share.name}</strong>
              <small>{assistants.find(assistant => assistant.id === share.assistant_id)?.name ?? share.assistant_id}
                {" · "}{share.sessions_used}/{share.max_sessions} 个会话
                {" · "}{new Date(share.expires_at).toLocaleString()} 到期</small>
            </div>
            <div className="team-actions">
              <span className="chip"><Link2 size={12} />{share.revoked_at ? "已撤销" : valid ? "未到期" : "已到期"}</span>
              {valid && (pendingRevoke === share.id ? <>
                <button className="btn btn-sm" disabled={busy} onClick={() => void revoke(share.id)}>确认撤销</button>
                <button className="btn btn-sm btn-ghost" disabled={busy} onClick={() => setPendingRevoke(null)}>取消</button>
              </> : <button className="btn btn-sm btn-ghost" onClick={() => setPendingRevoke(share.id)}>撤销</button>)}
            </div>
          </div>;
        })}
        {!shares.length && <p className="team-muted">暂无 Agent 共享。</p>}
      </section>
    </>}
  </div>;
}
