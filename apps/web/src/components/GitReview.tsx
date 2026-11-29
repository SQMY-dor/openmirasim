import {
  ArrowUpRight, FileCode2, Files, GitBranch, GitCommitHorizontal, GitCompareArrows,
  RefreshCw, Search,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import type {
  SessionSummary, WorkspaceSummary, WorktreeDiff, WorktreeFileContent, WorktreeInfo,
} from "../protocol/types";
import {
  changeLabels, comparisonChoices, displayPath, indexReviewDiff, matchingRows, reviewRows,
  type ReviewedFile,
} from "./gitReviewData";
import "./git-review.css";

interface Props {
  client: OpenMirasimClient;
  sessions: SessionSummary[];
  workspaces: WorkspaceSummary[];
  onSession: (id: string) => Promise<void>;
  revision: number;
}

type Mode = "patch" | "content";
type Review =
  | { state: "loading" }
  | { state: "unavailable" | "error"; message: string; info?: WorktreeInfo }
  | { state: "ready"; info: WorktreeInfo; diff: WorktreeDiff; files: ReturnType<typeof indexReviewDiff> };

function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : "请求失败，请刷新重试。";
}

function useReview(client: OpenMirasimClient, session: SessionSummary | undefined, revision: number, refresh: number): Review {
  const id = session?.id;
  const workspace = session?.config.workspace_id;
  const [snapshot, setSnapshot] = useState<{
    client: OpenMirasimClient; id: string; workspace: string; revision: number; refresh: number; result: Review;
  }>();
  useEffect(() => {
    if (!id || !workspace) return;
    let live = true;
    const request = { client, id, workspace, revision, refresh };
    function publish(result: Review) {
      if (live) setSnapshot({ ...request, result });
    }
    async function read() {
      let info: WorktreeInfo | undefined;
      try {
        info = await client.getWorktree(request.id);
        if (!live) return;
        if (info.session_id !== id || (info.workspace_id && info.workspace_id !== workspace)) {
          publish({ state: "unavailable", message: "工作副本与所选会话或仓库不一致，无法审阅。" });
          return;
        }
        if (info.removed_at != null || !info.workspace_id) {
          publish({ state: "unavailable", info, message: info.removed_at != null
            ? "此会话的工作副本已移除。" : "此会话使用临时目录，没有 Git 基准。" });
          return;
        }
        const diff = await client.getWorktreeDiff(request.id);
        if (live) publish({ state: "ready", info, diff, files: indexReviewDiff(diff) });
      } catch (err) {
        publish({ state: "error", info, message: "无法读取工作副本。" + errorMessage(err) });
      }
    }
    void read();
    return () => { live = false; };
  }, [client, id, workspace, revision, refresh]);
  return snapshot && snapshot.client === client && snapshot.id === id && snapshot.workspace === workspace
    && snapshot.revision === revision && snapshot.refresh === refresh ? snapshot.result : { state: "loading" };
}

function sessionTitle(s: SessionSummary) {
  return s.config.title?.trim() || s.config.harness_id;
}

function shortCommit(hash?: string) {
  return hash?.slice(0, 10) || "未知";
}

function Source({ primary, session, options, review, workspaceName, onSelect, onSession }: {
  primary?: boolean; session?: SessionSummary; options: SessionSummary[]; review: Review;
  workspaceName?: string; onSelect: (id: string) => void; onSession: Props["onSession"];
}) {
  const [openError, setOpenError] = useState("");
  const side = primary ? "主会话" : "对照会话";
  const info = review.state === "loading" ? undefined : review.info;
  const base = review.state === "ready" ? review.diff.base_commit : info?.base_commit;
  const counts = useMemo(() => {
    if (review.state !== "ready") return [];
    const counts = new Map<string, number>();
    for (const f of review.diff.files) counts.set(f.kind, (counts.get(f.kind) ?? 0) + 1);
    return Object.entries(changeLabels).filter(([kind]) => counts.has(kind)).map(([kind, name]) =>
      <span key={kind} className={"git-count " + kind}>{name} {counts.get(kind)}</span>);
  }, [review]);
  return <section className="git-source" aria-label={side + "工作副本"}>
    <div className="git-source-heading">
      <label htmlFor={primary ? "git-primary" : "git-compare"}><GitBranch size={15} aria-hidden="true" />{side}</label>
      {session && <button type="button" className="git-link" aria-label={"打开" + side} onClick={() => {
        setOpenError("");
        void onSession(session.id).catch(err => setOpenError(errorMessage(err)));
      }}>打开会话 <ArrowUpRight size={13} aria-hidden="true" /></button>}
    </div>
    <select className="input" id={primary ? "git-primary" : "git-compare"} aria-label={side}
      value={session?.id ?? ""} onChange={event => onSelect(event.target.value)} disabled={!options.length && !session}>
      {!primary && <option value="">仅查看主会话</option>}
      {options.map(s => <option key={s.id} value={s.id}>
        {sessionTitle(s)}{s.config.title?.trim() ? " · " + s.config.harness_id : ""} · {s.id.slice(-8)}
      </option>)}
    </select>
    {session ? <>
      <div className="git-source-meta">
        <strong>{workspaceName || session.config.workspace_id}</strong>
        {info?.branch && <span title={"分支 " + info.branch}><GitBranch size={12} aria-hidden="true" /><code>{info.branch}</code></span>}
        {base && <span title={"基准提交 " + base}><GitCommitHorizontal size={14} aria-hidden="true" />基准 <code>{shortCommit(base)}</code></span>}
      </div>
      {review.state === "loading" && <p className="git-note" role="status">正在读取 Git 改动…</p>}
      {review.state === "ready" && <>
        <div className="git-counts"><strong>{review.files.size} 个变更文件</strong>{counts}</div>
        {review.diff.truncated && <p className="git-notice">补丁已被服务器截断，部分文件或行可能缺失。</p>}
      </>}
      {(review.state === "error" || review.state === "unavailable") &&
        <p className="git-notice" role={review.state === "error" ? "alert" : "status"}>{review.message}</p>}
    </> : <p className="git-note">{options.length ? "选择同一仓库的另一个会话，并排查看改动。" : "同一仓库中暂无其他可见会话。"}</p>}
    {openError && <p className="git-notice" role="alert">{openError}</p>}
  </section>;
}

const LINE_STEP = 400;
function CodePreview({ text, patch }: { text: string; patch?: boolean }) {
  const [limit, setLimit] = useState(LINE_STEP);
  const lines = text.split("\n", limit + 1);
  let inHunk = false;
  return <>
    <pre className="diff-pre git-code" tabIndex={0} aria-label={patch ? "文件补丁" : "当前文件内容"}>{
      lines.slice(0, limit).map((line, i) => {
        let cls = "";
        if (patch) {
          if (line.startsWith("diff --git ")) inHunk = false;
          if (line.startsWith("@@ ")) { inHunk = true; cls = "hunk"; }
          else if (!inHunk) cls = "meta";
          else if (line.startsWith("+")) cls = "add";
          else if (line.startsWith("-")) cls = "del";
        }
        return <span key={i} className={"diff-line " + cls}>{line || " "}</span>;
      })
    }</pre>
    {lines.length > limit && <button type="button" className="git-more" onClick={() => setLimit(n => n + LINE_STEP)}>
      已显示 {limit} 行，继续显示
    </button>}
  </>;
}

function CurrentFile({ client, id, path }: { client: OpenMirasimClient; id: string; path: string }) {
  const [result, setResult] = useState<WorktreeFileContent>();
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    void client.readWorktreeFile(id, path).then(file => { if (live) setResult(file); })
      .catch(err => {
        if (!live) return;
        const detail = errorMessage(err);
        const limit = /file is larger than (\d+) bytes/.exec(detail);
        if (limit) setError("文件超过服务器的预览上限（" + Number(limit[1]).toLocaleString() + " 字节）。");
        else if (detail.startsWith("[not_found]")) setError("这个路径不存在，或会话已不可见。");
        else if (/^\[(forbidden|unauthorized)\]/.test(detail)) setError("当前身份无法读取这个文件。");
        else setError("无法读取这个路径。" + detail);
      });
    return () => { live = false; };
  }, [client, id, path]);
  if (error) return <p className="git-note" role="status">{error}</p>;
  if (!result) return <p className="git-note" role="status">正在读取当前文件…</p>;
  if (!result.utf8 || result.content.includes("\0")) {
    return <p className="git-note">二进制或非 UTF-8 文件，大小 {result.size.toLocaleString()} 字节。</p>;
  }
  return result.content ? <CodePreview text={result.content} /> : <p className="git-note">当前文件为空。</p>;
}

function Pane({ client, session, review, file, path, mode, side }: {
  client: OpenMirasimClient; session: SessionSummary; review: Review; file?: ReviewedFile;
  path: string; mode: Mode; side: string;
}) {
  function contents() {
    if (review.state === "loading") return <p className="git-note">正在读取改动…</p>;
    if (review.state !== "ready") return <p className="git-note">此会话的改动暂不可用。</p>;
    if (mode === "content") {
      if (file?.changes.every(f => f.kind === "deleted")) return <p className="git-note">此文件已删除。</p>;
      return <CurrentFile client={client} id={session.id} path={path} />;
    }
    if (!file) return <p className="git-note">此路径未列入该会话的改动。</p>;
    const patch = file.patches.join("");
    if (!patch) return <p className="git-note">
      {review.diff.truncated ? "返回的补丁已截断，没有此文件的片段。" : "服务器没有返回可识别的文件补丁。"}
      可切换到「当前文件」查看。
    </p>;
    return <>
      {/^Binary files |^GIT binary patch$/m.test(patch) && <p className="git-note">Git 将此文件识别为二进制文件。</p>}
      <CodePreview patch text={patch} />
    </>;
  }
  return <section className="git-pane" aria-label={side + "文件审阅"}>
    <header><span>{side}</span><strong>{sessionTitle(session)}</strong></header>
    {file?.changes.map((f, i) => f.old_path &&
      <div className="git-rename" key={i}>原路径 <code>{displayPath(f.old_path)}</code> → <code>{displayPath(f.path)}</code></div>)}
    {contents()}
  </section>;
}

function fileStatus(file: ReviewedFile | undefined, side: string) {
  if (!file) return null;
  return file.changes.map((f, i) => <small key={i} className={"git-status " + f.kind}>
    {side}{changeLabels[f.kind]}
  </small>);
}

export default function GitReview({ client, sessions, workspaces, onSession, revision }: Props) {
  const candidates = useMemo(() => sessions.filter(s => s.config.workspace_id), [sessions]);
  const [primaryId, setPrimaryId] = useState(candidates[0]?.id ?? "");
  const [compareId, setCompareId] = useState("");
  const [refresh, setRefresh] = useState(0);
  const [query, setQuery] = useState("");
  const [shared, setShared] = useState(false);
  const [path, setPath] = useState("");
  const [fileLimit, setFileLimit] = useState(150);
  const [mode, setMode] = useState<Mode>("patch");
  const primary = candidates.find(s => s.id === primaryId) ?? candidates[0];
  const options = comparisonChoices(candidates, primary);
  const compare = options.find(s => s.id === compareId);
  const left = useReview(client, primary, revision, refresh);
  const right = useReview(client, compare, revision, refresh);
  const leftFiles = left.state === "ready" ? left.files : undefined;
  const rightFiles = right.state === "ready" ? right.files : undefined;
  const rows = useMemo(() => reviewRows(leftFiles, rightFiles), [leftFiles, rightFiles]);
  const filtered = useMemo(() => matchingRows(rows, query, !!compare && shared), [rows, query, compare, shared]);
  const selected = filtered.find(row => row.path === path) ?? filtered[0];
  const bothReady = !!compare && left.state === "ready" && right.state === "ready";
  const workspace = workspaces.find(w => w.id === primary?.config.workspace_id && w.space_id === primary.space_id);
  const activePrimary = primary?.id;
  useEffect(() => {
    if (activePrimary && activePrimary !== primaryId) setPrimaryId(activePrimary);
  }, [activePrimary, primaryId]);
  function selectPrimary(id: string) {
    setPrimaryId(id); setCompareId(""); setShared(false); setPath(""); setQuery(""); setFileLimit(150);
  }
  return <div className="git-review" data-testid="git-review">
    <div className="git-toolbar">
      <h2><GitCompareArrows size={18} aria-hidden="true" />会话对照</h2>
      <button type="button" className="btn btn-sm" onClick={() => setRefresh(n => n + 1)} disabled={!primary}>
        <RefreshCw size={14} aria-hidden="true" />刷新改动
      </button>
    </div>
    {!primary ? <div className="git-empty"><GitBranch size={22} aria-hidden="true" />
      <strong>暂无可审阅的 Git 会话</strong><p>{sessions.length > 0 && "当前可见会话均未绑定 Git 仓库。"}
        在工作台创建会话时选择已登记的 Git 仓库，即可在这里查看改动。</p>
    </div> : <>
      <div className="git-sources">
        <Source key={"main/" + primary.id} primary session={primary} options={candidates} review={left}
          onSelect={selectPrimary} workspaceName={workspace?.name} onSession={onSession} />
        <Source key={"other/" + (compare?.id ?? "")} session={compare} options={options} review={right}
          onSelect={id => { setCompareId(id); setShared(false); }} workspaceName={workspace?.name} onSession={onSession} />
      </div>
      {bothReady && <p className={"git-bases" + (left.diff.base_commit === right.diff.base_commit ? "" : " different")}>
        <GitCommitHorizontal size={16} aria-hidden="true" />
        {!left.diff.base_commit || !right.diff.base_commit ? "缺少基准提交，无法确认两个会话的起点。" :
          left.diff.base_commit === right.diff.base_commit ? "两个会话使用同一基准提交。" :
            "基准提交不同，两边分别显示相对各自起点的改动。"}
        <span>有 {rows.filter(row => row.left && row.right).length} 个路径两边都改过</span>
      </p>}
      <div className="git-review-body">
        <section className="git-file-list" aria-label="变更文件">
          <div className="git-file-tools"><h3><Files size={15} aria-hidden="true" />变更文件 <small>{rows.length}</small></h3>
            <label className="git-search"><Search size={14} aria-hidden="true" />
              <input type="search" aria-label="筛选文件路径" placeholder="筛选文件路径…" value={query}
                onChange={e => setQuery(e.target.value)} /></label>
            {compare && <label className="git-shared"><input type="checkbox" checked={shared}
              onChange={e => setShared(e.target.checked)} />只看双方改过的路径</label>}
          </div>
          {filtered.length ? <><ul>{filtered.slice(0, fileLimit).map(row => <li key={row.path}>
            <button type="button" aria-label={"查看 " + displayPath(row.path)} aria-pressed={selected?.path === row.path}
              onClick={() => setPath(row.path)}>
              <code>{displayPath(row.path)}</code><span>{fileStatus(row.left, compare ? "主 · " : "")}
                {fileStatus(row.right, "对照 · ")}</span>
            </button></li>)}</ul>
            {filtered.length > fileLimit && <button type="button" className="git-more" onClick={() => setFileLimit(n => n + 150)}>
              已显示 {fileLimit} / {filtered.length} 个文件，继续显示
            </button>}</> :
            <p className="git-note">{query || (compare && shared) ? "没有符合条件的文件。" :
              left.state === "loading" || (compare && right.state === "loading") ? "正在读取文件列表…" :
              left.state === "ready" && (!compare || right.state === "ready") ? "相对基准暂无改动。" : "文件列表暂不可用。"}</p>}
        </section>
        <section className="git-detail" aria-label="选中文件">
          <div className="git-detail-tools"><h3><FileCode2 size={16} aria-hidden="true" />
            {selected ? <code>{displayPath(selected.path)}</code> : "文件内容"}</h3>
            <div className="git-modes" role="group" aria-label="阅读方式">
              <button type="button" aria-pressed={mode === "patch"} onClick={() => setMode("patch")}>改动补丁</button>
              <button type="button" aria-pressed={mode === "content"} onClick={() => setMode("content")}>当前文件</button>
            </div>
          </div>
          {selected ? <div className={"git-panes" + (compare ? " paired" : "")}>
            <Pane key={JSON.stringify([primary.id, selected.path, mode])} client={client} session={primary}
              review={left} file={selected.left} path={selected.path} mode={mode} side="主会话" />
            {compare && <Pane key={JSON.stringify([compare.id, selected.path, mode])} client={client} session={compare}
              review={right} file={selected.right} path={selected.path} mode={mode} side="对照会话" />}
          </div> : <p className="git-note">选择变更文件后，这里会显示对应的代码。</p>}
        </section>
      </div>
    </>}
  </div>;
}
