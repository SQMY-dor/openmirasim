import { FolderGit2, GitBranch, Plus, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState, type FormEvent } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import { roleCan, type Principal, type Role, type WorkspaceSummary } from "../protocol/types";

export interface WorkspacesSettingsPanelProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  workspaces: WorkspaceSummary[];
  onRegisterWorkspace?: (name: string, repoPath: string) => Promise<WorkspaceSummary>;
  onWorkspacesChanged?: (workspaces: WorkspaceSummary[]) => void;
  revision?: number;
}

function formatTs(ts: number): string {
  try {
    return new Date(ts).toLocaleString("zh-CN");
  } catch {
    return String(ts);
  }
}

export function WorkspacesSettingsPanel({
  client,
  principal,
  workspaces: propWorkspaces,
  onRegisterWorkspace,
  onWorkspacesChanged,
  revision = 0,
}: WorkspacesSettingsPanelProps) {
  const [items, setItems] = useState<WorkspaceSummary[]>(propWorkspaces);
  const [loading, setLoading] = useState(false);
  const [registering, setRegistering] = useState(false);
  const [name, setName] = useState("");
  const [repoPath, setRepoPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const role: Role = principal?.role ?? "viewer";
  const canManageWorkspaces = roleCan(role, "manage_workspaces");

  useEffect(() => {
    setItems(propWorkspaces);
  }, [propWorkspaces]);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const list = await client.listWorkspaces();
      setItems(list);
      onWorkspacesChanged?.(list);
    } catch (err) {
      setError(err instanceof Error ? err.message : "加载工作区列表失败");
    } finally {
      setLoading(false);
    }
  }, [client, onWorkspacesChanged]);

  useEffect(() => {
    if (revision > 0) {
      void refresh();
    }
  }, [revision, refresh]);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const trimmedName = name.trim();
    const trimmedPath = repoPath.trim();
    if (!trimmedName || !trimmedPath) return;

    setRegistering(true);
    setError(null);
    setNotice(null);
    try {
      const created = onRegisterWorkspace
        ? await onRegisterWorkspace(trimmedName, trimmedPath)
        : await client.registerWorkspace(trimmedName, trimmedPath);
      setName("");
      setRepoPath("");
      setNotice(`已注册工作区「${created.name}」（默认分支 ${created.default_branch}）`);
      const next = await client.listWorkspaces().catch(() => [
        ...items.filter((w) => w.id !== created.id),
        created,
      ]);
      setItems(next);
      onWorkspacesChanged?.(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : "注册 Git 工作区失败");
    } finally {
      setRegistering(false);
    }
  };

  return (
    <div className="settings-section-stack" id="settings-workspaces-panel">
      <div className="settings-card">
        <div className="settings-card-head">
          <div>
            <h3 className="settings-card-title">
              <FolderGit2 size={15} />
              <span>已注册 Git 工作区（{items.length}）</span>
            </h3>
            <p className="settings-card-desc">
              绑定宿主机 Git 仓库后，新建 Agent 会话与空间助手可自动使用隔离 Worktree 并行开发。
            </p>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void refresh()}
            disabled={loading}
          >
            <RefreshCw size={13} className={loading ? "spin" : undefined} />
            <span>刷新</span>
          </button>
        </div>

        {error && (
          <div className="error-banner" role="alert">
            <span>{error}</span>
          </div>
        )}
        {notice && (
          <div className="settings-notice-banner" role="status">
            <span>{notice}</span>
          </div>
        )}

        {canManageWorkspaces && (
          <form className="settings-inline-form" onSubmit={(e) => void handleSubmit(e)}>
            <div className="settings-form-grid">
              <label className="settings-field">
                <span>工作区名称</span>
                <input
                  id="settings-register-ws-name"
                  className="input"
                  type="text"
                  placeholder="例如：openmirasim"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  required
                />
              </label>
              <label className="settings-field">
                <span>宿主机仓库绝对路径</span>
                <input
                  id="settings-register-ws-path"
                  className="input input-mono"
                  type="text"
                  placeholder="例如：D:\projects\app 或 /srv/repos/app"
                  value={repoPath}
                  onChange={(e) => setRepoPath(e.target.value)}
                  required
                />
              </label>
            </div>
            <div className="settings-form-actions">
              <button
                type="submit"
                id="settings-confirm-register-ws-btn"
                className="btn btn-primary btn-sm"
                disabled={registering || !name.trim() || !repoPath.trim()}
              >
                <Plus size={13} />
                <span>{registering ? "注册中…" : "注册 Git 工作区"}</span>
              </button>
            </div>
          </form>
        )}

        {items.length === 0 ? (
          <div className="settings-empty-box">
            {canManageWorkspaces
              ? "尚未注册任何 Git 工作区。填写上方仓库名称与绝对路径即可注册。"
              : "当前空间暂无已注册的 Git 工作区（需要 Admin / Owner 权限注册）。"}
          </div>
        ) : (
          <div className="team-list" id="settings-workspaces-list">
            {items.map((ws) => (
              <div key={ws.id} className="team-row" data-workspace-id={ws.id}>
                <div className="team-row-main">
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    <strong>{ws.name}</strong>
                    <span className="chip ok">
                      <GitBranch size={11} style={{ marginRight: 3, verticalAlign: "-1px" }} />
                      {ws.default_branch}
                    </span>
                  </div>
                  <div className="team-row-sub">
                    <code className="input-mono">{ws.repo_path}</code>
                  </div>
                  <div className="team-row-sub">
                    ID: {ws.id} · 注册于 {formatTs(ws.created_at)}
                  </div>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
