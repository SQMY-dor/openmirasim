import type { FileChange, FileChangeKind, SessionSummary, WorktreeDiff } from "../protocol/types";

export const changeLabels: Record<FileChangeKind, string> = {
  added: "新增", modified: "修改", deleted: "删除", renamed: "改名", untracked: "未跟踪",
};

export interface ReviewedFile {
  changes: FileChange[];
  patches: string[];
}

type FileIndex = Map<string, ReviewedFile>;

export function comparisonChoices(sessions: SessionSummary[], primary: SessionSummary | undefined) {
  if (!primary?.config.workspace_id) return [];
  return sessions.filter(s => s.id !== primary.id && s.space_id === primary.space_id
    && s.config.workspace_id === primary.config.workspace_id);
}

const controlEscapes: Record<string, string> = {
  "\x07": "\\a", "\b": "\\b", "\t": "\\t", "\n": "\\n", "\v": "\\v",
  "\f": "\\f", "\r": "\\r", '"': '\\"', "\\": "\\\\",
};
const utf8 = new TextEncoder();

// git diff quotes each complete pathname independently. A space is not enough
// to trigger quoting, so splitting a header on spaces (or " b/") loses paths.
function gitPath(path: string, quoteNonAscii: boolean): string {
  let encoded = "";
  for (const char of path) {
    const code = char.codePointAt(0)!;
    if (controlEscapes[char]) encoded += controlEscapes[char];
    else if (code < 32 || code === 127 || (quoteNonAscii && code >= 128)) {
      for (const byte of utf8.encode(char)) encoded += "\\" + byte.toString(8).padStart(3, "0");
    } else encoded += char;
  }
  return encoded === path ? path : '"' + encoded + '"';
}

// Use the server's NUL-delimited name/status list to identify actual patch
// headers. Never guess by substring, basename or list position: some paths
// have no patch, particularly when the server hits its response limit.
export function indexReviewDiff(diff: WorktreeDiff): FileIndex {
  const files: FileIndex = new Map();
  const headers = new Map<string, Map<string, string | null>>();
  for (const file of diff.files) {
    let entry = files.get(file.path);
    if (!entry) files.set(file.path, entry = { changes: [], patches: [] });
    entry.changes.push(file);
    const a = "a/" + (file.old_path ?? file.path);
    const b = "b/" + file.path;
    // The gateway formats untracked patches itself and uses the raw path.
    const variants = file.kind === "untracked" ? [a + " " + b] :
      [true, false].map(quote => gitPath(a, quote) + " " + gitPath(b, quote));
    for (const pair of variants) {
      const header = "diff --git " + pair;
      const firstLine = header.split("\n", 1)[0];
      let candidates = headers.get(firstLine);
      if (!candidates) headers.set(firstLine, candidates = new Map());
      const previous = candidates.get(header);
      candidates.set(header, previous === undefined || previous === file.path ? file.path : null);
    }
  }

  const starts = /(?:^|\n)(diff --git [^\n]*)/g;
  let previousFile: ReviewedFile | undefined;
  let previousStart = 0;
  for (let match = starts.exec(diff.patch); match; match = starts.exec(diff.patch)) {
    // Consume complete LF-delimited headers; Unicode line separators can also
    // occur inside added source text and must not start a different file.
    const start = starts.lastIndex - match[1].length;
    previousFile?.patches.push(diff.patch.slice(previousStart, start));
    previousFile = undefined;
    previousStart = start;
    const headerLine = match[1].replace(/\r$/, "");
    for (const [header, path] of headers.get(match[1]) ?? headers.get(headerLine) ?? []) {
      const end = start + header.length;
      if (diff.patch.startsWith(header, start) &&
          (end === diff.patch.length || diff.patch[end] === "\n" || diff.patch.startsWith("\r\n", end))) {
        if (path !== null) previousFile = files.get(path);
        starts.lastIndex = end;
        break;
      }
    }
  }
  previousFile?.patches.push(diff.patch.slice(previousStart));
  return files;
}

export interface ReviewRow { path: string; left?: ReviewedFile; right?: ReviewedFile }

export function reviewRows(left?: FileIndex, right?: FileIndex): ReviewRow[] {
  const paths = new Set([...(left?.keys() ?? []), ...(right?.keys() ?? [])]);
  return [...paths].sort().map(path => ({ path, left: left?.get(path), right: right?.get(path) }));
}

export function matchingRows(rows: ReviewRow[], query: string, sharedOnly: boolean) {
  const text = query.trim().toLowerCase();
  return rows.filter(row => (!sharedOnly || (row.left && row.right)) &&
    (!text || row.path.toLowerCase().includes(text) ||
      [row.left, row.right].some(side => side?.changes.some(f => f.old_path?.toLowerCase().includes(text)))));
}

export function displayPath(path: string) {
  return path.replace(/[\t\r\n]/g, ch => controlEscapes[ch]);
}
