import {
  Bot,
  Building2,
  ChartNoAxesColumnIncreasing,
  KeyRound,
  Layers3,
  Link2,
  LogOut,
  Palette,
  Plug,
  ScrollText,
  Settings2,
  Shield,
  SlidersHorizontal,
  UserCircle2,
  Users,
  X,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { HubConsoleContent } from "../components/HubConsole";
import {
  ROLE_LABELS,
  TeamAuditLogPanel,
  TeamMembersPanel,
  TeamTokensPanel,
} from "../components/TeamConsole";
import { TeamInvitations } from "../components/TeamInvitations";
import UsagePlans from "../components/UsagePlans";
import type { DesktopCapabilities } from "../desktop/tauriBridge";
import type { OpenMirasimClient } from "../protocol/client";
import {
  roleCan,
  type ConnectionState,
  type HarnessDescriptor,
  type MemberId,
  type Principal,
  type Role,
  type ServerInfo,
  type WorkspaceSummary,
} from "../protocol/types";
import "../styles/settings.css";
import { AgentsSettingsPanel } from "./AgentsSettingsPanel";
import { AppearanceSettingsPanel } from "./AppearanceSettingsPanel";
import { LocalServerSettingsPanel } from "./LocalServerSettingsPanel";
import { ModelsSettingsPanel } from "./ModelsSettingsPanel";
import {
  SETTINGS_SECTION_GROUPS,
  SETTINGS_SECTIONS,
  loadLanguagePreference,
  saveLanguagePreference,
} from "./settingsPrefs";
import type { AppLanguage, RailPreferences, SettingsSectionId } from "./types";
import { WorkspacesSettingsPanel } from "./WorkspacesSettingsPanel";

export interface SettingsModalProps {
  open: boolean;
  activeSection: SettingsSectionId;
  onSelectSection: (section: SettingsSectionId) => void;
  onClose: () => void;
  client: OpenMirasimClient;
  principal: Principal | null;
  serverInfo: ServerInfo | null;
  connectionState?: ConnectionState;
  harnesses: HarnessDescriptor[];
  workspaces: WorkspaceSummary[];
  onRegisterWorkspace?: (name: string, repoPath: string) => Promise<WorkspaceSummary>;
  onWorkspacesChanged?: (workspaces: WorkspaceSummary[]) => void;
  themeChoice: "dark" | "light" | null;
  resolvedTheme: "dark" | "light";
  onChangeTheme: (choice: "dark" | "light" | null) => void;
  railPrefs: RailPreferences;
  onChangeRailPrefs: (next: RailPreferences) => void;
  onResetRailPrefs?: () => void;
  language?: AppLanguage;
  onChangeLanguage?: (lang: AppLanguage) => void;
  pushEnabled?: boolean;
  onPushStateChanged?: (enabled: boolean) => void;
  desktopCapabilities?: DesktopCapabilities | null;
  onCloseToTrayChanged?: (enabled: boolean) => void;
  onConnectLocal?: (serverUrl: string, token: string) => Promise<void>;
  onServerVersionUpdated?: (serverVersion: string) => void;
  onOpenAssistantChat?: (assistantId: string) => void;
  onDisconnect?: () => void;
  onSelfTokenRevoked?: () => void;
  revision?: number;
  clientVersion?: string;
}

const SECTION_ICONS: Record<SettingsSectionId, typeof UserCircle2> = {
  account: Shield,
  space: Building2,
  agents: Bot,
  models: Layers3,
  plugins: Plug,
  usage: ChartNoAxesColumnIncreasing,
  appearance: Palette,
  app: Settings2,
};

const ROLE_ZH: Record<Role, string> = {
  owner: "所有者",
  admin: "管理员",
  member: "成员",
  viewer: "观察者",
};

type SpaceSubTab = "members" | "invites" | "workspaces";

export function SettingsModal({
  open,
  activeSection,
  onSelectSection,
  onClose,
  client,
  principal,
  serverInfo,
  connectionState,
  harnesses,
  workspaces,
  onRegisterWorkspace,
  onWorkspacesChanged,
  themeChoice,
  resolvedTheme,
  onChangeTheme,
  railPrefs,
  onChangeRailPrefs,
  onResetRailPrefs,
  language: externalLanguage,
  onChangeLanguage: externalOnChangeLanguage,
  pushEnabled,
  onPushStateChanged,
  desktopCapabilities,
  onCloseToTrayChanged,
  onConnectLocal,
  onServerVersionUpdated,
  onOpenAssistantChat,
  onDisconnect,
  onSelfTokenRevoked,
  revision = 0,
  clientVersion = "0.1.0",
}: SettingsModalProps) {
  const [internalLanguage, setInternalLanguage] = useState<AppLanguage>(
    loadLanguagePreference
  );
  const [spaceSubTab, setSpaceSubTab] = useState<SpaceSubTab>("members");
  const [tokenTargetMemberId, setTokenTargetMemberId] = useState<MemberId | undefined>(
    undefined
  );

  const language = externalLanguage ?? internalLanguage;
  const handleChangeLanguage = (next: AppLanguage) => {
    saveLanguagePreference(next);
    setInternalLanguage(next);
    externalOnChangeLanguage?.(next);
  };

  useEffect(() => {
    if (!open) {
      setTokenTargetMemberId(undefined);
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  const activeMeta = useMemo(
    () =>
      SETTINGS_SECTIONS.find((s) => s.id === activeSection) ?? SETTINGS_SECTIONS[0],
    [activeSection]
  );

  const role: Role = principal?.role ?? "viewer";
  const canManageMembers = roleCan(role, "manage_members");

  useEffect(() => {
    if (spaceSubTab === "invites" && (!client.team || !canManageMembers)) {
      setSpaceSubTab("members");
    }
  }, [spaceSubTab, client.team, canManageMembers]);

  if (!open) return null;

  const displayName = principal?.display_name || "当前成员";
  const avatarInitial = Array.from(displayName.trim())[0]?.toUpperCase() || "U";

  return (
    <div
      className="settings-backdrop modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="settings-modal-title"
      onClick={onClose}
    >
      <div
        id="settings-modal"
        className="settings-modal"
        data-settings-section={activeSection}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Left categorized navigation sidebar (collapses to top horizontal tabs on mobile) */}
        <aside className="settings-nav" aria-label="设置分类">
          <div className="settings-nav-brand">
            <SlidersHorizontal size={15} />
            <span>设置</span>
          </div>

          <nav className="settings-nav-groups">
            {SETTINGS_SECTION_GROUPS.map((group) => {
              const sections = SETTINGS_SECTIONS.filter((s) => s.group === group.id);
              return (
                <div key={group.id} className="settings-nav-group">
                  <div className="settings-nav-group-title">{group.label}</div>
                  <div className="settings-nav-list">
                    {sections.map((section) => {
                      const Icon = SECTION_ICONS[section.id];
                      const active = section.id === activeSection;
                      return (
                        <button
                          key={section.id}
                          type="button"
                          id={`settings-nav-${section.id}`}
                          className={`settings-nav-item ${active ? "active" : ""}`}
                          aria-current={active ? "page" : undefined}
                          onClick={() => {
                            if (section.id === "account") {
                              setTokenTargetMemberId(undefined);
                            }
                            onSelectSection(section.id);
                          }}
                        >
                          <Icon size={15} />
                          <span>{section.label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              );
            })}
          </nav>

          {onDisconnect && (
            <div className="settings-nav-footer">
              <button
                type="button"
                className="settings-nav-item settings-nav-danger"
                onClick={() => {
                  onClose();
                  onDisconnect();
                }}
              >
                <LogOut size={15} />
                <span>退出登录</span>
              </button>
            </div>
          )}
        </aside>

        {/* Right scrollable content pane */}
        <section className="settings-main">
          <header className="settings-header">
            <div className="settings-header-text">
              <h2 id="settings-modal-title">{activeMeta.label}</h2>
              <p>{activeMeta.description}</p>
            </div>
            <button
              type="button"
              id="settings-close-btn"
              className="icon-btn settings-close-btn"
              onClick={onClose}
              aria-label="关闭设置"
            >
              <X size={17} />
            </button>
          </header>

          <div className="settings-content">
            {/* 1. Account & Security */}
            {activeSection === "account" && (
              <div className="settings-section-stack" id="settings-account-panel">
                <div className="settings-card">
                  <div className="settings-profile-summary">
                    <div className="settings-profile-avatar" aria-hidden="true">
                      {avatarInitial}
                    </div>
                    <div className="settings-profile-meta">
                      <div className="settings-profile-name-row">
                        <strong>{displayName}</strong>
                        {principal && (
                          <span className={`chip ${principal.role === "owner" ? "ok" : ""}`}>
                            {ROLE_ZH[principal.role]} · {ROLE_LABELS[principal.role]}
                          </span>
                        )}
                      </div>
                      <div className="settings-profile-sub">
                        <span>空间：{serverInfo?.spaceLabel || "OpenMirasim"}</span>
                        <span>·</span>
                        <code className="input-mono">{client.serverUrl || "Mock"}</code>
                      </div>
                      {principal && (
                        <div className="settings-profile-sub">
                          <span>成员 ID：{principal.member_id}</span>
                          {principal.token_id && (
                            <>
                              <span>·</span>
                              <span>当前 Token：{principal.token_id}</span>
                            </>
                          )}
                        </div>
                      )}
                    </div>
                    {onDisconnect && (
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        onClick={() => {
                          onClose();
                          onDisconnect();
                        }}
                      >
                        <LogOut size={13} />
                        <span>退出登录</span>
                      </button>
                    )}
                  </div>
                </div>

                <div className="settings-card">
                  <div className="settings-card-head">
                    <div>
                      <h3 className="settings-card-title">
                        <KeyRound size={15} />
                        <span>设备 Token 管理</span>
                      </h3>
                      <p className="settings-card-desc">
                        签发或吊销用于桌面端、移动端 PWA、CLI 工具接入本空间的个人设备令牌。
                      </p>
                    </div>
                  </div>
                  <TeamTokensPanel
                    client={client}
                    principal={principal}
                    initialMemberId={tokenTargetMemberId ?? principal?.member_id}
                    revision={revision}
                    onSelfTokenRevoked={() => {
                      onClose();
                      onSelfTokenRevoked?.();
                    }}
                  />
                </div>

                <div className="settings-card">
                  <div className="settings-card-head">
                    <div>
                      <h3 className="settings-card-title">
                        <ScrollText size={15} />
                        <span>空间安全审计日志</span>
                      </h3>
                      <p className="settings-card-desc">
                        追踪成员变更、设备 Token 签发吊销及关键管理操作记录。
                      </p>
                    </div>
                  </div>
                  <TeamAuditLogPanel
                    client={client}
                    principal={principal}
                    revision={revision}
                  />
                </div>
              </div>
            )}

            {/* 2. Space Settings */}
            {activeSection === "space" && (
              <div className="settings-section-stack" id="settings-space-panel">
                <div className="settings-card">
                  <div className="settings-space-banner">
                    <div className="settings-space-icon" aria-hidden="true">
                      <Building2 size={18} />
                    </div>
                    <div className="settings-profile-meta">
                      <div className="settings-profile-name-row">
                        <strong>{serverInfo?.spaceLabel || "当前空间"}</strong>
                        {principal && (
                          <span className="chip ok">{ROLE_ZH[principal.role]}</span>
                        )}
                      </div>
                      <div className="settings-profile-sub">
                        <code className="input-mono">{client.serverUrl || "本地 Mock"}</code>
                        {principal?.space_id && (
                          <>
                            <span>·</span>
                            <span>Space ID: {principal.space_id}</span>
                          </>
                        )}
                      </div>
                    </div>
                  </div>
                </div>

                <div className="drawer-tabs" role="tablist">
                  <button
                    type="button"
                    role="tab"
                    id="settings-space-tab-members"
                    aria-selected={spaceSubTab === "members"}
                    className={`drawer-tab ${spaceSubTab === "members" ? "active" : ""}`}
                    onClick={() => setSpaceSubTab("members")}
                  >
                    <Users size={13} />
                    <span>成员与权限</span>
                  </button>
                  {client.team && canManageMembers && (
                    <button
                      type="button"
                      role="tab"
                      id="settings-space-tab-invites"
                      aria-selected={spaceSubTab === "invites"}
                      className={`drawer-tab ${spaceSubTab === "invites" ? "active" : ""}`}
                      onClick={() => setSpaceSubTab("invites")}
                    >
                      <Link2 size={13} />
                      <span>成员邀请</span>
                    </button>
                  )}
                  <button
                    type="button"
                    role="tab"
                    id="settings-space-tab-workspaces"
                    aria-selected={spaceSubTab === "workspaces"}
                    className={`drawer-tab ${spaceSubTab === "workspaces" ? "active" : ""}`}
                    onClick={() => setSpaceSubTab("workspaces")}
                  >
                    <Building2 size={13} />
                    <span>Git 工作区 ({workspaces.length})</span>
                  </button>
                </div>

                {spaceSubTab === "members" && (
                  <div className="settings-card">
                    <TeamMembersPanel
                      client={client}
                      principal={principal}
                      revision={revision}
                      onOpenMemberTokens={(memberId) => {
                        setTokenTargetMemberId(memberId);
                        onSelectSection("account");
                      }}
                    />
                  </div>
                )}

                {spaceSubTab === "invites" && client.team && canManageMembers && (
                  <div className="settings-card">
                    <TeamInvitations
                      api={client.team}
                      serverUrl={client.serverUrl}
                      role={role}
                      revision={revision}
                    />
                  </div>
                )}

                {spaceSubTab === "workspaces" && (
                  <WorkspacesSettingsPanel
                    client={client}
                    principal={principal}
                    workspaces={workspaces}
                    onRegisterWorkspace={onRegisterWorkspace}
                    onWorkspacesChanged={onWorkspacesChanged}
                    revision={revision}
                  />
                )}
              </div>
            )}

            {/* 3. Agents */}
            {activeSection === "agents" && (
              <AgentsSettingsPanel
                client={client}
                principal={principal}
                harnesses={harnesses}
                workspaces={workspaces}
                onOpenAssistantChat={
                  onOpenAssistantChat
                    ? (assistantId) => {
                        onClose();
                        onOpenAssistantChat(assistantId);
                      }
                    : undefined
                }
                revision={revision}
              />
            )}

            {/* 4. Models */}
            {activeSection === "models" && (
              <ModelsSettingsPanel
                client={client}
                principal={principal}
                revision={revision}
              />
            )}

            {/* 5. Plugins (MCP Hub & Skills) */}
            {activeSection === "plugins" && (
              <div className="settings-card" id="settings-plugins-panel">
                <HubConsoleContent
                  client={client}
                  principal={principal}
                  workspaces={workspaces}
                  active={open && activeSection === "plugins"}
                  revision={revision}
                  showRefreshButton={true}
                />
              </div>
            )}

            {/* 6. Usage */}
            {activeSection === "usage" && (
              <div className="settings-section-stack" id="settings-usage-panel">
                {client.team ? (
                  <UsagePlans
                    api={client.team}
                    principal={principal ?? undefined}
                    revision={revision}
                    hideSubscriptionPools={true}
                    onOpenModelsSettings={() => onSelectSection("models")}
                  />
                ) : (
                  <div className="settings-card">
                    <div className="settings-empty-box">
                      当前连接未启用共享额度账本（仅在连接完整 `om-server` 协作空间时可用）。
                    </div>
                  </div>
                )}
              </div>
            )}

            {/* 7. Appearance & Language */}
            {activeSection === "appearance" && (
              <AppearanceSettingsPanel
                themeChoice={themeChoice}
                resolvedTheme={resolvedTheme}
                onChangeTheme={onChangeTheme}
                language={language}
                onChangeLanguage={handleChangeLanguage}
                railPrefs={railPrefs}
                onChangeRailPrefs={onChangeRailPrefs}
                onResetRailPrefs={onResetRailPrefs}
              />
            )}

            {/* 8. App & Updates */}
            {activeSection === "app" && (
              <LocalServerSettingsPanel
                client={client}
                principal={principal}
                serverInfo={serverInfo}
                connectionState={connectionState}
                desktopCapabilities={desktopCapabilities}
                onCloseToTrayChanged={onCloseToTrayChanged}
                pushEnabled={pushEnabled}
                onPushStateChanged={onPushStateChanged}
                onConnectLocal={onConnectLocal}
                onServerVersionUpdated={onServerVersionUpdated}
                clientVersion={clientVersion}
                revision={revision}
              />
            )}
          </div>
        </section>
      </div>
    </div>
  );
}
