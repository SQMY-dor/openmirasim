import { ArrowUp, ArrowUpRight, Bot, CornerDownRight, Hash, Link2, ListPlus, Loader2, MessageCircle, MessageSquare, Send, X } from "lucide-react";
import { Fragment, useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import type { PostTeamMessage, TeamAssistant, TeamClient, TeamMessage, TeamMessagePage, TeamRoom } from "../protocol/teamClient";
import type { SessionSummary } from "../protocol/types";
import { MarkdownContent } from "./MarkdownContent";
import { sessionDisplayTitle } from "./Sidebar";

export interface ThreadFocus { id: string; message?: TeamMessage; title?: string; focusMessageId?: string }

function chronological(messages: TeamMessage[]) {
  return [...new Map(messages.map(m => [m.id, m])).values()]
    .sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
}

function messageReference() {
  if (crypto.randomUUID) return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

function MessageRow({ message, onThread, onSession, onCreateIssue, highlighted }: {
  message: TeamMessage; onThread?: (thread: ThreadFocus) => void; onSession: (id: string) => void;
  onCreateIssue?: (message: TeamMessage) => void;
  highlighted?: boolean;
}) {
  const date = new Date(message.created_at);
  const bot = message.speaker !== "member";
  return <article className="team-message" data-message-id={message.id} data-message-focused={highlighted || undefined}>
    <div className={`team-avatar ${bot ? "bot" : ""}`} aria-hidden="true">{bot ? <Bot size={18} /> : Array.from(message.author_name.trim())[0]?.toUpperCase()}</div>
    <div className="team-message-text">
      <div className="team-message-byline"><strong>{message.author_name}</strong>
        {bot && <span className="assistant-tag">助手</span>}
        <time dateTime={date.toISOString()} title={date.toLocaleString()}>{date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</time>
      </div>
      <MarkdownContent text={message.text} />
      <div className="message-links">
        {message.session_id && <button className="team-link" onClick={() => onSession(message.session_id!)}><ArrowUpRight size={13} />打开工作会话</button>}
        {onThread && <button className={`team-link thread-link ${message.replies ? "has-replies" : ""}`}
          onClick={() => onThread({ id: message.id, message })}><CornerDownRight size={13} />{message.replies ? `${message.replies} 条回复` : "回复"}</button>}
        {onCreateIssue && <button className="team-link" onClick={() => onCreateIssue(message)}><ListPlus size={13} />记为事项</button>}
      </div>
    </div>
  </article>;
}

interface ConversationProps {
  api: TeamClient; room: TeamRoom; roomTitle: string; thread?: ThreadFocus; revision: number;
  canWrite: boolean; assistants: TeamAssistant[]; sessions: SessionSummary[];
  onThread?: (thread: ThreadFocus) => void; onCloseThread?: () => void;
  onSession: (id: string) => void; onPosted: () => void;
  onCreateIssue?: (message: TeamMessage) => void;
}

export function RoomConversation({ api, room, roomTitle, thread, revision, canWrite, assistants,
  sessions, onThread, onCloseThread, onSession, onPosted, onCreateIssue }: ConversationProps) {
  const [messages, setMessages] = useState<TeamMessage[]>([]);
  const [older, setOlder] = useState<string | undefined>();
  const [ready, setReady] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [error, setError] = useState("");
  const [draft, setDraft] = useState("");
  const [mode, setMode] = useState<"auto" | "chat" | "delegate">("auto");
  const [assistant, setAssistant] = useState(room.assistant_id ?? "");
  const [linkSession, setLinkSession] = useState(false);
  const [session, setSession] = useState("");
  const [sending, setSending] = useState(false);
  const cursor = useRef<string | undefined>(undefined);
  const snapshot = useRef<TeamMessage[]>([]);
  const scroller = useRef<HTMLDivElement>(null);
  const focusedMessage = useRef<string | undefined>(undefined);
  const pinned = useRef(true);
  const beforeHeight = useRef(0);
  const oldRequest = useRef<AbortController | null>(null);
  const idempotent = useRef<{ draft: string; ref: string } | null>(null);
  const inFlight = useRef(false);
  const threadId = thread?.id;
  const focusMessageId = thread?.focusMessageId;

  const applyPage = useCallback((page: TeamMessagePage, appendOlder: boolean) => {
    const previous = snapshot.current;
    const pageIds = new Set(page.messages.map(m => m.id));
    const overlap = previous.some(m => pageIds.has(m.id));
    if (appendOlder || !overlap || !previous.length) {
      cursor.current = page.older_before;
      setOlder(page.older_before);
    }
    const merged = chronological(appendOlder ? [...page.messages, ...previous]
      : [...(overlap ? previous : []), ...page.messages]);
    snapshot.current = merged;
    setMessages(merged);
  }, []);
  useEffect(() => {
    const request = new AbortController();
    api.messages(room.id, threadId, undefined, request.signal).then(page => {
      if (request.signal.aborted) return;
      applyPage(page, false); setReady(true); setError("");
    }).catch(err => {
      if (!request.signal.aborted) setError(err instanceof Error ? err.message : "读取消息失败");
    });
    return () => request.abort();
  }, [api, room.id, threadId, revision, refresh, applyPage]);
  useEffect(() => () => oldRequest.current?.abort(), []);
  useLayoutEffect(() => {
    const node = scroller.current;
    if (!node) return;
    if (focusMessageId && focusedMessage.current !== focusMessageId) {
      const target = node.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(focusMessageId)}"]`);
      if (target) {
        focusedMessage.current = focusMessageId;
        beforeHeight.current = 0;
        target.scrollIntoView({ block: "center" });
        return;
      }
    }
    if (beforeHeight.current) {
      node.scrollTop += node.scrollHeight - beforeHeight.current;
      beforeHeight.current = 0;
    } else if (pinned.current) node.scrollTop = node.scrollHeight;
  }, [messages, focusMessageId]);

  async function earlier() {
    if (!cursor.current || oldRequest.current) return;
    const request = new AbortController();
    oldRequest.current = request;
    setLoadingOlder(true); setError("");
    try {
      const page = await api.messages(room.id, threadId, cursor.current, request.signal);
      if (request.signal.aborted) return;
      beforeHeight.current = scroller.current?.scrollHeight || 0;
      applyPage(page, true);
    } catch (err) {
      if (!request.signal.aborted) setError(err instanceof Error ? err.message : "读取早期消息失败");
    } finally { oldRequest.current = null; if (!request.signal.aborted) setLoadingOlder(false); }
  }

  async function send(event?: FormEvent) {
    event?.preventDefault();
    if (!canWrite || inFlight.current || !draft.trim()) return;
    const body: PostTeamMessage = { text: draft.trim(), thread_id: threadId,
      session_id: linkSession && session ? session : undefined,
      bot: mode === "auto" ? undefined : { mode, assistant_id: assistant || undefined },
    };
    const signature = JSON.stringify(body);
    if (idempotent.current?.draft !== signature) {
      idempotent.current = { draft: signature, ref: messageReference() };
    }
    inFlight.current = true;
    setSending(true); setError("");
    try {
      const posted = await api.post(room.id, { ...body, client_ref: idempotent.current.ref });
      idempotent.current = null;
      const merged = chronological([...snapshot.current, posted]);
      snapshot.current = merged; pinned.current = true; setMessages(merged);
      setDraft(""); setSession(""); setLinkSession(false); onPosted();
    } catch (err) { setError(err instanceof Error ? err.message : "发送失败"); }
    finally { inFlight.current = false; setSending(false); }
  }
  const botRoom = room.kind === "mira" || room.kind === "assistant";
  const RoomIcon = botRoom ? Bot : room.kind === "channel" ? Hash : MessageCircle;
  const placeholder = thread ? "回复这个话题…" : mode === "delegate" ? "描述要交给助手的工作…"
    : botRoom || mode === "chat" ? "告诉助手你想做什么…" : `发消息到 ${roomTitle}，或 @Mira Bot…`;

  return <section className={`team-conversation ${thread ? "team-thread" : "team-room-feed"}`}
    aria-label={thread ? "话题回复" : "房间聊天"}>
    {thread && <header className="thread-title"><span><MessageSquare size={17} />话题回复</span>
      <button className="icon-btn" aria-label="关闭话题" onClick={onCloseThread}><X size={16} /></button></header>}
    {error && <div className="team-feed-error error-banner" role="alert">{error}
      <button className="btn btn-sm" onClick={() => setRefresh(n => n + 1)}>刷新消息</button></div>}
    <div className="team-message-scroll" ref={scroller} onScroll={e => {
      const node = e.currentTarget; pinned.current = node.scrollHeight - node.scrollTop - node.clientHeight < 80;
    }}>
      {thread && (thread.message ? <div className="thread-parent"><MessageRow message={thread.message} onSession={onSession}
        onCreateIssue={onCreateIssue} highlighted={thread.message.id === focusMessageId} /></div>
        : thread.title && <div className="thread-parent"><strong>{thread.title}</strong></div>)}
      {older && <button className="btn btn-sm btn-ghost older-messages" disabled={loadingOlder} onClick={() => void earlier()}><ArrowUp size={13} />{loadingOlder ? "正在读取…" : "更早的消息"}</button>}
      {!ready && !error && <div className="team-loading"><Loader2 size={18} />正在读取消息…</div>}
      {ready && !messages.length && (thread ? <p className="team-column-empty">还没有回复</p> :
        <div className="room-welcome"><div className="room-welcome-symbol"><RoomIcon size={29} strokeWidth={1.6} /></div>
          <h2>{room.kind === "channel" ? "# " : ""}{roomTitle}</h2>
          <p>{botRoom ? "可以直接提问，也可以派发一项工作，在任务看板查看进度。" :
            room.kind === "direct" ? "只有你和这位成员能看到这里的对话。" : "团队的讨论从这里开始。选择一条消息即可展开话题回复。"}</p>
        </div>)}
      {messages.map((message, index) => {
        const day = new Date(message.created_at).toLocaleDateString(undefined, { month: "long", day: "numeric", year: "numeric" });
        const previous = index ? new Date(messages[index - 1].created_at).toDateString() : "";
        return <Fragment key={message.id}>
          {previous !== new Date(message.created_at).toDateString() && <div className="team-date"><span>{day}</span></div>}
          <MessageRow message={message} onThread={thread ? undefined : onThread} onSession={onSession}
            onCreateIssue={onCreateIssue} highlighted={message.id === focusMessageId} />
        </Fragment>;
      })}
    </div>
    {canWrite ? <div className="team-composer-wrap"><form className="team-composer" onSubmit={send}>
      <textarea aria-label={thread ? "话题回复内容" : "聊天内容"} placeholder={placeholder} value={draft} rows={2}
        disabled={sending} onChange={e => setDraft(e.target.value)} onKeyDown={e => {
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229) { e.preventDefault(); void send(); }
        }} />
      {linkSession && <label className="team-attach">工作会话
        <select className="select" value={session} onChange={e => setSession(e.target.value)}>
          <option value="">选择工作会话</option>{sessions.map(s => <option key={s.id} value={s.id}>{sessionDisplayTitle(s)}</option>)}
        </select></label>}
      <div className="team-composer-bar">
        <div className="team-compose-options">
          <select aria-label="发送方式" disabled={sending} value={mode} onChange={e => setMode(e.target.value as typeof mode)}>
            <option value="auto">{botRoom ? "直接对话" : "发消息"}</option><option value="chat">问助手</option><option value="delegate">派发任务</option>
          </select>
          {mode !== "auto" && <select aria-label="选择助手" value={assistant} disabled={sending} onChange={e => setAssistant(e.target.value)}>
            <option value="">Mira Bot 分配</option>{assistants.map(a => <option key={a.id} value={a.id}>{a.name}</option>)}
          </select>}
          {sessions.length > 0 && <button type="button" className={`icon-btn ${linkSession ? "active" : ""}`} aria-label="附上工作会话" aria-pressed={linkSession} onClick={() => setLinkSession(!linkSession)}><Link2 size={15} /></button>}
        </div>
        <button type="submit" className="team-send" aria-label={thread ? "发送话题回复" : "发送消息"} disabled={sending || !draft.trim()}>
          {sending ? <Loader2 size={16} /> : <Send size={16} />}
        </button>
      </div>
    </form></div> : <div className="team-viewer-note">你可以阅读这个房间的消息和话题回复。</div>}
  </section>;
}
