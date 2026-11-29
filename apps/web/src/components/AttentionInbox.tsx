import {
  Archive, ArchiveRestore, ArrowLeft, ArrowRight, ArrowUpRight, Bell, Bot, Check, CircleCheck,
  ListTodo, MessageCircleReply, RefreshCw, ShieldQuestion, SquareTerminal,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { AttentionCounts } from "../generated/AttentionCounts";
import type { AttentionCursor } from "../generated/AttentionCursor";
import type { AttentionFilter } from "../generated/AttentionFilter";
import type { AttentionItem } from "../generated/AttentionItem";
import type { AttentionPage } from "../generated/AttentionPage";
import type { AttentionReceiptState } from "../generated/AttentionReceiptState";
import type { AttentionSource } from "../generated/AttentionSource";
import type { SetAttentionReceipt } from "../generated/SetAttentionReceipt";
import type { TeamClient } from "../protocol/teamClient";
import "./attention-inbox.css";

const path = "/team/attention";
const filters: { id: AttentionFilter; name: string; empty: string }[] = [
  { id: "all", name: "全部", empty: "目前没有待办或新动态" },
  { id: "actionable", name: "需要我处理", empty: "目前没有需要你处理的审批或事项" },
  { id: "activity", name: "运行结果", empty: "还没有你的会话或助手任务结果" },
  { id: "reply", name: "回复我的", empty: "还没有成员回复你发起的话题" },
  { id: "unread", name: "未读", empty: "所有记录都已读" },
  { id: "dismissed", name: "已收起", empty: "还没有收起的动态" },
];
const dateFormat = new Intl.DateTimeFormat("zh-CN", {
  month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit",
});
const errorText = (e: unknown) => e instanceof Error ? e.message : "读取失败，请重试";

// Session lifecycle events do not all produce a team revision. Use one periodic
// request per surface while visible, and refresh immediately when returning.
function useRefresh(connected: boolean) {
  const [tick, setTick] = useState(0);
  const refresh = useCallback(() => setTick(n => n + 1), []);
  useEffect(() => {
    if (!connected) return;
    const visible = () => { if (!document.hidden) refresh(); };
    const timer = window.setInterval(visible, 20_000);
    document.addEventListener("visibilitychange", visible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [connected, refresh]);
  return { tick, refresh };
}

export function useAttentionBadge(api: TeamClient | undefined, revision: number) {
  const [snapshot, setSnapshot] = useState<{ api: TeamClient; counts: AttentionCounts } | null>(null);
  const { tick, refresh } = useRefresh(Boolean(api));
  useEffect(() => {
    if (!api || document.hidden) return;
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      api.request<AttentionCounts>(path + "/counts", { signal: controller.signal })
        .then(counts => { if (!controller.signal.aborted) setSnapshot({ api, counts }); })
        .catch(() => { if (!controller.signal.aborted) setSnapshot(null); });
    }, 90);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [api, revision, tick]);
  const counts = snapshot?.api === api ? snapshot?.counts : undefined;
  return { actionable: counts?.actionable ?? 0, unread: counts?.unread ?? 0, available: !!counts, refresh };
}

function describe(source: AttentionSource) {
  switch (source.kind) {
    case "approval":
      return { Icon: ShieldQuestion, label: "待审批", tone: "action", destination: "打开审批" };
    case "issue": {
      const status = { open: "待处理", in_progress: "进行中", review: "待验收", completed: "已完成" };
      return { Icon: ListTodo, label: "事项 #" + source.number + " · " + status[source.status],
        tone: "action", destination: "打开事项" };
    }
    case "turn": {
      const reasons = { end_turn: "本轮已完成", cancelled: "本轮已取消", failed: "本轮失败",
        refusal: "助手拒绝继续", max_tokens: "已达回复长度上限", max_turn_requests: "已达调用上限" };
      return { Icon: SquareTerminal, label: reasons[source.reason],
        tone: source.reason === "failed" ? "failed" : "info", destination: "打开会话" };
    }
    case "task":
      return { Icon: Bot, label: source.status === "failed" ? "助手任务失败" : "助手任务已完成",
        tone: source.status === "failed" ? "failed" : "info", destination: "打开任务话题" };
    case "reply":
      return { Icon: MessageCircleReply, label: "回复我的", tone: "info", destination: "打开回复" };
  }
}

interface Props {
  api: TeamClient;
  revision: number;
  onChange?: () => void;
  onSession: (id: string, turnId?: string, approvalId?: string) => void | Promise<void>;
  onIssue: (number: number) => void | Promise<void>;
  onThread: (roomId: string, threadId: string, title: string, messageId?: string) => void | Promise<void>;
}

export default function AttentionInbox({ api, revision, onChange, onSession, onIssue, onThread }: Props) {
  const [filter, setFilter] = useState<AttentionFilter>("all");
  const [cursors, setCursors] = useState<(AttentionCursor | undefined)[]>([undefined]);
  const [snapshot, setSnapshot] = useState<{ api: TeamClient; url: string; data: AttentionPage } | null>(null);
  const [loadError, setLoadError] = useState("");
  const [actionError, setActionError] = useState("");
  const [working, setWorking] = useState("");
  const { tick, refresh } = useRefresh(true);
  const before = cursors.at(-1);
  const query = new URLSearchParams({ filter });
  if (before) {
    query.set("before_at", String(before.at));
    query.set("before_id", before.id);
  }
  const url = path + "?" + query;
  const page = snapshot?.api === api && snapshot.url === url ? snapshot.data : undefined;

  useEffect(() => {
    if (document.hidden) return;
    const controller = new AbortController();
    setLoadError("");
    api.request<AttentionPage>(url, { signal: controller.signal }).then(data => {
      if (!controller.signal.aborted) setSnapshot({ api, url, data });
    }).catch(e => {
      if (!controller.signal.aborted) { setSnapshot(null); setLoadError(errorText(e)); }
    });
    return () => controller.abort();
  }, [api, url, revision, tick]);

  function selectFilter(value: AttentionFilter) {
    setCursors([undefined]); setFilter(value); setActionError("");
  }
  async function mark(item: AttentionItem, state: AttentionReceiptState) {
    const body: SetAttentionReceipt = { id: item.id, revision: item.revision, state };
    await api.request<void>(path + "/receipt", { method: "PUT", body: JSON.stringify(body) });
    onChange?.();
  }
  async function act(item: AttentionItem, action: "open" | AttentionReceiptState) {
    setWorking(item.id); setActionError("");
    try {
      if (action !== "open") {
        await mark(item, action);
      } else {
        if (!item.read) {
          // Another member may already have completed this item. Its original
          // session or issue still has its own live access check and can open.
          try { await mark(item, "read"); } catch (e) { setActionError(errorText(e)); }
        }
        const source = item.source;
        switch (source.kind) {
          case "approval": await onSession(source.session_id, undefined, source.approval_id); break;
          case "turn": await onSession(source.session_id, source.turn_id); break;
          case "issue": await onIssue(source.number); break;
          case "task": await onThread(source.room_id, source.thread_id, item.title); break;
          case "reply": await onThread(source.room_id, source.thread_id, item.context, source.message_id); break;
        }
      }
    } catch (e) {
      setActionError(errorText(e));
    } finally {
      setWorking(""); refresh();
    }
  }

  return <section className="attention-inbox" id="attention-inbox" aria-label="统一待处理">
    <div className="attention-toolbar">
      <div className="attention-filters" aria-label="筛选待处理记录" role="group">
        {filters.map(f => <button key={f.id} aria-pressed={filter === f.id}
          onClick={() => selectFilter(f.id)}>{f.name}</button>)}
      </div>
      <button className="attention-refresh" aria-label="刷新待处理" title="刷新待处理"
        onClick={() => { refresh(); onChange?.(); }}><RefreshCw size={15} /></button>
    </div>
    {(loadError || actionError) && <div className="attention-error" role="alert">
      {actionError || loadError}<button className="team-link" onClick={() => { setActionError(""); refresh(); }}>重新读取</button>
    </div>}
    {!page && !loadError && <p className="attention-empty" role="status"><Bell size={19} />正在读取待办和动态…</p>}
    {page?.items.length === 0 && <p className="attention-empty" role="status"><CircleCheck size={22} />
      {before ? "这一页没有更多记录" : filters.find(f => f.id === filter)?.empty}</p>}
    {page && page.items.length > 0 && <ul className="attention-list">
      {page.items.map(item => {
        const { Icon, label, tone, destination } = describe(item.source);
        const actionable = tone === "action";
        return <li key={item.id} className="attention-entry" data-attention-id={item.id}
          data-attention-kind={item.source.kind} data-unread={!item.read} aria-busy={working === item.id}>
          <button className="attention-open" disabled={!!working} title={destination}
            aria-label={destination + " · " + item.title} onClick={() => void act(item, "open")}>
            <span className={"attention-glyph " + tone}><Icon size={19} aria-hidden="true" /></span>
            <span className="attention-copy">
              <span className="attention-meta"><span className={"attention-label " + tone}>{label}</span>
                {!item.read && <span className="attention-unread">未读</span>}</span>
              <strong>{item.title}</strong>{item.context && <span className="attention-context">{item.context}</span>}
            </span>
            <ArrowUpRight size={15} className="attention-open-arrow" aria-hidden="true" />
          </button>
          <div className="attention-side">
            <time dateTime={new Date(item.at).toISOString()}>{dateFormat.format(item.at)}</time>
            <div className="attention-actions">
              {!item.read && <button disabled={!!working} onClick={() => void act(item, "read")}><Check size={13} />标为已读</button>}
              {!actionable && <button disabled={!!working} onClick={() => void act(item, item.dismissed ? "restore" : "dismissed")}>
                {item.dismissed ? <ArchiveRestore size={13} /> : <Archive size={13} />}{item.dismissed ? "恢复" : "收起"}</button>}
            </div>
          </div>
        </li>;
      })}
    </ul>}
    {(before || page?.next_before) && <div className="attention-pages">
      <button className="btn btn-ghost btn-sm" disabled={!before} onClick={() => setCursors(list => list.slice(0,-1))}><ArrowLeft size={14} />上一页</button>
      <span>第 {cursors.length} 页</span>
      <button className="btn btn-ghost btn-sm" disabled={!page?.next_before}
        onClick={() => { if (page?.next_before) setCursors(list => [...list,page.next_before]); }}>下一页<ArrowRight size={14} /></button>
    </div>}
  </section>;
}
