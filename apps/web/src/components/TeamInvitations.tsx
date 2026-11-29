import { Check, Copy, Link2, RefreshCw, X } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { type TeamClient, type TeamInvites } from "../protocol/teamClient";
import { roleCanManage, type Role } from "../protocol/types";

const roleNames: Record<Role, string> = { owner: "所有者", admin: "管理员", member: "成员", viewer: "观察者" };
const roles: Role[] = ["viewer", "member", "admin", "owner"];
const dateTime = (time: number) => new Date(time).toLocaleString();

export function TeamInvitations({ api, serverUrl, role, revision }: {
  api: TeamClient; serverUrl: string; role: Role; revision: number;
}) {
  const [data, setData] = useState<TeamInvites | null>(null);
  const [issueRole, setIssueRole] = useState<Role>("member");
  const [hours, setHours] = useState(168);
  const [uses, setUses] = useState(1);
  const [approve, setApprove] = useState(true);
  const [fresh, setFresh] = useState<{ invite: string; link: string } | null>(null);
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [reload, setReload] = useState(0);

  useEffect(() => {
    const controller = new AbortController();
    api.invites(controller.signal).then(setData).catch(err => {
      if (!controller.signal.aborted) setError(err instanceof Error ? err.message : "读取邀请失败");
    });
    return () => controller.abort();
  }, [api, revision, reload]);

  async function change(run: () => Promise<unknown>) {
    setBusy(true); setError("");
    try { await run(); setReload(value => value + 1); }
    catch (err) { setError(err instanceof Error ? err.message : "操作失败"); }
    finally { setBusy(false); }
  }
  function issue(event: FormEvent) {
    event.preventDefault();
    void change(async () => {
      const item = await api.issueInvite({ role: issueRole, expires_in_hours: hours, max_uses: uses, requires_approval: approve });
      const link = new URL(serverUrl);
      link.search = "";
      link.hash = new URLSearchParams({ join: item.code }).toString();
      setFresh({ invite: item.invite.id, link: link.href });
      setCopied(false);
    });
  }
  return <div className="team-settings" id="team-invitations">
    {error && <div className="error-banner" role="alert">{error}</div>}
    <section>
      <h3>生成邀请链接</h3>
      <form className="team-form" onSubmit={issue}>
        <div className="team-form-grid">
          <label>加入身份<select id="invite-role" className="select" value={issueRole} onChange={e => setIssueRole(e.target.value as Role)}>
            {roles.filter(r => roleCanManage(role, r)).map(r => <option value={r} key={r}>{roleNames[r]}</option>)}
          </select></label>
          <label>有效时间（小时）<input className="input" type="number" min="1" max="720" required value={hours || ""} onChange={e => setHours(e.target.valueAsNumber)} /></label>
          <label>可加入人数<input className="input" type="number" min="1" max="30" required value={uses || ""} onChange={e => setUses(e.target.valueAsNumber)} /></label>
        </div>
        <label className="team-check"><input type="checkbox" checked={approve} onChange={e => setApprove(e.target.checked)} />加入前需要管理员批准</label>
        <button className="btn btn-primary" disabled={busy}><Link2 size={15} />生成邀请链接</button>
      </form>
      {fresh && <div className="team-invite-link">
        <label>新邀请链接<input aria-label="新邀请链接" className="input input-mono" readOnly value={fresh.link} onFocus={e => e.target.select()} /></label>
        <button className="btn btn-sm" onClick={async () => {
          try { await navigator.clipboard.writeText(fresh.link); setCopied(true); }
          catch { setError("浏览器无法访问剪贴板，请选中链接后复制。"); }
        }}>{copied ? <Check size={14} /> : <Copy size={14} />}{copied ? "已复制" : "复制链接"}</button>
        <small>离开此页后，完整链接将不再显示。</small>
      </div>}
    </section>
    <section>
      <div className="team-section-title"><h3>待审批的申请</h3>
        <button className="icon-btn" aria-label="刷新加入申请" onClick={() => setReload(n => n + 1)}><RefreshCw size={14} /></button>
      </div>
      {data?.requests.map(request => <div key={request.id} className="team-list-line">
        <div><strong>{request.display_name}</strong><small>{roleNames[request.role]} · {dateTime(request.created_at)}</small></div>
        <div className="team-actions">
          <button className="btn btn-sm" disabled={busy} onClick={() => void change(() => api.decideJoin(request.id, false))}><X size={13} />拒绝</button>
          <button className="btn btn-primary btn-sm" disabled={busy} onClick={() => void change(() => api.decideJoin(request.id, true))}><Check size={13} />批准</button>
        </div>
      </div>)}
      {(!data || !data.requests.length) && <p className="team-muted">{data ? "暂无待审批申请" : "正在读取申请…"}</p>}
    </section>
    <section><h3>已发出的邀请</h3>
      {data?.invites.map(invite => {
        const state = invite.revoked_at ? "已撤销" : Date.now() >= invite.expires_at ? "已到期" : invite.uses >= invite.max_uses ? "已用完" : "有效";
        return <div className="team-list-line" key={invite.id}>
          <div><strong>{roleNames[invite.role]} · {invite.requires_approval ? "需要批准" : "直接加入"}</strong>
            <small>{invite.uses}/{invite.max_uses} 人已加入 · {dateTime(invite.expires_at)} 到期</small></div>
          <div className="team-actions"><span className="chip">{state}</span>{state === "有效" && <button className="btn btn-sm" disabled={busy} onClick={() => void change(async () => {
            await api.revokeInvite(invite.id); if (fresh?.invite === invite.id) setFresh(null);
          })}>撤销</button>}</div>
        </div>;
      })}
      {data && !data.invites.length && <p className="team-muted">还没有邀请链接</p>}
    </section>
  </div>;
}
