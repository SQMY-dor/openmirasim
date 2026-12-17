#!/usr/bin/env node

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const UTC_PLUS_8_OFFSET_MS = 8 * 60 * 60 * 1000;
const DAY_MS = 24 * 60 * 60 * 1000;
const RELEASE_TAG_REGEX = /^v[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$/;
const INSTALLER_VERSION_REGEX = /^v?[0-9]+\.[0-9]+\.[0-9][A-Za-z0-9._-]*$/;
const REPO_REGEX = /^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$/;

function pad2(value) {
  return String(value).padStart(2, "0");
}

function formatUtcCalendarDate(ms) {
  const d = new Date(ms);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}`;
}

function validateDateString(rawDate) {
  const trimmed = String(rawDate).trim();
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(trimmed);
  if (!match) {
    throw new Error(`Invalid date '${rawDate}': expected YYYY-MM-DD`);
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const probe = new Date(Date.UTC(year, month - 1, day));
  if (
    probe.getUTCFullYear() !== year ||
    probe.getUTCMonth() + 1 !== month ||
    probe.getUTCDate() !== day
  ) {
    throw new Error(`Invalid calendar date '${rawDate}'`);
  }
  return trimmed;
}

/**
 * Resolve the target UTC+8 calendar date (YYYY-MM-DD).
 */
export function resolveUtcPlus8Date(options = {}) {
  const { date, now } = options;
  if (typeof date === "string" && date.trim() !== "") {
    return validateDateString(date);
  }

  let nowMs;
  if (now === undefined || now === null) {
    nowMs = Date.now();
  } else if (now instanceof Date) {
    nowMs = now.getTime();
  } else if (typeof now === "number") {
    nowMs = now;
  } else if (typeof now === "string") {
    nowMs = Date.parse(now);
  } else {
    throw new Error("Invalid 'now' value");
  }

  if (!Number.isFinite(nowMs)) {
    throw new Error(`Invalid 'now' timestamp: ${String(now)}`);
  }

  return formatUtcCalendarDate(nowMs + UTC_PLUS_8_OFFSET_MS);
}

/**
 * Compute half-open UTC+8 day window [00:00:00+08:00, nextDay 00:00:00+08:00).
 */
export function utcPlus8DayWindow(dateStr) {
  const validDate = validateDateString(dateStr);
  const startIso = `${validDate}T00:00:00+08:00`;
  const startMs = Date.parse(startIso);
  if (!Number.isFinite(startMs)) {
    throw new Error(`Failed to parse window start ISO '${startIso}'`);
  }
  const endMs = startMs + DAY_MS;
  const nextDate = formatUtcCalendarDate(endMs + UTC_PLUS_8_OFFSET_MS);
  const endIso = `${nextDate}T00:00:00+08:00`;

  return {
    date: validDate,
    startMs,
    endMs,
    startIso,
    endIso,
  };
}

/**
 * Extract [workspace.package].version from Cargo.toml content.
 */
export function parseWorkspacePackageVersion(cargoTomlContent) {
  const lines = String(cargoTomlContent).split(/\r?\n/);
  let currentSection = "";

  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (trimmed === "" || trimmed.startsWith("#")) {
      continue;
    }

    const sectionMatch = /^\[([^\]]+)\]\s*(?:#.*)?$/.exec(trimmed);
    if (sectionMatch) {
      currentSection = sectionMatch[1].trim();
      continue;
    }

    if (currentSection === "workspace.package") {
      const versionMatch = /^version\s*=\s*(?:"([^"]+)"|'([^']+)')\s*(?:#.*)?$/.exec(trimmed);
      if (versionMatch) {
        return (versionMatch[1] ?? versionMatch[2]).trim();
      }
    }
  }

  throw new Error("Could not find [workspace.package].version in Cargo.toml");
}

/**
 * Compute daily version & tag from Cargo.toml [workspace.package].version and UTC+8 date.
 */
export function computeDailyReleaseMeta(dateStr, cargoTomlOrOptions = {}) {
  const validDate = validateDateString(dateStr);
  let cargoTomlPath;
  let cargoTomlContent;

  if (typeof cargoTomlOrOptions === "string") {
    cargoTomlPath = cargoTomlOrOptions;
  } else if (cargoTomlOrOptions && typeof cargoTomlOrOptions === "object") {
    cargoTomlPath = cargoTomlOrOptions.cargoTomlPath;
    cargoTomlContent = cargoTomlOrOptions.cargoTomlContent;
  }

  if (cargoTomlContent === undefined) {
    const resolvedPath =
      cargoTomlPath || path.resolve(process.cwd(), "Cargo.toml");
    cargoTomlContent = fs.readFileSync(resolvedPath, "utf8");
  }

  const baseVersion = parseWorkspacePackageVersion(cargoTomlContent);
  const semverMatch = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(baseVersion);
  if (!semverMatch) {
    throw new Error(`Invalid workspace version '${baseVersion}' in Cargo.toml`);
  }

  const major = semverMatch[1];
  const minor = semverMatch[2];
  const yyyymmdd = validDate.replace(/-/g, "");
  const version = `${major}.${minor}.${yyyymmdd}`;
  const tag = `v${version}`;

  if (!RELEASE_TAG_REGEX.test(tag)) {
    throw new Error(`Generated tag '${tag}' violates release.yml tag format`);
  }
  if (!INSTALLER_VERSION_REGEX.test(tag)) {
    throw new Error(`Generated tag '${tag}' violates install-systemd.sh version format`);
  }

  return {
    date: validDate,
    baseVersion,
    version,
    tag,
  };
}

function validateApiBaseUrl(apiUrl) {
  const parsed = new URL(apiUrl);
  const isLoopback =
    parsed.hostname === "127.0.0.1" ||
    parsed.hostname === "localhost" ||
    parsed.hostname === "::1" ||
    parsed.hostname === "[::1]";
  if (parsed.protocol !== "https:" && !(parsed.protocol === "http:" && isLoopback)) {
    throw new Error(
      `Unsupported GitHub API URL protocol '${parsed.protocol}' (requires https or loopback http)`
    );
  }
  return parsed;
}

/**
 * Query paginated GitHub Repository Events API for PushEvent on `refs/heads/<branch>`
 * within [windowStartMs, windowEndMs).
 */
export async function hasMainPushEventInWindow(options = {}) {
  const {
    repo,
    branch = "main",
    windowStartMs,
    windowEndMs,
    apiUrl = "https://api.github.com",
    token = "",
    fetchImpl = fetch,
    maxPages = 3,
    perPage = 100,
    warn = console.warn,
  } = options;

  if (!repo) {
    return { matched: false, checked: false, pagesChecked: 0 };
  }
  if (!REPO_REGEX.test(repo)) {
    throw new Error(`Invalid repository '${repo}': expected owner/repo`);
  }

  const parsedApiUrl = validateApiBaseUrl(apiUrl);
  const apiOrigin = parsedApiUrl.origin;
  const basePath = parsedApiUrl.pathname.replace(/\/+$/, "");
  const expectedRef = `refs/heads/${branch}`;
  let pagesChecked = 0;

  try {
    for (let page = 1; page <= maxPages; page += 1) {
      const requestUrl = `${apiOrigin}${basePath}/repos/${repo}/events?per_page=${perPage}&page=${page}`;
      const headers = {
        Accept: "application/vnd.github+json",
        "User-Agent": "openmirasim-daily-release",
      };
      if (token && new URL(requestUrl).origin === apiOrigin) {
        headers.Authorization = `Bearer ${token}`;
      }

      const res = await fetchImpl(requestUrl, {
        method: "GET",
        headers,
        redirect: "manual",
      });

      if (res.status >= 300 && res.status < 400) {
        const msg = `GitHub Events API returned redirect status ${res.status}; falling back to git history`;
        warn(`[daily-release] ${msg}`);
        return { matched: false, checked: false, pagesChecked, apiError: msg };
      }

      if (!res.ok) {
        const msg = `GitHub Events API returned HTTP ${res.status}; falling back to git history`;
        warn(`[daily-release] ${msg}`);
        return { matched: false, checked: false, pagesChecked, apiError: msg };
      }

      const events = await res.json();
      if (!Array.isArray(events)) {
        const msg = "Unexpected GitHub Events API response (expected array); falling back to git history";
        warn(`[daily-release] ${msg}`);
        return { matched: false, checked: false, pagesChecked, apiError: msg };
      }

      pagesChecked += 1;
      if (events.length === 0) {
        break;
      }

      let sawOlderThanWindow = false;
      for (const ev of events) {
        const createdAtMs = Date.parse(ev?.created_at);
        if (Number.isFinite(createdAtMs) && createdAtMs < windowStartMs) {
          sawOlderThanWindow = true;
        }
        if (
          ev?.type === "PushEvent" &&
          ev?.payload?.ref === expectedRef &&
          Number.isFinite(createdAtMs) &&
          createdAtMs >= windowStartMs &&
          createdAtMs < windowEndMs
        ) {
          return {
            matched: true,
            checked: true,
            pagesChecked,
            eventId: ev.id ?? null,
            createdAt: ev.created_at,
            headSha: ev.payload?.head ?? null,
          };
        }
      }

      if (sawOlderThanWindow) {
        break;
      }
    }

    return { matched: false, checked: true, pagesChecked };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    warn(`[daily-release] GitHub Events API check failed (${message}); falling back to git history`);
    return { matched: false, checked: false, pagesChecked, apiError: message };
  }
}

/**
 * Inspect local Git history on `<branch>` (resolving `<branch> -> origin/<branch> -> HEAD`)
 * for first-parent commits whose committer timestamp `%cI` falls in [windowStartMs, windowEndMs).
 */
export function hasMainGitCommitInWindow(options = {}) {
  const {
    gitDir = process.cwd(),
    branch = "main",
    windowStartMs,
    windowEndMs,
    maxCount = 200,
  } = options;

  const candidates = [];
  for (const ref of [branch, `origin/${branch}`, "HEAD"]) {
    if (ref && !candidates.includes(ref)) {
      candidates.push(ref);
    }
  }

  let resolvedRef = null;
  for (const candidate of candidates) {
    try {
      execFileSync(
        "git",
        ["-C", gitDir, "rev-parse", "--verify", "--quiet", `${candidate}^{commit}`],
        { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }
      );
      resolvedRef = candidate;
      break;
    } catch {
      // Try next fallback ref
    }
  }

  if (!resolvedRef) {
    return { matched: false, checked: true, resolvedRef: null };
  }

  const logOutput = execFileSync(
    "git",
    [
      "-C",
      gitDir,
      "log",
      resolvedRef,
      "--first-parent",
      `--max-count=${maxCount}`,
      "--format=%H%x09%cI",
    ],
    { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }
  );

  for (const rawLine of logOutput.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) {
      continue;
    }
    const tabIdx = line.indexOf("\t");
    if (tabIdx <= 0) {
      continue;
    }
    const sha = line.slice(0, tabIdx).trim();
    const committedAt = line.slice(tabIdx + 1).trim();
    const tsMs = Date.parse(committedAt);
    if (Number.isFinite(tsMs) && tsMs >= windowStartMs && tsMs < windowEndMs) {
      return {
        matched: true,
        checked: true,
        resolvedRef,
        commitSha: sha,
        committedAt,
      };
    }
  }

  return { matched: false, checked: true, resolvedRef };
}

/**
 * Evaluate whether a daily build should run for the target UTC+8 date.
 */
export async function evaluateDailyBuild(options = {}) {
  const {
    repo = "",
    branch = "main",
    date,
    now,
    force = false,
    gitDir = process.cwd(),
    cargoTomlPath,
    apiUrl = "https://api.github.com",
    token = "",
    fetchImpl = fetch,
    maxPages = 3,
    perPage = 100,
    skipApi = false,
    warn = console.warn,
  } = options;

  const targetDate = resolveUtcPlus8Date({ date, now });
  const window = utcPlus8DayWindow(targetDate);

  let resolvedCargoTomlPath = cargoTomlPath;
  if (!resolvedCargoTomlPath) {
    const repoCargo = path.resolve(gitDir, "Cargo.toml");
    if (fs.existsSync(repoCargo)) {
      resolvedCargoTomlPath = repoCargo;
    } else {
      resolvedCargoTomlPath = fileURLToPath(new URL("../Cargo.toml", import.meta.url));
    }
  }

  const meta = computeDailyReleaseMeta(targetDate, {
    cargoTomlPath: resolvedCargoTomlPath,
  });

  const pushEvent =
    repo && !skipApi
      ? await hasMainPushEventInWindow({
          repo,
          branch,
          windowStartMs: window.startMs,
          windowEndMs: window.endMs,
          apiUrl,
          token,
          fetchImpl,
          maxPages,
          perPage,
          warn,
        })
      : { matched: false, checked: false, pagesChecked: 0 };

  const gitCommit = hasMainGitCommitInWindow({
    gitDir,
    branch,
    windowStartMs: window.startMs,
    windowEndMs: window.endMs,
  });

  const isForced = Boolean(force);
  const shouldBuild = isForced || pushEvent.matched || gitCommit.matched;

  let reason;
  if (isForced) {
    reason = "forced";
  } else if (pushEvent.matched && gitCommit.matched) {
    reason = "matched_github_push_event_and_git_commit";
  } else if (pushEvent.matched) {
    reason = "matched_github_push_event";
  } else if (gitCommit.matched) {
    reason = "matched_git_commit";
  } else {
    reason = "no_main_push_in_utc8_day";
  }

  return {
    should_build: shouldBuild,
    date: window.date,
    tag: meta.tag,
    version: meta.version,
    reason,
    window: {
      startIso: window.startIso,
      endIso: window.endIso,
    },
    details: {
      force: isForced,
      branch,
      pushEvent,
      gitCommit,
    },
  };
}

export function parseCliArgs(argv) {
  const opts = {
    repo: "",
    branch: "main",
    date: "",
    now: undefined,
    force: false,
    gitDir: process.cwd(),
    cargoTomlPath: "",
    apiUrl: process.env.GITHUB_API_URL || "https://api.github.com",
    githubOutput: process.env.GITHUB_OUTPUT || "",
    json: false,
    help: false,
  };

  const readValue = (flag, inlineValue, idxRef) => {
    if (inlineValue !== undefined) {
      return inlineValue;
    }
    const nextIdx = idxRef.value + 1;
    if (nextIdx >= argv.length) {
      throw new Error(`Option '${flag}' requires a value`);
    }
    idxRef.value = nextIdx;
    return argv[nextIdx];
  };

  for (const idxRef = { value: 0 }; idxRef.value < argv.length; idxRef.value += 1) {
    const raw = argv[idxRef.value];
    const eqIdx = raw.indexOf("=");
    const flag = eqIdx >= 0 ? raw.slice(0, eqIdx) : raw;
    const inlineValue = eqIdx >= 0 ? raw.slice(eqIdx + 1) : undefined;

    switch (flag) {
      case "--repo":
        opts.repo = readValue(flag, inlineValue, idxRef);
        break;
      case "--branch":
        opts.branch = readValue(flag, inlineValue, idxRef);
        break;
      case "--date":
        opts.date = readValue(flag, inlineValue, idxRef);
        break;
      case "--now":
        opts.now = readValue(flag, inlineValue, idxRef);
        break;
      case "--force":
        opts.force = inlineValue === undefined ? true : inlineValue === "true";
        break;
      case "--git-dir":
        opts.gitDir = readValue(flag, inlineValue, idxRef);
        break;
      case "--cargo-toml":
        opts.cargoTomlPath = readValue(flag, inlineValue, idxRef);
        break;
      case "--api-url":
        opts.apiUrl = readValue(flag, inlineValue, idxRef);
        break;
      case "--github-output":
        opts.githubOutput = readValue(flag, inlineValue, idxRef);
        break;
      case "--json":
        opts.json = true;
        break;
      case "-h":
      case "--help":
        opts.help = true;
        break;
      default:
        throw new Error(`Unknown option: ${raw}`);
    }
  }

  return opts;
}

export function writeGithubOutputs(githubOutputPath, result) {
  if (!githubOutputPath) {
    return;
  }
  const sanitize = (value) => String(value).replace(/[\r\n]+/g, " ").trim();
  const lines = [
    `should_build=${result.should_build ? "true" : "false"}`,
    `date=${sanitize(result.date)}`,
    `tag=${sanitize(result.tag)}`,
    `version=${sanitize(result.version)}`,
    `reason=${sanitize(result.reason)}`,
  ];
  fs.appendFileSync(githubOutputPath, `${lines.join("\n")}\n`, "utf8");
}

async function main() {
  const opts = parseCliArgs(process.argv.slice(2));
  if (opts.help) {
    console.log(
      [
        "Usage: node scripts/daily-release.mjs [OPTIONS]",
        "",
        "Options:",
        "  --repo <owner/repo>      GitHub repository for Events API check",
        "  --branch <name>          Target branch (default: main)",
        "  --date <YYYY-MM-DD>      Target UTC+8 date (default: today in UTC+8)",
        "  --now <iso|ms>           Override current timestamp",
        "  --force                  Force should_build=true",
        "  --git-dir <path>         Git repository directory (default: cwd)",
        "  --cargo-toml <path>      Path to Cargo.toml",
        "  --api-url <url>          GitHub API base URL (default: https://api.github.com)",
        "  --github-output <path>   File path to write GitHub Actions outputs",
        "  --json                   Output JSON to stdout",
      ].join("\n")
    );
    return;
  }

  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || "";
  const result = await evaluateDailyBuild({
    repo: opts.repo,
    branch: opts.branch,
    date: opts.date || undefined,
    now: opts.now,
    force: opts.force,
    gitDir: opts.gitDir,
    cargoTomlPath: opts.cargoTomlPath || undefined,
    apiUrl: opts.apiUrl,
    token,
  });

  writeGithubOutputs(opts.githubOutput, result);
  console.log(JSON.stringify(result, null, opts.json ? 0 : 2));
}

const isEntrypoint =
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isEntrypoint) {
  main().catch((err) => {
    console.error(`[daily-release] ${err instanceof Error ? err.message : String(err)}`);
    process.exit(1);
  });
}
