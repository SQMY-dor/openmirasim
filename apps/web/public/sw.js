/* OpenMirasim PWA Service Worker (W2-4): offline shell fallback + interactive Approval Web Push */

const CACHE_PREFIX = "openmirasim-pwa-";
const shell = self.OPENMIRASIM_SHELL;
const CACHE_NAME = shell && CACHE_PREFIX + shell.revision;
let precaching;

function cacheShell() {
  if (!precaching) {
    precaching = (async () => {
      const cache = await caches.open(CACHE_NAME);
      // addAll commits the whole shell atomically, including the root document.
      if (await cache.match("/", { ignoreVary: true })) return;
      const signal = typeof AbortSignal !== "undefined" ? AbortSignal.timeout?.(30_000) : undefined;
      const requests = Object.entries(shell.files).map(([url, integrity]) =>
        new Request(url, signal ? { cache: "reload", integrity, signal } : { cache: "reload", integrity })
      );
      await cache.addAll(requests);
    })().finally(() => { precaching = undefined; });
  }
  return precaching;
}

self.addEventListener("install", (event) => {
  if (!shell) return;
  // On an update, keep the active worker if the replacement shell fails. A
  // first install can already serve push notifications while offline setup waits.
  const updating = Boolean(self.registration.active);
  event.waitUntil(cacheShell().catch(error => { if (updating) throw error; }));
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys
            .filter((k) => k.startsWith(CACHE_PREFIX) && k !== CACHE_NAME)
            .map((k) => caches.delete(k))
        )
      )
      .catch(() => undefined)
      .then(() => self.clients.claim())
  );
});

function asBoundedString(value, fallback, maxLen = 256) {
  if (typeof value !== "string") return fallback;
  const trimmed = value.trim();
  return trimmed ? trimmed.slice(0, maxLen) : fallback;
}

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (!shell || req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) {
    return;
  }
  if (url.pathname.startsWith("/api/") || url.pathname.startsWith("/ws/")) {
    return;
  }
  if (req.mode === "navigate") {
    const online = fetch(req);
    event.waitUntil(online.then(response => {
      if (response.ok) return cacheShell();
    }).catch(() => undefined));
    event.respondWith(online.catch(async () =>
      (await caches.match("/", { cacheName: CACHE_NAME, ignoreVary: true }).catch(() => undefined)) || Response.error()
    ));
  } else if (!url.search && url.pathname !== "/" && Object.hasOwn(shell.files, url.pathname)) {
    // The browser can add Origin to module requests after HTML navigation. These
    // allowlisted files were integrity-checked and have one representation.
    event.respondWith(caches.match(req, { cacheName: CACHE_NAME, ignoreVary: true })
      .catch(() => undefined)
      .then(cached => cached || fetch(req)));
  }
});

self.addEventListener("push", (event) => {
  let data = {
    title: "OpenMirasim 审批提醒",
    body: "有 Agent 工具调用等待您的确认。",
    approvalId: "",
    sessionId: "",
    allowOptionId: "allow_once",
    rejectOptionId: "reject_once",
  };
  if (event.data) {
    try {
      const parsed = event.data.json();
      if (parsed && typeof parsed === "object") {
        data = {
          title: asBoundedString(parsed.title, data.title, 120),
          body: asBoundedString(parsed.body, data.body, 512),
          approvalId: asBoundedString(parsed.approvalId, "", 128),
          sessionId: asBoundedString(parsed.sessionId, "", 128),
          allowOptionId: asBoundedString(parsed.allowOptionId, "allow_once", 64),
          rejectOptionId: asBoundedString(parsed.rejectOptionId, "reject_once", 64),
        };
      }
    } catch {
      data.body = asBoundedString(event.data.text(), data.body, 512);
    }
  }

  const options = {
    body: data.body,
    icon: "/icons/icon.svg",
    badge: "/icons/icon.svg",
    tag: data.approvalId ? `approval-${data.approvalId}` : "openmirasim-approval",
    renotify: true,
    requireInteraction: true,
    data,
    actions: data.approvalId
      ? [
          { action: "allow", title: "允许一次" },
          { action: "reject", title: "拒绝" },
        ]
      : [],
  };

  event.waitUntil(self.registration.showNotification(data.title, options));
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const data = event.notification.data || {};
  const action = event.action || "";
  const optionId =
    action === "allow"
      ? asBoundedString(data.allowOptionId, "allow_once", 64)
      : action === "reject"
        ? asBoundedString(data.rejectOptionId, "reject_once", 64)
        : "";
  const approvalId = asBoundedString(data.approvalId, "", 128);
  const sessionId = asBoundedString(data.sessionId, "", 128);

  event.waitUntil(
    self.clients
      .matchAll({ type: "window", includeUncontrolled: true })
      .then((clients) => {
        if (clients.length > 0) {
          const target = clients[0];
          if (optionId && approvalId) {
            target.postMessage({
              type: "om_approval_action",
              approvalId,
              sessionId,
              optionId,
            });
          } else if (sessionId) {
            target.postMessage({
              type: "om_focus_session",
              sessionId,
            });
          }
          return target.focus();
        }
        // Never trigger state-changing approvals via URL query parameters (CSRF/clickjacking risk);
        // open the target session and highlight the approval card for explicit confirmation instead.
        const params = new URLSearchParams();
        if (sessionId) params.set("session", sessionId);
        if (approvalId) params.set("focusApproval", approvalId);
        const qs = params.toString();
        return self.clients.openWindow(qs ? `/?${qs}` : "/");
      })
  );
});
