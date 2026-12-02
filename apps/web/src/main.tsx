import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { applyDeviceInfo, initDeviceInsets, readDeviceInfo, syncSystemBars } from "./desktop/device";
import { isTauriDesktop } from "./desktop/tauriBridge";
import "./styles/tokens.css";
import "./index.css";
import "./team-workspace.css";
import "./styles/shell-desktop.css";
import "./styles/stream-glass.css";
import "./mobile.css";

// Resolve and apply initial theme synchronously BEFORE first React paint so light-mode
// users never suffer a dark flash or dark-to-light button transitions on cold start.
function resolveInitialTheme(): "dark" | "light" {
  try {
    const saved = window.localStorage.getItem("openmirasim.theme_choice.v2");
    if (saved === "light" || saved === "dark") return saved;
  } catch {
    // ignore storage access errors
  }
  const info = readDeviceInfo();
  if (typeof info?.dark === "boolean") return info.dark ? "dark" : "light";
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  return "dark";
}

const initialTheme = resolveInitialTheme();
document.documentElement.dataset.theme = initialTheme;
initDeviceInsets();
applyDeviceInfo(readDeviceInfo(), document.documentElement, initialTheme);
syncSystemBars(initialTheme);

// Clean up any legacy Service Worker / PWA caches inside Tauri native shells so
// desktop/Android upgrades never load stale cached JS bundles.
if (isTauriDesktop() && typeof navigator !== "undefined" && "serviceWorker" in navigator) {
  void navigator.serviceWorker
    .getRegistrations()
    .then((regs) => Promise.all(regs.map((r) => r.unregister())))
    .catch(() => undefined);
  if (typeof caches !== "undefined") {
    void caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys.filter((k) => k.startsWith("openmirasim-")).map((k) => caches.delete(k))
        )
      )
      .catch(() => undefined);
  }
}

const rootEl = document.getElementById("root");
if (!rootEl) {
  throw new Error("Root element #root not found");
}

createRoot(rootEl).render(
  <StrictMode>
    <App />
  </StrictMode>
);
