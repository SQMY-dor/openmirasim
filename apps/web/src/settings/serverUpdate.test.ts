import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LocalServerInfo } from "../desktop/tauriBridge";
import type { OpenMirasimClient } from "../protocol/client";
import { HttpOpenMirasimClient } from "../protocol/httpClient";
import { MockOpenMirasimClient } from "../protocol/mockClient";
import type {
  ApplyServerUpdateResponse,
  Principal,
  ServerUpdateInfo,
} from "../protocol/types";
import { LocalServerSettingsPanel } from "./LocalServerSettingsPanel";
import {
  applyServerUpdateFlow,
  checkServerUpdateFlow,
  clearServerUpdateTracking,
  createInitialServerUpdateModel,
  getApplyButtonDisabledReason,
  getServerUpdateChip,
  getTrackedServerUpdateSnapshot,
  hydrateServerUpdateModel,
  hydrateTrackedServerUpdate,
  isCheckButtonDisabled,
  isSameServerUrl,
  NON_OWNER_UPDATE_HINT,
  shouldShowApplyButton,
  startTrackedApplyServerUpdate,
  startTrackedCheckServerUpdate,
  subscribeServerUpdate,
  type ServerUpdateModel,
} from "./serverUpdate";
import { SettingsModal } from "./SettingsModal";

function makeUpdateInfo(
  overrides: Partial<ServerUpdateInfo> = {}
): ServerUpdateInfo {
  return {
    current_version: "0.1.0",
    latest_version: "0.1.20261217",
    latest_tag: "v0.1.20261217",
    release_url:
      "https://github.com/SQMY-dor/openmirasim/releases/tag/v0.1.20261217",
    release_notes: "修复稳定性并新增每日自动发布。",
    published_at: "2026-12-17T15:30:00Z",
    state: "update_available",
    update_available: true,
    can_apply: true,
    platform: "linux-x86_64",
    asset_name: "openmirasim-v0.1.20261217-linux-x86_64.tar.gz",
    asset_size: 10_485_760,
    checksum_available: true,
    target_version: "0.1.20261217",
    checked_at: 1_766_000_000_000,
    ...overrides,
  };
}

function makeOwnerPrincipal(role: Principal["role"] = "owner"): Principal {
  return {
    member_id: "member_1",
    space_id: "space_1",
    display_name: role === "owner" ? "Owner" : "Member",
    role,
    token_id: "tok_1",
  };
}

function makeLocalInfo(
  overrides: Partial<LocalServerInfo> = {}
): LocalServerInfo {
  return {
    profileId: "local",
    serverUrl: "http://127.0.0.1:4939",
    listenAddr: "127.0.0.1:4939",
    bindMode: "loopback",
    port: 4939,
    lanUrls: [],
    connectCode: null,
    webUiEnabled: true,
    version: "0.1.0",
    api: 1,
    needsUpgrade: false,
    ...overrides,
  };
}

function makeStubClient(
  overrides: Partial<OpenMirasimClient> = {}
): OpenMirasimClient {
  const base = new MockOpenMirasimClient();
  return Object.assign(base, overrides);
}

describe("serverUpdate state machine & orchestrators", () => {
  const originalWindow = (globalThis as { window?: unknown }).window;
  const originalFetch = globalThis.fetch;

  afterEach(() => {
    clearServerUpdateTracking();
    if (originalWindow === undefined) {
      delete (globalThis as { window?: unknown }).window;
    } else {
      (globalThis as { window?: unknown }).window = originalWindow;
    }
    globalThis.fetch = originalFetch;
    vi.restoreAllMocks();
  });

  it("hydrates unchecked initial status as idle and active statuses accurately", () => {
    const idle = hydrateServerUpdateModel(
      makeUpdateInfo({
        state: "up_to_date",
        update_available: false,
        can_apply: false,
        latest_version: undefined,
        latest_tag: undefined,
        checked_at: 0,
      })
    );
    expect(idle.uiState).toBe("idle");
    expect(idle.hasChecked).toBe(false);
    expect(getServerUpdateChip(idle)).toEqual({ label: "未检查", tone: "" });

    const upToDate = hydrateServerUpdateModel(
      makeUpdateInfo({
        state: "up_to_date",
        update_available: false,
        can_apply: false,
        latest_version: "0.1.0",
        latest_tag: "v0.1.0",
        checked_at: 1_766_000_000_000,
      })
    );
    expect(upToDate.uiState).toBe("up_to_date");
    expect(upToDate.hasChecked).toBe(true);
    expect(getServerUpdateChip(upToDate)).toEqual({
      label: "已是最新",
      tone: "ok",
    });

    const available = hydrateServerUpdateModel(makeUpdateInfo());
    expect(available.uiState).toBe("update_available");
    expect(getServerUpdateChip(available)).toEqual({
      label: "发现新版本 v0.1.20261217",
      tone: "warn",
    });

    const updating = hydrateServerUpdateModel(
      makeUpdateInfo({ state: "updating", checked_at: 0 })
    );
    expect(updating.uiState).toBe("updating");
    expect(getServerUpdateChip(updating)).toEqual({
      label: "更新中…",
      tone: "warn",
    });

    const restartRequired = hydrateServerUpdateModel(
      makeUpdateInfo({ state: "restart_required" })
    );
    expect(restartRequired.uiState).toBe("restart_required");
    expect(getServerUpdateChip(restartRequired)).toEqual({
      label: "待重启生效",
      tone: "warn",
    });

    const restarting = hydrateServerUpdateModel(
      makeUpdateInfo({ state: "restarting" })
    );
    expect(restarting.uiState).toBe("restarting");
    expect(getServerUpdateChip(restarting)).toEqual({
      label: "重启恢复中…",
      tone: "warn",
    });

    const checkFailed = hydrateServerUpdateModel(
      makeUpdateInfo({
        state: "failed",
        update_available: false,
        target_version: undefined,
        error: "GitHub API 请求受限",
      })
    );
    expect(checkFailed.uiState).toBe("error");
    expect(checkFailed.errorPhase).toBe("check");
    expect(getServerUpdateChip(checkFailed)).toEqual({
      label: "检查失败",
      tone: "err",
    });

    const applyFailed = hydrateServerUpdateModel(
      makeUpdateInfo({
        state: "failed",
        update_available: true,
        target_version: "0.1.20261217",
        error: "SHA-256 校验失败",
      })
    );
    expect(applyFailed.uiState).toBe("error");
    expect(applyFailed.errorPhase).toBe("apply");
    expect(getServerUpdateChip(applyFailed)).toEqual({
      label: "更新失败",
      tone: "err",
    });
    expect(shouldShowApplyButton(applyFailed)).toBe(true);
  });

  it("transitions idle -> checking -> update_available / up_to_date / error while preserving info on check error", async () => {
    const snapshots: ServerUpdateModel[] = [];
    const client = makeStubClient({
      checkServerUpdate: vi.fn(async () => makeUpdateInfo()),
    });

    const initial = createInitialServerUpdateModel();
    const available = await checkServerUpdateFlow(client, initial, (m) =>
      snapshots.push(m)
    );
    expect(snapshots[0].uiState).toBe("checking");
    expect(getServerUpdateChip(snapshots[0]).label).toBe("检查中…");
    expect(isCheckButtonDisabled(snapshots[0])).toBe(true);
    expect(available.uiState).toBe("update_available");
    expect(available.info?.latest_tag).toBe("v0.1.20261217");

    // Next check returns error -> preserves previous info
    const failingClient = makeStubClient({
      checkServerUpdate: vi.fn(async () => {
        throw new Error("网络连接超时");
      }),
    });
    const failed = await checkServerUpdateFlow(failingClient, available);
    expect(failed.uiState).toBe("error");
    expect(failed.errorPhase).toBe("check");
    expect(failed.error).toBe("网络连接超时");
    expect(failed.info?.latest_tag).toBe("v0.1.20261217");

    // Subsequent check finds up_to_date
    const upToDateClient = makeStubClient({
      checkServerUpdate: vi.fn(async () =>
        makeUpdateInfo({
          state: "up_to_date",
          update_available: false,
          can_apply: false,
          latest_version: "0.1.0",
          latest_tag: "v0.1.0",
        })
      ),
    });
    const upToDate = await checkServerUpdateFlow(upToDateClient, failed);
    expect(upToDate.uiState).toBe("up_to_date");
    expect(upToDate.error).toBeNull();
    expect(upToDate.notice).toContain("v0.1.0");
  });

  it("handles desktop-hosted local server update with defer_restart: true, restartLocalServer, unconditional reconnect & version sync", async () => {
    const states: string[] = [];
    const applyCalls: Array<{ defer_restart: boolean }> = [];
    const connectLocalCalls: Array<[string, string]> = [];
    const versionUpdates: string[] = [];

    const client = makeStubClient({
      serverUrl: "http://127.0.0.1:4939/",
      applyServerUpdate: vi.fn(async (req) => {
        applyCalls.push(req ?? { defer_restart: false });
        return {
          state: "restart_required",
          previous_version: "0.1.0",
          target_version: "0.1.20261217",
          target_tag: "v0.1.20261217",
          restart_required: true,
          self_restarting: false,
          message: "待重启生效",
        } satisfies ApplyServerUpdateResponse;
      }),
      connect: vi.fn(async () => ({
        serverVersion: "0.1.20261217",
        spaceLabel: "Local",
      })),
    });

    const restartedLocal = makeLocalInfo({ version: "0.1.20261217" });
    const prev = hydrateServerUpdateModel(makeUpdateInfo());

    const result = await applyServerUpdateFlow(client, prev, {
      desktopHosted: true,
      localInfo: makeLocalInfo(),
      restartLocalServer: vi.fn(async () => restartedLocal),
      loadProfileTokenFromKeychain: vi.fn(async () => "omt_keychain_secret"),
      onConnectLocal: async (url, token) => {
        connectLocalCalls.push([url, token]);
      },
      onServerVersionUpdated: (v) => versionUpdates.push(v),
      onModelChange: (m) => states.push(m.uiState),
    });

    expect(applyCalls).toEqual([{ defer_restart: true }]);
    expect(states).toEqual(["updating", "restarting", "up_to_date"]);
    expect(connectLocalCalls).toEqual([
      ["http://127.0.0.1:4939", "omt_keychain_secret"],
    ]);
    expect(versionUpdates).toEqual(["0.1.20261217"]);
    expect(result.uiState).toBe("up_to_date");
    expect(result.notice).toContain("v0.1.20261217");

    // Also test fallback to client.connect() when keychain token is null
    const connectFallbackSpy = vi.spyOn(client, "connect");
    const fallbackVersions: string[] = [];
    const resultFallback = await applyServerUpdateFlow(client, prev, {
      desktopHosted: true,
      localInfo: makeLocalInfo(),
      restartLocalServer: vi.fn(async () => restartedLocal),
      loadProfileTokenFromKeychain: vi.fn(async () => null),
      onConnectLocal: async () => {
        throw new Error("should not be called when token is null");
      },
      onServerVersionUpdated: (v) => fallbackVersions.push(v),
    });
    expect(connectFallbackSpy).toHaveBeenCalledTimes(1);
    expect(fallbackVersions).toEqual(["0.1.20261217"]);
    expect(resultFallback.uiState).toBe("up_to_date");
  });

  it("handles remote/standalone server update with defer_restart: false, /healthz polling & recovery", async () => {
    const applyCalls: Array<{ defer_restart: boolean }> = [];
    let healthPollCount = 0;
    const versionUpdates: string[] = [];

    const client = makeStubClient({
      serverUrl: "https://om.example.com",
      applyServerUpdate: vi.fn(async (req) => {
        applyCalls.push(req ?? { defer_restart: false });
        return {
          state: "restarting",
          previous_version: "0.1.0",
          target_version: "0.1.20261217",
          target_tag: "v0.1.20261217",
          restart_required: true,
          self_restarting: true,
          message: "正在重启恢复",
        } satisfies ApplyServerUpdateResponse;
      }),
      checkHealthz: vi.fn(async () => {
        healthPollCount += 1;
        if (healthPollCount === 1) {
          // Simulate pre-shutdown old version still responding briefly
          return { status: "ok", version: "0.1.0", api: 1 };
        }
        if (healthPollCount === 2) {
          throw new Error("ECONNREFUSED");
        }
        return { status: "ok", version: "0.1.20261217", api: 1 };
      }),
      connect: vi.fn(async () => ({
        serverVersion: "0.1.20261217",
        spaceLabel: "Prod Space",
      })),
    });

    const prev = hydrateServerUpdateModel(makeUpdateInfo());
    const result = await applyServerUpdateFlow(client, prev, {
      desktopHosted: true,
      // Connected to remote host, NOT localInfo
      localInfo: makeLocalInfo({ serverUrl: "http://127.0.0.1:4939" }),
      onServerVersionUpdated: (v) => versionUpdates.push(v),
      pollIntervalMs: 5,
      restartTimeoutMs: 500,
      sleepFn: async () => {},
    });

    expect(applyCalls).toEqual([{ defer_restart: false }]);
    expect(healthPollCount).toBe(3);
    expect(versionUpdates).toEqual(["0.1.20261217"]);
    expect(result.uiState).toBe("up_to_date");
    expect(result.info?.current_version).toBe("0.1.20261217");
    expect(result.notice).toContain("v0.1.20261217");
  });

  it("transitions to error with errorPhase: restart_timeout when /healthz does not recover before timeout", async () => {
    const client = makeStubClient({
      applyServerUpdate: vi.fn(async () => ({
        state: "restarting",
        previous_version: "0.1.0",
        target_version: "0.1.20261217",
        target_tag: "v0.1.20261217",
        restart_required: true,
        self_restarting: true,
        message: "正在重启恢复",
      } satisfies ApplyServerUpdateResponse)),
      checkHealthz: vi.fn(async () => {
        throw new Error("connect ECONNREFUSED");
      }),
    });

    const prev = hydrateServerUpdateModel(makeUpdateInfo());
    const result = await applyServerUpdateFlow(client, prev, {
      desktopHosted: false,
      localInfo: null,
      pollIntervalMs: 5,
      restartTimeoutMs: 25,
    });

    expect(result.uiState).toBe("error");
    expect(result.errorPhase).toBe("restart_timeout");
    expect(result.error).toContain("超时");
    expect(getServerUpdateChip(result)).toEqual({
      label: "更新失败",
      tone: "err",
    });
    expect(shouldShowApplyButton(result)).toBe(true);
  });

  it("transitions to error with errorPhase: apply when applyServerUpdate rejects", async () => {
    const client = makeStubClient({
      applyServerUpdate: vi.fn(async () => {
        throw new Error("SHA-256 校验失败，已回滚");
      }),
    });

    const prev = hydrateServerUpdateModel(makeUpdateInfo());
    const result = await applyServerUpdateFlow(client, prev, {
      desktopHosted: false,
      localInfo: null,
    });

    expect(result.uiState).toBe("error");
    expect(result.errorPhase).toBe("apply");
    expect(result.error).toBe("SHA-256 校验失败，已回滚");
    expect(shouldShowApplyButton(result)).toBe(true);
  });

  it("enforces Owner-only permission and server blocker_reason on apply button", () => {
    const model = hydrateServerUpdateModel(makeUpdateInfo());
    expect(getApplyButtonDisabledReason(model, true)).toBeNull();
    expect(getApplyButtonDisabledReason(model, false)).toBe(
      NON_OWNER_UPDATE_HINT
    );

    const blocked = hydrateServerUpdateModel(
      makeUpdateInfo({
        can_apply: false,
        blocker_reason: "服务端目录不可写",
      })
    );
    expect(getApplyButtonDisabledReason(blocked, true)).toBe(
      "服务端目录不可写"
    );
  });

  it("compares server URLs accurately", () => {
    expect(
      isSameServerUrl("http://127.0.0.1:4939", "http://127.0.0.1:4939/")
    ).toBe(true);
    expect(
      isSameServerUrl("http://LOCALHOST:80", "http://localhost")
    ).toBe(true);
    expect(
      isSameServerUrl("http://127.0.0.1:4939", "http://127.0.0.1:4940")
    ).toBe(false);
    expect(
      isSameServerUrl("http://127.0.0.1:4939", "https://om.example.com")
    ).toBe(false);
  });

  it("supports MockOpenMirasimClient update scenarios and window.__OM_MOCK_UPDATE__", async () => {
    const win: { __OM_MOCK_UPDATE__?: unknown } = {};
    (globalThis as { window?: unknown }).window = win;

    const client = new MockOpenMirasimClient();
    const initial = await client.getServerUpdateStatus();
    expect(initial.checked_at).toBe(0);
    expect(initial.state).toBe("up_to_date");

    // Default scenario: up_to_date
    const upToDate = await client.checkServerUpdate();
    expect(upToDate.update_available).toBe(false);
    expect(upToDate.state).toBe("up_to_date");

    // window.__OM_MOCK_UPDATE__ = "update_available"
    win.__OM_MOCK_UPDATE__ = "update_available";
    const avail = await client.checkServerUpdate();
    expect(avail.update_available).toBe(true);
    expect(avail.latest_version).toBe("0.1.20261217");

    const applied = await client.applyServerUpdate({ defer_restart: false });
    expect(applied.target_version).toBe("0.1.20261217");
    expect(applied.self_restarting).toBe(true);
    expect((await client.checkHealthz()).version).toBe("0.1.20261217");
    expect((await client.connect()).serverVersion).toBe("0.1.20261217");

    // Programmatic helper for error scenarios
    client.setMockUpdateScenario("check_error");
    await expect(client.checkServerUpdate()).rejects.toThrow(/GitHub Release/);

    client.setMockUpdateScenario("apply_error");
    const availBeforeFail = await client.checkServerUpdate();
    expect(availBeforeFail.update_available).toBe(true);
    await expect(client.applyServerUpdate()).rejects.toThrow(/SHA-256/);
  });

  it("calls expected REST endpoints in HttpOpenMirasimClient", async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/api/v1/system/update/status")) {
        return new Response(JSON.stringify(makeUpdateInfo({ checked_at: 0, state: "up_to_date", update_available: false })), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      }
      if (url.endsWith("/api/v1/system/update/check") && init?.method === "POST") {
        return new Response(JSON.stringify(makeUpdateInfo()), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      }
      if (url.endsWith("/api/v1/system/update/apply") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            state: "restarting",
            previous_version: "0.1.0",
            target_version: "0.1.20261217",
            target_tag: "v0.1.20261217",
            restart_required: true,
            self_restarting: true,
            message: "restarting",
          }),
          { status: 202, headers: { "Content-Type": "application/json" } }
        );
      }
      if (url.endsWith("/healthz")) {
        return new Response(
          JSON.stringify({ status: "ok", version: "0.1.20261217", api: 1 }),
          { status: 200, headers: { "Content-Type": "application/json" } }
        );
      }
      return new Response("Not Found", { status: 404 });
    });
    globalThis.fetch = fetchMock as unknown as typeof fetch;

    const client = new HttpOpenMirasimClient("http://127.0.0.1:4939", "tok_test");
    const status = await client.getServerUpdateStatus();
    expect(status.current_version).toBe("0.1.0");

    const checked = await client.checkServerUpdate();
    expect(checked.latest_tag).toBe("v0.1.20261217");

    const applied = await client.applyServerUpdate({ defer_restart: false });
    expect(applied.target_version).toBe("0.1.20261217");

    const health = await client.checkHealthz();
    expect(health).toEqual({ status: "ok", version: "0.1.20261217", api: 1 });
  });

  it("renders LocalServerSettingsPanel and SettingsModal with required selectors, states, Owner RBAC & safe links", () => {
    const client = new MockOpenMirasimClient();

    // 1. Initial idle state inside SettingsModal
    const modalHtml = renderToStaticMarkup(
      createElement(SettingsModal, {
        open: true,
        activeSection: "app",
        onSelectSection: () => {},
        onClose: () => {},
        client,
        principal: makeOwnerPrincipal("owner"),
        serverInfo: { serverVersion: "0.1.0", spaceLabel: "Test Space" },
        connectionState: "connected",
        harnesses: [],
        workspaces: [],
        themeChoice: "dark",
        resolvedTheme: "dark",
        onChangeTheme: () => {},
        railPrefs: { pinned: ["sessions"], showReminders: true },
        onChangeRailPrefs: () => {},
      })
    );
    expect(modalHtml).toContain('id="settings-version-card"');
    expect(modalHtml).toContain('id="server-update-chip"');
    expect(modalHtml).toContain("未检查");
    expect(modalHtml).toContain('id="check-server-update-btn"');
    expect(modalHtml).toContain("检查更新");
    expect(modalHtml).not.toContain('id="apply-server-update-btn"');

    // 2. Update available as Owner -> enabled button + safe Release link
    const ownerAvailModel = hydrateServerUpdateModel(makeUpdateInfo());
    const ownerHtml = renderToStaticMarkup(
      createElement(LocalServerSettingsPanel, {
        client,
        principal: makeOwnerPrincipal("owner"),
        serverInfo: { serverVersion: "0.1.0", spaceLabel: "Test Space" },
        connectionState: "connected",
        initialUpdateModel: ownerAvailModel,
      })
    );
    expect(ownerHtml).toContain("发现新版本 v0.1.20261217");
    expect(ownerHtml).toContain('id="apply-server-update-btn"');
    expect(ownerHtml).toContain("更新服务端");
    expect(ownerHtml).toContain('rel="noopener noreferrer"');
    expect(ownerHtml).not.toMatch(/id="apply-server-update-btn"[^>]*disabled/);

    // 3. Update available as non-Owner -> disabled button + hint
    const memberHtml = renderToStaticMarkup(
      createElement(LocalServerSettingsPanel, {
        client,
        principal: makeOwnerPrincipal("member"),
        serverInfo: { serverVersion: "0.1.0", spaceLabel: "Test Space" },
        connectionState: "connected",
        initialUpdateModel: ownerAvailModel,
      })
    );
    expect(memberHtml).toMatch(/id="apply-server-update-btn"[^>]*disabled/);
    expect(memberHtml).toContain(NON_OWNER_UPDATE_HINT);

    // 4. Unsafe release_url is omitted + error banner renders with role="alert"
    const errorModel: ServerUpdateModel = {
      uiState: "error",
      info: makeUpdateInfo({ release_url: "javascript:alert(1)" }),
      error: "GitHub Release 请求失败",
      errorPhase: "check",
      notice: null,
      hasChecked: true,
    };
    const errHtml = renderToStaticMarkup(
      createElement(LocalServerSettingsPanel, {
        client,
        principal: makeOwnerPrincipal("owner"),
        serverInfo: { serverVersion: "0.1.0", spaceLabel: "Test Space" },
        connectionState: "connected",
        initialUpdateModel: errorModel,
      })
    );
    expect(errHtml).toContain('id="server-update-error"');
    expect(errHtml).toContain('role="alert"');
    expect(errHtml).toContain("检查失败");
    expect(errHtml).toContain("GitHub Release 请求失败");
    expect(errHtml).not.toContain("javascript:alert(1)");

    // 5. Up-to-date notice renders with role="status"
    const upToDateModel = hydrateServerUpdateModel(
      makeUpdateInfo({
        state: "up_to_date",
        update_available: false,
        can_apply: false,
        latest_version: "0.1.0",
        latest_tag: "v0.1.0",
      })
    );
    const okHtml = renderToStaticMarkup(
      createElement(LocalServerSettingsPanel, {
        client,
        principal: makeOwnerPrincipal("owner"),
        serverInfo: { serverVersion: "0.1.0", spaceLabel: "Test Space" },
        connectionState: "connected",
        initialUpdateModel: upToDateModel,
      })
    );
    expect(okHtml).toContain("已是最新");
    expect(okHtml).toContain('id="server-update-notice"');
    expect(okHtml).toContain('role="status"');
  });

  it("preserves up_to_date + recovery notice across desktop reconnect on same serverUrl and clears on new check or server switch", async () => {
    const initialClient = makeStubClient({
      serverUrl: "http://127.0.0.1:4939",
      applyServerUpdate: vi.fn(async () => ({
        state: "restart_required",
        previous_version: "0.1.0",
        target_version: "0.1.20261217",
        target_tag: "v0.1.20261217",
        restart_required: true,
        self_restarting: false,
        message: "待重启生效",
      } satisfies ApplyServerUpdateResponse)),
      connect: vi.fn(async () => ({
        serverVersion: "0.1.20261217",
        spaceLabel: "Local",
      })),
    });

    const restartedLocal = makeLocalInfo({ version: "0.1.20261217" });
    const prev = hydrateServerUpdateModel(makeUpdateInfo());

    const result = await startTrackedApplyServerUpdate(initialClient, prev, {
      desktopHosted: true,
      localInfo: makeLocalInfo(),
      restartLocalServer: vi.fn(async () => restartedLocal),
      loadProfileTokenFromKeychain: vi.fn(async () => "omt_token"),
      onConnectLocal: vi.fn(async () => {}),
    });
    expect(result.uiState).toBe("up_to_date");
    expect(result.notice).toContain("v0.1.20261217");

    // Reconnect creates a brand-new client instance pointing to the freshly restarted server,
    // whose GET /api/v1/system/update/status returns { state: "up_to_date", checked_at: 0 }.
    const reconnectedClient = makeStubClient({
      serverUrl: "http://127.0.0.1:4939/",
      getServerUpdateStatus: vi.fn(async () =>
        makeUpdateInfo({
          current_version: "0.1.20261217",
          state: "up_to_date",
          update_available: false,
          can_apply: false,
          latest_version: undefined,
          latest_tag: undefined,
          checked_at: 0,
        })
      ),
    });

    const hydratedAfterReconnect = await hydrateTrackedServerUpdate(
      reconnectedClient,
      createInitialServerUpdateModel()
    );
    expect(hydratedAfterReconnect.uiState).toBe("up_to_date");
    expect(getServerUpdateChip(hydratedAfterReconnect)).toEqual({
      label: "已是最新",
      tone: "ok",
    });
    expect(hydratedAfterReconnect.notice).toContain("v0.1.20261217");

    // Switching to another serverUrl clears the previous server's recovery snapshot.
    const otherClient = makeStubClient({
      serverUrl: "https://other.example.com",
      getServerUpdateStatus: vi.fn(async () =>
        makeUpdateInfo({
          state: "up_to_date",
          update_available: false,
          can_apply: false,
          checked_at: 0,
        })
      ),
    });
    const otherHydrated = await hydrateTrackedServerUpdate(
      otherClient,
      createInitialServerUpdateModel()
    );
    expect(otherHydrated.uiState).toBe("idle");
    expect(getTrackedServerUpdateSnapshot("http://127.0.0.1:4939")?.postUpdateRecovery).toBe(false);

    // Explicit fresh check on reconnected client replaces recovery snapshot.
    const checkedClient = makeStubClient({
      serverUrl: "http://127.0.0.1:4939",
      checkServerUpdate: vi.fn(async () =>
        makeUpdateInfo({
          current_version: "0.1.20261217",
          latest_version: "0.1.20261217",
          latest_tag: "v0.1.20261217",
          state: "up_to_date",
          update_available: false,
          can_apply: false,
          checked_at: 1_766_000_005_000,
        })
      ),
    });
    const freshCheck = await startTrackedCheckServerUpdate(
      checkedClient,
      createInitialServerUpdateModel()
    );
    expect(freshCheck.uiState).toBe("up_to_date");
    expect(getTrackedServerUpdateSnapshot("http://127.0.0.1:4939")?.postUpdateRecovery).toBe(false);
  });

  it("supports AbortSignal cancellation and preserves restarting state across unmount/remount without duplicate polling", async () => {
    // 1. Direct AbortSignal cancels /healthz polling cleanly before connect().
    const controller = new AbortController();
    const connectSpy = vi.fn(async () => ({
      serverVersion: "0.1.20261217",
      spaceLabel: "Prod",
    }));
    const versionSpy = vi.fn();
    let pollCalls = 0;

    const abortClient = makeStubClient({
      serverUrl: "https://abort.example.com",
      applyServerUpdate: vi.fn(async () => ({
        state: "restarting",
        previous_version: "0.1.0",
        target_version: "0.1.20261217",
        target_tag: "v0.1.20261217",
        restart_required: true,
        self_restarting: true,
        message: "正在重启恢复",
      } satisfies ApplyServerUpdateResponse)),
      checkHealthz: vi.fn(async () => {
        pollCalls += 1;
        controller.abort();
        throw new Error("ECONNREFUSED");
      }),
      connect: connectSpy,
    });

    const abortedModel = await applyServerUpdateFlow(
      abortClient,
      hydrateServerUpdateModel(makeUpdateInfo()),
      {
        desktopHosted: false,
        localInfo: null,
        pollIntervalMs: 5,
        restartTimeoutMs: 500,
        sleepFn: async () => {},
        signal: controller.signal,
        onServerVersionUpdated: versionSpy,
      }
    );
    expect(pollCalls).toBe(1);
    expect(abortedModel.uiState).toBe("restarting");
    expect(connectSpy).not.toHaveBeenCalled();
    expect(versionSpy).not.toHaveBeenCalled();

    // 2. Tracked unmount/remount during remote /healthz polling:
    //    - Unmount stops delivering updates to old listener
    //    - Remount while still restarting hydrates "restarting" ("重启恢复中…") even if getServerUpdateStatus fails
    //    - Deduplicates concurrent startTrackedApplyServerUpdate calls
    //    - Completes recovery to "up_to_date" for the remounted listener
    let releaseHealthz!: () => void;
    let serverReady = false;
    const remoteHealthzGate = new Promise<void>((resolve) => {
      releaseHealthz = resolve;
    });
    const remoteApplySpy = vi.fn(async () => ({
      state: "restarting",
      previous_version: "0.1.0",
      target_version: "0.1.20261217",
      target_tag: "v0.1.20261217",
      restart_required: true,
      self_restarting: true,
      message: "正在重启恢复",
    } satisfies ApplyServerUpdateResponse));

    const remoteClient = makeStubClient({
      serverUrl: "https://remote.example.com",
      applyServerUpdate: remoteApplySpy,
      getServerUpdateStatus: vi.fn(async () => {
        throw new Error("ECONNREFUSED during restart");
      }),
      checkHealthz: vi.fn(async () => {
        if (!serverReady) {
          await remoteHealthzGate;
        }
        return { status: "ok", version: "0.1.20261217", api: 1 };
      }),
      connect: vi.fn(async () => ({
        serverVersion: "0.1.20261217",
        spaceLabel: "Remote Prod",
      })),
    });

    const firstMountEvents: string[] = [];
    const unsubFirst = subscribeServerUpdate(remoteClient.serverUrl, (m) => {
      firstMountEvents.push(m.uiState);
    });

    const inFlightPromise = startTrackedApplyServerUpdate(
      remoteClient,
      hydrateServerUpdateModel(makeUpdateInfo()),
      {
        desktopHosted: false,
        localInfo: null,
        pollIntervalMs: 5,
        restartTimeoutMs: 2000,
        sleepFn: async () => {},
      }
    );

    // Wait until apply reaches "restarting"
    await vi.waitFor(() => {
      expect(getTrackedServerUpdateSnapshot(remoteClient.serverUrl)?.model.uiState).toBe("restarting");
    });

    // Simulate panel unmount while polling is active
    unsubFirst();
    const eventsBeforeUnmount = firstMountEvents.length;

    // Simulate reopening Settings -> "应用与更新" while server is still down
    const remountHydrated = await hydrateTrackedServerUpdate(
      remoteClient,
      createInitialServerUpdateModel()
    );
    expect(remountHydrated.uiState).toBe("restarting");
    expect(getServerUpdateChip(remountHydrated).label).toBe("重启恢复中…");

    const remountEvents: string[] = [];
    const unsubRemount = subscribeServerUpdate(remoteClient.serverUrl, (m) => {
      remountEvents.push(m.uiState);
    });

    // Duplicate apply call while already inFlight returns the same deduped promise
    const dedupedPromise = startTrackedApplyServerUpdate(
      remoteClient,
      remountHydrated,
      {
        desktopHosted: false,
        localInfo: null,
        pollIntervalMs: 5,
        restartTimeoutMs: 2000,
        sleepFn: async () => {},
      }
    );
    expect(dedupedPromise).toBe(inFlightPromise);
    expect(remoteApplySpy).toHaveBeenCalledTimes(1);

    // Server comes back up
    serverReady = true;
    releaseHealthz();
    const finalModel = await inFlightPromise;
    unsubRemount();

    expect(finalModel.uiState).toBe("up_to_date");
    expect(firstMountEvents.length).toBe(eventsBeforeUnmount);
    expect(remountEvents).toContain("up_to_date");
  });
});
