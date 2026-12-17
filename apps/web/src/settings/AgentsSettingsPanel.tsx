import { Bot, Cable, Cpu, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { ExternalAgents } from "../components/ExternalAgents";
import { TeamAssistants } from "../components/TeamAssistants";
import type { OpenMirasimClient } from "../protocol/client";
import type { TeamOverview } from "../protocol/teamClient";
import {
  describeHarness,
  roleCan,
  type HarnessDescriptor,
  type Principal,
  type Role,
  type WorkspaceSummary,
} from "../protocol/types";

export interface AgentsSettingsPanelProps {
  client: OpenMirasimClient;
  principal: Principal | null;
  harnesses: HarnessDescriptor[];
  workspaces: WorkspaceSummary[];
  onOpenAssistantChat?: (assistantId: string) => void;
  revision?: number;
}

type AgentsSubTab = "assistants" | "external" | "harnesses";

export function AgentsSettingsPanel({
  client,
  principal,
  harnesses,
  workspaces,
  onOpenAssistantChat,
  revision = 0,
}: AgentsSettingsPanelProps) {
  const [subTab, setSubTab] = useState<AgentsSubTab>(
    client.team ? "assistants" : "harnesses"
  );
  const [overview, setOverview] = useState<TeamOverview | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [manualTick, setManualTick] = useState(0);

  const role: Role = principal?.role ?? "viewer";
  const canManage = roleCan(role, "manage_members");
  const canWrite = roleCan(role, "prompt_session");

  const refresh = useCallback(() => {
    setManualTick((n) => n + 1);
  }, []);

  useEffect(() => {
    if (!client.team) {
      setOverview(null);
      return;
    }
    const controller = new AbortController();
    setLoading(true);
    setError(null);
    client.team
      .overview(controller.signal)
      .then((data) => {
        if (!controller.signal.aborted) {
          setOverview(data);
        }
      })
      .catch((err) => {
        if (!controller.signal.aborted) {
          setError(err instanceof Error ? err.message : "读取智能体配置失败");
        }
      })
      .finally(() => {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      });
    return () => controller.abort();
  }, [client.team, revision, manualTick]);

  const handleOpenChat = useCallback(
    (assistantId: string) => {
      onOpenAssistantChat?.(assistantId);
    },
    [onOpenAssistantChat]
  );

  return (
    <div className="settings-section-stack" id="settings-agents-panel">
      <div className="settings-subtab-bar">
        <div className="drawer-tabs" role="tablist">
          {client.team && (
            <>
              <button
                type="button"
                role="tab"
                id="settings-agents-tab-assistants"
                aria-selected={subTab === "assistants"}
                className={`drawer-tab ${subTab === "assistants" ? "active" : ""}`}
                onClick={() => setSubTab("assistants")}
              >
                <Bot size={13} />
                <span>空间助手{overview ? ` (${overview.assistants.length})` : ""}</span>
              </button>
              <button
                type="button"
                role="tab"
                id="settings-agents-tab-external"
                aria-selected={subTab === "external"}
                className={`drawer-tab ${subTab === "external" ? "active" : ""}`}
                onClick={() => setSubTab("external")}
              >
                <Cable size={13} />
                <span>外部 Agent 共享</span>
              </button>
            </>
          )}
          <button
            type="button"
            role="tab"
            id="settings-agents-tab-harnesses"
            aria-selected={subTab === "harnesses"}
            className={`drawer-tab ${subTab === "harnesses" ? "active" : ""}`}
            onClick={() => setSubTab("harnesses")}
          >
            <Cpu size={13} />
            <span>可用执行工具 ({harnesses.length})</span>
          </button>
        </div>

        {client.team && (
          <button
            type="button"
            className="btn btn-sm"
            onClick={refresh}
            disabled={loading}
          >
            <RefreshCw size={13} className={loading ? "spin" : undefined} />
            <span>刷新</span>
          </button>
        )}
      </div>

      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
        </div>
      )}

      {subTab === "assistants" && client.team && (
        <div className="settings-card">
          {overview ? (
            <TeamAssistants
              api={client.team}
              space={overview}
              manage={canManage}
              canWrite={Boolean(canWrite && onOpenAssistantChat)}
              harnesses={harnesses}
              workspaces={workspaces}
              refresh={refresh}
              openChat={handleOpenChat}
            />
          ) : (
            <div className="settings-empty-box">
              {loading ? "正在加载空间助手与协调配置…" : "未能读取空间助手配置。"}
            </div>
          )}
        </div>
      )}

      {subTab === "external" && client.team && (
        <div className="settings-card">
          {overview ? (
            <ExternalAgents
              api={client.team}
              serverUrl={client.serverUrl}
              harnesses={harnesses}
              assistants={overview.assistants}
              manage={canManage}
              onManageAssistants={() => setSubTab("assistants")}
            />
          ) : (
            <div className="settings-empty-box">
              {loading ? "正在加载外部 Agent 共享…" : "未能读取外部 Agent 配置。"}
            </div>
          )}
        </div>
      )}

      {subTab === "harnesses" && (
        <div className="settings-card">
          <div className="settings-card-head">
            <div>
              <h3 className="settings-card-title">
                <Cpu size={15} />
                <span>宿主机已注册 Agent Harness</span>
              </h3>
              <p className="settings-card-desc">
                以下执行引擎由当前服务端提供，可用于新建会话或绑定为空间助手。
              </p>
            </div>
          </div>

          {harnesses.length === 0 ? (
            <div className="settings-empty-box">当前服务端尚未报告可用的 Agent Harness。</div>
          ) : (
            <div className="team-list">
              {harnesses.map((raw) => {
                const desc = describeHarness(raw);
                return (
                  <div key={raw.id} className="team-row">
                    <div className="team-row-main">
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <strong>{desc.label}</strong>
                        <span className="chip">{desc.protocol.toUpperCase()}</span>
                        {raw.source === "external_acp" && (
                          <span className="chip warn">外部 ACP</span>
                        )}
                        {desc.capabilities.native_approval && (
                          <span className="chip ok">原生审批</span>
                        )}
                        {desc.capabilities.steer && <span className="chip">Steer</span>}
                        {desc.capabilities.resume && <span className="chip">Resume</span>}
                        {desc.capabilities.remote_screen && (
                          <span className="chip warn">远程接管</span>
                        )}
                      </div>
                      <div className="team-row-sub">
                        ID: <code className="input-mono">{raw.id}</code>
                        {raw.description ? ` · ${raw.description}` : ""}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
