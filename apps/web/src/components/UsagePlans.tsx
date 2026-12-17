import { ArrowLeft, CalendarDays, Layers3, RefreshCw, SlidersHorizontal } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import type { CreditCallState } from "../generated/CreditCallState";
import type { ProviderPlanStatus } from "../generated/ProviderPlanStatus";
import type { UsageAccount } from "../generated/UsageAccount";
import type { UsageDashboard } from "../generated/UsageDashboard";
import type { UsageModel } from "../generated/UsageModel";
import type { UsageReport } from "../generated/UsageReport";
import type { TeamClient } from "../protocol/teamClient";
import type { Principal } from "../protocol/types";
import { SubscriptionPoolsPanel } from "./SubscriptionPoolsPanel";
import { DAY, calls, chartBuckets, number, recentDays, shortDate, startOfDay, tokens, type ChartMetric, type UsageRange } from "./usageView";
import "./usage-plans.css";

const stamp = new Intl.DateTimeFormat("zh-CN", {
  month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false,
});
const ledgerTime = new Intl.DateTimeFormat("zh-CN", {
  timeZone: "UTC", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hour12: false,
});
const modelKey = (value: UsageModel) => JSON.stringify([value.provider, value.model]);
const statusLabels: Record<CreditCallState, string> = {
  measured: "已计量", held: "预留中", rejected: "已拒绝", unverified: "待核实",
};
const message = (error: unknown) => error instanceof Error ? error.message : "服务器未能返回用量";

export interface UsagePlansProps {
  api: TeamClient;
  principal?: Principal;
  revision?: number;
  onBack?: () => void;
  hideSubscriptionPools?: boolean;
  onOpenModelsSettings?: () => void;
}

export default function UsagePlans({
  api,
  principal,
  revision = 0,
  onBack,
  hideSubscriptionPools = false,
  onOpenModelsSettings,
}: UsagePlansProps) {
  const identity = JSON.stringify([principal?.space_id, principal?.member_id, principal?.role]);
  // Reset the selected member and the model menu with the authenticated identity.
  return (
    <UsageContent
      key={identity}
      api={api}
      principal={principal}
      teamRevision={revision}
      onBack={onBack}
      hideSubscriptionPools={hideSubscriptionPools}
      onOpenModelsSettings={onOpenModelsSettings}
    />
  );
}

function UsageContent({
  api,
  principal,
  teamRevision = 0,
  onBack,
  hideSubscriptionPools = false,
  onOpenModelsSettings,
}: {
  api: TeamClient;
  principal?: Principal;
  teamRevision?: number;
  onBack?: () => void;
  hideSubscriptionPools?: boolean;
  onOpenModelsSettings?: () => void;
}) {
  const [period, setPeriod] = useState<number | "custom">(7);
  const [range, setRange] = useState<UsageRange>(() => recentDays(7));
  const [draft, setDraft] = useState(range);
  const [editingDates, setEditingDates] = useState(false);
  const [member, setMember] = useState("");
  const [model, setModel] = useState<UsageModel | null>(null);
  const [revision, setRevision] = useState(0);
  const [entry, setEntry] = useState<{ api: TeamClient; path: string; data: UsageDashboard } | null>(null);
  const [failure, setFailure] = useState("");
  const [busy, setBusy] = useState(true);
  const dates = period === "custom" ? range : recentDays(period);
  const query = new URLSearchParams({
    from_ms: String(startOfDay(dates.start)), until_ms: String(startOfDay(dates.end) + DAY),
  });
  if (member) query.set("member_id", member);
  if (model) { query.set("provider", model.provider); query.set("model", model.model); }
  const path = "/team/usage?" + query;
  const options = entry?.api === api ? entry.data : null;
  const data = entry?.api === api && entry.path === path ? entry.data : null;
  const current = data?.accounts.find(person => person.member_id === principal?.member_id)
    ?? (data?.accounts.length === 1 ? data.accounts[0] : undefined);
  const refresh = () => setRevision(value => value + 1);

  useEffect(() => {
    const controller = new AbortController();
    let timer: number | undefined;
    function schedule(ms: number) {
      timer = window.setTimeout(() => { if (!document.hidden) setRevision(value => value + 1); }, ms);
    }
    function onVisible() { if (!document.hidden) setRevision(value => value + 1); }
    setBusy(true); setFailure("");
    api.request<UsageDashboard>(path, { signal: controller.signal }).then(next => {
      if (controller.signal.aborted) return;
      setEntry({ api, path, data: next }); setBusy(false);
      schedule(60_000);
    }).catch(error => {
      if (!controller.signal.aborted) { setFailure(message(error)); setBusy(false); schedule(60_000); }
    });
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      controller.abort(); window.clearTimeout(timer); document.removeEventListener("visibilitychange", onVisible);
    };
  }, [api, path, revision]);

  function setPreset(days: number) {
    setPeriod(days); setRange(recentDays(days)); setEditingDates(false);
  }
  function applyDates(event: FormEvent) {
    event.preventDefault();
    if (!draft.start || !draft.end || draft.start > draft.end) return;
    setRange(draft); setPeriod("custom"); setEditingDates(false);
  }
  const choices = options?.report.model_choices ?? [];
  const visibleChoices = model && !choices.some(choice => modelKey(choice) === modelKey(model)) ? [model, ...choices] : choices;

  return <div className="usage-plans" id="usage-plans">
    <div className="usage-toolbar">
      {onBack && <button className="btn btn-ghost" onClick={onBack}><ArrowLeft size={15} />返回</button>}
      <div className="usage-segment" role="group" aria-label="统计周期">
        {[[1, "今天"], [7, "近 7 天"], [30, "近 30 天"]].map(([span, label]) =>
          <button key={span} aria-pressed={period === span && !editingDates} onClick={() => setPreset(Number(span))}>{label}</button>)}
        <button aria-pressed={editingDates || period === "custom"} onClick={() => {
          setDraft(dates); setEditingDates(open => !open);
        }}><CalendarDays size={14} />自选日期</button>
      </div>
      <label className="usage-filter">模型<select value={model ? modelKey(model) : ""} onChange={event => {
        setModel(visibleChoices.find(choice => modelKey(choice) === event.target.value) ?? null);
      }}><option value="">全部模型</option>{visibleChoices.map(choice =>
        <option key={modelKey(choice)} value={modelKey(choice)}>{choice.model} · {choice.provider}</option>)}</select></label>
      {options?.can_view_members && <label className="usage-filter">成员<select value={member} onChange={event => {
        setMember(event.target.value); setModel(null);
      }}><option value="">全空间</option>{options.accounts.map(person =>
        <option key={person.member_id} value={person.member_id}>{person.display_name}</option>)}</select></label>}
      <button type="button" className="btn usage-refresh" onClick={refresh} disabled={busy} aria-label="刷新用量和套餐">
        <RefreshCw size={15} className={busy ? "usage-refreshing" : ""} />刷新
      </button>
    </div>
    {editingDates && <form className="usage-dates" onSubmit={applyDates}>
      <label>开始日期 <input required type="date" min="1970-01-01" max={draft.end || undefined} value={draft.start}
        onChange={e => setDraft({ ...draft, start: e.target.value })} /></label>
      <label>结束日期 <input required type="date" min={draft.start || "1970-01-01"} value={draft.end}
        onChange={e => setDraft({ ...draft, end: e.target.value })} /></label>
      <button className="btn btn-primary">应用日期</button>
    </form>}
    {failure && <div className="error-banner" role="alert">{failure} <button className="btn btn-sm" onClick={refresh}>重试</button></div>}
    {hideSubscriptionPools ? (
      onOpenModelsSettings && (
        <div className="usage-card" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap", padding: "10px 14px" }}>
          <span className="usage-note" style={{ margin: 0 }}>
            模型订阅池、账号导入与轮换策略已移至「模型」设置页统一管理。
          </span>
          <button
            type="button"
            className="btn btn-sm"
            onClick={onOpenModelsSettings}
          >
            <Layers3 size={14} />
            <span>前往模型设置</span>
          </button>
        </div>
      )
    ) : (
      <SubscriptionPoolsPanel api={api} principal={principal} revision={teamRevision + revision} onChanged={refresh} />
    )}
    {!data && busy && <p className="usage-note" role="status">正在读取共享额度账本…</p>}
    {data && <>
      {!data.metering_enabled && <p className="usage-notice">当前服务器未启用共享计量。页面可查看此前已记入账本的调用。</p>}
      <section className="usage-metrics" aria-label="额度和用量">
        <div className="usage-balance"><span>空间可用额度</span><strong>{number.format(data.available)}</strong>
          <small>{data.debt ? "待补额度 " + number.format(data.debt) : data.metering_enabled ? "当前可供成员使用" : "共享计量未开启"}</small></div>
        <div><span>本期已扣额度</span><strong>{number.format(data.report.totals.charged)}</strong>
          <small>{data.report.totals.unverified > 0 && "含待核实扣额 · "}另有 {number.format(data.report.totals.pending)} 额度预留中</small></div>
        <div><span>本期已计量 Token</span><strong>{data.report.totals.measured ? number.format(tokens(data.report.totals.tokens)) : "—"}</strong>
          <small>{number.format(data.report.totals.measured)} 笔已回传用量</small></div>
        <div><span>本期模型调用</span><strong>{number.format(calls(data.report.totals))}</strong>
          <small>{number.format(data.report.totals.unverified)} 笔待核实 · {number.format(data.report.totals.rejected)} 笔已拒绝</small></div>
      </section>
      <div className="usage-middle">
        <Trend key={path} report={data.report} />
        <PlanList
          providers={data.providers}
          asOf={data.as_of}
          hideSubscriptionPools={hideSubscriptionPools}
          onOpenModelsSettings={onOpenModelsSettings}
        />
      </div>
      <Breakdown key={path} data={data} />
      <Accounts api={api} accounts={data.accounts} canViewMembers={data.can_view_members} current={current} refresh={refresh} />
    </>}
  </div>;
}

const metricNames: Record<ChartMetric, string> = { charged: "额度", tokens: "Token", calls: "调用" };
function Trend({ report }: {report: UsageReport}) {
  const [metric, setMetric] = useState<ChartMetric>("charged");
  const [selection, setSelection] = useState<number | null>(null);
  const buckets = chartBuckets(report.from_ms, report.until_ms, report.days, metric);
  const peak = Math.max(1, ...buckets.map(bucket => bucket.value));
  const lastActive = buckets.reduce((last, bucket, index) => bucket.value > 0 ? index : last, buckets.length - 1);
  const index = selection ?? lastActive;
  const selected = buckets[index];
  function interval(bucket: typeof selected) {
    const start = shortDate(bucket.start), end = shortDate(bucket.end);
    return start === end ? start : start + "–" + end;
  }
  const hasData = metric === "tokens" ? report.totals.measured > 0 : calls(report.totals) > 0;
  return <section className="usage-card usage-trend">
    <div className="usage-heading"><h2>用量趋势</h2><div className="usage-switch" role="group" aria-label="趋势指标">
      {(Object.keys(metricNames) as ChartMetric[]).map(key =>
        <button key={key} aria-pressed={metric === key} onClick={() => setMetric(key)}>{metricNames[key]}</button>)}
    </div></div>
    <div className="usage-chart-readout">{hasData
      ? <><span>{interval(selected)}</span><strong>{number.format(selected.value)}</strong><span>{metricNames[metric]}</span></>
      : <span>{calls(report.totals) ? "所选期间尚无已回传的 Token 用量" : "所选期间没有调用记录"}</span>}</div>
    <div className="usage-chart" role="group" aria-label="按时间查看" style={{ gridTemplateColumns: "repeat(" + buckets.length + ", minmax(0, 1fr))" }}>
      {buckets.map((bucket, i) => <button key={bucket.start} disabled={!hasData}
        type="button" aria-pressed={i === index} aria-label={interval(bucket) + "，" + number.format(bucket.value) + " " + metricNames[metric]}
        title={interval(bucket) + " · " + number.format(bucket.value)} onClick={() => setSelection(i)}
        onFocus={() => setSelection(i)} onMouseEnter={() => setSelection(i)}>
        <span style={{ height: bucket.value ? Math.max(2, bucket.value * 100 / peak) + "%" : "1px" }} />
      </button>)}
    </div>
    <div className="usage-chart-axis"><span>{shortDate(report.from_ms)}</span><span>UTC</span><span>{shortDate(report.until_ms - 1)}</span></div>
  </section>;
}

function PlanList({
  providers,
  asOf,
  hideSubscriptionPools = false,
  onOpenModelsSettings,
}: {
  providers: ProviderPlanStatus[];
  asOf: number;
  hideSubscriptionPools?: boolean;
  onOpenModelsSettings?: () => void;
}) {
  return <section className="usage-card usage-routing">
    <div className="usage-heading"><h2><Layers3 size={16} />供应商入口</h2><time dateTime={new Date(asOf).toISOString()}
      title={"本地更新时间 " + stamp.format(asOf)}>{new Date(asOf).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" })} 更新</time></div>
    {!providers.length && <p className="usage-note">服务器尚未配置模型供应商入口。</p>}
    {providers.map(provider => <div className="usage-provider" key={provider.provider}>
      <div className="usage-provider-name"><strong>{provider.provider}</strong>
        <small>{provider.metered ? "共享计量" : "未纳入共享计量"}</small></div>
      <p className="usage-single">
        {hideSubscriptionPools && onOpenModelsSettings ? (
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            style={{ padding: "2px 6px", color: "var(--accent-text)" }}
            onClick={onOpenModelsSettings}
          >
            在「模型」设置中管理账号导入、轮换与冷却状态 →
          </button>
        ) : (
          <a href="#subscription-pools" style={{ color: "var(--accent-text)", textDecoration: "none" }}>
            账号导入、轮换与冷却状态见上方「订阅池与账号导入」
          </a>
        )}
      </p>
    </div>)}
  </section>;
}

function Breakdown({ data }: { data: UsageDashboard }) {
  const [tab, setTab] = useState<"model" | "member" | "recent">("model");
  const { report } = data;
  const name = (id: string) => data.accounts.find(a => a.member_id === id)?.display_name ?? id;
  const rows = tab === "model"
    ? report.models.map(row => ({ key: modelKey(row.model), title: row.model.model, sub: row.model.provider, totals: row.totals }))
    : report.members.map(row => ({ key: row.member_id, title: name(row.member_id), sub: "", totals: row.totals }));
  rows.sort((a, b) => b.totals.charged - a.totals.charged || calls(b.totals) - calls(a.totals) || a.title.localeCompare(b.title));
  return <section className="usage-card usage-breakdown">
    <div className="usage-heading"><h2>用量明细</h2><div className="usage-switch" role="group" aria-label="明细分组">
      <button aria-pressed={tab === "model"} onClick={() => setTab("model")}>按模型</button>
      {data.can_view_members && <button aria-pressed={tab === "member"} onClick={() => setTab("member")}>按成员</button>}
      <button aria-pressed={tab === "recent"} onClick={() => setTab("recent")}>最近调用</button>
    </div></div>
    {tab === "recent" ? <>
      <p className="usage-note">最多显示最近 25 笔有权查看的调用。时间为 UTC。</p>
      {report.recent.length ? <div className="usage-table-wrap"><table><thead><tr>
        <th>调用时间</th><th>模型</th>{data.can_view_members && <th>成员</th>}<th>状态</th><th>Token</th><th>已扣 / 预留</th>
      </tr></thead><tbody>{report.recent.map((row, i) => <tr key={i}>
        <td>{ledgerTime.format(row.created_at)}</td><th scope="row">{row.model.model}<small>{row.model.provider}</small></th>
        {data.can_view_members && <td>{name(row.member_id)}</td>}<td>{statusLabels[row.state]}</td>
        <td>{row.tokens ? number.format(tokens(row.tokens)) : "—"}</td>
        <td>{row.charged === null ? "—" : number.format(row.charged)} / {number.format(row.reserved)}</td>
      </tr>)}</tbody></table></div> : <p className="usage-no-rows">所选期间没有可查看的调用明细。</p>}
    </> : rows.length ? <div className="usage-table-wrap"><table><thead><tr>
      <th>{tab === "model" ? "模型" : "成员"}</th><th>调用</th><th>输入 Token</th><th>输出 Token</th><th>缓存读 / 写</th><th>已扣额度</th>
    </tr></thead><tbody>{rows.map(row => <tr key={row.key}>
      <th scope="row">{row.title}{row.sub && <small>{row.sub}</small>}</th><td>{number.format(calls(row.totals))}</td>
      <td>{row.totals.measured ? number.format(row.totals.tokens.input) : "—"}</td>
      <td>{row.totals.measured ? number.format(row.totals.tokens.output) : "—"}</td>
      <td>{row.totals.measured ? number.format(row.totals.tokens.cache_read) + " / " + number.format(row.totals.tokens.cache_write) : "—"}</td>
      <td>{number.format(row.totals.charged)}</td>
    </tr>)}</tbody></table></div> : <p className="usage-no-rows">所选条件下没有调用记录。</p>}
  </section>;
}

function Accounts({ api, accounts, canViewMembers, current, refresh }: {
  api: TeamClient; accounts: UsageAccount[]; canViewMembers: boolean; current?: UsageAccount; refresh: () => void;
}) {
  const [editing, setEditing] = useState<UsageAccount | null>(null);
  const [amount, setAmount] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  async function save(clear: boolean) {
    if (!editing || busy) return;
    const units = Number(amount);
    if (!clear && (!amount.trim() || !Number.isSafeInteger(units) || units < 0)) {
      setError("上限需要填写零或正整数。"); return;
    }
    setBusy(true); setError(""); setNotice("");
    try {
      await api.request("/model-credits/members/" + encodeURIComponent(editing.member_id) + "/cap",
        clear ? { method: "DELETE" } : { method: "PUT", body: JSON.stringify({ units }) });
      setNotice(editing.display_name + " 的额度上限已更新。"); setEditing(null); refresh();
    } catch (err) { setError(message(err)); }
    finally { setBusy(false); }
  }
  if (!canViewMembers) return current && <section className="usage-card usage-own-account"><h2>我的额度</h2>
    <p>累计已扣和预留 <strong>{number.format(current.committed)}</strong> ·
      {current.cap === null ? " 未设置个人上限" : " 个人累计上限 " + number.format(current.cap)}</p></section>;
  return <details className="usage-card usage-accounts">
    <summary><SlidersHorizontal size={16} />成员额度 <small>累计已扣和预留 · 个人上限</small></summary>
    <div className="usage-table-wrap"><table><thead><tr><th>成员</th><th>累计已扣和预留</th><th>累计上限</th><th /></tr></thead>
      <tbody>{accounts.map(person => <tr key={person.member_id}><th scope="row">{person.display_name}</th>
        <td>{number.format(person.committed)}</td><td>{person.cap === null ? "未设置" : number.format(person.cap)}</td>
        <td>{person.can_set_cap && <button className="btn btn-sm" disabled={busy} onClick={() => {
          setEditing(person); setAmount(person.cap === null ? "" : String(person.cap)); setError(""); setNotice("");
        }}>设置上限</button>}</td></tr>)}</tbody></table></div>
    {editing && <form className="usage-edit-cap" onSubmit={e => { e.preventDefault(); void save(false); }}>
      <label>{editing.display_name} 的累计上限<input type="number" autoFocus required min="0" max={Number.MAX_SAFE_INTEGER} step="1"
        value={amount} onChange={e => setAmount(e.target.value)} /></label>
      <button className="btn btn-primary" disabled={busy}>保存</button>
      {editing.cap !== null && <button type="button" className="btn" disabled={busy} onClick={() => void save(true)}>解除上限</button>}
      <button type="button" className="btn btn-ghost" disabled={busy} onClick={() => { setEditing(null); setError(""); }}>取消</button>
    </form>}
    {error && <p className="error-banner" role="alert">{error}</p>}
    {notice && <p className="usage-note" role="status">{notice}</p>}
  </details>;
}
