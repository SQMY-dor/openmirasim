import { ArrowRight, Check, RefreshCw } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { computeProfileId, isTauriDesktop, normalizeServerUrl, saveProfileTokenToKeychain } from "../desktop/tauriBridge";
import { HttpOpenMirasimClient } from "../protocol/httpClient";
import { claimJoin, submitJoin } from "../protocol/teamClient";

const JOIN_KEY = "openmirasim.join.v1";

interface PendingJoin {
  server: string;
  code: string;
  name: string;
  claim: string;
  device: string;
  submitted: boolean;
}

export function invitationCode(): string {
  return new URLSearchParams(window.location.hash.slice(1)).get("join") ?? "";
}

function readPending(): PendingJoin | null {
  try {
    const data = JSON.parse(sessionStorage.getItem(JOIN_KEY) ?? "null") as PendingJoin | null;
    return data && typeof data.server === "string" && typeof data.code === "string" &&
      typeof data.name === "string" && /^omj_[0-9a-f]{64}$/.test(data.claim) &&
      /^omt_[0-9a-f]{64}$/.test(data.device) ? data : null;
  } catch {
    return null;
  }
}

export function hasJoinInProgress() {
  return Boolean(invitationCode() || readPending());
}

function secret(prefix: string) {
  const bytes = crypto.getRandomValues(new Uint8Array(32));
  return prefix + Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
}

function clearJoin() {
  sessionStorage.removeItem(JOIN_KEY);
  if (invitationCode()) {
    const url = new URL(window.location.href);
    url.hash = "";
    window.history.replaceState(window.history.state, "", url);
  }
}

interface JoinSpaceProps {
  initialServerUrl: string;
  onConnect: (server: string, token: string) => Promise<boolean>;
}

export function JoinSpace({ initialServerUrl, onConnect }: JoinSpaceProps) {
  const [pending, setPending] = useState(() => {
    const saved = readPending();
    return saved && (!invitationCode() || saved.code === invitationCode()) ? saved : null;
  });
  const [server, setServer] = useState(pending?.server || initialServerUrl);
  const [code, setCode] = useState(invitationCode() || pending?.code || "");
  const [name, setName] = useState(pending?.name || "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [status, setStatus] = useState<"pending" | "denied" | "">("");
  const active = useRef<AbortController | null>(null);
  useEffect(() => () => active.current?.abort(), []);

  async function advance(event?: FormEvent) {
    event?.preventDefault();
    if (active.current) return;
    const request = new AbortController();
    active.current = request;
    setBusy(true);
    setError("");
    try {
      const url = normalizeServerUrl(server);
      const invite = code.trim();
      const displayName = name.trim();
      if (!invite || !displayName) return;
      let record = pending?.server === url && pending.code === invite && pending.name === displayName
        ? pending : { server: url, code: invite, name: displayName, claim: secret("omj_"), device: secret("omt_"), submitted: false };
      if (!record.submitted) {
        // Persist before either network operation. Retrying a lost response reuses both secrets.
        sessionStorage.setItem(JOIN_KEY, JSON.stringify(record));
        setPending(record);
        await submitJoin(url, { code: invite, display_name: displayName, claim_secret: record.claim }, request.signal);
        record = { ...record, submitted: true };
        sessionStorage.setItem(JOIN_KEY, JSON.stringify(record));
        setPending(record);
      }
      const claim = await claimJoin(url, { claim_secret: record.claim, device_secret: record.device }, request.signal);
      if (claim.status === "pending" || claim.status === "denied") {
        setStatus(claim.status);
        return;
      }
      const token = claim.status === "joined" ? claim.issued.secret : record.device;
      if (claim.status === "claimed") await new HttpOpenMirasimClient(url, token).getMe();
      if (request.signal.aborted) return;
      if (isTauriDesktop()) await saveProfileTokenToKeychain(await computeProfileId(url), token);
      if (await onConnect(url, token)) clearJoin();
    } catch (err) {
      if (!request.signal.aborted) setError(err instanceof Error ? err.message : "加入失败，请重试");
    } finally {
      if (active.current === request) active.current = null;
      if (!request.signal.aborted) setBusy(false);
    }
  }

  return <form className="team-form join-form" onSubmit={advance}>
    <label className="field">中心服务器地址
      <input className="input input-mono" type="url" id="join-server" value={server} required disabled={busy || pending?.submitted} onChange={e => setServer(e.target.value)} />
    </label>
    <label className="field">邀请码
      <input className="input input-mono" id="join-code" autoComplete="off" type="password" value={code}
        required disabled={busy || pending?.submitted} onChange={e => setCode(e.target.value)} />
    </label>
    <label className="field">你的显示名
      <input className="input" id="join-name" autoComplete="nickname" value={name} placeholder="让队友认出你" required
        disabled={busy || pending?.submitted} onChange={e => setName(e.target.value)} />
    </label>
    {(status === "pending" || (pending?.submitted && !status)) && <p className="team-note" role="status">
      <Check size={15} /> 已提交加入申请。在这个标签页查看审批结果。
    </p>}
    {status === "denied" && <p className="error-banner" role="status">管理员未批准这次申请。</p>}
    {error && <p className="error-banner" role="alert">{error}</p>}
    <button className="btn btn-primary" id="join-submit" disabled={busy || status === "denied" || !name.trim() || !server.trim() || !code.trim()}>
      {pending?.submitted ? <RefreshCw size={15} /> : <ArrowRight size={15} />}
      {busy ? "正在连接…" : pending?.submitted ? "查看加入结果" : "申请加入空间"}
    </button>
    {pending && <button type="button" className="btn btn-ghost" disabled={busy} onClick={() => {
      clearJoin(); setPending(null); setStatus(""); setCode(""); setError("");
    }}>使用其他邀请</button>}
  </form>;
}
