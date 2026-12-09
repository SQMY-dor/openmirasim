import { afterEach, describe, expect, it, vi } from "vitest";
import {
  copyTextToClipboard,
  getDesktopCapabilities,
  getLocalServerConfig,
  getLocalServerLanUrls,
  getLocalServerStatus,
  isPublicCleartextHttpUrl,
  openLocalDataDir,
  quitApp,
  readLocalServerLogs,
  resolveShareableServerUrl,
  restartLocalServer,
  saveLocalServerConfig,
  sendNativeDesktopNotification,
  setCloseBehavior,
  setWindowTheme,
  stopLocalServer,
  windowCloseOrHide,
  windowIsMaximized,
  windowMinimize,
  windowStartDragging,
  windowToggleMaximize,
} from "./tauriBridge";

describe("tauriBridge desktop shell commands", () => {
  const originalWindow = globalThis.window;

  afterEach(() => {
    if (originalWindow === undefined) {
      delete (globalThis as Record<string, unknown>).window;
    } else {
      (globalThis as Record<string, unknown>).window = originalWindow;
    }
  });

  it("returns safe fallbacks outside Tauri", async () => {
    delete (globalThis as Record<string, unknown>).window;
    expect(await getDesktopCapabilities()).toBeNull();
    expect(await windowToggleMaximize()).toBe(false);
    expect(await windowIsMaximized()).toBe(false);
    expect(await getLocalServerStatus()).toBeNull();
    expect(await getLocalServerConfig()).toBeNull();
    expect(await getLocalServerLanUrls(4939)).toEqual([]);
    expect(await readLocalServerLogs()).toEqual([]);
    expect(await sendNativeDesktopNotification("Title", "Body", "#/chat/s1")).toBe(false);
  });

  it("invokes exact Tauri Rust command names and argument shapes", async () => {
    const invoke = vi.fn(async (cmd: string) => {
      switch (cmd) {
        case "get_desktop_capabilities":
          return {
            platform: "windows",
            customTitlebar: true,
            backdrop: "mica",
            closeToTray: true,
          };
        case "window_toggle_maximize":
        case "window_is_maximized":
          return true;
        case "local_server_status":
        case "restart_local_server":
          return {
            profileId: "local",
            serverUrl: "http://127.0.0.1:4939",
            listenAddr: "0.0.0.0:4939",
            bindMode: "lan",
            port: 4939,
            lanUrls: ["http://192.168.1.42:4939"],
            connectCode: null,
            webUiEnabled: true,
            version: "0.1.0",
            api: 1,
            needsUpgrade: false,
          };
        case "get_local_server_config":
        case "save_local_server_config":
          return {
            bindMode: "lan",
            port: 4939,
            spaceName: "default",
            autoStart: true,
            allowWebUi: true,
            gatewayUrl: null,
            gatewayClientTicket: null,
            hasGatewaySecret: false,
            hasBundledBinary: true,
          };
        case "get_local_server_lan_urls":
          return ["http://192.168.1.42:4939"];
        case "read_local_server_logs":
          return ["started"];
        default:
          return undefined;
      }
    });

    (globalThis as Record<string, unknown>).window = {
      __TAURI_INTERNALS__: { invoke },
    };

    const caps = await getDesktopCapabilities();
    expect(caps).toEqual({
      platform: "windows",
      customTitlebar: true,
      backdrop: "mica",
      closeToTray: true,
    });
    await windowMinimize();
    expect(await windowToggleMaximize()).toBe(true);
    expect(await windowIsMaximized()).toBe(true);
    await windowCloseOrHide();
    await windowStartDragging();
    await setWindowTheme("dark");
    await setCloseBehavior(false);
    await quitApp();
    expect(await getLocalServerStatus()).toMatchObject({ profileId: "local", bindMode: "lan" });
    expect(await getLocalServerConfig()).toMatchObject({ bindMode: "lan", port: 4939 });
    expect(
      await saveLocalServerConfig({
        bindMode: "lan",
        port: 4939,
        spaceName: "default",
        autoStart: true,
        allowWebUi: true,
      })
    ).toMatchObject({ bindMode: "lan" });
    expect(await getLocalServerLanUrls(4939)).toEqual(["http://192.168.1.42:4939"]);
    await stopLocalServer();
    expect(await restartLocalServer()).toMatchObject({ serverUrl: "http://127.0.0.1:4939" });
    expect(await readLocalServerLogs(50)).toEqual(["started"]);
    await openLocalDataDir();
    expect(await sendNativeDesktopNotification("T", "B", "#/chat/s1?approval=a1")).toBe(true);
    expect(await sendNativeDesktopNotification("T2", "B2")).toBe(true);

    expect(invoke.mock.calls).toEqual([
      ["get_desktop_capabilities"],
      ["window_minimize"],
      ["window_toggle_maximize"],
      ["window_is_maximized"],
      ["window_close_or_hide"],
      ["window_start_dragging"],
      ["set_window_theme", { theme: "dark" }],
      ["set_close_behavior", { hideToTray: false }],
      ["quit_app"],
      ["local_server_status"],
      ["get_local_server_config"],
      [
        "save_local_server_config",
        {
          input: {
            bindMode: "lan",
            port: 4939,
            spaceName: "default",
            autoStart: true,
            allowWebUi: true,
          },
        },
      ],
      ["get_local_server_lan_urls", { port: 4939 }],
      ["stop_local_server"],
      ["restart_local_server"],
      ["read_local_server_logs", { limit: 50 }],
      ["open_local_data_dir"],
      ["send_native_notification", { title: "T", body: "B", route: "#/chat/s1?approval=a1" }],
      ["send_native_notification", { title: "T2", body: "B2" }],
    ]);
  });

  it("classifies public cleartext HTTP URLs without flagging LAN, loopback, Tailscale, or HTTPS", () => {
    expect(isPublicCleartextHttpUrl("http://127.0.0.1:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://localhost:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://[::1]:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://[fc00::1]:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://[fd12:3456::1]:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://[fe80::1]:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://192.168.2.57:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://10.0.2.2:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://172.16.0.10:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://172.31.255.1:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://100.64.0.1:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://169.254.1.5:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://nas.local:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("http://box.lan:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("https://space.example.com")).toBe(false);
    expect(isPublicCleartextHttpUrl("https://[240e::1]:4939")).toBe(false);
    expect(isPublicCleartextHttpUrl("omc1.eyJ2IjoxfQ")).toBe(false);
    expect(isPublicCleartextHttpUrl("not a url")).toBe(false);

    expect(isPublicCleartextHttpUrl("http://space.example.com")).toBe(true);
    expect(isPublicCleartextHttpUrl("http://8.8.8.8:4939")).toBe(true);
    expect(isPublicCleartextHttpUrl("http://172.32.0.1:4939")).toBe(true);
    expect(isPublicCleartextHttpUrl("http://[240e::1]:4939")).toBe(true);
  });

  it("substitutes LAN URL for loopback Desktop Server Mode in resolveShareableServerUrl", async () => {
    // Non-Tauri browser: untouched
    delete (globalThis as Record<string, unknown>).window;
    expect(await resolveShareableServerUrl("http://127.0.0.1:4939")).toEqual({
      url: "http://127.0.0.1:4939",
      lanUrls: [],
      isLanSubstituted: false,
    });

    // Tauri Desktop LAN Server Mode on matching port: substitutes primary LAN URL
    const invoke = vi.fn(async (cmd: string) => {
      if (cmd === "local_server_status") {
        return {
          profileId: "local",
          serverUrl: "http://127.0.0.1:4939",
          listenAddr: "0.0.0.0:4939",
          bindMode: "lan",
          port: 4939,
          lanUrls: ["http://192.168.2.57:4939", "http://10.0.0.8:4939"],
          connectCode: null,
          webUiEnabled: true,
          version: "0.1.2",
          api: 1,
          needsUpgrade: false,
        };
      }
      return null;
    });
    (globalThis as Record<string, unknown>).window = {
      __TAURI_INTERNALS__: { invoke },
    };

    expect(await resolveShareableServerUrl("http://127.0.0.1:4939")).toEqual({
      url: "http://192.168.2.57:4939",
      lanUrls: ["http://192.168.2.57:4939", "http://10.0.0.8:4939"],
      isLanSubstituted: true,
    });

    // Different port or non-loopback host: untouched
    expect(await resolveShareableServerUrl("http://127.0.0.1:5000")).toEqual({
      url: "http://127.0.0.1:5000",
      lanUrls: [],
      isLanSubstituted: false,
    });
    expect(await resolveShareableServerUrl("https://space.example.com")).toEqual({
      url: "https://space.example.com",
      lanUrls: [],
      isLanSubstituted: false,
    });

    // Prefers live refreshed LAN URLs over stale startup cache when available
    const liveInvoke = vi.fn(async (cmd: string) => {
      if (cmd === "local_server_status") {
        return {
          profileId: "local",
          serverUrl: "http://127.0.0.1:4939",
          listenAddr: "0.0.0.0:4939",
          bindMode: "lan",
          port: 4939,
          lanUrls: ["http://192.168.1.2:4939"],
          connectCode: null,
          webUiEnabled: true,
          version: "0.1.2",
          api: 1,
          needsUpgrade: false,
        };
      }
      if (cmd === "get_local_server_lan_urls") {
        return ["http://192.168.99.42:4939", "http://10.0.0.8:4939"];
      }
      return null;
    });
    (globalThis as Record<string, unknown>).window = {
      __TAURI_INTERNALS__: { invoke: liveInvoke },
    };
    expect(await resolveShareableServerUrl("http://127.0.0.1:4939")).toEqual({
      url: "http://192.168.99.42:4939",
      lanUrls: ["http://192.168.99.42:4939", "http://10.0.0.8:4939"],
      isLanSubstituted: true,
    });
  });

  it("copies text via navigator.clipboard and falls back to execCommand on plain-HTTP LAN origins", async () => {
    const originalNav = globalThis.navigator;
    const originalDoc = globalThis.document;
    try {
      const writeText = vi.fn(async () => {});
      Object.defineProperty(globalThis, "navigator", {
        value: { clipboard: { writeText } },
        configurable: true,
      });
      expect(await copyTextToClipboard("http://192.168.2.57:4939/#join=abc")).toBe(true);
      expect(writeText).toHaveBeenCalledWith("http://192.168.2.57:4939/#join=abc");

      // Simulate non-secure HTTP LAN browser where navigator.clipboard is undefined
      Object.defineProperty(globalThis, "navigator", {
        value: {},
        configurable: true,
      });
      const fakeTextarea = {
        value: "",
        style: {} as Record<string, string>,
        setAttribute: vi.fn(),
        focus: vi.fn(),
        select: vi.fn(),
        setSelectionRange: vi.fn(),
      };
      const appendChild = vi.fn();
      const removeChild = vi.fn();
      const execCommand = vi.fn(() => true);
      Object.defineProperty(globalThis, "document", {
        value: {
          body: { appendChild, removeChild },
          createElement: vi.fn(() => fakeTextarea),
          execCommand,
        },
        configurable: true,
      });

      expect(await copyTextToClipboard("lan-fallback-text")).toBe(true);
      expect(fakeTextarea.value).toBe("lan-fallback-text");
      expect(execCommand).toHaveBeenCalledWith("copy");
      expect(appendChild).toHaveBeenCalledWith(fakeTextarea);
      expect(removeChild).toHaveBeenCalledWith(fakeTextarea);
    } finally {
      Object.defineProperty(globalThis, "navigator", {
        value: originalNav,
        configurable: true,
      });
      Object.defineProperty(globalThis, "document", {
        value: originalDoc,
        configurable: true,
      });
    }
  });
});
