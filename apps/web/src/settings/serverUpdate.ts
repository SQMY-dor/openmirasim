import {
  errorText,
  type LocalServerInfo,
} from "../desktop/tauriBridge";
import type { OpenMirasimClient } from "../protocol/client";
import type {
  ApplyServerUpdateResponse,
  ServerUpdateInfo,
} from "../protocol/types";

export type ServerUpdateUiState =
  | "idle"
  | "checking"
  | "up_to_date"
  | "update_available"
  | "updating"
  | "restarting"
  | "restart_required"
  | "error";

export type ServerUpdateErrorPhase = "check" | "apply" | "restart_timeout";

export interface ServerUpdateModel {
  uiState: ServerUpdateUiState;
  info: ServerUpdateInfo | null;
  error: string | null;
  errorPhase: ServerUpdateErrorPhase | null;
  notice: string | null;
  hasChecked: boolean;
}

export const DEFAULT_RESTART_POLL_INTERVAL_MS = 500;
export const DEFAULT_RESTART_TIMEOUT_MS = 45_000;
export const NON_OWNER_UPDATE_HINT = "仅空间所有者（Owner）可执行服务端更新";

export function createInitialServerUpdateModel(): ServerUpdateModel {
  return {
    uiState: "idle",
    info: null,
    error: null,
    errorPhase: null,
    notice: null,
    hasChecked: false,
  };
}

export function formatVersionLabel(raw?: string | null): string {
  const trimmed = raw?.trim();
  if (!trimmed) return "";
  return /^v/i.test(trimmed) ? `v${trimmed.slice(1)}` : `v${trimmed}`;
}

export function normalizeVersionToken(raw?: string | null): string {
  return (raw ?? "").trim().replace(/^v/i, "");
}

export function normalizeServerUrlKey(serverUrl?: string | null): string {
  const raw = serverUrl?.trim();
  if (!raw) return "__default__";
  try {
    const parsed = new URL(raw);
    const port = parsed.port || (parsed.protocol === "https:" ? "443" : "80");
    return `${parsed.protocol}//${parsed.hostname.toLowerCase()}:${port}`;
  } catch {
    return raw.replace(/\/+$/, "").toLowerCase();
  }
}

export function isSameServerUrl(
  a?: string | null,
  b?: string | null
): boolean {
  const left = a?.trim();
  const right = b?.trim();
  if (!left || !right) return false;
  try {
    const uA = new URL(left);
    const uB = new URL(right);
    const portA = uA.port || (uA.protocol === "https:" ? "443" : "80");
    const portB = uB.port || (uB.protocol === "https:" ? "443" : "80");
    return (
      uA.protocol === uB.protocol &&
      uA.hostname.toLowerCase() === uB.hostname.toLowerCase() &&
      portA === portB
    );
  } catch {
    return (
      left.replace(/\/+$/, "").toLowerCase() ===
      right.replace(/\/+$/, "").toLowerCase()
    );
  }
}

export function hydrateServerUpdateModel(
  info: ServerUpdateInfo
): ServerUpdateModel {
  if (info.checked_at <= 0 && info.state === "up_to_date") {
    return {
      uiState: "idle",
      info,
      error: null,
      errorPhase: null,
      notice: null,
      hasChecked: false,
    };
  }

  switch (info.state) {
    case "update_available":
      return {
        uiState: "update_available",
        info,
        error: null,
        errorPhase: null,
        notice: info.release_notes ?? null,
        hasChecked: true,
      };
    case "updating":
      return {
        uiState: "updating",
        info,
        error: null,
        errorPhase: null,
        notice: "服务端正在下载并校验更新包，请勿关闭页面…",
        hasChecked: true,
      };
    case "restart_required":
      return {
        uiState: "restart_required",
        info,
        error: null,
        errorPhase: null,
        notice: "服务端更新已就绪，请重启本机服务端以生效",
        hasChecked: true,
      };
    case "restarting":
      return {
        uiState: "restarting",
        info,
        error: null,
        errorPhase: null,
        notice: "服务端正在重启恢复，请稍候…",
        hasChecked: true,
      };
    case "failed": {
      const isApplyFailure =
        info.update_available || Boolean(info.target_version);
      return {
        uiState: "error",
        info,
        error: info.error ?? "服务端检查或更新失败",
        errorPhase: isApplyFailure ? "apply" : "check",
        notice: null,
        hasChecked: true,
      };
    }
    case "up_to_date":
    default: {
      const tag = info.latest_tag || formatVersionLabel(info.latest_version);
      return {
        uiState: "up_to_date",
        info,
        error: null,
        errorPhase: null,
        notice: tag
          ? `当前服务端已是最新版本 (${tag})`
          : "当前服务端已是最新版本",
        hasChecked: true,
      };
    }
  }
}

export function getServerUpdateChip(model: ServerUpdateModel): {
  label: string;
  tone: "ok" | "warn" | "err" | "";
} {
  switch (model.uiState) {
    case "idle":
      return { label: "未检查", tone: "" };
    case "checking":
      return { label: "检查中…", tone: "warn" };
    case "up_to_date":
      return { label: "已是最新", tone: "ok" };
    case "update_available": {
      const ver = formatVersionLabel(
        model.info?.latest_version ?? model.info?.latest_tag
      );
      return {
        label: ver ? `发现新版本 ${ver}` : "发现新版本",
        tone: "warn",
      };
    }
    case "updating":
      return { label: "更新中…", tone: "warn" };
    case "restarting":
      return { label: "重启恢复中…", tone: "warn" };
    case "restart_required":
      return { label: "待重启生效", tone: "warn" };
    case "error":
      return {
        label: model.errorPhase === "check" ? "检查失败" : "更新失败",
        tone: "err",
      };
  }
}

export function shouldShowApplyButton(model: ServerUpdateModel): boolean {
  if (
    model.uiState === "update_available" ||
    model.uiState === "updating" ||
    model.uiState === "restarting"
  ) {
    return true;
  }
  if (model.uiState === "error") {
    return (
      model.errorPhase === "apply" ||
      model.errorPhase === "restart_timeout" ||
      Boolean(model.info?.update_available)
    );
  }
  return false;
}

export function isCheckButtonDisabled(model: ServerUpdateModel): boolean {
  return (
    model.uiState === "checking" ||
    model.uiState === "updating" ||
    model.uiState === "restarting"
  );
}

export function getApplyButtonDisabledReason(
  model: ServerUpdateModel,
  canManageSpace: boolean
): string | null {
  if (model.uiState === "updating" || model.uiState === "restarting") {
    return "服务端正在更新或重启中";
  }
  if (!canManageSpace) {
    return NON_OWNER_UPDATE_HINT;
  }
  if (model.info && !model.info.can_apply) {
    return model.info.blocker_reason ?? "当前不可执行自动更新";
  }
  return null;
}

export async function checkServerUpdateFlow(
  client: OpenMirasimClient,
  prev: ServerUpdateModel,
  onModelChange?: (next: ServerUpdateModel) => void
): Promise<ServerUpdateModel> {
  const checking: ServerUpdateModel = {
    ...prev,
    uiState: "checking",
    error: null,
    errorPhase: null,
    notice: null,
  };
  onModelChange?.(checking);

  try {
    const info = await client.checkServerUpdate();
    const next = hydrateServerUpdateModel(info);
    onModelChange?.(next);
    return next;
  } catch (err) {
    const failed: ServerUpdateModel = {
      ...prev,
      uiState: "error",
      error: errorText(err, "检查服务端更新失败"),
      errorPhase: "check",
      notice: null,
    };
    onModelChange?.(failed);
    return failed;
  }
}

export interface ApplyServerUpdateOptions {
  desktopHosted: boolean;
  localInfo: LocalServerInfo | null;
  restartLocalServer?: () => Promise<LocalServerInfo>;
  loadProfileTokenFromKeychain?: (profileId: string) => Promise<string | null>;
  onConnectLocal?: (serverUrl: string, token: string) => Promise<void>;
  onLocalInfoUpdated?: (info: LocalServerInfo) => void;
  onServerVersionUpdated?: (serverVersion: string) => void;
  onModelChange?: (model: ServerUpdateModel) => void;
  pollIntervalMs?: number;
  restartTimeoutMs?: number;
  sleepFn?: (ms: number) => Promise<void>;
  signal?: AbortSignal;
}

function defaultSleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) return Promise.resolve();
  const setTimer =
    typeof window !== "undefined" && typeof window.setTimeout === "function"
      ? window.setTimeout.bind(window)
      : globalThis.setTimeout.bind(globalThis);
  const clearTimer =
    typeof window !== "undefined" && typeof window.clearTimeout === "function"
      ? window.clearTimeout.bind(window)
      : globalThis.clearTimeout.bind(globalThis);

  return new Promise((resolve) => {
    const onAbort = () => {
      clearTimer(timerId);
      resolve();
    };
    const timerId = setTimer(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

function buildRecoveredInfo(
  prevInfo: ServerUpdateInfo | null,
  version: string,
  targetTag?: string
): ServerUpdateInfo {
  const cleanVer = normalizeVersionToken(version);
  const tag = targetTag || formatVersionLabel(cleanVer);
  return {
    current_version: cleanVer,
    latest_version: cleanVer,
    latest_tag: tag,
    release_url: prevInfo?.release_url,
    release_notes: prevInfo?.release_notes,
    published_at: prevInfo?.published_at,
    state: "up_to_date",
    update_available: false,
    can_apply: false,
    platform: prevInfo?.platform ?? "",
    asset_name: prevInfo?.asset_name,
    asset_size: prevInfo?.asset_size,
    checksum_available: prevInfo?.checksum_available ?? true,
    checked_at: Date.now(),
  };
}

export async function applyServerUpdateFlow(
  client: OpenMirasimClient,
  prev: ServerUpdateModel,
  options: ApplyServerUpdateOptions
): Promise<ServerUpdateModel> {
  let latestModel = prev;
  const emit = (model: ServerUpdateModel): ServerUpdateModel => {
    latestModel = model;
    options.onModelChange?.(model);
    return model;
  };

  if (options.signal?.aborted) {
    return latestModel;
  }

  emit({
    ...prev,
    uiState: "updating",
    error: null,
    errorPhase: null,
    notice: "正在下载并校验更新包，请勿关闭页面…",
  });

  const isDesktopLocal = Boolean(
    options.desktopHosted &&
      options.localInfo &&
      isSameServerUrl(client.serverUrl, options.localInfo.serverUrl)
  );

  let applyRes: ApplyServerUpdateResponse;
  try {
    applyRes = await client.applyServerUpdate({
      defer_restart: isDesktopLocal,
    });
  } catch (err) {
    return emit({
      ...prev,
      uiState: "error",
      error: errorText(err, "服务端更新失败"),
      errorPhase: "apply",
      notice: null,
    });
  }

  if (options.signal?.aborted) {
    return latestModel;
  }

  emit({
    ...prev,
    uiState: "restarting",
    error: null,
    errorPhase: null,
    notice: applyRes.message || "服务端更新已就绪，正在重启恢复…",
  });

  if (isDesktopLocal) {
    try {
      if (!options.restartLocalServer) {
        throw new Error("本机服务端重启接口不可用");
      }
      const restarted = await options.restartLocalServer();
      options.onLocalInfoUpdated?.(restarted);

      if (options.signal?.aborted) {
        return latestModel;
      }

      const resolvedVersion =
        restarted.version || applyRes.target_version;
      const recoveredModel: ServerUpdateModel = {
        uiState: "up_to_date",
        info: buildRecoveredInfo(
          prev.info,
          resolvedVersion,
          applyRes.target_tag
        ),
        error: null,
        errorPhase: null,
        notice: `服务端已更新至 ${formatVersionLabel(resolvedVersion)} 并重启恢复`,
        hasChecked: true,
      };

      const token = options.loadProfileTokenFromKeychain
        ? await options.loadProfileTokenFromKeychain(restarted.profileId)
        : null;

      if (options.signal?.aborted) {
        return latestModel;
      }

      if (options.onConnectLocal && token) {
        await options.onConnectLocal(restarted.serverUrl, token);
      } else {
        await client.connect();
      }

      options.onServerVersionUpdated?.(resolvedVersion);
      return emit(recoveredModel);
    } catch (err) {
      return emit({
        ...prev,
        uiState: "error",
        error: errorText(err, "本机服务端重启恢复失败"),
        errorPhase: "apply",
        notice: null,
      });
    }
  }

  // Remote or standalone om-server: poll GET /healthz until restarted server recovers.
  const pollIntervalMs = Math.max(
    1,
    options.pollIntervalMs ?? DEFAULT_RESTART_POLL_INTERVAL_MS
  );
  const restartTimeoutMs = Math.max(
    1,
    options.restartTimeoutMs ?? DEFAULT_RESTART_TIMEOUT_MS
  );
  const sleep = options.sleepFn
    ? (ms: number) => options.sleepFn!(ms)
    : (ms: number) => defaultSleep(ms, options.signal);

  const startedAt = Date.now();
  const deadline = startedAt + restartTimeoutMs;
  const oldVersionGraceMs = Math.min(2000, Math.floor(restartTimeoutMs / 2));
  let sawDown = false;

  while (true) {
    if (options.signal?.aborted) {
      return latestModel;
    }

    const remainingBefore = deadline - Date.now();
    if (remainingBefore > 0) {
      await sleep(Math.min(pollIntervalMs, remainingBefore));
    }

    if (options.signal?.aborted) {
      return latestModel;
    }

    try {
      const health = await client.checkHealthz();
      if (options.signal?.aborted) {
        return latestModel;
      }
      if (health.status === "ok") {
        const hv = normalizeVersionToken(health.version);
        const tv = normalizeVersionToken(applyRes.target_version);
        const pv = normalizeVersionToken(applyRes.previous_version);
        const elapsed = Date.now() - startedAt;

        const versionMatchesTarget = Boolean(tv) && hv === tv;
        const versionChanged = Boolean(pv) && hv !== pv;
        const shouldWaitForShutdown =
          !sawDown &&
          !versionMatchesTarget &&
          !versionChanged &&
          elapsed < oldVersionGraceMs &&
          Date.now() < deadline;

        if (!shouldWaitForShutdown) {
          const connected = await client.connect();
          if (options.signal?.aborted) {
            return latestModel;
          }
          const resolvedVersion =
            connected.serverVersion || health.version || applyRes.target_version;
          options.onServerVersionUpdated?.(resolvedVersion);

          return emit({
            uiState: "up_to_date",
            info: buildRecoveredInfo(
              prev.info,
              resolvedVersion,
              applyRes.target_tag
            ),
            error: null,
            errorPhase: null,
            notice: `服务端已更新至 ${formatVersionLabel(resolvedVersion)} 并恢复连接`,
            hasChecked: true,
          });
        }
      } else {
        sawDown = true;
      }
    } catch {
      sawDown = true;
    }

    if (options.signal?.aborted) {
      return latestModel;
    }

    if (Date.now() >= deadline) {
      return emit({
        ...prev,
        uiState: "error",
        error: "服务端重启恢复超时，请检查服务端运行状态后刷新重试",
        errorPhase: "restart_timeout",
        notice: null,
      });
    }
  }
}

// ---------------------------------------------------------------------------
// Per-serverUrl transient session tracking (prevents reconnect state resets
// and duplicate poll loops across modal close/reopen).
// ---------------------------------------------------------------------------

interface ServerUpdateSessionEntry {
  model: ServerUpdateModel;
  inFlight: boolean;
  postUpdateRecovery: boolean;
  abortController: AbortController | null;
  activePromise: Promise<ServerUpdateModel> | null;
  listeners: Set<(model: ServerUpdateModel) => void>;
}

const MAX_TRACKED_SERVERS = 8;
const trackedSessions = new Map<string, ServerUpdateSessionEntry>();
let activeServerKey: string | null = null;

function getOrCreateEntry(serverKey: string): ServerUpdateSessionEntry {
  let entry = trackedSessions.get(serverKey);
  if (!entry) {
    if (trackedSessions.size >= MAX_TRACKED_SERVERS) {
      for (const [key, candidate] of trackedSessions) {
        if (!candidate.inFlight && candidate.listeners.size === 0) {
          trackedSessions.delete(key);
          break;
        }
      }
    }
    entry = {
      model: createInitialServerUpdateModel(),
      inFlight: false,
      postUpdateRecovery: false,
      abortController: null,
      activePromise: null,
      listeners: new Set(),
    };
    trackedSessions.set(serverKey, entry);
  }
  return entry;
}

function notifyEntry(entry: ServerUpdateSessionEntry): void {
  for (const listener of entry.listeners) {
    listener(entry.model);
  }
}

function switchActiveServerKey(nextKey: string): void {
  if (activeServerKey && activeServerKey !== nextKey) {
    const prevEntry = trackedSessions.get(activeServerKey);
    if (prevEntry) {
      prevEntry.abortController?.abort();
      prevEntry.abortController = null;
      prevEntry.inFlight = false;
      prevEntry.activePromise = null;
      prevEntry.postUpdateRecovery = false;
    }
  }
  activeServerKey = nextKey;
}

export function clearServerUpdateTracking(serverUrl?: string): void {
  if (serverUrl !== undefined) {
    const key = normalizeServerUrlKey(serverUrl);
    const entry = trackedSessions.get(key);
    if (entry) {
      entry.abortController?.abort();
      trackedSessions.delete(key);
    }
    if (activeServerKey === key) {
      activeServerKey = null;
    }
    return;
  }
  for (const entry of trackedSessions.values()) {
    entry.abortController?.abort();
  }
  trackedSessions.clear();
  activeServerKey = null;
}

export function getTrackedServerUpdateSnapshot(serverUrl: string): {
  model: ServerUpdateModel;
  inFlight: boolean;
  postUpdateRecovery: boolean;
} | null {
  const entry = trackedSessions.get(normalizeServerUrlKey(serverUrl));
  if (!entry) return null;
  return {
    model: entry.model,
    inFlight: entry.inFlight,
    postUpdateRecovery: entry.postUpdateRecovery,
  };
}

export function subscribeServerUpdate(
  serverUrl: string,
  listener: (model: ServerUpdateModel) => void
): () => void {
  const key = normalizeServerUrlKey(serverUrl);
  switchActiveServerKey(key);
  const entry = getOrCreateEntry(key);
  entry.listeners.add(listener);
  return () => {
    entry.listeners.delete(listener);
  };
}

export function markPostUpdateRecovery(
  serverUrl: string,
  model: ServerUpdateModel
): void {
  const key = normalizeServerUrlKey(serverUrl);
  switchActiveServerKey(key);
  const entry = getOrCreateEntry(key);
  entry.model = model;
  entry.inFlight = false;
  entry.postUpdateRecovery = true;
  notifyEntry(entry);
}

export async function hydrateTrackedServerUpdate(
  client: OpenMirasimClient,
  fallbackModel: ServerUpdateModel
): Promise<ServerUpdateModel> {
  const key = normalizeServerUrlKey(client.serverUrl);
  switchActiveServerKey(key);
  const entry = getOrCreateEntry(key);

  if (entry.inFlight) {
    return entry.model;
  }

  try {
    const status = await client.getServerUpdateStatus();
    if (entry.inFlight) {
      return entry.model;
    }
    if (
      entry.postUpdateRecovery &&
      status.checked_at <= 0 &&
      status.state === "up_to_date"
    ) {
      return entry.model;
    }
    const hydrated = hydrateServerUpdateModel(status);
    entry.model = hydrated;
    if (hydrated.uiState !== "up_to_date") {
      entry.postUpdateRecovery = false;
    }
    notifyEntry(entry);
    return hydrated;
  } catch {
    if (entry.inFlight || entry.postUpdateRecovery) {
      return entry.model;
    }
    return fallbackModel;
  }
}

export async function startTrackedCheckServerUpdate(
  client: OpenMirasimClient,
  fallbackPrev: ServerUpdateModel
): Promise<ServerUpdateModel> {
  const key = normalizeServerUrlKey(client.serverUrl);
  switchActiveServerKey(key);
  const entry = getOrCreateEntry(key);

  if (entry.inFlight) {
    return entry.model;
  }

  entry.inFlight = true;
  entry.postUpdateRecovery = false;
  const basePrev =
    entry.model.hasChecked || entry.model.uiState !== "idle"
      ? entry.model
      : fallbackPrev;

  try {
    const next = await checkServerUpdateFlow(client, basePrev, (model) => {
      entry.model = model;
      notifyEntry(entry);
    });
    entry.model = next;
    entry.postUpdateRecovery = false;
    notifyEntry(entry);
    return next;
  } finally {
    entry.inFlight = false;
  }
}

export function startTrackedApplyServerUpdate(
  client: OpenMirasimClient,
  fallbackPrev: ServerUpdateModel,
  options: ApplyServerUpdateOptions
): Promise<ServerUpdateModel> {
  const key = normalizeServerUrlKey(client.serverUrl);
  switchActiveServerKey(key);
  const entry = getOrCreateEntry(key);

  if (entry.inFlight && entry.activePromise) {
    return entry.activePromise;
  }

  const controller = new AbortController();
  if (options.signal) {
    if (options.signal.aborted) {
      controller.abort();
    } else {
      options.signal.addEventListener("abort", () => controller.abort(), {
        once: true,
      });
    }
  }

  entry.inFlight = true;
  entry.postUpdateRecovery = false;
  entry.abortController = controller;

  const basePrev =
    entry.model.hasChecked || entry.model.uiState !== "idle"
      ? entry.model
      : fallbackPrev;

  const promise = applyServerUpdateFlow(client, basePrev, {
    ...options,
    signal: controller.signal,
    onModelChange: (model) => {
      entry.model = model;
      if (model.uiState === "up_to_date") {
        entry.postUpdateRecovery = true;
      }
      options.onModelChange?.(model);
      notifyEntry(entry);
    },
  }).then(
    (finalModel) => {
      entry.inFlight = false;
      entry.abortController = null;
      entry.activePromise = null;
      if (finalModel.uiState === "up_to_date") {
        entry.postUpdateRecovery = true;
      }
      entry.model = finalModel;
      notifyEntry(entry);
      return finalModel;
    },
    (err) => {
      entry.inFlight = false;
      entry.abortController = null;
      entry.activePromise = null;
      throw err;
    }
  );

  entry.activePromise = promise;
  return promise;
}
