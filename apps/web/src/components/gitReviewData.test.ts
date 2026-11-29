import { describe, expect, it } from "vitest";
import type { FileChange, SessionSummary } from "../protocol/types";
import { comparisonChoices, displayPath, indexReviewDiff, matchingRows, reviewRows } from "./gitReviewData";

function index(files: FileChange[], patch: string, truncated = false) {
  return indexReviewDiff({ base_commit: "abc", files, patch, truncated });
}

function session(id: string, repo?: string, space = "team"): SessionSummary {
  return {
    id, space_id: space, status: "idle", head_seq: 0, created_at: 1, updated_at: 1,
    config: { harness_id: "mock", sandbox: "direct", cwd: "/tmp", workspace_id: repo },
  };
}

describe("Git review", () => {
  it("offers peers only in the same registered workspace and space", () => {
    const main = session("left", "repo"), peer = session("right", "repo");
    const all = [main, session("other-repo", "repo2"), session("scratch"), session("other-team", "repo", "elsewhere"), peer];
    expect(comparisonChoices(all, main)).toEqual([peer]);
    expect(comparisonChoices(all, session("scratch"))).toEqual([]);
    expect(comparisonChoices(all, undefined)).toEqual([]);
  });

  it("keeps full paths, names with spaces and octal-quoted UTF-8 renames separate", () => {
    const odd = "dir b/x y/readme.md";
    const second = "other/readme.md";
    const one = "diff --git a/" + odd + " b/" + odd + "\n@@ -1 +1 @@\n-first\n+edited\n";
    const two = "diff --git a/other/readme.md b/other/readme.md\n@@ -1 +1 @@\n-second\n+changed\n";
    const rename = 'diff --git a/old.txt "b/\\346\\227\\245\\345\\277\\227\\t\\\"x\\\".txt"\nsimilarity index 100%\nrename from old.txt\n';
    const path = '日志\t"x".txt';
    const result = index([{ path: odd, kind: "modified" }, { path: second, kind: "modified" },
      { path, old_path: "old.txt", kind: "renamed" }], one + two + rename);
    expect(result.get(odd)?.patches).toEqual([one]);
    expect(result.get(second)?.patches).toEqual([two]);
    expect(result.get(path)?.patches).toEqual([rename]);
    expect(displayPath(path)).toBe('日志\\t"x".txt');
  });

  it("resolves raw gateway untracked headers, including a literal newline, and binary changes", () => {
    const path = '资料 "draft"\n1.txt';
    const raw = "diff --git a/" + path + " b/" + path + "\nnew file mode 100644\n--- /dev/null\n+++ b/" + path + "\n@@ -0,0 +1 @@\n+draft\n";
    const binary = "diff --git a/icons/new icon b/icons/new icon\nBinary files a/icons/new icon and b/icons/new icon differ\n";
    const result = index([{ path: "icons/new icon", kind: "modified" }, { path, kind: "untracked" }], binary + raw);
    expect(result.get(path)?.patches).toEqual([raw]);
    expect(result.get("icons/new icon")?.patches).toEqual([binary]);
  });

  it("retains both a staged deletion and an untracked replacement with the same path", () => {
    const head = "diff --git a/token.txt b/token.txt\n";
    const deleted = head + "deleted file mode 100644\n@@ -1 +0,0 @@\n-stored\n";
    const recreated = head + "new file mode 100644\n@@ -0,0 +1 @@\n+local\n";
    const result = index([{ path: "token.txt", kind: "deleted" }, { path: "token.txt", kind: "untracked" }], deleted + recreated);
    expect(result.size).toBe(1);
    expect(result.get("token.txt")?.patches).toEqual([deleted, recreated]);
    expect(result.get("token.txt")?.changes.map(f => f.kind)).toEqual(["deleted", "untracked"]);
  });

  it("does not assign a missing, unrecognised or truncated header to a different file", () => {
    const a = "diff --git a/a b/a\n@@ -1 +1 @@\n-old\n+new\n";
    const patch = a + "diff --git a/extra b/extra\n@@ -1 +1 @@\n+unknown\n" + "diff --git a/b b/";
    const result = index([{ path: "a", kind: "modified" }, { path: "b", kind: "modified" }], patch, true);
    expect(result.get("a")?.patches).toEqual([a]);
    expect(result.get("b")?.patches).toEqual([]);
  });

  it("keeps text resembling a Git header inside source lines in its own patch", () => {
    const a = "diff --git a/a b/a\r\n@@ -1 +1 @@\r\n+text\u2028diff --git a/b b/b\r\n+diff --git a/b b/b\r\n";
    const b = "diff --git a/b b/b\r\n@@ -1 +1 @@\r\n+right\r\n";
    const result = index([{ path: "a", kind: "modified" }, { path: "b", kind: "modified" }], a + b);
    expect(result.get("a")?.patches).toEqual([a]);
    expect(result.get("b")?.patches).toEqual([b]);
  });

  it("pairs exact current paths and finds a renamed file by its old path", () => {
    const left = index([{ path: "a/readme", kind: "modified" }, { path: "new", old_path: "docs/OLD", kind: "renamed" }], "");
    const right = index([{ path: "b/readme", kind: "untracked" }, { path: "new", kind: "added" }], "");
    const rows = reviewRows(left, right);
    expect(rows.map(r => r.path)).toEqual(["a/readme", "b/readme", "new"]);
    expect(matchingRows(rows, "", true).map(r => r.path)).toEqual(["new"]);
    expect(matchingRows(rows, "  old ", false).map(r => r.path)).toEqual(["new"]);
    expect(matchingRows(rows, "readme", true)).toEqual([]);
  });
});
