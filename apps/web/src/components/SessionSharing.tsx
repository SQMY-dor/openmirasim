import { ChevronDown, RefreshCw, Users, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import type { SessionAccess, TeamClient } from "../protocol/teamClient";
import type { MemberRecord, Principal } from "../protocol/types";

export function useSessionAccess(api: TeamClient | undefined, session: string | null, revision: number) {
  const [load, setLoad] = useState(0);
  const [entry, setEntry] = useState<{ api: TeamClient; session: string; value: SessionAccess } | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    setError("");
    if (!api || !session) return;
    const controller = new AbortController();
    api.access(session, controller.signal).then(value => {
      if (!controller.signal.aborted) setEntry({ api, session, value });
    }).catch(err => {
      if (controller.signal.aborted) return;
      setEntry(null);
      setError(err instanceof Error ? err.message : "读取会话权限失败");
    });
    return () => controller.abort();
  }, [api, session, revision, load]);
  return {
    access: entry?.session === session && entry?.api === api ? entry?.value ?? null : null,
    accessError: error,
    reloadAccess: () => setLoad(n => n + 1),
  };
}

export function SessionSharing({ client, api, session, access, error, principal, refresh }: {
  client: OpenMirasimClient; api: TeamClient; session: string; access: SessionAccess | null;
  error: string; principal: Principal | null; refresh: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [members, setMembers] = useState<MemberRecord[]>([]);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState("");
  useEffect(() => {
    if (!open) return;
    let live = true;
    client.listMembers().then(list => { if (live) setMembers(list); }).catch(() => {});
    return () => { live = false; };
  }, [client, open]);
  async function change(action: () => Promise<SessionAccess>) {
    setBusy(true); setFailure("");
    try { await action(); refresh(); }
    catch (err) { setFailure(err instanceof Error ? err.message : "权限操作失败"); }
    finally { setBusy(false); }
  }
  const myRequest = access?.requests.find(r => r.member_id === principal?.member_id);
  const canAsk = access?.scoped && !access.private && !access.requester_approvals_only &&
    !access.can_control && principal && principal.role !== "viewer";
  const owner = members.find(m => m.id === access?.owner_id)?.display_name;
  return <div className="session-sharing" id="session-sharing">
    <button className="session-sharing-toggle" type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
      <Users size={14} /><strong>会话权限</strong>
      <span>{access ? access.can_control ? "可操作" : "只读" : error ? "读取失败" : "读取中…"}</span>
      {access?.can_manage && access.requests.some(r => !r.granted) && <span className="chip warn">待处理申请</span>}
      <ChevronDown size={13} className={open ? "expanded" : ""} />
    </button>
    {open && <div className="sharing-details">
      {(error || failure) && <div className="error-banner" role="alert">{failure || error}</div>}
      {access && <>
        <p>{!access.scoped ? "此历史会话沿用空间角色权限。" : access.requester_approvals_only
          ? "只有请求这项工作的成员可以操作和审批。" : access.private
          ? "此会话仅对发起人可见。" : access.shared
          ? "空间成员可参加操作，观察者可以查看。" : `由${owner ? " " + owner + " " : "发起人"}控制，其他成员可申请操作。`}</p>
        {access.can_manage && <label className="team-check">
          <input type="checkbox" checked={access.shared} disabled={busy} onChange={e => void change(() => api.setShared(session, e.target.checked))} />
          允许空间成员共同操作
        </label>}
        {canAsk && <button className="btn btn-sm" disabled={busy || Boolean(myRequest)} onClick={() => void change(() => api.requestControl(session))}>
          {myRequest ? "已申请，等待批准" : "申请操作权限"}
        </button>}
        {access.can_manage && access.requests.map(request => <div className="team-list-line" key={request.member_id}>
          <span>{members.find(m => m.id === request.member_id)?.display_name || request.member_id}</span>
          <div className="team-actions">
            {!request.granted && <button className="btn btn-sm btn-primary" disabled={busy} onClick={() => void change(() => api.decideControl(session, request.member_id, true))}>批准操作</button>}
            <button className="btn btn-sm" disabled={busy} onClick={() => void change(() => api.decideControl(session, request.member_id, false))}>
              <X size={13} />{request.granted ? "收回权限" : "拒绝"}
            </button>
          </div>
        </div>)}
      </>}
      <button className="btn btn-sm btn-ghost" onClick={refresh}><RefreshCw size={12} />刷新权限</button>
    </div>}
  </div>;
}
