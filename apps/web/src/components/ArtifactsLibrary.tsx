import {
  ArrowLeft, ArrowRight, ArrowUpRight, Download, File, FileImage, FileText, FolderOpen,
  GitBranch, History, Layers, LockKeyhole, Plus, RefreshCw, Search, Users, X,
} from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import type { ArtifactPage } from "../generated/ArtifactPage";
import type { ArtifactSummary } from "../generated/ArtifactSummary";
import type { ArtifactVersion } from "../generated/ArtifactVersion";
import type { ArtifactVersions } from "../generated/ArtifactVersions";
import type { PublishArtifact } from "../generated/PublishArtifact";
import type { PublishArtifactVersion } from "../generated/PublishArtifactVersion";
import type { SessionAccess, TeamClient } from "../protocol/teamClient";
import { roleCan, type Principal, type SessionSummary, type WorktreeEntry } from "../protocol/types";
import { MarkdownContent } from "./MarkdownContent";
import "./artifacts-library.css";

interface Props {
  api: TeamClient;
  principal: Principal;
  sessions: SessionSummary[];
  onSession: (id: string) => Promise<void>;
  revision: number;
}

const catalog = "/team/artifacts";
const historyPath = (id: string) => catalog + "/" + encodeURIComponent(id) + "/versions";
const previewChars = 24_000;
const imageTypes = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const date = (ts: number) => new Date(ts).toLocaleString("zh-CN", { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
const size = (n: number) => n < 1024 ? n + " B" : (n / 1024).toFixed(n < 10240 ? 1 : 0) + " KiB";
const sessionTitle = (session: SessionSummary) => session.config.title || "会话 " + session.id.slice(-8);
const errText = (err: unknown, fallback: string) => err instanceof Error ? err.message : fallback;

function FileMark({ kind }: { kind: string }) {
  const Icon = imageTypes.includes(kind) ? FileImage : kind.startsWith("text/") ? FileText : File;
  return <span className="artifact-mark"><Icon size={19} aria-hidden="true" /></span>;
}

function SnapshotPreview({ api, artifact, entry }: { api: TeamClient; artifact: ArtifactSummary; entry: ArtifactVersion }) {
  const [preview, setPreview] = useState<{ url: string; text: string | null; clipped: boolean } | null>(null);
  const [error, setError] = useState("");
  const [failedImage, setFailedImage] = useState(false);
  const [retry, setRetry] = useState(0);
  const raster = imageTypes.includes(entry.media_type);
  useEffect(() => {
    const controller = new AbortController();
    let url = "";
    setPreview(null); setError(""); setFailedImage(false);
    api.request<{ base64: string }>(historyPath(artifact.id) + "/" + entry.version + "/content", { signal: controller.signal })
      .then(({ base64 }) => {
        if (controller.signal.aborted) return;
        const bytes = Uint8Array.from(atob(base64), ch => ch.charCodeAt(0));
        if (bytes.length !== entry.size) throw new Error("收到的文件大小与版本记录不符，请重新读取。");
        const isText = entry.media_type === "text/plain" || entry.media_type === "text/markdown";
        const text = isText ? new TextDecoder().decode(bytes) : null;
        const blob = new Blob([bytes], { type: raster ? entry.media_type : "application/octet-stream" });
        url = URL.createObjectURL(blob);
        setPreview({ url, text: text?.slice(0, previewChars) ?? null, clipped: (text?.length ?? 0) > previewChars });
      }).catch(err => { if (!controller.signal.aborted) setError(errText(err, "读取文件失败")); });
    return () => { controller.abort(); if (url) URL.revokeObjectURL(url); };
  }, [api, artifact.id, entry.version, entry.media_type, entry.size, raster, retry]);

  return <section className="artifact-preview" aria-label="文件预览">
    <div className="artifact-preview-head"><h3>文件预览</h3>
      {preview && <a className="artifact-action" download={artifact.path.split("/").pop()} href={preview.url}><Download size={14} />下载原文件</a>}
    </div>
    {error ? <div className="artifact-state" role="alert">{error}<button className="btn" onClick={() => setRetry(n => n + 1)}>重试</button></div>
      : !preview ? <p className="artifact-state" role="status">正在读取此版本…</p>
      : preview.text !== null ? <>{!preview.text ? <p className="artifact-state">这是一个空文件。</p>
        : entry.media_type === "text/markdown" ? <div className="artifact-rich"><MarkdownContent text={preview.text} /></div>
        : <pre className="artifact-code">{preview.text}</pre>}
        {preview.clipped && <small>预览显示前 {previewChars.toLocaleString()} 个字符，下载可查看全文。</small>}</>
      : raster && !failedImage ? <div className="artifact-image"><img src={preview.url} alt={artifact.title} onError={() => setFailedImage(true)} /></div>
      : <div className="artifact-state"><File size={24} /><span>{failedImage ? "图片无法解码，可下载原文件查看。" : "此格式可下载到本机查看。"}</span></div>}
  </section>;
}

function ArtifactDetail({ api, artifact, sessions, onSession, onVersion, canWrite, revision }: {
  api: TeamClient; artifact: ArtifactSummary; sessions: SessionSummary[]; onSession: Props["onSession"];
  onVersion: () => void; canWrite: boolean; revision: number;
}) {
  const [chosen, setChosen] = useState<ArtifactVersion | null>(null);
  const [page, setPage] = useState<ArtifactVersions>({ versions: [], has_more: false });
  const [before, setBefore] = useState<number | null>(null);
  const [access, setAccess] = useState(false);
  const [error, setError] = useState("");
  const [historyBusy, setHistoryBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const version = chosen ?? artifact.latest;
  const session = sessions.find(row => row.id === artifact.session_id);
  useEffect(() => { setBefore(null); }, [artifact.latest.version]);
  useEffect(() => {
    const controller = new AbortController();
    setAccess(false);
    if (canWrite) api.access(artifact.session_id, controller.signal).then(value => {
      if (!controller.signal.aborted) setAccess(value.can_control);
    }).catch(() => {});
    return () => controller.abort();
  }, [api, artifact.session_id, revision, canWrite]);
  useEffect(() => {
    const controller = new AbortController();
    setHistoryBusy(true); setError("");
    api.request<ArtifactVersions>(historyPath(artifact.id) + (before ? "?before=" + before : ""), { signal: controller.signal })
      .then(result => {
        if (controller.signal.aborted) return;
        setPage(current => ({
          versions: before ? [...current.versions.filter(v => v.version >= before), ...result.versions] : result.versions,
          has_more: result.has_more,
        }));
      }).catch(err => { if (!controller.signal.aborted) setError(errText(err, "版本记录读取失败")); })
      .finally(() => { if (!controller.signal.aborted) setHistoryBusy(false); });
    return () => controller.abort();
  }, [api, artifact.id, artifact.latest.version, before, reload]);
  const versions = [artifact.latest, ...page.versions.filter(v => v.version !== artifact.latest.version)];
  if (chosen && !versions.some(v => v.version === chosen.version)) versions.push(chosen);
  return <article className="artifact-detail">
    <div className="artifact-detail-title"><FileMark kind={artifact.latest.media_type} /><div><h2>{artifact.title}</h2><code>{artifact.path}</code></div></div>
    <div className="artifact-detail-tools"><span>{artifact.private ? <LockKeyhole size={14} /> : <Users size={14} />}{artifact.private ? "仅本人可见" : "空间成员可见"}</span>
      <button className="artifact-action" onClick={() => void onSession(artifact.session_id).catch(e => setError(errText(e, "无法打开来源会话")))}>
        <GitBranch size={14} />{session ? sessionTitle(session) : "来源会话"}<ArrowUpRight size={12} /></button>
    </div>
    <div className="artifact-version-bar"><label><History size={15} />版本
      <select aria-label="查看版本" value={version.version} onChange={e => {
        const match = versions.find(v => v.version === Number(e.target.value));
        setChosen(match?.version === artifact.latest.version ? null : match ?? null);
      }}>{versions.map(v => <option key={v.version} value={v.version}>v{v.version}{v.version === artifact.latest.version ? " · 最新" : ""}</option>)}</select>
    </label>{page.has_more && <button className="artifact-action" disabled={historyBusy} onClick={() => setBefore(page.versions.at(-1)?.version ?? null)}>更早版本</button>}
      {access && <button className="artifact-action" onClick={onVersion}><Plus size={14} />发布新版本</button>}
    </div>
    {error && <div className="artifact-error" role="alert">{error}<button className="artifact-action" onClick={() => setReload(n => n + 1)}>重试</button></div>}
    <div className="artifact-byline">{version.author_name} 发布于 {date(version.created_at)}<span>·</span>{size(version.size)}</div>
    {version.notes && <p className="artifact-notes">{version.notes}</p>}
    {version.labels.length > 0 && <div className="artifact-labels">{version.labels.map(label => <span key={label}>{label}</span>)}</div>}
    <SnapshotPreview key={version.version} api={api} artifact={artifact} entry={version} />
  </article>;
}

function PublishForm({ api, sessions, base, onSave, onClose }: {
  api: TeamClient; sessions: SessionSummary[]; base: ArtifactSummary | null; onSave: (row: ArtifactSummary) => void; onClose: () => void;
}) {
  const [sessionId, setSessionId] = useState(base?.session_id ?? "");
  const [path, setPath] = useState(base?.path ?? "");
  const [manualPath, setManualPath] = useState(false);
  const [title, setTitle] = useState("");
  const [notes, setNotes] = useState("");
  const [labels, setLabels] = useState(base?.latest.labels.join("，") ?? "");
  const [files, setFiles] = useState<WorktreeEntry[]>([]);
  const [access, setAccess] = useState<SessionAccess | null>(null);
  const [sourceHint, setSourceHint] = useState("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    setAccess(null); setFiles([]); setSourceHint(""); setError(""); setLoading(!!sessionId);
    if (sessionId) api.access(sessionId, controller.signal).then(async next => {
      if (controller.signal.aborted) return;
      setAccess(next);
      if (!next.can_control || base) return;
      const { entries } = await api.request<{ entries: WorktreeEntry[] }>(catalog + "/sources/" + encodeURIComponent(sessionId), { signal: controller.signal });
      if (!controller.signal.aborted) { setFiles(entries); if (!entries.length) setManualPath(true); }
    }).catch(err => {
      if (!controller.signal.aborted) { setSourceHint(errText(err, "暂时无法列出工作区文件")); setManualPath(true); }
    }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [api, sessionId, base]);
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy || !sessionId || !path.trim() || !access?.can_control) return;
    setError(""); setBusy(true);
    const meta = { notes: notes.trim(), labels: labels.split(/[，,]/).map(s => s.trim()).filter(Boolean) };
    const body: PublishArtifact | PublishArtifactVersion = base
      ? { ...meta, base_version: base.latest.version }
      : { ...meta, session_id: sessionId, path, title: title.trim() || undefined };
    try { onSave(await api.request<ArtifactSummary>(base ? historyPath(base.id) : catalog, { method: "POST", body: JSON.stringify(body) })); }
    catch (err) { setError(errText(err, "发布失败")); }
    finally { setBusy(false); }
  }
  return <form className="artifact-form" onSubmit={submit}>
    <div className="artifact-form-head"><h2>{base ? "发布新版本" : "发布产物"}</h2><button className="artifact-icon" type="button" onClick={onClose} disabled={busy} aria-label="关闭发布表单"><X size={17} /></button></div>
    {base ? <p className="artifact-form-lead">将从 <code>{base.path}</code> 重新读取文件，保存为 v{base.latest.version + 1}。</p>
      : <><label>来源会话<select required value={sessionId} onChange={e => {
        setSessionId(e.target.value); setPath(""); setManualPath(false); setAccess(null); setFiles([]);
      }}><option value="">选择一个会话</option>{sessions.map(s => <option key={s.id} value={s.id}>{sessionTitle(s)}</option>)}</select></label>
        {sessionId && access?.can_control && <label>工作区文件
          {!manualPath ? <select required value={path} onChange={e => {
            if (e.target.value === ":") { setManualPath(true); setPath(""); } else setPath(e.target.value);
          }}><option value="">{loading ? "正在读取文件…" : "选择文件"}</option>
            {files.map(f => <option key={f.path} value={f.path}>{f.path} · {size(f.size)}</option>)}
            <option value=":">手动填写相对路径…</option></select>
          : <input required value={path} maxLength={1024} placeholder="例如 reports/交付说明.md" onChange={e => setPath(e.target.value)} />}
          {manualPath && files.length > 0 && <button className="artifact-action" type="button" onClick={() => { setPath(""); setManualPath(false); }}>从文件列表选择</button>}
        </label>}
        {!sessions.length && <small>当前还没有会话。先在工作台创建会话并生成文件，即可在这里发布。</small>}
        <label>标题 <span>选填，默认使用文件名</span><input value={title} maxLength={120} onChange={e => setTitle(e.target.value)} /></label></>}
    {sourceHint && <small role="status">{sourceHint}</small>}
    {access && !access.can_control && <p className="artifact-error">你可以查看这个会话。发布文件需要先在会话中取得控制权。</p>}
    <label>版本说明 <span>选填</span><textarea rows={2} value={notes} maxLength={1200} onChange={e => setNotes(e.target.value)} /></label>
    <label>标签 <span>选填，用逗号分隔</span><input value={labels} maxLength={210} onChange={e => setLabels(e.target.value)} placeholder="例如 设计，交付" /></label>
    {error && <div className="artifact-error" role="alert">{error}</div>}
    <div className="artifact-form-foot"><small>{access ? access.private ? "仅你可见" : "跟随来源会话，空间成员可见" : "从有控制权的会话选择文件"} · 每个文件最多 1 MiB</small>
      <button className="btn btn-primary" disabled={busy || !access?.can_control || !path.trim()}>{busy ? "正在保存…" : "确认发布"}</button></div>
  </form>;
}

function Catalog({ api, principal, sessions, onSession, revision }: Props) {
  const [query, setQuery] = useState("");
  const [cursors, setCursors] = useState<string[]>([]);
  const before = cursors.at(-1);
  const [selected, setSelected] = useState("");
  const [page, setPage] = useState<ArtifactPage | null>(null);
  const [draft, setDraft] = useState<ArtifactSummary | "new" | null>(null);
  const [reload, setReload] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const canWrite = roleCan(principal.role, "prompt_session");
  useEffect(() => {
    const controller = new AbortController();
    const params = new URLSearchParams();
    if (query) params.set("q", query);
    if (before) params.set("before", before);
    api.request<ArtifactPage>(catalog + "?" + params, { signal: controller.signal }).then(result => {
      if (controller.signal.aborted) return;
      setError(""); setPage(result);
      setSelected(current => result.artifacts.some(a => a.id === current) ? current : result.artifacts[0]?.id ?? "");
    }).catch(err => { if (!controller.signal.aborted) { setError(errText(err, "读取产物库失败")); setPage(null); } });
    return () => controller.abort();
  }, [api, before, query, reload, revision]);
  const active = page?.artifacts.find(a => a.id === selected);
  return <section className="artifact-library" aria-label="产物库">
    <div className="artifact-toolbar"><label className="artifact-search"><Search size={16} /><input aria-label="搜索产物" placeholder="搜索标题、文件名或标签" value={query}
      maxLength={120} onChange={e => { setQuery(e.target.value); setCursors([]); setPage(null); setError(""); }} /></label>
      <button className="artifact-icon" onClick={() => setReload(n => n + 1)} aria-label="刷新产物库"><RefreshCw size={16} /></button>
      {canWrite && <button className="btn btn-primary" onClick={() => { setDraft("new"); setNotice(""); }}><Plus size={16} />发布产物</button>}
    </div>
    {notice && <p className="artifact-notice" role="status">{notice}</p>}
    {draft && <PublishForm key={draft === "new" ? "new" : draft.id} api={api} sessions={sessions} base={draft === "new" ? null : draft}
      onClose={() => setDraft(null)} onSave={row => {
        setDraft(null); setNotice("已保存「" + row.title + "」v" + row.latest.version);
        if (draft === "new") { setQuery(""); setCursors([]); }
        setSelected(row.id);
        setPage(old => ({ artifacts: [row, ...(old?.artifacts.filter(a => a.id !== row.id) ?? [])], has_more: old?.has_more ?? false }));
        setReload(n => n + 1);
      }} />}
    {error && <div className="artifact-error" role="alert">{error}</div>}
    {!page ? !error && <p className="artifact-state" role="status">正在读取产物库…</p>
      : !page.artifacts.length ? <div className="artifact-empty"><FolderOpen size={38} strokeWidth={1.3} />
        <h2>{query ? "没有找到匹配的产物" : "还没有可见的产物"}</h2>
        <p>{query ? "可以换个标题、文件名或标签搜索。" : canWrite ? "在会话工作区生成文件后，点击「发布产物」保存一份可回看的版本。" : "队友在可见会话中发布文件后，你可以在这里预览和下载。"}</p>
        {query && <button className="btn" onClick={() => setQuery("")}>清除搜索</button>}</div>
      : <div className="artifact-columns"><div className="artifact-list" aria-label="文件目录">
        <h2><Layers size={15} />已发布的文件</h2>
        {page.artifacts.map(row => <button key={row.id} className="artifact-list-row" aria-pressed={row.id === selected} onClick={() => { setSelected(row.id); setNotice(""); }}>
          <FileMark kind={row.latest.media_type} /><span className="artifact-row-text"><strong>{row.title}</strong><small>{row.latest.author_name} · {size(row.latest.size)}</small></span>
          <span className="artifact-v">v{row.latest.version}</span></button>)}
        {(cursors.length > 0 || page.has_more) && <div className="artifact-pages"><button className="artifact-action" disabled={!cursors.length} onClick={() => { setCursors(prev => prev.slice(0, -1)); setPage(null); }}><ArrowLeft size={13} />上一页</button>
          <button className="artifact-action" disabled={!page.has_more} onClick={() => { setCursors(prev => [...prev, page.artifacts[page.artifacts.length - 1].id]); setPage(null); }}>下一页<ArrowRight size={13} /></button></div>}
      </div>{active && <ArtifactDetail key={active.id} api={api} artifact={active} sessions={sessions} onSession={onSession} revision={revision}
        canWrite={canWrite} onVersion={() => { setDraft(active); setNotice(""); }} />}</div>}
  </section>;
}

export default function ArtifactsLibrary(props: Props) {
  const { space_id, member_id, token_id } = props.principal;
  return <Catalog key={[space_id, member_id, token_id].join("/")} {...props} />;
}
