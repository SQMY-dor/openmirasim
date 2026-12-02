import { ArrowLeft, Columns2, Expand, Menu, PanelLeft, Pin, Rows2, X } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import type { SessionProjection } from "../protocol/reducer";
import { roleCan, type ConnectionState, type Principal, type SessionStatus, type SessionSummary } from "../protocol/types";
import { Composer } from "./Composer";
import { sessionDraft } from "./sessionDraft";
import { subscribeSessionFeed } from "./sessionFeed";
import { useSessionAccess } from "./SessionSharing";
import { SessionStream } from "./SessionStream";
import { sessionDisplayTitle } from "./Sidebar";
import { MAX_SPLIT_PANES, readSplitLayout, saveSplitLayout, visibleSplitSessions } from "./splitLayout";
import "./split-workbench.css";

interface PaneFeed {
  projection: SessionProjection | null;
  connection: ConnectionState;
  error: string | null;
  retry: () => void;
}

interface PaneAccess {
  canRead: boolean;
  canPrompt: boolean;
  canApprove: boolean;
  accessError: string;
  retryAccess: () => void;
}

interface PaneProps extends PaneFeed, PaneAccess {
  client: OpenMirasimClient;
  session: SessionSummary;
  onFocus: () => void;
  onRemove?: () => void;
}

const statusNames: Record<SessionStatus, string> = {
  starting: "启动中", idle: "空闲", running: "运行中",
  waiting_approval: "待审批", failed: "运行失败", closed: "已关闭",
};
const connectionNames: Record<ConnectionState, string> = {
  connecting: "正在连接", catching_up: "正在补齐消息", connected: "已同步",
  reconnecting: "正在重连", disconnected: "连接已断开", error: "连接失败",
};

function SessionPane({ client, session, projection, connection, error, retry,
  canRead, canPrompt, canApprove, accessError, retryAccess, onFocus, onRemove }: PaneProps) {
  const domId = useId();
  const [operationError, setOperationError] = useState("");
  const title = sessionDisplayTitle(session);
  const status = projection?.status ?? session.status;
  const ready = canRead && connection === "connected";
  const canWrite = ready && canPrompt && status !== "closed";
  const hasHistory = Boolean(projection?.items.length);
  const showHistory = canRead && connection !== "error" && (hasHistory || ready);
  const sessionId = session.id;

  async function perform(allowed: boolean, action: () => Promise<unknown>) {
    if (!allowed) return false;
    setOperationError("");
    try { await action(); return true; }
    catch (err) {
      setOperationError(err instanceof Error ? err.message : "操作失败，请重试。");
      return false;
    }
  }

  return <article className="split-pane" data-split-session={sessionId} aria-labelledby={domId}>
    <header className="split-pane-heading">
      <div className="split-pane-identity">
        <h2 id={domId} title={title}>{!onRemove && <Pin size={13} aria-label="已固定" />}{title}</h2>
        <div className="split-pane-status">
          <span>{session.config.harness_id}</span>
          {canRead && <><span className={'status-dot ' + status} /><span>{statusNames[status]}</span>
            <span className={ready ? "split-synced" : "split-offline"}>{connectionNames[connection]}</span></>}
        </div>
      </div>
      <div className="split-pane-actions">
        <button type="button" className="icon-btn" title="单独打开" aria-label={'单独打开 ' + title} onClick={onFocus}><Expand size={15} /></button>
        {onRemove && <button type="button" className="icon-btn" title="移出分屏" aria-label={'移出分屏 ' + title} onClick={onRemove}><X size={16} /></button>}
      </div>
    </header>
    {!canRead ? <div className="split-pane-message" role="status">
      {accessError ? <><span>暂时无法读取会话权限。{accessError}</span>
        <button className="btn btn-sm" onClick={retryAccess}>重新读取权限</button></> : "正在读取会话权限…"}
    </div> : <>
      {!ready && <div className="split-connection-note" role="status">
        <span>{connection === "reconnecting" ? "连接中断，正在自动重连并补齐消息。"
          : connection === "error" ? error || "无法连接到这个会话。"
          : connection === "disconnected" ? "会话已断开，可重新连接。"
          : connection === "catching_up" ? "正在补齐历史消息，完成后即可操作。" : "正在连接会话…"}</span>
        {(connection === "error" || connection === "disconnected") && <button type="button" className="btn btn-sm" onClick={retry}>重新连接</button>}
      </div>}
      {(operationError || (error && ready)) && <div className="error-banner split-error" role="alert">{operationError || error}</div>}
      {showHistory && hasHistory ? <SessionStream idPrefix={domId + "-"} harnessId={session.config.harness_id}
        items={projection!.items} canResolveApproval={canApprove && ready}
        onResolveApproval={async (id, decision) => { await perform(canApprove && ready, () => client.resolveApproval(id, decision)); }} />
        : <div className="split-pane-message">{ready ? (canPrompt ? "还没有消息，可以发送第一条指令。" : "此会话还没有消息。") : null}</div>}
      {status === "failed" && canPrompt && <div className="split-connection-note"><span>会话运行失败</span>
        <button className="btn btn-sm" disabled={!ready} onClick={() => void perform(canWrite, () => client.resumeSession(sessionId))}>恢复会话</button></div>}
      {canPrompt ? <Composer draft={sessionDraft(client, sessionId)} idPrefix={domId + "-"} textareaLabel={'发给 ' + title} status={status} disabled={!canWrite}
        queue={projection?.queue ?? []} queuePaused={projection?.queuePaused ?? false}
        onSend={(text, mode) => perform(canWrite, () => client.submitPrompt(sessionId, text, mode))}
        onCancel={async () => { await perform(canWrite, () => client.cancelSession(sessionId)); }}
        onWithdrawQueued={async id => { await perform(canWrite, () => client.withdrawQueued(sessionId, id)); }}
        onMoveQueued={async (id, position) => { await perform(canWrite, () => client.moveQueued(sessionId, id, position)); }}
        onResumeQueue={async () => { await perform(canWrite, () => client.resumeQueue(sessionId)); }} />
        : <div className="split-readonly">只读会话 · 可以查看实时消息</div>}
    </>}
  </article>;
}

function AdditionalPane({ client, session, principal, revision, onFocus, onRemove }: {
  client: OpenMirasimClient; session: SessionSummary; principal: Principal; revision: number;
  onFocus: () => void; onRemove: () => void;
}) {
  const { access, accessError, reloadAccess } = useSessionAccess(client.team, session.id, revision);
  const canRead = !client.team || Boolean(access);
  const [projection, setProjection] = useState<SessionProjection | null>(null);
  const [connection, setConnection] = useState<ConnectionState>("connecting");
  const [streamError, setStreamError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  // The list may update for every event. Session id and access, not list activity, own the socket.
  const initialStatus = useRef(session.status);
  useEffect(() => {
    if (!canRead) {
      setProjection(null);
      setConnection("connecting");
      setStreamError(null);
      return;
    }
    return subscribeSessionFeed(client, session.id, initialStatus.current, {
      onProjection: setProjection,
      onStateChange(state, detail) { setConnection(state); setStreamError(detail ?? null); },
    });
  }, [client, session.id, canRead, attempt]);
  return <SessionPane client={client} session={session} projection={projection} connection={connection}
    error={streamError} retry={() => setAttempt(n => n + 1)} canRead={canRead} accessError={accessError}
    canPrompt={roleCan(principal.role, "prompt_session") && (!client.team || Boolean(access?.can_control))}
    canApprove={roleCan(principal.role, "resolve_approval") && (!client.team || Boolean(access?.can_approve))}
    retryAccess={reloadAccess} onFocus={onFocus} onRemove={onRemove} />;
}

interface SplitWorkbenchProps {
  client: OpenMirasimClient;
  principal: Principal;
  sessions: SessionSummary[];
  pinned: SessionSummary;
  primaryFeed: PaneFeed & PaneAccess;
  storageKey: string;
  revision: number;
  onFocus: (id: string) => void;
  onOpenSidebar: () => void;
}

export function SplitWorkbench({ client, principal, sessions, pinned, primaryFeed,
  storageKey, revision, onFocus, onOpenSidebar }: SplitWorkbenchProps) {
  const [saved, setSaved] = useState(() => readSplitLayout(storageKey));
  const layout = useMemo(() => {
    const ids = visibleSplitSessions([pinned.id, ...saved.sessions], sessions, principal.space_id);
    if (saved.open && ids.length === saved.sessions.length && ids.every((id, i) => id === saved.sessions[i])) return saved;
    return { ...saved, open: true, sessions: ids };
  }, [saved, pinned.id, sessions, principal.space_id]);
  useEffect(() => {
    if (layout !== saved) setSaved(layout);
    saveSplitLayout(storageKey, layout);
  }, [layout, saved, storageKey]);
  const panes = layout.sessions.flatMap(id => sessions.find(s => s.id === id) ?? []);
  const available = sessions.filter(s => s.space_id === principal.space_id && !layout.sessions.includes(s.id));
  const full = panes.length >= MAX_SPLIT_PANES;

  return <section className="split-workbench" aria-label="多会话分屏" id="split-workbench">
    <header className="split-toolbar">
      <button type="button" className="icon-btn mobile-only" aria-label="打开会话列表" onClick={onOpenSidebar}><Menu size={17} /></button>
      <button type="button" className="btn btn-ghost btn-sm split-back" aria-label="返回单会话" onClick={() => onFocus(pinned.id)}>
        <ArrowLeft size={15} /><span>单会话</span>
      </button>
      <h1>多会话分屏</h1>
      <div className="split-toolbar-tools">
        <div className="view-switch split-directions" role="group" aria-label="分屏排列">
          <button type="button" className={'view-switch-btn ' + (layout.direction === "columns" ? "active" : "")}
            aria-pressed={layout.direction === "columns"} aria-label="左右排列" title="左右排列"
            onClick={() => setSaved({ ...layout, direction: "columns" })}><Columns2 size={14} /><span>左右</span></button>
          <button type="button" className={'view-switch-btn ' + (layout.direction === "rows" ? "active" : "")}
            aria-pressed={layout.direction === "rows"} aria-label="上下排列" title="上下排列"
            onClick={() => setSaved({ ...layout, direction: "rows" })}><Rows2 size={14} /><span>上下</span></button>
        </div>
        <select className="select select-compact split-picker" id="split-add-session" aria-label="添加会话到分屏"
          value="" disabled={full || !available.length} onChange={e => {
            const id = e.currentTarget.value;
            if (!full && available.some(s => s.id === id)) setSaved({ ...layout, sessions: [...layout.sessions, id] });
          }}>
          <option value="">{full ? "已打开 4 个会话" : "添加会话…"}</option>
          {available.map(s => <option key={s.id} value={s.id}>{sessionDisplayTitle(s)}</option>)}
        </select>
      </div>
    </header>
    <div className="split-grid" data-split-direction={layout.direction} data-pane-count={panes.length}>
      {panes.map(session => session.id === pinned.id
        ? <SessionPane key={session.id} client={client} session={session} {...primaryFeed} onFocus={() => onFocus(session.id)} />
        : <AdditionalPane key={session.id} client={client} session={session} principal={principal} revision={revision}
            onFocus={() => onFocus(session.id)} onRemove={() => setSaved({ ...layout, sessions: layout.sessions.filter(id => id !== session.id) })} />)}
      {panes.length === 1 && <div className="split-empty">
        <PanelLeft size={24} strokeWidth={1.5} aria-hidden="true" />
        <h2>再打开一个会话</h2>
        <p>{available.length ? "在上方“添加会话”里选择要一起查看的会话。" : "当前只有一个可见会话。新建会话后，就可以一起查看。"}</p>
      </div>}
    </div>
  </section>;
}
