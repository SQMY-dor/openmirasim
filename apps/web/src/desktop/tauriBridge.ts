/**
 * Runtime bridge between the shared React Web Workbench and the Tauri v2 Desktop Thin Shell
 * (`apps/tauri/`).
 *
 * - Inside Tauri v2: invokes native Rust commands for OS Keychain token storage, multi-server
 *   profile persistence, native desktop notifications, and system tray badge updates.
 * - Inside regular Web browsers: gracefully persists non-secret multi-server bookmarks in
 *   `localStorage` so profile switching works identically on Web & Desktop.
 */

import type { ServerProfile } from "../protocol/types";

const PROFILES_STORAGE_KEY = "openmirasim.server_profiles.v1";

interface TauriInternals {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
}

function getTauriInternals(): TauriInternals | null {
  if (typeof window === "undefined") return null;
  const w = window as unknown as { __TAURI_INTERNALS__?: TauriInternals };
  return w.__TAURI_INTERNALS__ && typeof w.__TAURI_INTERNALS__.invoke === "function"
    ? w.__TAURI_INTERNALS__
    : null;
}

/** Inside the Tauri shell (desktop or phone). */
export function isTauriDesktop(): boolean {
  return getTauriInternals() !== null;
}

/** Inside the Tauri shell on a phone, where there is no local server or tray. */
export function isTauriMobile(): boolean {
  return isTauriDesktop() && /Android|iPhone|iPad/i.test(navigator.userAgent);
}

/** A Tauri invoke rejects with a plain string; turn any rejection into readable text. */
export function errorText(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  return fallback;
}

/** Prefix of a gateway connection code (`om_tunnel::CODE_PREFIX`). */
export const CONNECT_CODE_PREFIX = "omc1.";

export function isConnectCode(raw: string): boolean {
  return raw.trim().startsWith(CONNECT_CODE_PREFIX);
}

function b64urlDecode(text: string): string {
  const b64 = text.replace(/-/g, "+").replace(/_/g, "/");
  const bin = atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4));
  const bytes = Uint8Array.from(bin, (ch) => ch.charCodeAt(0));
  return new TextDecoder().decode(bytes);
}

function b64urlEncode(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  for (let i = 0; i < bytes.length; i += 1) {
    bin += String.fromCharCode(bytes[i]);
  }
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/**
 * Splits a connection code into the code a profile keeps (no invite) and the team invite
 * riding along, if any. Throws on a damaged code.
 */
export function splitConnectCode(raw: string): { base: string; invite: string | null } {
  const trimmed = raw.trim();
  if (!isConnectCode(trimmed)) throw new Error("不是连接码");
  let parsed: unknown;
  try {
    parsed = JSON.parse(b64urlDecode(trimmed.slice(CONNECT_CODE_PREFIX.length)));
  } catch {
    throw new Error("连接码已损坏");
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("连接码格式无效");
  }
  const body = { ...(parsed as Record<string, unknown>) };
  const invite = typeof body.inv === "string" && body.inv ? body.inv : null;
  delete body.inv;
  return { base: CONNECT_CODE_PREFIX + b64urlEncode(JSON.stringify(body)), invite };
}

/** A connection code that also carries a team invite: one paste reaches the server and joins it. */
export function withInvite(code: string, invite: string): string {
  const { base } = splitConnectCode(code);
  const body = JSON.parse(b64urlDecode(base.slice(CONNECT_CODE_PREFIX.length))) as Record<string, unknown>;
  body.inv = invite;
  return CONNECT_CODE_PREFIX + b64urlEncode(JSON.stringify(body));
}

/**
 * Opens (or reuses) the desktop shell's local tunnel to the server a gateway connection
 * code names and returns its local URL. Browsers cannot run the tunnel's inner
 * encryption; use the desktop app or `om tunnel` there.
 */
export async function openGateway(code: string): Promise<string> {
  const tauri = getTauriInternals();
  if (!tauri) {
    throw new Error("连接码需要在桌面端使用；浏览器可先在本机运行 `om tunnel <连接码>` 再填写它给出的地址");
  }
  // The tunnel only needs where the server is; an invite never leaves this machine here.
  return await tauri.invoke<string>("open_gateway", { code: splitConnectCode(code).base });
}

export function normalizeServerUrl(raw: string): string {
  if (isConnectCode(raw)) return raw.trim();
  const trimmed = raw.trim().replace(/\/+$/, "");
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new Error("服务器地址无效，请使用完整的 http:// 或 https:// URL");
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("仅允许 http:// 或 https:// 服务器地址");
  }
  if (parsed.username || parsed.password) {
    throw new Error("服务器地址不得包含内嵌用户名或密码");
  }
  if (parsed.search || parsed.hash) {
    throw new Error("服务器地址不得包含查询参数或 # 片段");
  }
  return trimmed;
}

/** Deterministic, collision-free ASCII profile ID derived from the normalized server URL. */
export async function computeProfileId(rawUrl: string): Promise<string> {
  const normalized = rawUrl.trim().replace(/\/+$/, "").toLowerCase();
  if (typeof crypto !== "undefined" && crypto.subtle) {
    try {
      const data = new TextEncoder().encode(normalized);
      const digest = await crypto.subtle.digest("SHA-256", data);
      const hex = Array.from(new Uint8Array(digest))
        .slice(0, 16)
        .map((b) => b.toString(16).padStart(2, "0"))
        .join("");
      return `srv_${hex}`;
    } catch {
      // fall through to deterministic dual-64-bit hash when subtle crypto is unavailable
    }
  }
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < normalized.length; i += 1) {
    const code = normalized.charCodeAt(i);
    h1 = Math.imul(h1 ^ code, 0x01000193);
    h2 = Math.imul(h2 ^ (code + i), 0x85ebca6b);
  }
  return `srv_${(h1 >>> 0).toString(16).padStart(8, "0")}${(h2 >>> 0).toString(16).padStart(8, "0")}_${normalized.length}`;
}

function readBrowserProfiles(): ServerProfile[] {
  try {
    const raw = window.localStorage.getItem(PROFILES_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as ServerProfile[];
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function writeBrowserProfiles(profiles: ServerProfile[]): void {
  try {
    window.localStorage.setItem(PROFILES_STORAGE_KEY, JSON.stringify(profiles));
  } catch {
    // ignore storage quota errors
  }
}

export async function listServerProfiles(): Promise<ServerProfile[]> {
  const tauri = getTauriInternals();
  if (tauri) {
    return await tauri.invoke<ServerProfile[]>("list_server_profiles");
  }
  return readBrowserProfiles();
}

export async function saveServerProfile(
  profile: Omit<ServerProfile, "lastUsedAt">
): Promise<ServerProfile[]> {
  const serverUrl = normalizeServerUrl(profile.serverUrl);
  const entry: ServerProfile = {
    ...profile,
    serverUrl,
    lastUsedAt: Date.now(),
  };

  const tauri = getTauriInternals();
  if (tauri) {
    return await tauri.invoke<ServerProfile[]>("save_server_profile", {
      profile: entry,
    });
  }

  const existing = readBrowserProfiles().filter(
    (p) => p.id !== entry.id && p.serverUrl !== entry.serverUrl
  );
  const next = [entry, ...existing].slice(0, 12);
  writeBrowserProfiles(next);
  return next;
}

export async function deleteServerProfile(
  profileId: string
): Promise<ServerProfile[]> {
  if (profileId === LOCAL_PROFILE_ID) {
    throw new Error("本机服务端配置不可删除");
  }
  const tauri = getTauriInternals();
  if (tauri) {
    // Rust `delete_server_profile` removes the non-local token and profile atomically
    // while guarding `LOCAL_PROFILE_ID`.
    return await tauri.invoke<ServerProfile[]>("delete_server_profile", {
      profileId,
    });
  }
  const next = readBrowserProfiles().filter((p) => p.id !== profileId);
  writeBrowserProfiles(next);
  return next;
}

/** Saves token into the OS Keychain when running inside Tauri v2 desktop shell. */
export async function saveProfileTokenToKeychain(
  profileId: string,
  token: string
): Promise<boolean> {
  const tauri = getTauriInternals();
  if (!tauri || !token.trim()) return false;
  try {
    await tauri.invoke("save_profile_token", { profileId, token: token.trim() });
    return true;
  } catch {
    return false;
  }
}

/** Loads token from the OS Keychain when running inside Tauri v2 desktop shell. */
export async function loadProfileTokenFromKeychain(
  profileId: string
): Promise<string | null> {
  const tauri = getTauriInternals();
  if (!tauri) return null;
  try {
    return await tauri.invoke<string | null>("load_profile_token", { profileId });
  } catch {
    return null;
  }
}

/** Profile id of the om-server the desktop shell runs on this computer. */
export const LOCAL_PROFILE_ID = "local";

/** Network exposure mode for the embedded desktop `om-server`. */
export type LocalServerBindMode = "loopback" | "lan";

/** Persisted hosting configuration for the embedded desktop `om-server`. */
export interface LocalServerConfig {
  bindMode: LocalServerBindMode;
  port: number;
  spaceName: string;
  autoStart: boolean;
  allowWebUi: boolean;
  gatewayUrl?: string | null;
  gatewayClientTicket?: string | null;
  hasGatewaySecret: boolean;
  hasBundledBinary: boolean;
}

/** Input payload for updating persisted desktop `om-server` settings. */
export interface SaveLocalServerConfigInput {
  bindMode: LocalServerBindMode;
  port: number;
  spaceName: string;
  autoStart: boolean;
  allowWebUi: boolean;
  gatewayUrl?: string | null;
  gatewayClientTicket?: string | null;
  gatewaySecret?: string | null;
  clearGatewaySecret?: boolean;
}

/** What the desktop shell reports about the local om-server it started. */
export interface LocalServerInfo {
  profileId: string;
  serverUrl: string;
  listenAddr: string;
  bindMode: LocalServerBindMode;
  port: number;
  lanUrls: string[];
  connectCode?: string | null;
  webUiEnabled: boolean;
  version: string;
  api: number;
  /** The server speaks an API version this client does not. */
  needsUpgrade: boolean;
}

export async function getLocalServerConfig(): Promise<LocalServerConfig | null> {
  const tauri = getTauriInternals();
  if (!tauri) return null;
  try {
    return await tauri.invoke<LocalServerConfig>("get_local_server_config");
  } catch {
    return null;
  }
}

export async function saveLocalServerConfig(
  input: SaveLocalServerConfigInput
): Promise<LocalServerConfig> {
  const tauri = getTauriInternals();
  if (!tauri) throw new Error("本机服务端配置只能在桌面端保存");
  return await tauri.invoke<LocalServerConfig>("save_local_server_config", { input });
}

export async function getLocalServerLanUrls(port: number): Promise<string[]> {
  const tauri = getTauriInternals();
  if (!tauri) return [];
  try {
    return await tauri.invoke<string[]>("get_local_server_lan_urls", { port });
  } catch {
    return [];
  }
}

/**
 * Starts (or reuses) the om-server the desktop shell supervises on this computer and
 * returns where it listens with its Owner token, which the shell keeps in the keychain.
 * Outside the desktop shell there is no local server to start.
 */
export async function startLocalServer(): Promise<{ info: LocalServerInfo; token: string }> {
  const tauri = getTauriInternals();
  if (!tauri) throw new Error("本机服务端只能在桌面端启动");
  const info = await tauri.invoke<LocalServerInfo>("start_local_server");
  const token = await loadProfileTokenFromKeychain(info.profileId);
  if (!token) {
    throw new Error("本机服务端的访问令牌不在系统钥匙串里，请删除本机数据后重新启动");
  }
  return { info, token };
}

/** Sends a native desktop notification when running inside Tauri v2. */
export async function sendNativeDesktopNotification(
  title: string,
  body: string,
  route?: string
): Promise<boolean> {
  const tauri = getTauriInternals();
  if (!tauri) return false;
  try {
    await tauri.invoke(
      "send_native_notification",
      route !== undefined ? { title, body, route } : { title, body }
    );
    return true;
  } catch {
    return false;
  }
}

/** Updates the desktop system tray tooltip/badge with pending approval count. */
export async function updateTrayBadge(pendingApprovals: number): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("update_tray_badge", { pendingApprovals });
  } catch {
    // ignore
  }
}

/** Capabilities advertised by the native desktop shell (`window_chrome::DesktopCapabilities`). */
export interface DesktopCapabilities {
  platform: string;
  customTitlebar: boolean;
  backdrop: string;
  closeToTray: boolean;
}

export async function getDesktopCapabilities(): Promise<DesktopCapabilities | null> {
  const tauri = getTauriInternals();
  if (!tauri) return null;
  try {
    return await tauri.invoke<DesktopCapabilities>("get_desktop_capabilities");
  } catch {
    return null;
  }
}

export async function windowMinimize(): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("window_minimize");
  } catch {
    // ignore
  }
}

export async function windowToggleMaximize(): Promise<boolean> {
  const tauri = getTauriInternals();
  if (!tauri) return false;
  try {
    return await tauri.invoke<boolean>("window_toggle_maximize");
  } catch {
    return false;
  }
}

export async function windowIsMaximized(): Promise<boolean> {
  const tauri = getTauriInternals();
  if (!tauri) return false;
  try {
    return await tauri.invoke<boolean>("window_is_maximized");
  } catch {
    return false;
  }
}

export async function windowCloseOrHide(): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("window_close_or_hide");
  } catch {
    // ignore
  }
}

export async function windowStartDragging(): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("window_start_dragging");
  } catch {
    // ignore
  }
}

export async function setWindowTheme(theme: "dark" | "light"): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("set_window_theme", { theme });
  } catch {
    // ignore
  }
}

export async function setCloseBehavior(hideToTray: boolean): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("set_close_behavior", { hideToTray });
  } catch {
    // ignore
  }
}

export async function quitApp(): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("quit_app");
  } catch {
    // ignore
  }
}

export async function getLocalServerStatus(): Promise<LocalServerInfo | null> {
  const tauri = getTauriInternals();
  if (!tauri) return null;
  try {
    return await tauri.invoke<LocalServerInfo | null>("local_server_status");
  } catch {
    return null;
  }
}

export async function stopLocalServer(): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) throw new Error("本机服务端只能在桌面端停止");
  await tauri.invoke("stop_local_server");
}

export async function restartLocalServer(): Promise<LocalServerInfo> {
  const tauri = getTauriInternals();
  if (!tauri) throw new Error("本机服务端只能在桌面端重启");
  return await tauri.invoke<LocalServerInfo>("restart_local_server");
}

export async function readLocalServerLogs(limit = 80): Promise<string[]> {
  const tauri = getTauriInternals();
  if (!tauri) return [];
  try {
    return await tauri.invoke<string[]>("read_local_server_logs", { limit });
  } catch {
    return [];
  }
}

export async function openLocalDataDir(): Promise<void> {
  const tauri = getTauriInternals();
  if (!tauri) return;
  try {
    await tauri.invoke("open_local_data_dir");
  } catch {
    // ignore
  }
}

/**
 * Returns `true` when `rawUrl` uses plain `http://` to a host outside loopback / RFC1918
 * private LAN / Tailscale CGNAT / `.local` addresses (helpful for surfacing a non-blocking
 * security hint without breaking LAN or self-hosted deployments).
 */
export function isPublicCleartextHttpUrl(rawUrl: string): boolean {
  const trimmed = rawUrl.trim();
  if (!trimmed || isConnectCode(trimmed)) return false;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return false;
  }
  if (parsed.protocol !== "http:") return false;
  const host = parsed.hostname.replace(/^\[|\]$/g, "").toLowerCase();
  if (
    host === "localhost" ||
    host === "127.0.0.1" ||
    host === "::1" ||
    host.endsWith(".local") ||
    host.endsWith(".lan") ||
    host.endsWith(".internal")
  ) {
    return false;
  }
  if (host.includes(":")) {
    const first = host.split(":")[0];
    if (/^[0-9a-f]{1,4}$/.test(first)) {
      const hextet = Number.parseInt(first, 16);
      if ((hextet & 0xfe00) === 0xfc00) return false; // IPv6 Unique Local (fc00::/7)
      if ((hextet & 0xffc0) === 0xfe80) return false; // IPv6 Link-local (fe80::/10)
    }
    return true;
  }
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (m) {
    const a = Number(m[1]);
    const b = Number(m[2]);
    if (a === 10 || a === 127) return false;
    if (a === 192 && b === 168) return false;
    if (a === 172 && b >= 16 && b <= 31) return false;
    if (a === 100 && b >= 64 && b <= 127) return false; // Tailscale / CGNAT
    if (a === 169 && b === 254) return false; // Link-local
  }
  return true;
}

/**
 * Copies text to the system clipboard, falling back to a hidden textarea + `execCommand("copy")`
 * when running in a non-secure plain-HTTP LAN browser where `navigator.clipboard` is unavailable.
 */
export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to legacy execCommand copy on non-secure / restricted origins.
    }
  }
  if (typeof document === "undefined" || !document.body) {
    return false;
  }
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.top = "-9999px";
  textarea.style.left = "-9999px";
  textarea.style.opacity = "0";
  document.body.appendChild(textarea);
  try {
    textarea.focus();
    textarea.select();
    textarea.setSelectionRange(0, text.length);
    return typeof document.execCommand === "function" && document.execCommand("copy");
  } catch {
    return false;
  } finally {
    document.body.removeChild(textarea);
  }
}

/**
 * Resolves the shareable base URL for teammates (invite links, ACP configs).
 * When the desktop shell hosts a local server in LAN mode, `client.serverUrl` is loopback
 * (`http://127.0.0.1:<port>`); this substitutes the reachable LAN URL (`http://<LAN-IP>:<port>`)
 * so links sent to phones or other laptops work immediately.
 */
export async function resolveShareableServerUrl(
  serverUrl: string
): Promise<{ url: string; lanUrls: string[]; isLanSubstituted: boolean }> {
  if (!isTauriDesktop() || isTauriMobile()) {
    return { url: serverUrl, lanUrls: [], isLanSubstituted: false };
  }
  let parsed: URL;
  try {
    parsed = new URL(serverUrl);
  } catch {
    return { url: serverUrl, lanUrls: [], isLanSubstituted: false };
  }
  const host = parsed.hostname.replace(/^\[|\]$/g, "").toLowerCase();
  if (host !== "127.0.0.1" && host !== "localhost" && host !== "::1") {
    return { url: serverUrl, lanUrls: [], isLanSubstituted: false };
  }
  const info = await getLocalServerStatus();
  if (
    info &&
    info.bindMode === "lan" &&
    String(info.port) === (parsed.port || (parsed.protocol === "https:" ? "443" : "80"))
  ) {
    const liveLanUrls = await getLocalServerLanUrls(info.port).catch(() => []);
    const lanUrls =
      Array.isArray(liveLanUrls) && liveLanUrls.length > 0 ? liveLanUrls : info.lanUrls;
    if (lanUrls.length > 0) {
      return {
        url: lanUrls[0],
        lanUrls,
        isLanSubstituted: true,
      };
    }
  }
  return { url: serverUrl, lanUrls: [], isLanSubstituted: false };
}
