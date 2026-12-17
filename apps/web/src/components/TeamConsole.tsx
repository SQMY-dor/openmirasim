import {
  Bell,
  Check,
  Copy,
  KeyRound,
  Link2,
  RefreshCw,
  ScrollText,
  Shield,
  Trash2,
  UserPlus,
  Users,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import {
  MAX_MEMBERS_PER_SPACE,
  roleCan,
  roleCanManage,
  type AuditEntry,
  type DeviceTokenRecord,
  type IssuedToken,
  type MemberId,
  type MemberRecord,
  type Principal,
  type ProviderInfo,
  type PushConfigResponse,
  type Role,
} from "../protocol/types";
import {
  disableApprovalPush,
  enableApprovalPush,
  readPushPreference,
} from "../pwa/push";
import { TeamInvitations } from "./TeamInvitations";

export interface TeamConsoleProps {
  open: boolean;
  client: OpenMirasimClient;
  principal: Principal | null;
  onClose: () => void;
  onPushStateChanged?: (enabled: boolean) => void;
  onSelfTokenRevoked?: () => void;
  revision?: number;
}

export type TeamTab = "members" | "tokens" | "security" | "invites";

export const ROLE_LABELS: Record<Role, string> = {
  owner: "Owner",
  admin: "Admin",
  member: "Member",
  viewer: "Viewer",
};

const ALL_ROLES: Role[] = ["viewer", "member", "admin", "owner"];

function formatTs(ts: number): string {
  try {
    return new Date(ts).toLocaleString();
  } catch {
    return String(ts);
  }
}

export interface TeamMembersPanelProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  revision?: number;
  onOpenMemberTokens?: (memberId: MemberId) => void;
  onMembersLoaded?: (members: MemberRecord[]) => void;
}

export function TeamMembersPanel({
  client,
  principal,
  revision = 0,
  onOpenMemberTokens,
  onMembersLoaded,
}: TeamMembersPanelProps) {
  const [members, setMembers] = useState<MemberRecord[]>([]);
  const [newName, setNewName] = useState("");
  const [newRole, setNewRole] = useState<Role>("member");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const myRole: Role = principal?.role ?? "viewer";
  const canManageMembers = roleCan(myRole, "manage_members");
  const assignableRoles = useMemo(
    () => ALL_ROLES.filter((r) => roleCanManage(myRole, r)),
    [myRole]
  );

  const reqRef = useRef(0);
  const loadMembers = useCallback(async () => {
    const req = ++reqRef.current;
    setLoading(true);
    setError(null);
    try {
      const list = await client.listMembers();
      if (req !== reqRef.current) return;
      setMembers(list);
      onMembersLoaded?.(list);
    } catch (err) {
      if (req === reqRef.current) {
        setError(err instanceof Error ? err.message : "加载成员列表失败");
      }
    } finally {
      if (req === reqRef.current) {
        setLoading(false);
      }
    }
  }, [client, onMembersLoaded]);

  useEffect(() => {
    void loadMembers();
  }, [loadMembers, revision]);

  const handleAddMember = async (e?: FormEvent) => {
    e?.preventDefault();
    if (!newName.trim()) return;
    setLoading(true);
    setError(null);
    try {
      await client.addMember(newName.trim(), newRole);
      setNewName("");
      await loadMembers();
    } catch (err) {
      setError(err instanceof Error ? err.message : "添加成员失败");
    } finally {
      setLoading(false);
    }
  };

  const handleChangeRole = async (memberId: MemberId, role: Role) => {
    setLoading(true);
    setError(null);
    try {
      await client.changeMemberRole(memberId, role);
      await loadMembers();
    } catch (err) {
      setError(err instanceof Error ? err.message : "变更角色失败");
    } finally {
      setLoading(false);
    }
  };

  const handleDisableMember = async (memberId: MemberId) => {
    setLoading(true);
    setError(null);
    try {
      await client.disableMember(memberId);
      await loadMembers();
    } catch (err) {
      setError(err instanceof Error ? err.message : "停用成员失败");
    } finally {
      setLoading(false);
    }
  };

  const activeMemberCount = useMemo(
    () => members.filter((m) => !m.disabled_at).length,
    [members]
  );

  return (
    <div className="drawer-section">
      {error && (
        <div className="error-banner" role="alert" style={{ marginBottom: 10 }}>
          <span>{error}</span>
        </div>
      )}

      {canManageMembers && (
        <div className="inline-register-box" style={{ marginBottom: 12 }}>
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              fontSize: 12.5,
              fontWeight: 600,
              marginBottom: 8,
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <UserPlus size={14} />
              <span>
                添加团队成员（{activeMemberCount}/{MAX_MEMBERS_PER_SPACE} 人）
              </span>
            </span>
            <button
              type="button"
              className="icon-btn"
              onClick={() => void loadMembers()}
              disabled={loading}
              aria-label="刷新成员列表"
            >
              <RefreshCw size={13} className={loading ? "spin" : undefined} />
            </button>
          </div>
          <form
            style={{ display: "flex", gap: 8, flexWrap: "wrap" }}
            onSubmit={(e) => void handleAddMember(e)}
          >
            <input
              id="add-member-name"
              className="input"
              style={{ flex: "1 1 180px" }}
              type="text"
              placeholder="成员显示名（如 Alice）"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
            />
            <select
              id="add-member-role"
              className="select"
              style={{ width: 130 }}
              value={newRole}
              onChange={(e) => setNewRole(e.target.value as Role)}
            >
              {assignableRoles.map((r) => (
                <option key={r} value={r}>
                  {ROLE_LABELS[r]}
                </option>
              ))}
            </select>
            <button
              type="submit"
              id="confirm-add-member-btn"
              className="btn btn-primary btn-sm"
              disabled={loading || !newName.trim()}
            >
              添加成员
            </button>
          </form>
        </div>
      )}

      <div className="team-list" id="team-members-list">
        {members.map((m) => {
          const isSelf = m.id === principal?.member_id;
          const canEdit =
            !m.disabled_at &&
            !isSelf &&
            canManageMembers &&
            roleCanManage(myRole, m.role);
          const canOpenTokens =
            Boolean(onOpenMemberTokens) &&
            (isSelf || (canManageMembers && roleCanManage(myRole, m.role)));

          return (
            <div
              key={m.id}
              className={`team-row ${m.disabled_at ? "disabled" : ""}`}
              data-member-id={m.id}
            >
              <div className="team-row-main">
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  <strong>{m.display_name}</strong>
                  <span className={`chip ${m.role === "owner" ? "ok" : ""}`}>
                    {ROLE_LABELS[m.role]}
                  </span>
                  {isSelf && <span className="chip">当前登录</span>}
                  {m.disabled_at && <span className="chip err">已停用</span>}
                </div>
                <div className="team-row-sub">
                  ID: {m.id} · 加入于 {formatTs(m.created_at)}
                </div>
              </div>

              <div className="team-row-actions">
                {canOpenTokens && !m.disabled_at && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => onOpenMemberTokens?.(m.id)}
                  >
                    <KeyRound size={12} />
                    <span>Token</span>
                  </button>
                )}
                {canEdit && (
                  <>
                    <select
                      aria-label={`变更 ${m.display_name} 角色`}
                      className="select select-sm"
                      value={m.role}
                      onChange={(e) =>
                        void handleChangeRole(m.id, e.target.value as Role)
                      }
                    >
                      {assignableRoles.map((r) => (
                        <option key={r} value={r}>
                          {ROLE_LABELS[r]}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger"
                      title="停用成员并立即吊销所有设备 Token"
                      onClick={() => void handleDisableMember(m.id)}
                    >
                      <Trash2 size={12} />
                    </button>
                  </>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

export interface TeamTokensPanelProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  initialMemberId?: MemberId;
  revision?: number;
  onSelfTokenRevoked?: () => void;
}

export function TeamTokensPanel({
  client,
  principal,
  initialMemberId,
  revision = 0,
  onSelfTokenRevoked,
}: TeamTokensPanelProps) {
  const [members, setMembers] = useState<MemberRecord[]>([]);
  const [selectedMemberId, setSelectedMemberId] = useState<MemberId>(
    initialMemberId || principal?.member_id || ""
  );
  const [tokens, setTokens] = useState<DeviceTokenRecord[]>([]);
  const [tokenLabel, setTokenLabel] = useState("");
  const [tokenTtlDays, setTokenTtlDays] = useState("30");
  const [freshToken, setFreshToken] = useState<IssuedToken | null>(null);
  const [copiedSecret, setCopiedSecret] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const myRole: Role = principal?.role ?? "viewer";
  const canManageMembers = roleCan(myRole, "manage_members");

  useEffect(() => {
    if (initialMemberId) {
      setSelectedMemberId(initialMemberId);
      setFreshToken(null);
      setCopiedSecret(false);
    }
  }, [initialMemberId]);

  const tokenReqRef = useRef(0);

  const loadTokens = useCallback(
    async (memberId: MemberId) => {
      if (!memberId) return;
      const req = ++tokenReqRef.current;
      setLoading(true);
      setError(null);
      try {
        const list = await client.listMemberTokens(memberId);
        if (req !== tokenReqRef.current) return;
        setTokens(list);
      } catch (err) {
        if (req === tokenReqRef.current) {
          setError(err instanceof Error ? err.message : "加载设备 Token 失败");
        }
      } finally {
        if (req === tokenReqRef.current) {
          setLoading(false);
        }
      }
    },
    [client]
  );

  useEffect(() => {
    let active = true;
    setError(null);
    client
      .listMembers()
      .then((list) => {
        if (!active) return;
        setMembers(list);
        setSelectedMemberId((prev) => {
          if (prev && list.some((m) => m.id === prev)) return prev;
          return initialMemberId || principal?.member_id || list[0]?.id || "";
        });
      })
      .catch((err) => {
        if (active) {
          setError(err instanceof Error ? err.message : "加载成员信息失败");
        }
      });
    return () => {
      active = false;
    };
  }, [client, initialMemberId, principal?.member_id, revision]);

  useEffect(() => {
    if (selectedMemberId) {
      void loadTokens(selectedMemberId);
    }
  }, [selectedMemberId, revision, loadTokens]);

  const manageableMembers = useMemo(
    () =>
      members.filter(
        (m) =>
          !m.disabled_at &&
          (m.id === principal?.member_id ||
            (canManageMembers && roleCanManage(myRole, m.role)))
      ),
    [members, principal?.member_id, canManageMembers, myRole]
  );

  const handleIssueToken = async (e?: FormEvent) => {
    e?.preventDefault();
    const target = selectedMemberId || principal?.member_id;
    if (!target || !tokenLabel.trim()) return;
    const ttlRaw = tokenTtlDays.trim();
    let ttlSecs: number | undefined;
    if (ttlRaw !== "" && ttlRaw !== "0") {
      const days = Number(ttlRaw);
      if (!Number.isFinite(days) || days < 0) {
        setError("有效期天数必须为非负数字（留空或 0 表示长期有效）");
        return;
      }
      ttlSecs = Math.round(days * 86_400);
    }
    setLoading(true);
    setError(null);
    setFreshToken(null);
    setCopiedSecret(false);
    try {
      const issued = await client.issueMemberToken(
        target,
        tokenLabel.trim(),
        ttlSecs
      );
      setFreshToken(issued);
      setTokenLabel("");
      await loadTokens(target);
    } catch (err) {
      setError(err instanceof Error ? err.message : "签发设备 Token 失败");
    } finally {
      setLoading(false);
    }
  };

  const handleRevokeToken = async (tokenId: string) => {
    setLoading(true);
    setError(null);
    try {
      await client.revokeToken(tokenId);
      if (freshToken?.token.id === tokenId) {
        setFreshToken(null);
        setCopiedSecret(false);
      }
      if (principal?.token_id && tokenId === principal.token_id) {
        onSelfTokenRevoked?.();
        return;
      }
      if (selectedMemberId) {
        await loadTokens(selectedMemberId);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "吊销 Token 失败");
    } finally {
      setLoading(false);
    }
  };

  const handleCopySecret = async () => {
    if (!freshToken) return;
    try {
      await navigator.clipboard.writeText(freshToken.secret);
      setCopiedSecret(true);
    } catch {
      // ignore clipboard restrictions
    }
  };

  return (
    <div className="drawer-section">
      {error && (
        <div className="error-banner" role="alert" style={{ marginBottom: 10 }}>
          <span>{error}</span>
        </div>
      )}

      <div className="inline-register-box" style={{ marginBottom: 12 }}>
        <form
          style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}
          onSubmit={(e) => void handleIssueToken(e)}
        >
          <select
            id="token-member-select"
            className="select"
            style={{ width: 180 }}
            value={selectedMemberId}
            onChange={(e) => {
              setSelectedMemberId(e.target.value);
              setFreshToken(null);
            }}
          >
            {manageableMembers.map((m) => (
              <option key={m.id} value={m.id}>
                {m.display_name} ({ROLE_LABELS[m.role]})
              </option>
            ))}
          </select>
          <input
            id="issue-token-label"
            className="input"
            style={{ flex: "1 1 160px" }}
            type="text"
            placeholder="设备标签（如 MacBook / iPhone PWA）"
            value={tokenLabel}
            onChange={(e) => setTokenLabel(e.target.value)}
          />
          <input
            id="issue-token-ttl"
            className="input"
            style={{ width: 96 }}
            type="number"
            min="0"
            placeholder="天数"
            title="有效期天数（留空或 0 表示不过期）"
            value={tokenTtlDays}
            onChange={(e) => setTokenTtlDays(e.target.value)}
          />
          <button
            type="submit"
            id="confirm-issue-token-btn"
            className="btn btn-primary btn-sm"
            disabled={loading || !selectedMemberId || !tokenLabel.trim()}
          >
            签发设备 Token
          </button>
        </form>

        {freshToken && (
          <div className="token-secret-banner" id="issued-token-banner">
            <div style={{ fontSize: 12, marginBottom: 4 }}>
              <strong>新设备 Token 已签发（仅展示一次，请立即保存）：</strong>
            </div>
            <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
              <code id="issued-token-secret" className="token-secret-code">
                {freshToken.secret}
              </code>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void handleCopySecret()}
              >
                {copiedSecret ? <Check size={12} /> : <Copy size={12} />}
                <span>{copiedSecret ? "已复制" : "复制"}</span>
              </button>
            </div>
          </div>
        )}
      </div>

      <div className="team-list" id="team-tokens-list">
        {tokens.length === 0 ? (
          <div style={{ color: "var(--text-muted)", fontSize: 12.5, padding: "8px 0" }}>
            该成员暂无已签发的设备 Token。
          </div>
        ) : (
          tokens.map((t) => {
            const revoked = Boolean(t.revoked_at);
            return (
              <div
                key={t.id}
                className={`team-row ${revoked ? "disabled" : ""}`}
              >
                <div className="team-row-main">
                  <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                    <strong>{t.label}</strong>
                    {revoked ? (
                      <span className="chip err">已吊销</span>
                    ) : (
                      <span className="chip ok">有效</span>
                    )}
                  </div>
                  <div className="team-row-sub">
                    创建 {formatTs(t.created_at)}
                    {t.expires_at ? ` · 过期 ${formatTs(t.expires_at)}` : " · 长期有效"}
                    {t.last_used_at ? ` · 最近使用 ${formatTs(t.last_used_at)}` : ""}
                  </div>
                </div>
                {!revoked && (
                  <button
                    type="button"
                    className="btn btn-sm btn-danger"
                    onClick={() => void handleRevokeToken(t.id)}
                  >
                    吊销
                  </button>
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

export interface KeyProxyStatusPanelProps {
  client: OpenMirasimClient;
  revision?: number;
}

export function KeyProxyStatusPanel({
  client,
  revision = 0,
}: KeyProxyStatusPanelProps) {
  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [loading, setLoading] = useState(false);

  const loadProviders = useCallback(async () => {
    setLoading(true);
    try {
      const list = await client.listProviders().catch(() => []);
      setProviders(list);
    } finally {
      setLoading(false);
    }
  }, [client]);

  useEffect(() => {
    void loadProviders();
  }, [loadProviders, revision]);

  return (
    <div className="inline-register-box" id="keyproxy-status-panel">
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          flexWrap: "wrap",
        }}
      >
        <div>
          <div style={{ fontWeight: 600, fontSize: 13 }}>
            宿主机密钥代理（KeyProxy）
          </div>
          <div className="team-row-sub">
            真实上游 API Key / OAuth 凭据仅保留在宿主机代理进程中，沙箱内仅持有短期 ost_ 会话令牌。
            支持通过模型订阅池导入 Claude Code (cc)、Codex 及 OpenAI / Anthropic 兼容 API。
          </div>
        </div>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
          {providers.length === 0 ? (
            <span className="chip">{loading ? "读取中…" : "未启用宿主机代理"}</span>
          ) : (
            providers.map((p) => (
              <span key={p.id} className="chip ok">
                {p.id} ({p.kind})
              </span>
            ))
          )}
          <button
            type="button"
            className="icon-btn"
            onClick={() => void loadProviders()}
            disabled={loading}
            aria-label="刷新密钥代理状态"
          >
            <RefreshCw size={13} className={loading ? "spin" : undefined} />
          </button>
        </div>
      </div>
    </div>
  );
}

export interface PushNotificationPanelProps {
  client: OpenMirasimClient;
  pushEnabled?: boolean;
  onPushStateChanged?: (enabled: boolean) => void;
  revision?: number;
}

export function PushNotificationPanel({
  client,
  pushEnabled: externalPushEnabled,
  onPushStateChanged,
  revision = 0,
}: PushNotificationPanelProps) {
  const [pushCfg, setPushCfg] = useState<PushConfigResponse | null>(null);
  const [internalPushEnabled, setInternalPushEnabled] = useState(readPushPreference);
  const [pushNote, setPushNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const pushEnabled =
    typeof externalPushEnabled === "boolean"
      ? externalPushEnabled
      : internalPushEnabled;

  const loadConfig = useCallback(async () => {
    const cfg = await client.getPushConfig().catch(() => null);
    setPushCfg(cfg);
  }, [client]);

  useEffect(() => {
    void loadConfig();
  }, [loadConfig, revision]);

  const handleTogglePush = async () => {
    setBusy(true);
    setPushNote(null);
    try {
      if (pushEnabled) {
        const res = await disableApprovalPush(client);
        setInternalPushEnabled(false);
        onPushStateChanged?.(false);
        setPushNote(res.detail);
        await loadConfig();
        return;
      }
      const res = await enableApprovalPush(client);
      setInternalPushEnabled(res.ok);
      onPushStateChanged?.(res.ok);
      setPushNote(res.detail);
      await loadConfig();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="inline-register-box">
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          flexWrap: "wrap",
        }}
      >
        <div>
          <div style={{ fontWeight: 600, fontSize: 13 }}>
            PWA 审批推送提醒（Web Push）
          </div>
          <div className="team-row-sub">
            已注册设备订阅：{pushCfg?.subscription_count ?? 0} 个
            {pushCfg?.vapid_public_key
              ? " · VAPID 已配置"
              : " · Service Worker 本地通知就绪"}
          </div>
        </div>
        <button
          type="button"
          id="enable-push-btn"
          className={`btn btn-sm ${pushEnabled ? "" : "btn-primary"}`}
          disabled={busy}
          onClick={() => void handleTogglePush()}
        >
          <Bell size={13} />
          <span>{pushEnabled ? "关闭审批提醒" : "启用审批提醒"}</span>
        </button>
      </div>
      {pushNote && (
        <div style={{ fontSize: 12, color: "var(--accent-text)", marginTop: 6 }}>
          {pushNote}
        </div>
      )}
    </div>
  );
}

export interface TeamAuditLogPanelProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  revision?: number;
}

export function TeamAuditLogPanel({
  client,
  principal,
  revision = 0,
}: TeamAuditLogPanelProps) {
  const myRole: Role = principal?.role ?? "viewer";
  const canViewAudit = roleCan(myRole, "view_audit");

  const [auditEntries, setAuditEntries] = useState<AuditEntry[]>([]);
  const [auditFilter, setAuditFilter] = useState("");
  const [debouncedAuditFilter, setDebouncedAuditFilter] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const t = window.setTimeout(() => setDebouncedAuditFilter(auditFilter), 250);
    return () => window.clearTimeout(t);
  }, [auditFilter]);

  const loadAudit = useCallback(async () => {
    if (!canViewAudit) {
      setAuditEntries([]);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const entries = await client.listAudit(debouncedAuditFilter || undefined, 80);
      setAuditEntries(entries);
    } catch (err) {
      setError(err instanceof Error ? err.message : "加载审计日志失败");
    } finally {
      setLoading(false);
    }
  }, [client, canViewAudit, debouncedAuditFilter]);

  useEffect(() => {
    void loadAudit();
  }, [loadAudit, revision]);

  if (!canViewAudit) {
    return (
      <div style={{ color: "var(--text-muted)", fontSize: 12.5 }}>
        审计日志仅对 Admin / Owner 角色可见。
      </div>
    );
  }

  return (
    <div>
      {error && (
        <div className="error-banner" role="alert" style={{ marginBottom: 10 }}>
          <span>{error}</span>
        </div>
      )}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          marginBottom: 8,
          gap: 8,
          flexWrap: "wrap",
        }}
      >
        <strong style={{ fontSize: 13 }}>空间安全审计日志</strong>
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <input
            className="input"
            style={{ width: 220 }}
            type="search"
            placeholder="按 target ID 过滤…"
            value={auditFilter}
            onChange={(e) => setAuditFilter(e.target.value)}
          />
          <button
            type="button"
            className="icon-btn"
            onClick={() => void loadAudit()}
            disabled={loading}
            aria-label="刷新审计日志"
          >
            <RefreshCw size={13} className={loading ? "spin" : undefined} />
          </button>
        </div>
      </div>
      <div className="team-list" id="audit-log-list">
        {auditEntries.length === 0 ? (
          <div style={{ color: "var(--text-muted)", fontSize: 12.5 }}>
            {loading ? "正在加载审计记录…" : "暂无审计记录。"}
          </div>
        ) : (
          auditEntries.map((entry) => (
            <div key={entry.id} className="team-row">
              <div className="team-row-main">
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  <span className="chip">{entry.action}</span>
                  {entry.target && (
                    <code style={{ fontSize: 11.5 }}>{entry.target}</code>
                  )}
                </div>
                <div className="team-row-sub">
                  {formatTs(entry.ts)}
                  {entry.actor ? ` · actor=${entry.actor}` : " · server"}
                </div>
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}

export function TeamConsole({
  open,
  client,
  principal,
  onClose,
  onPushStateChanged,
  onSelfTokenRevoked,
  revision = 0,
}: TeamConsoleProps) {
  const [tab, setTab] = useState<TeamTab>("members");
  const [refreshTick, setRefreshTick] = useState(0);
  const [selectedMemberId, setSelectedMemberId] = useState<MemberId>("");
  const [activeMemberCount, setActiveMemberCount] = useState(0);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  const handleMembersLoaded = useCallback((list: MemberRecord[]) => {
    setActiveMemberCount(list.filter((m) => !m.disabled_at).length);
  }, []);

  const myRole: Role = principal?.role ?? "viewer";
  const canManageMembers = roleCan(myRole, "manage_members");

  if (!open) return null;

  const effectiveRevision = revision + refreshTick;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="team-console-title"
      onClick={onClose}
    >
      <div
        className="modal-card team-modal"
        id="team-console-modal"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Shield size={16} />
            <h2 id="team-console-title">团队权限 · 设备 Token · 安全审计</h2>
            {principal && (
              <span className="chip ok">
                {principal.display_name} · {ROLE_LABELS[principal.role]}
              </span>
            )}
          </div>
          <div style={{ display: "flex", gap: 4 }}>
            <button
              type="button"
              className="icon-btn"
              onClick={() => setRefreshTick((n) => n + 1)}
              aria-label="刷新"
            >
              <RefreshCw size={14} />
            </button>
            <button
              type="button"
              className="icon-btn"
              onClick={onClose}
              aria-label="关闭团队控制台"
            >
              <X size={16} />
            </button>
          </div>
        </div>

        <div className="drawer-tabs" style={{ marginBottom: 14 }}>
          <button
            type="button"
            id="tab-team-members"
            className={`drawer-tab ${tab === "members" ? "active" : ""}`}
            onClick={() => setTab("members")}
          >
            <Users size={13} />
            <span>
              成员 ({activeMemberCount}/{MAX_MEMBERS_PER_SPACE})
            </span>
          </button>
          {client.team && canManageMembers && (
            <button
              type="button"
              id="tab-team-invites"
              className={`drawer-tab ${tab === "invites" ? "active" : ""}`}
              onClick={() => setTab("invites")}
            >
              <Link2 size={13} />
              <span>成员邀请</span>
            </button>
          )}
          <button
            type="button"
            id="tab-team-tokens"
            className={`drawer-tab ${tab === "tokens" ? "active" : ""}`}
            onClick={() => setTab("tokens")}
          >
            <KeyRound size={13} />
            <span>设备 Token</span>
          </button>
          <button
            type="button"
            id="tab-team-security"
            className={`drawer-tab ${tab === "security" ? "active" : ""}`}
            onClick={() => setTab("security")}
          >
            <ScrollText size={13} />
            <span>密钥代理 · 推送 · 审计</span>
          </button>
        </div>

        <div className="team-console-body">
          {tab === "invites" && client.team && canManageMembers && (
            <TeamInvitations
              api={client.team}
              serverUrl={client.serverUrl}
              role={myRole}
              revision={effectiveRevision}
            />
          )}

          {tab === "members" && (
            <TeamMembersPanel
              client={client}
              principal={principal}
              revision={effectiveRevision}
              onMembersLoaded={handleMembersLoaded}
              onOpenMemberTokens={(memberId) => {
                setSelectedMemberId(memberId);
                setTab("tokens");
              }}
            />
          )}

          {tab === "tokens" && (
            <TeamTokensPanel
              client={client}
              principal={principal}
              initialMemberId={selectedMemberId || principal?.member_id}
              revision={effectiveRevision}
              onSelfTokenRevoked={() => {
                onClose();
                onSelfTokenRevoked?.();
              }}
            />
          )}

          {tab === "security" && (
            <div className="drawer-section" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <KeyProxyStatusPanel client={client} revision={effectiveRevision} />
              <PushNotificationPanel
                client={client}
                onPushStateChanged={onPushStateChanged}
                revision={effectiveRevision}
              />
              <TeamAuditLogPanel
                client={client}
                principal={principal}
                revision={effectiveRevision}
              />
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
