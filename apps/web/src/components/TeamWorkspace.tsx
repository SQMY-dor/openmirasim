import {
  ArrowLeft, ArrowUpRight, Bot, CalendarClock, Check, ChevronRight, Columns3, FolderOpen, GitCompare, Hash, Inbox, LayoutGrid, ListTodo,
  Menu, MessageCircle, MessagesSquare, Plus, RefreshCw, SlidersHorizontal, TerminalSquare, UploadCloud, Users, X,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState, type FormEvent, type MutableRefObject, type ReactNode } from "react";
import type { BoardCard } from "../protocol/boardClient";
import type { OpenMirasimClient } from "../protocol/client";
import { formatBytes, type TeamFileRecord } from "../protocol/filesClient";
import type { TeamClient, TeamMessage, TeamOverview, TeamRoom, TeamTask } from "../protocol/teamClient";
import { roleCan, type HarnessDescriptor, type MemberRecord, type Principal, type SessionSummary, type WorkspaceSummary } from "../protocol/types";
import type { SettingsSectionId } from "../settings/types";
import { AgentDiscussionPanel } from "./AgentDiscussionPanel";
import ArtifactsLibrary from "./ArtifactsLibrary";
import AttentionInbox from "./AttentionInbox";
import { TeamAutomations } from "./AutomationConsole";
import GitReview from "./GitReview";
import IssuesBoard, { type IssueDraftSource } from "./IssuesBoard";
import { QuickFileTransfer } from "./QuickFileTransfer";
import { RoomConversation, type ThreadFocus } from "./RoomConversation";
import { TeamKanban } from "./TeamKanban";
import { TeamTasks } from "./TeamTasks";

const pages = {
  attention: { title: "待处理", icon: Inbox },
  discussions: { title: "多 Agent 讨论", icon: MessagesSquare },
  board: { title: "团队看板", icon: LayoutGrid },
  files: { title: "快速传文件", icon: UploadCloud },
  tasks: { title: "任务看板", icon: Columns3 },
  issues: { title: "事项", icon: ListTodo },
  artifacts: { title: "产物库", icon: FolderOpen },
  "git-review": { title: "Git 审阅", icon: GitCompare },
  automation: { title: "自动化", icon: CalendarClock },
} as const;
type Page = keyof typeof pages;
type View = "room" | Page;
export type WorkspaceEntry = View;

interface WorkspaceProps {
  client: OpenMirasimClient; api: TeamClient; principal: Principal;
  harnesses: HarnessDescriptor[]; workspaces: WorkspaceSummary[]; sessions: SessionSummary[];
  revision: number; reconnecting: boolean; spaceLabel: string;
  initialView?: WorkspaceEntry; initialRoomId?: string; navSeq?: number; onViewChange?: (entry: WorkspaceEntry) => void;
  attentionCount: number; showReminders?: boolean; onAttentionChange: () => void;
  drawerToggleRef?: MutableRefObject<(() => void) | null>;
  backHandlerRef?: MutableRefObject<(() => boolean) | null>;
  desktopTopNav?: ReactNode;
  onOpenSettings: (section?: SettingsSectionId) => void;
  onWorkbench: () => void; onSession: (id: string, turnId?: string, approvalId?: string) => Promise<void>;
}

export function TeamWorkspace({ client, api, principal, harnesses, workspaces, sessions,
  revision, reconnecting, spaceLabel, initialView = "room", initialRoomId, navSeq = 0, onViewChange, attentionCount, showReminders = true, onAttentionChange,
  drawerToggleRef, backHandlerRef, desktopTopNav, onOpenSettings,
  onWorkbench, onSession }: WorkspaceProps) {
  const [space, setSpace] = useState<TeamOverview | null>(null);
  const [members, setMembers] = useState<MemberRecord[]>([]);
  const [tasks, setTasks] = useState<TeamTask[]>([]);
  const [view, setView] = useState<View>(initialView);
  const [roomId, setRoomId] = useState(initialRoomId ?? "");
  const appliedNavSeqRef = useRef(navSeq);
  useEffect(() => {
    if (navSeq === appliedNavSeqRef.current) return;
    appliedNavSeqRef.current = navSeq;
    setView(initialView);
    if (initialRoomId) setRoomId(initialRoomId);
    setNavOpen(false);
    setAdding(null);
    setError("");
  }, [navSeq, initialView, initialRoomId]);
  const [thread, setThread] = useState<ThreadFocus | undefined>();
  const [issueSource, setIssueSource] = useState<IssueDraftSource>();
  const [issueFocus, setIssueFocus] = useState<number>();
  const [discussionDraft, setDiscussionDraft] = useState<{
    topic?: string;
    boardCardId?: string;
    discussionId?: string;
  }>();
  const [navOpen, setNavOpen] = useState(false);
  const [adding, setAdding] = useState<"channel" | "direct" | null>(null);
  const [newName, setNewName] = useState("");
  const [peer, setPeer] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [manual, setManual] = useState(0);
  const refresh = useCallback(() => setManual(n => n + 1), []);
  const clearIssueSource = useCallback(() => setIssueSource(undefined), []);
  const clearDiscussionDraft = useCallback(() => setDiscussionDraft(undefined), []);
  const version = revision + manual;
  const manage = roleCan(principal.role, "manage_members");
  const canWrite = roleCan(principal.role, "prompt_session");

  useEffect(() => {
    const controller = new AbortController();
    Promise.all([api.overview(controller.signal), api.tasks(controller.signal), client.listMembers()])
      .then(([overview, nextTasks, people]) => {
        if (controller.signal.aborted) return;
        setSpace(overview); setTasks(nextTasks); setMembers(people);
        setRoomId(current => overview.rooms.some(r => r.id === current) ? current
          : (overview.rooms.find(r => r.kind === "channel" && /大厅|lobby/i.test(r.title))
            ?? overview.rooms.find(r => r.kind === "channel") ?? overview.rooms[0])?.id ?? "");
      }).catch(err => {
        if (!controller.signal.aborted) setError(err instanceof Error ? err.message : "读取协作空间失败");
      });
    return () => controller.abort();
  }, [api, client, version]);
  useEffect(() => {
    if (!drawerToggleRef) return;
    drawerToggleRef.current = () => setNavOpen((v) => !v);
    return () => {
      drawerToggleRef.current = null;
    };
  }, [drawerToggleRef]);

  useEffect(() => {
    if (!backHandlerRef) return;
    backHandlerRef.current = () => {
      if (adding) {
        setAdding(null);
        return true;
      }
      if (navOpen) {
        setNavOpen(false);
        return true;
      }
      if (thread) {
        setThread(undefined);
        return true;
      }
      return false;
    };
    return () => {
      backHandlerRef.current = null;
    };
  }, [backHandlerRef, adding, navOpen, thread]);

  useEffect(() => {
    if (!navOpen && !adding && !thread) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || document.querySelector(".modal-backdrop")) return;
      if (adding) setAdding(null); else if (navOpen) setNavOpen(false); else setThread(undefined);
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [navOpen, adding, thread]);

  const room = space?.rooms.find(r => r.id === roomId);
  const channels = space?.rooms.filter(r => r.kind === "channel") ?? [];
  const direct = space?.rooms.filter(r => r.kind === "direct" || r.kind === "assistant") ?? [];
  const miraRoom = space?.rooms.find(r => r.kind === "mira");
  const people = members.filter(m => !m.disabled_at && m.id !== principal.member_id);
  function nameOf(r: TeamRoom) {
    if (r.kind === "direct") {
      const other = r.member_ids.find(id => id !== principal.member_id);
      return members.find(m => m.id === other)?.display_name || r.title;
    }
    if (r.kind === "assistant") return space?.assistants.find(a => a.id === r.assistant_id)?.name || r.title;
    return r.kind === "mira" ? "Mira Bot" : r.title;
  }
  function selectRoom(id: string, focus?: ThreadFocus) {
    setView("room"); setRoomId(id); setThread(focus); setNavOpen(false); setAdding(null); setError("");
    onViewChange?.("room");
  }
  function selectView(next: View) {
    setView(next); setNavOpen(false); setAdding(null); setError("");
    onViewChange?.(next);
  }
  function createIssueFrom(message: TeamMessage) {
    setIssueFocus(undefined);
    setIssueSource({
      kind: "message",
      room_id: message.room_id,
      message_id: message.id,
      thread_id: message.thread_id,
      label: Array.from(message.text.trim()).slice(0, 72).join(""),
    });
    selectView("issues");
  }
  function openIssue(number: number) {
    setIssueFocus(number);
    setIssueSource(undefined);
    selectView("issues");
  }
  async function openRoom(create: () => Promise<TeamRoom>) {
    setBusy(true); setError("");
    try {
      const found = await create();
      setSpace(current => current && ({ ...current, rooms: [...current.rooms.filter(r => r.id !== found.id), found] }));
      setNewName(""); setPeer(""); selectRoom(found.id); refresh();
    } catch (err) { setError(err instanceof Error ? err.message : "打开房间失败"); }
    finally { setBusy(false); }
  }
  function add(event: FormEvent) {
    event.preventDefault();
    if (adding === "direct" && peer) void openRoom(() => api.direct(peer));
    if (adding === "channel" && newName.trim()) void openRoom(() => api.createChannel(newName.trim()));
  }
  async function workSession(id: string, turnId?: string, approvalId?: string) {
    try { await onSession(id, turnId, approvalId); }
    catch (err) { setError(err instanceof Error ? err.message : "无法打开工作会话"); }
  }
  function openThread(room: string, id: string, title: string, messageId?: string) {
    selectRoom(room, { id, title, focusMessageId: messageId });
  }
  function startDiscussionFromCard(card: BoardCard) {
    const desc = card.description.trim();
    setDiscussionDraft({
      topic: desc ? `${card.title}\n${desc}` : card.title,
      boardCardId: card.id,
    });
    selectView("discussions");
  }
  function openDiscussion(discussionId: string) {
    setDiscussionDraft({ discussionId });
    selectView("discussions");
  }
  async function shareFileToRoom(targetRoomId: string, file: TeamFileRecord) {
    const sizeText = formatBytes(file.size_bytes);
    const noteLine = file.note.trim() ? `\n备注：${file.note.trim()}` : "";
    const text = `分享文件：${file.filename}（${sizeText}，SHA-256 ${file.sha256.slice(0, 12)}）${noteLine}`;
    await api.post(targetRoomId, { text });
    refresh();
  }
  const filesClient = api.files ?? client.files;
  const roomLabel = room ? nameOf(room) : "";
  const roomType = room?.kind === "channel" ? "频道" : room?.kind === "direct" ? "私信" : "助手对话";
  const Icon = view !== "room" ? pages[view].icon
    : room?.kind === "channel" ? Hash : room?.kind === "direct" ? MessageCircle : Bot;
  const currentTitle = view === "room" ? roomLabel || "聊天" : pages[view].title;
  const channelIssueAction = canWrite && room?.kind === "channel" ? createIssueFrom : undefined;
  function pageButton(page: Page) {
    const { title, icon: PageIcon } = pages[page];
    const selected = view === page;
    return <button className={`team-nav-item ${selected ? "selected" : ""}`} id={`nav-team-${page}`}
      aria-current={selected ? "page" : undefined} onClick={() => {
        if (page === "issues") setIssueFocus(undefined);
        selectView(page);
      }}>
      <PageIcon size={16} /><span>{title}</span>
      {page === "attention" && showReminders && attentionCount > 0 && <span className="attention-nav-count" aria-label={`${attentionCount} 项待处理`}>
        {attentionCount > 99 ? "99+" : attentionCount}
      </span>}
    </button>;
  }
  function navButton(r: TeamRoom) {
    const RowIcon = r.kind === "channel" ? Hash : r.kind === "assistant" ? Bot : MessageCircle;
    const selected = view === "room" && room?.id === r.id;
    return <button key={r.id} className={`team-nav-item ${selected ? "selected" : ""}`} aria-current={selected ? "page" : undefined}
      data-room-id={r.id} onClick={() => selectRoom(r.id)}><RowIcon size={15} /><span>{nameOf(r)}</span></button>;
  }
  return <div className="team-workspace" id="team-workspace">
    {navOpen && <button className="team-nav-scrim" aria-label="关闭空间导航" onClick={() => setNavOpen(false)} />}
    <aside className={`team-nav ${navOpen ? "open" : ""}`} aria-label="空间导航">
      <div className="team-brand"><span className="team-mark" aria-hidden="true">OM</span><div><strong>{space?.name || spaceLabel}</strong><small>多人协作空间</small></div></div>
      <div className="team-nav-scroll">
        <div className="team-nav-primary">
          {(canWrite || miraRoom) && <button className={`team-nav-item mira-nav ${view === "room" && room?.kind === "mira" ? "selected" : ""}`}
            id="open-mira-bot" disabled={busy} onClick={() => miraRoom ? selectRoom(miraRoom.id) : void openRoom(() => api.mira())}>
            <Bot size={17} /><span>Mira Bot</span><ArrowUpRight size={13} />
          </button>}
          {pageButton("attention")}
          {pageButton("discussions")}
          {pageButton("board")}
          {pageButton("files")}
          {pageButton("tasks")}
          {pageButton("issues")}
          {pageButton("artifacts")}
          {pageButton("git-review")}
          {pageButton("automation")}
        </div>
        <div className="team-nav-group"><div className="team-nav-label">频道
          {manage && <button className="icon-btn" aria-label="新建频道" onClick={() => setAdding(adding === "channel" ? null : "channel")}><Plus size={14} /></button>}
        </div>
        {adding === "channel" && <form className="team-nav-form" onSubmit={add}>
          <input autoFocus className="input" aria-label="频道名称" placeholder="频道名称" value={newName} onChange={e => setNewName(e.target.value)} />
          <button className="icon-btn" aria-label="创建频道" disabled={busy || !newName.trim()}><Check size={15} /></button>
        </form>}
        {channels.map(navButton)}</div>
        <div className="team-nav-group"><div className="team-nav-label">私信
          {canWrite && <button className="icon-btn" aria-label="发起私信" onClick={() => setAdding(adding === "direct" ? null : "direct")}><Plus size={14} /></button>}
        </div>
        {adding === "direct" && <form className="team-nav-form" onSubmit={add}>
          <select autoFocus className="select" value={peer} aria-label="私聊成员" onChange={e => setPeer(e.target.value)}>
            <option value="">{people.length ? "选择成员" : "暂无其他成员"}</option>
            {people.map(m => <option value={m.id} key={m.id}>{m.display_name}</option>)}
          </select>
          <button className="icon-btn" aria-label="打开私信" disabled={busy || !peer}><Check size={15} /></button>
        </form>}
        {direct.map(navButton)}
        {!direct.length && !adding && <div className="team-nav-empty">还没有私信</div>}</div>
      </div>
      <div className="team-nav-footer">
        <button className="team-workbench-link" id="open-work-sessions" onClick={onWorkbench}><TerminalSquare size={16} />工作会话<ChevronRight size={14} /></button>
        <div className="team-profile"><span className="team-avatar self">{Array.from(principal.display_name)[0]?.toUpperCase()}</span>
          <div><strong>{principal.display_name}</strong><small>{({ owner: "空间所有者", admin: "空间管理员", member: "空间成员", viewer: "只读观察者" })[principal.role]}</small></div>
          <button
            type="button"
            className="icon-btn"
            onClick={() => { setNavOpen(false); onOpenSettings("space"); }}
            aria-label="打开设置"
            title="统一设置 (Ctrl+,)"
          >
            <SlidersHorizontal size={15} />
          </button>
        </div>
      </div>
    </aside>
    <main className="team-main">
      {desktopTopNav}
      <header className="team-header">
        <button className="icon-btn team-menu" aria-label="打开空间导航" onClick={() => setNavOpen(true)}><Menu size={18} /></button>
        <div className="team-header-titles"><div className="team-breadcrumb">协作空间 <ChevronRight size={11} /> {view === "room" ? roomType : "空间"}</div>
          <h1><Icon size={21} strokeWidth={1.7} />{currentTitle}</h1></div>
        <div className="team-header-meta">{reconnecting && <span className="team-sync-warn" role="status">正在重新连接…</span>}
          {view === "room" && room?.kind === "channel" && <button className="team-member-count" onClick={() => onOpenSettings("space")} title="查看空间成员"><Users size={14} />{members.filter(m => !m.disabled_at).length}<span> 位成员</span></button>}
          <button className="icon-btn" aria-label="刷新协作空间" onClick={() => { setError(""); refresh(); }}><RefreshCw size={14} /></button>
        </div>
      </header>
      {error && <div className="team-feed-error error-banner" role="alert">{error}<button className="icon-btn" aria-label="关闭错误提示" onClick={() => setError("")}><X size={14} /></button></div>}
      {!space ? <div className="team-loading">正在读取协作空间…</div> : <>
        {view === "room" && (room ? <div className={`team-chat-panes ${thread ? "thread-open" : ""}`}>
          <RoomConversation key={room.id} api={api} room={room} roomTitle={roomLabel} revision={version}
            canWrite={canWrite} assistants={space.assistants} sessions={sessions} onThread={setThread} onSession={workSession} onPosted={refresh}
            onCreateIssue={channelIssueAction} />
          {thread && <RoomConversation key={room.id + ":" + thread.id} api={api} room={room} roomTitle={roomLabel} thread={thread}
            revision={version} canWrite={canWrite} assistants={space.assistants} sessions={sessions} onCloseThread={() => setThread(undefined)} onSession={workSession}
            onPosted={refresh} onCreateIssue={channelIssueAction} />}
        </div> : <div className="room-welcome"><h2>还没有频道</h2>{manage && <button className="btn" onClick={() => { setNavOpen(true); setAdding("channel"); }}>新建频道</button>}</div>)}
        {view === "tasks" && <div className="team-page-scroll"><TeamTasks api={api} tasks={tasks} memberId={principal.member_id} canWrite={canWrite} refresh={refresh}
          openSession={workSession} openThread={task => selectRoom(task.room_id, { id: task.thread_id, title: task.title })} /></div>}
        {view === "discussions" && <div className="team-page-scroll"><AgentDiscussionPanel client={api.discussions}
          assistants={space.assistants} rooms={space.rooms} revision={version} canWrite={canWrite}
          initialTopic={discussionDraft?.topic} initialBoardCardId={discussionDraft?.boardCardId}
          initialDiscussionId={discussionDraft?.discussionId}
          onClearInitial={clearDiscussionDraft} onOpenThread={(rid, tid, title) => openThread(rid, tid, title)}
          onOpenSession={sid => void workSession(sid)} /></div>}
        {view === "board" && <div className="team-page-scroll"><TeamKanban client={api.board} members={members}
          assistants={space.assistants} sessions={sessions} revision={version} canWrite={canWrite} canAdmin={manage}
          currentMemberId={principal.member_id} onOpenSession={sid => void workSession(sid)}
          onStartDiscussion={startDiscussionFromCard} onOpenDiscussion={openDiscussion} /></div>}
        {view === "files" && filesClient && <div className="team-page-scroll"><QuickFileTransfer client={filesClient}
          members={members} sessions={sessions} rooms={space.rooms} revision={version} canWrite={canWrite} canAdmin={manage}
          currentMemberId={principal.member_id} onShareToRoom={shareFileToRoom} onOpenSession={sid => void workSession(sid)} /></div>}
        {view === "attention" && <div className="team-page-scroll"><AttentionInbox key={principal.token_id} api={api}
          revision={version} onSession={workSession} onIssue={openIssue} onThread={openThread} onChange={onAttentionChange} /></div>}
        {view === "issues" && <div className="team-page-scroll"><IssuesBoard key={principal.token_id} api={api} principal={principal}
          members={members} assistants={space.assistants} sessions={sessions} revision={version} onSession={workSession}
          onThread={openThread} source={issueSource} onSourceConsumed={clearIssueSource} initialNumber={issueFocus} /></div>}
        {view === "artifacts" && <div className="team-page-scroll"><ArtifactsLibrary api={api} principal={principal} sessions={sessions}
          onSession={workSession} revision={version} /></div>}
        {view === "git-review" && <div className="team-page-scroll"><GitReview client={client} sessions={sessions} workspaces={workspaces}
          onSession={workSession} revision={version} /></div>}
        {view === "automation" && <div className="team-page-scroll"><TeamAutomations key={principal.token_id} client={client}
          principal={principal} sessions={sessions} harnesses={harnesses} workspaces={workspaces} onSession={workSession} /></div>}
      </>}
      {navOpen && <button type="button" className="team-mobile-close btn btn-sm" onClick={() => setNavOpen(false)}><ArrowLeft size={14} />返回</button>}
    </main>
  </div>;
}
