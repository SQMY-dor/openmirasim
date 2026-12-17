import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  computeDailyReleaseMeta,
  evaluateDailyBuild,
  hasMainGitCommitInWindow,
  hasMainPushEventInWindow,
  resolveUtcPlus8Date,
  utcPlus8DayWindow,
} from "./daily-release.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const DAILY_WORKFLOW_PATH = path.join(REPO_ROOT, ".github", "workflows", "daily-release.yml");
const RELEASE_WORKFLOW_PATH = path.join(REPO_ROOT, ".github", "workflows", "release.yml");

function createTempDir(t, prefix) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });
  return dir;
}

function runGit(cwd, args, extraEnv = {}) {
  return execFileSync("git", args, {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test User",
      GIT_AUTHOR_EMAIL: "test@example.com",
      GIT_COMMITTER_NAME: "Test User",
      GIT_COMMITTER_EMAIL: "test@example.com",
      ...extraEnv,
    },
  });
}

function initGitRepo(t, branch = "main") {
  const dir = createTempDir(t, "om-daily-git-");
  runGit(dir, ["init", "-b", branch]);
  return dir;
}

function commitAt(cwd, message, isoTimestamp) {
  const file = path.join(cwd, "activity.log");
  fs.appendFileSync(file, `${isoTimestamp} ${message}\n`, "utf8");
  runGit(cwd, ["add", "activity.log"]);
  runGit(cwd, ["commit", "-m", message], {
    GIT_AUTHOR_DATE: isoTimestamp,
    GIT_COMMITTER_DATE: isoTimestamp,
  });
  return runGit(cwd, ["rev-parse", "HEAD"]).trim();
}

/**
 * Lightweight strict indentation-based YAML parser for GitHub Actions workflows.
 * Rejects tabs, malformed indentation, unclosed quotes, and invalid key/list items.
 */
function parseWorkflowYaml(yamlText, filePath) {
  const lines = yamlText.replace(/\r\n/g, "\n").split("\n");
  const tokens = [];

  for (let i = 0; i < lines.length; i += 1) {
    const lineNo = i + 1;
    const raw = lines[i];
    if (/^\t/.test(raw)) {
      throw new Error(`${filePath}:${lineNo}: YAML indentation must not use tabs`);
    }
    const stripped = raw.trim();
    if (stripped === "" || stripped.startsWith("#")) {
      continue;
    }
    const indent = raw.length - raw.trimStart().length;
    tokens.push({ lineNo, indent, raw, text: raw.slice(indent) });
  }

  function stripInlineComment(value) {
    let inSingle = false;
    let inDouble = false;
    for (let i = 0; i < value.length; i += 1) {
      const ch = value[i];
      if (ch === "'" && !inDouble) {
        if (inSingle && value[i + 1] === "'") {
          i += 1;
        } else {
          inSingle = !inSingle;
        }
      } else if (ch === '"' && !inSingle) {
        if (ch === '"' && value[i - 1] !== "\\") {
          inDouble = !inDouble;
        }
      } else if (ch === "#" && !inSingle && !inDouble && (i === 0 || /\s/.test(value[i - 1]))) {
        return value.slice(0, i).trim();
      }
    }
    return value.trim();
  }

  function parseScalar(rawVal, lineNo) {
    const val = stripInlineComment(rawVal);
    if (val === "true") return true;
    if (val === "false") return false;
    if (val === "null" || val === "~") return null;
    if (/^-?\d+$/.test(val)) return Number(val);
    if (val.startsWith('"')) {
      if (!val.endsWith('"') || val.length < 2) {
        throw new Error(`${filePath}:${lineNo}: unclosed double-quoted string`);
      }
      return val.slice(1, -1);
    }
    if (val.startsWith("'")) {
      if (!val.endsWith("'") || val.length < 2) {
        throw new Error(`${filePath}:${lineNo}: unclosed single-quoted string`);
      }
      return val.slice(1, -1).replace(/''/g, "'");
    }
    if (val.startsWith("[") && val.endsWith("]")) {
      const inner = val.slice(1, -1).trim();
      if (!inner) return [];
      return inner.split(",").map((item) => parseScalar(item.trim(), lineNo));
    }
    return val;
  }

  function splitKeyValue(text, lineNo) {
    let inSingle = false;
    let inDouble = false;
    for (let i = 0; i < text.length; i += 1) {
      const ch = text[i];
      if (ch === "'" && !inDouble) inSingle = !inSingle;
      else if (ch === '"' && !inSingle && text[i - 1] !== "\\") inDouble = !inDouble;
      else if (ch === ":" && !inSingle && !inDouble) {
        const next = text[i + 1];
        if (next === undefined || /\s/.test(next)) {
          const key = text.slice(0, i).trim().replace(/^["']|["']$/g, "");
          const rest = text.slice(i + 1).trim();
          return { key, rest };
        }
      }
    }
    throw new Error(`${filePath}:${lineNo}: expected YAML mapping key:value, got '${text}'`);
  }

  let idx = 0;

  function consumeBlockScalar(parentIndent) {
    const out = [];
    let blockIndent = null;
    while (idx < lines.length) {
      const raw = lines[idx];
      if (raw.trim() === "") {
        out.push("");
        idx += 1;
        continue;
      }
      const indent = raw.length - raw.trimStart().length;
      if (indent <= parentIndent) {
        break;
      }
      if (blockIndent === null) {
        blockIndent = indent;
      }
      out.push(raw.slice(Math.min(indent, blockIndent)));
      idx += 1;
    }
    return out.join("\n");
  }

  // Re-index raw lines for block scalar consumption via line numbers
  function parseBlock(minIndent) {
    if (idx >= tokens.length) return {};
    const isSeq = tokens[idx].text.startsWith("- ") || tokens[idx].text === "-";
    const baseIndent = tokens[idx].indent;
    if (baseIndent < minIndent) return isSeq ? [] : {};

    if (isSeq) {
      const arr = [];
      while (idx < tokens.length && tokens[idx].indent === baseIndent) {
        const tok = tokens[idx];
        if (!tok.text.startsWith("- ") && tok.text !== "-") {
          break;
        }
        const afterDash = tok.text.slice(1).trim();
        idx += 1;
        if (afterDash === "") {
          arr.push(parseBlock(baseIndent + 1));
        } else if (/^[^"'\s][^:]*:(\s|$)/.test(afterDash)) {
          // Inline mapping inside sequence item, e.g. `- cron: "30 15 * * *"`
          const itemObj = {};
          const { key, rest } = splitKeyValue(afterDash, tok.lineNo);
          itemObj[key] = parseScalar(rest, tok.lineNo);
          const subIndent = tok.indent + 2;
          if (idx < tokens.length && tokens[idx].indent >= subIndent) {
            Object.assign(itemObj, parseBlock(subIndent));
          }
          arr.push(itemObj);
        } else {
          arr.push(parseScalar(afterDash, tok.lineNo));
        }
      }
      return arr;
    }

    const obj = {};
    while (idx < tokens.length && tokens[idx].indent === baseIndent) {
      const tok = tokens[idx];
      if (tok.text.startsWith("- ")) {
        break;
      }
      const { key, rest } = splitKeyValue(tok.text, tok.lineNo);
      idx += 1;

      if (rest === "|" || rest === "|-" || rest === ">" || rest === ">-") {
        // Consume raw lines starting after tok.lineNo
        let rawLineIdx = tok.lineNo; // 1-based lineNo == next 0-based index
        const blockLines = [];
        let blockIndent = null;
        while (rawLineIdx < lines.length) {
          const r = lines[rawLineIdx];
          if (r.trim() === "") {
            blockLines.push("");
            rawLineIdx += 1;
            continue;
          }
          const ind = r.length - r.trimStart().length;
          if (ind <= tok.indent) {
            break;
          }
          if (blockIndent === null) blockIndent = ind;
          blockLines.push(r.slice(Math.min(ind, blockIndent)));
          rawLineIdx += 1;
        }
        // Advance token idx past consumed lines
        while (idx < tokens.length && tokens[idx].lineNo <= rawLineIdx) {
          idx += 1;
        }
        obj[key] = blockLines.join("\n");
      } else if (rest === "" || rest.startsWith("#")) {
        if (idx < tokens.length && tokens[idx].indent > baseIndent) {
          obj[key] = parseBlock(baseIndent + 1);
        } else {
          obj[key] = null;
        }
      } else {
        obj[key] = parseScalar(rest, tok.lineNo);
      }
    }
    return obj;
  }

  void consumeBlockScalar;
  return parseBlock(0);
}

test("UTC+8 date resolution and half-open day window boundaries", () => {
  // 15:59:59Z == 23:59:59+08:00 (still Dec 17)
  assert.equal(resolveUtcPlus8Date({ now: "2026-12-17T15:59:59Z" }), "2026-12-17");
  // 16:00:00Z == 00:00:00+08:00 next day (Dec 18)
  assert.equal(resolveUtcPlus8Date({ now: "2026-12-17T16:00:00Z" }), "2026-12-18");
  // Explicit UTC+8 timestamps
  assert.equal(resolveUtcPlus8Date({ now: "2026-12-17T23:59:59+08:00" }), "2026-12-17");
  assert.equal(resolveUtcPlus8Date({ now: "2026-12-18T00:00:00+08:00" }), "2026-12-18");
  // Month/year rollover
  assert.equal(resolveUtcPlus8Date({ now: "2026-12-31T16:00:00Z" }), "2027-01-01");
  // Explicit date override
  assert.equal(
    resolveUtcPlus8Date({ date: "2026-05-01", now: "2026-12-17T16:00:00Z" }),
    "2026-05-01"
  );
  // Invalid dates rejected
  assert.throws(() => resolveUtcPlus8Date({ date: "2026-02-30" }));
  assert.throws(() => resolveUtcPlus8Date({ date: "2026-13-01" }));
  assert.throws(() => resolveUtcPlus8Date({ date: "2026/12/17" }));

  const win = utcPlus8DayWindow("2026-12-17");
  assert.equal(win.startIso, "2026-12-17T00:00:00+08:00");
  assert.equal(win.endIso, "2026-12-18T00:00:00+08:00");
  assert.equal(win.startMs, Date.parse("2026-12-16T16:00:00Z"));
  assert.equal(win.endMs, Date.parse("2026-12-17T16:00:00Z"));
  assert.equal(win.endMs - win.startMs, 24 * 60 * 60 * 1000);
});

test("computeDailyReleaseMeta builds SemVer-compliant daily tag and version from Cargo.toml", () => {
  const meta = computeDailyReleaseMeta("2026-12-17", {
    cargoTomlPath: path.join(REPO_ROOT, "Cargo.toml"),
  });
  assert.equal(meta.baseVersion, "0.1.0");
  assert.equal(meta.version, "0.1.20261217");
  assert.equal(meta.tag, "v0.1.20261217");

  const customMeta = computeDailyReleaseMeta("2027-01-09", {
    cargoTomlContent: '[package]\nname = "other"\nversion = "9.9.9"\n\n[workspace.package]\nversion = "0.2.3"\n',
  });
  assert.equal(customMeta.version, "0.2.20270109");
  assert.equal(customMeta.tag, "v0.2.20270109");
});

test("real git repo: skips when no push on main today and builds when main has commit today", async (t) => {
  const repoSkip = initGitRepo(t, "main");
  commitAt(repoSkip, "yesterday commit", "2026-12-16T23:59:59+08:00");
  commitAt(repoSkip, "tomorrow commit", "2026-12-18T00:00:00+08:00");

  const skipped = await evaluateDailyBuild({
    gitDir: repoSkip,
    date: "2026-12-17",
  });
  assert.equal(skipped.should_build, false);
  assert.equal(skipped.reason, "no_main_push_in_utc8_day");
  assert.equal(skipped.tag, "v0.1.20261217");
  assert.equal(skipped.version, "0.1.20261217");

  // Force override forces build even with no commit today
  const forced = await evaluateDailyBuild({
    gitDir: repoSkip,
    date: "2026-12-17",
    force: true,
  });
  assert.equal(forced.should_build, true);
  assert.equal(forced.reason, "forced");

  // Exact start boundary (00:00:00+08:00 inclusive)
  const repoBuildStart = initGitRepo(t, "main");
  commitAt(repoBuildStart, "start of day", "2026-12-17T00:00:00+08:00");
  const builtStart = await evaluateDailyBuild({
    gitDir: repoBuildStart,
    date: "2026-12-17",
  });
  assert.equal(builtStart.should_build, true);
  assert.equal(builtStart.reason, "matched_git_commit");

  // Exact end boundary (23:59:59+08:00 inclusive)
  const repoBuildEnd = initGitRepo(t, "main");
  commitAt(repoBuildEnd, "end of day", "2026-12-17T23:59:59+08:00");
  const builtEnd = await evaluateDailyBuild({
    gitDir: repoBuildEnd,
    date: "2026-12-17",
  });
  assert.equal(builtEnd.should_build, true);
  assert.equal(builtEnd.reason, "matched_git_commit");
});

test("real git repo: ignores non-main branch commits and supports detached HEAD fallback", async (t) => {
  const repo = initGitRepo(t, "main");
  const mainSha = commitAt(repo, "old main commit", "2026-12-15T10:00:00+08:00");

  // Create feature branch with commit today and stay checked out on feature branch
  runGit(repo, ["checkout", "-b", "feature/ui-tweak"]);
  commitAt(repo, "feature commit today", "2026-12-17T12:00:00+08:00");

  const win = utcPlus8DayWindow("2026-12-17");
  const mainCheck = hasMainGitCommitInWindow({
    gitDir: repo,
    branch: "main",
    windowStartMs: win.startMs,
    windowEndMs: win.endMs,
  });
  assert.equal(mainCheck.matched, false);
  assert.equal(mainCheck.resolvedRef, "main");

  // Now test detached HEAD with no local 'main' ref (only detached HEAD)
  runGit(repo, ["checkout", "--detach", mainSha]);
  runGit(repo, ["branch", "-D", "main"]);
  runGit(repo, ["branch", "-D", "feature/ui-tweak"]);
  const detachedOld = hasMainGitCommitInWindow({
    gitDir: repo,
    branch: "main",
    windowStartMs: win.startMs,
    windowEndMs: win.endMs,
  });
  assert.equal(detachedOld.matched, false);
  assert.equal(detachedOld.resolvedRef, "HEAD");

  commitAt(repo, "detached head commit today", "2026-12-17T09:00:00+08:00");
  const detachedToday = hasMainGitCommitInWindow({
    gitDir: repo,
    branch: "main",
    windowStartMs: win.startMs,
    windowEndMs: win.endMs,
  });
  assert.equal(detachedToday.matched, true);
  assert.equal(detachedToday.resolvedRef, "HEAD");
});

test("GitHub Events API pagination, refs/heads/main filtering, auth header scoping, and error fallback", async (t) => {
  const requests = [];
  let scenario = "paginated_match";

  const server = http.createServer((req, res) => {
    requests.push({
      url: req.url,
      auth: req.headers.authorization || "",
    });
    const url = new URL(req.url, "http://127.0.0.1");
    const page = Number(url.searchParams.get("page") || "1");

    if (scenario === "api_error") {
      res.writeHead(503, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ message: "Service Unavailable" }));
      return;
    }

    if (scenario === "early_stop") {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify([
          {
            id: "100",
            type: "PushEvent",
            created_at: "2026-12-16T15:59:59Z", // before 2026-12-17T00:00:00+08:00
            payload: { ref: "refs/heads/main", head: "oldsha" },
          },
        ])
      );
      return;
    }

    if (scenario === "paginated_match") {
      res.writeHead(200, { "Content-Type": "application/json" });
      if (page === 1) {
        res.end(
          JSON.stringify([
            {
              id: "1",
              type: "PushEvent",
              created_at: "2026-12-17T10:00:00Z",
              payload: { ref: "refs/heads/feature-x", head: "featsha" },
            },
            {
              id: "2",
              type: "CreateEvent",
              created_at: "2026-12-17T09:00:00Z",
              payload: { ref: "refs/heads/main" },
            },
          ])
        );
      } else if (page === 2) {
        res.end(
          JSON.stringify([
            {
              id: "3",
              type: "PushEvent",
              created_at: "2026-12-17T08:00:00Z",
              payload: { ref: "refs/heads/main", head: "mainsha" },
            },
          ])
        );
      } else {
        res.end("[]");
      }
    }
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  const { port } = server.address();
  const apiUrl = `http://127.0.0.1:${port}`;
  const win = utcPlus8DayWindow("2026-12-17");

  // 1. Paginated match on page 2 + Authorization header verification
  const matchRes = await hasMainPushEventInWindow({
    repo: "SQMY-dor/openmirasim",
    branch: "main",
    windowStartMs: win.startMs,
    windowEndMs: win.endMs,
    apiUrl,
    token: "secret-test-token",
  });
  assert.equal(matchRes.matched, true);
  assert.equal(matchRes.pagesChecked, 2);
  assert.equal(matchRes.headSha, "mainsha");
  assert.equal(requests.length, 2);
  assert.equal(requests[0].auth, "Bearer secret-test-token");
  assert.equal(requests[1].auth, "Bearer secret-test-token");

  // 2. Early stop when event is older than windowStartMs
  requests.length = 0;
  scenario = "early_stop";
  const earlyRes = await hasMainPushEventInWindow({
    repo: "SQMY-dor/openmirasim",
    branch: "main",
    windowStartMs: win.startMs,
    windowEndMs: win.endMs,
    apiUrl,
    token: "secret-test-token",
  });
  assert.equal(earlyRes.matched, false);
  assert.equal(earlyRes.pagesChecked, 1);
  assert.equal(requests.length, 1);

  // 3. Transient API error falls back gracefully to git history
  scenario = "api_error";
  const warnings = [];
  const gitRepo = initGitRepo(t, "main");
  commitAt(gitRepo, "fallback commit today", "2026-12-17T11:00:00+08:00");
  const fallbackResult = await evaluateDailyBuild({
    repo: "SQMY-dor/openmirasim",
    branch: "main",
    date: "2026-12-17",
    gitDir: gitRepo,
    apiUrl,
    token: "secret-test-token",
    warn: (msg) => warnings.push(msg),
  });
  assert.equal(fallbackResult.should_build, true);
  assert.equal(fallbackResult.reason, "matched_git_commit");
  assert.equal(warnings.length, 1);
});

test("CLI writes GITHUB_OUTPUT and JSON stdout accurately for skip and build paths", (t) => {
  const repo = initGitRepo(t, "main");
  commitAt(repo, "old commit", "2026-12-10T12:00:00+08:00");
  const outDir = createTempDir(t, "om-daily-out-");
  const outputSkip = path.join(outDir, "gh-skip.out");

  const stdoutSkip = execFileSync(
    process.execPath,
    [
      path.join(REPO_ROOT, "scripts", "daily-release.mjs"),
      "--git-dir",
      repo,
      "--date",
      "2026-12-17",
      "--github-output",
      outputSkip,
      "--json",
    ],
    { encoding: "utf8" }
  );
  const parsedSkip = JSON.parse(stdoutSkip);
  assert.equal(parsedSkip.should_build, false);
  assert.equal(parsedSkip.tag, "v0.1.20261217");
  const ghOutSkip = fs.readFileSync(outputSkip, "utf8");
  assert.match(ghOutSkip, /^should_build=false$/m);
  assert.match(ghOutSkip, /^date=2026-12-17$/m);
  assert.match(ghOutSkip, /^tag=v0\.1\.20261217$/m);
  assert.match(ghOutSkip, /^version=0\.1\.20261217$/m);

  // Add commit today and re-run CLI
  commitAt(repo, "today commit", "2026-12-17T14:30:00+08:00");
  const outputBuild = path.join(outDir, "gh-build.out");
  const stdoutBuild = execFileSync(
    process.execPath,
    [
      path.join(REPO_ROOT, "scripts", "daily-release.mjs"),
      "--git-dir",
      repo,
      "--date",
      "2026-12-17",
      "--github-output",
      outputBuild,
      "--json",
    ],
    { encoding: "utf8" }
  );
  const parsedBuild = JSON.parse(stdoutBuild);
  assert.equal(parsedBuild.should_build, true);
  assert.equal(parsedBuild.reason, "matched_git_commit");
  const ghOutBuild = fs.readFileSync(outputBuild, "utf8");
  assert.match(ghOutBuild, /^should_build=true$/m);
});

test("static YAML validation of daily-release.yml and release.yml", () => {
  const dailyRaw = fs.readFileSync(DAILY_WORKFLOW_PATH, "utf8");
  const releaseRaw = fs.readFileSync(RELEASE_WORKFLOW_PATH, "utf8");

  assert.equal(dailyRaw.includes("\r"), false, "daily-release.yml must use LF line endings");
  assert.equal(releaseRaw.includes("\r"), false, "release.yml must use LF line endings");

  const daily = parseWorkflowYaml(dailyRaw, DAILY_WORKFLOW_PATH);
  const release = parseWorkflowYaml(releaseRaw, RELEASE_WORKFLOW_PATH);

  // Verify daily-release.yml structure
  assert.equal(daily.permissions?.contents, "write");
  assert.deepEqual(daily.on?.schedule, [{ cron: "30 15 * * *" }]);
  assert.ok(daily.on?.workflow_dispatch?.inputs?.date);
  assert.ok(daily.on?.workflow_dispatch?.inputs?.force);
  assert.equal(daily.concurrency?.["cancel-in-progress"], false);

  const checkJob = daily.jobs?.check;
  assert.ok(checkJob);
  assert.equal(checkJob.outputs?.should_build, "${{ steps.check_push.outputs.should_build }}");
  assert.equal(checkJob.outputs?.tag, "${{ steps.check_push.outputs.tag }}");
  assert.equal(checkJob.outputs?.version, "${{ steps.check_push.outputs.version }}");
  const checkoutStep = checkJob.steps.find((s) => String(s.uses || "").startsWith("actions/checkout@"));
  assert.equal(checkoutStep?.with?.ref, "main");
  assert.equal(checkoutStep?.with?.["fetch-depth"], 50);
  const checkRunStep = checkJob.steps.find((s) => s.id === "check_push");
  assert.match(String(checkRunStep?.run || ""), /node scripts\/daily-release\.mjs/);

  const releaseCallJob = daily.jobs?.release;
  assert.ok(releaseCallJob);
  assert.equal(releaseCallJob.needs, "check");
  assert.equal(releaseCallJob.if, "needs.check.outputs.should_build == 'true'");
  assert.equal(releaseCallJob.uses, "./.github/workflows/release.yml");
  assert.equal(releaseCallJob.with?.tag, "${{ needs.check.outputs.tag }}");
  assert.equal(releaseCallJob.with?.build_version, "${{ needs.check.outputs.version }}");
  assert.equal(releaseCallJob.with?.prerelease, false);
  assert.equal(releaseCallJob.with?.include_android, false);
  assert.equal(releaseCallJob.secrets, "inherit");

  // Verify release.yml workflow_call & OM_BUILD_VERSION & include_android gating
  assert.ok(release.on?.push?.tags?.includes("v*"));
  assert.ok(release.on?.workflow_dispatch?.inputs?.tag);
  const wfCallInputs = release.on?.workflow_call?.inputs;
  assert.ok(wfCallInputs);
  assert.equal(wfCallInputs.tag?.required, true);
  assert.equal(wfCallInputs.build_version?.required, false);
  assert.equal(wfCallInputs.prerelease?.default, false);
  assert.equal(wfCallInputs.include_android?.default, true);

  const prepareJob = release.jobs?.prepare;
  assert.equal(prepareJob?.outputs?.tag, "${{ steps.meta.outputs.tag }}");
  assert.equal(prepareJob?.outputs?.version, "${{ steps.meta.outputs.version }}");
  assert.equal(prepareJob?.outputs?.prerelease, "${{ steps.meta.outputs.prerelease }}");
  assert.equal(prepareJob?.outputs?.include_android, "${{ steps.meta.outputs.include_android }}");
  const metaStep = prepareJob.steps.find((s) => s.id === "meta");
  assert.match(String(metaStep?.run || ""), /workflow_call/);
  assert.match(String(metaStep?.run || ""), /INPUT_BUILD_VERSION/);
  assert.match(String(metaStep?.run || ""), /INPUT_INCLUDE_ANDROID/);

  const linuxStep = release.jobs?.["linux-binaries"]?.steps?.find(
    (s) => s.name === "Build Linux release binaries"
  );
  assert.equal(linuxStep?.env?.OM_BUILD_VERSION, "${{ needs.prepare.outputs.version }}");

  const windowsStep = release.jobs?.["windows-client"]?.steps?.find(
    (s) => s.name === "Build bundled Windows om-server.exe sidecar"
  );
  assert.equal(windowsStep?.env?.OM_BUILD_VERSION, "${{ needs.prepare.outputs.version }}");

  const androidJob = release.jobs?.["android-apk"];
  assert.equal(androidJob?.if, "needs.prepare.outputs.include_android == 'true'");

  const publishJob = release.jobs?.["publish-release"];
  assert.match(
    String(publishJob?.if || ""),
    /needs\.android-apk\.result == 'success' \|\| needs\.android-apk\.result == 'skipped'/
  );
  const createReleaseStep = publishJob?.steps?.find(
    (s) => s.name === "Create or update GitHub Release"
  );
  assert.equal(
    createReleaseStep?.env?.INCLUDE_ANDROID,
    "${{ needs.prepare.outputs.include_android }}"
  );
  assert.match(String(createReleaseStep?.run || ""), /ANDROID_ASSET_ROW/);
  assert.match(String(createReleaseStep?.run || ""), /INCLUDE_ANDROID/);
});
