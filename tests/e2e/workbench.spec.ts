import { expect, test } from "@playwright/test";

test.describe("OpenMirasim Web Workbench — Phase 0 Acceptance", () => {
  test("login, create session, stream reply + plan + tool call, approve ACP option, catch up after disconnect, and restore after reload", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      consoleErrors.push(err.message);
    });

    await page.goto("/");

    // 1. Enter Local Mock preview (Phase 0 acceptance flow without needing external API keys)
    await expect(page.locator("#connect-heading")).toHaveText("OpenMirasim");
    await page.locator("#enter-demo-btn").click();

    await expect(page.locator("#active-session-title")).toContainText(
      "Phase 0 架构核对"
    );
    await expect(page.locator("#sync-status-chip")).toContainText("已同步");
    const selectedId = () => page.locator(".session-item.selected").getAttribute("data-session-id");
    const seededSession = (await selectedId())!;
    const seededTurn = (await page.locator("[data-session-turn-id]").first().getAttribute("data-session-turn-id"))!;

    // 2. Create a fresh OpenCode ACP session
    await page.locator("#new-session-btn").click();
    await page.locator("#new-session-title").fill("E2E 验收会话");
    await page.locator("#new-session-harness").selectOption("opencode");
    await page.locator("#confirm-create-session-btn").click();

    await expect(page.locator("#active-session-title")).toHaveText(
      "E2E 验收会话"
    );

    // 3. Send a regular prompt and verify streaming output + Plan strip + ToolCall card
    await page
      .locator("#prompt-textarea")
      .fill("检查 crates/om-core 契约并汇报状态");
    await page.locator("#send-prompt-btn").click();

    const firstAssistant = page
      .locator('[data-turn-kind="assistant"]')
      .first();
    await expect(firstAssistant).toHaveAttribute("data-completed", "true", {
      timeout: 10_000,
    });
    await expect(firstAssistant).toContainText("Local Mock 演示模式");
    await expect(firstAssistant.locator('[data-plan-strip="true"]')).toContainText(
      "2/2"
    );
    await expect(firstAssistant.locator("[data-tool-call-id]")).toContainText(
      "Search crates/ workspace"
    );

    // 4. Trigger an ACP approval request and approve via `allow_once` option
    await page
      .locator("#prompt-textarea")
      .fill("执行审批验证 deploy reload");
    await page.locator("#send-prompt-btn").click();

    const approveBtn = page.locator('[data-approval-kind="allow_once"]');
    await expect(approveBtn).toBeVisible({ timeout: 10_000 });
    await approveBtn.click();

    const secondAssistant = page
      .locator('[data-turn-kind="assistant"]')
      .nth(1);
    await expect(secondAssistant).toHaveAttribute("data-completed", "true", {
      timeout: 10_000,
    });
    await expect(secondAssistant).toContainText("审批已通过");

    // 5. Simulate network drop and verify gapless `last_seq` catchup
    await page.locator("#toggle-inspector-btn").click();
    await expect(page.locator("#event-inspector")).toBeVisible();

    await page.locator("#simulate-drop-btn").click();
    await expect(page.locator("#session-stream")).toContainText(
      "重连后已通过",
      { timeout: 10_000 }
    );
    await expect(page.locator("#sync-status-chip")).toContainText("已同步");
    await expect(page.locator("#inspector-reconnects")).toContainText("1 / 1");

    // Capture applied seq before browser refresh
    const seqStat = (await page.locator("#inspector-last-seq").textContent()) ?? "";
    const seqMatch = seqStat.match(/^#(\d+)\s*\/\s*#(\d+)$/);
    expect(seqMatch).not.toBeNull();
    const seqBeforeReload = seqMatch![1];
    expect(seqMatch![2]).toBe(seqBeforeReload);

    // 6. Reload browser and verify full persisted session + transcript recovery
    await page.reload();
    await expect(page.locator("#active-session-title")).toHaveText(
      "E2E 验收会话"
    );
    await expect(page.locator("#sync-status-chip")).toContainText(
      `seq #${seqBeforeReload} · 已同步`
    );
    await expect(page.locator("#session-stream")).toContainText("审批已通过");
    await expect(page.locator("#session-stream")).toContainText(
      "重连后已通过"
    );

    const session = (await selectedId())!;
    const firstTurn = (await firstAssistant.getAttribute("data-session-turn-id"))!;
    const secondTurn = (await secondAssistant.getAttribute("data-session-turn-id"))!;
    const link = (sid: string, turn: string) => `#/chat/${encodeURIComponent(sid)}?turn=${encodeURIComponent(turn)}`;
    const focused = page.locator(".turn-assistant.branch-highlight");
    await page.goto("about:blank");
    await page.goto("/" + link(session, firstTurn));
    await expect(focused).toHaveAttribute("data-session-turn-id", firstTurn);
    await expect(focused).toBeInViewport();
    for (const [sid, turn] of [[session, secondTurn], [seededSession, seededTurn]]) {
      await page.evaluate(hash => { location.hash = hash; }, link(sid, turn));
      await expect(focused).toHaveAttribute("data-session-turn-id", turn);
      await expect(focused).toBeInViewport();
    }
    await page.evaluate(sid => { location.hash = "#/chat/" + sid; }, seededSession);
    await expect(focused).toHaveCount(0);

    expect(consoleErrors).toEqual([]);
  });
});

test("split panes keep independent messages, controls and layout across a refresh", async ({ page }) => {
  await page.goto("/");
  await page.locator("#enter-demo-btn").click();
  const seeded = "Phase 0 架构核对（演示会话）";
  const titles = ["分屏甲", "分屏乙", "分屏丙"];
  for (const title of titles) {
    await page.locator("#new-session-btn").click();
    await page.locator("#new-session-title").fill(title);
    await page.locator("#confirm-create-session-btn").click();
    await expect(page.locator("#active-session-title")).toHaveText(title);
  }
  const composer = page.locator("#prompt-textarea");
  const sidebar = page.locator("#session-list");
  await composer.fill("分屏丙还没发送");
  await sidebar.getByRole("button", { name: /分屏甲/ }).click();
  await expect(composer).toHaveValue("");
  await composer.fill("分屏甲还没发送");
  await sidebar.getByRole("button", { name: /分屏丙/ }).click();
  await expect(composer).toHaveValue("分屏丙还没发送");
  await page.getByRole("tab", { name: "分屏" }).click();
  const chooser = page.getByRole("combobox", { name: "添加会话到分屏" });
  const pane = (name: string) => page.locator("[data-split-session]").filter({ has: page.getByRole("heading", { name }) });
  const pinned = pane(titles[2]);
  await expect(pinned).toHaveCount(1);
  await chooser.selectOption({ label: titles[0] });
  const first = pane(titles[0]);
  await expect(pinned.getByRole("textbox")).toHaveValue("分屏丙还没发送");
  await expect(first.getByRole("textbox")).toHaveValue("分屏甲还没发送");
  await pinned.getByRole("textbox").fill("暂存的草稿");
  await first.getByRole("textbox").fill("请运行分屏审批检查");
  await first.getByRole("button", { name: "发送", exact: true }).click();
  await expect(first.locator('[data-approval-kind="allow_once"]')).toBeVisible();
  await expect(pinned.locator("[data-approval-id]")).toHaveCount(0);
  await expect(pinned.getByRole("textbox")).toHaveValue("暂存的草稿");
  await first.locator('[data-approval-kind="allow_once"]').click();
  await expect(first.locator('[data-turn-kind="assistant"]')).toHaveAttribute("data-completed", "true");
  await first.getByRole("textbox").fill("检查另一次审批");
  await first.getByRole("button", { name: "发送", exact: true }).click();
  await expect(first.locator('[data-approval-kind="allow_once"]')).toBeVisible();
  await first.getByRole("button", { name: "中断回合" }).click();
  await expect(first).toContainText("已中断");
  await expect(pinned.locator('[data-turn-kind="user"]')).toHaveCount(0);
  await chooser.selectOption({ label: titles[1] });
  await chooser.selectOption({ label: seeded });
  await expect(page.locator("[data-split-session]")).toHaveCount(4);
  await expect(chooser).toBeDisabled();
  await pane(titles[1]).getByRole("button", { name: "移出分屏 " + titles[1] }).click();
  await expect(chooser.locator("option")).toHaveText(["添加会话…", titles[1]]);
  await page.getByRole("button", { name: "上下排列" }).click();
  await page.reload();
  await expect(page.getByRole("button", { name: "上下排列" })).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("[data-split-session]")).toHaveCount(3);
  await expect(first).toContainText("审批已通过");
  await expect(first.locator('[data-turn-kind="user"]')).toHaveCount(2);
  await page.setViewportSize({ width: 390, height: 780 });
  const bounds = await page.locator("[data-split-session]").evaluateAll(nodes => nodes.map(n => n.getBoundingClientRect().toJSON()));
  expect(bounds[1].top).toBeGreaterThanOrEqual(bounds[0].bottom);
  expect(bounds[0].width).toBeLessThanOrEqual(390);
  await pane(titles[0]).getByRole("button", { name: "单独打开 " + titles[0] }).click();
  await expect(page.locator("#active-session-title")).toHaveText(titles[0]);
  await expect(page.getByRole("tab", { name: "对话流" })).toHaveAttribute("aria-selected", "true");
});

test("phones get the floating navigation, a chat thread and a floating composer", async ({ page }) => {
  await page.goto("/");
  await page.locator("#enter-demo-btn").click();
  await expect(page.locator("#active-session-title")).toContainText("Phase 0 架构核对");
  // Desktop keeps its sidebar layout.
  await expect(page.locator(".mobile-nav")).toBeHidden();

  await page.setViewportSize({ width: 412, height: 860 });
  const nav = page.locator(".mobile-nav");
  await expect(nav).toBeVisible();
  await expect(page.locator("#mobile-tab-chat")).toHaveAttribute("aria-selected", "true");
  const composer = page.locator(".composer-wrap");
  await expect(composer).toHaveCSS("position", "fixed");
  // The composer floats at the bottom and the nav at the top, inside the screen.
  const navBox = await nav.boundingBox();
  const composerBox = await composer.boundingBox();
  expect(navBox && navBox.y).toBeLessThan(40);
  expect(composerBox && composerBox.y + composerBox.height).toBeLessThanOrEqual(860);
  if (await page.locator(".turn-user").count()) {
    await expect(page.locator(".turn-user").first()).toHaveCSS("border-radius", "24px");
  }

  // The menu opens the session list.
  await nav.getByRole("button", { name: "打开会话列表" }).click();
  await expect(page.locator(".sidebar.open")).toBeVisible();
  await page.screenshot({ path: "test-results/mobile-chat.png" });
});

test("an installed workbench opens in a new offline tab and preserves other applications' caches", async ({ page, context }) => {
  // Seed another cache on the origin before the workbench registers its worker.
  await page.goto("/manifest.webmanifest");
  await page.evaluate(async () => {
    const cache = await caches.open("another-app");
    await cache.put("/another-app/marker", new Response("retained"));
  });
  await page.goto("/");
  await expect(page.locator("#connect-heading")).toHaveText("OpenMirasim");
  const radius = await page.locator(".connect-card").evaluate(card => getComputedStyle(card).borderRadius);
  expect(radius).not.toBe("0px");
  await page.evaluate(() => navigator.serviceWorker.ready.then(() => undefined));
  await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
  await page.close();

  const offline = await context.newPage();
  const network = await context.newCDPSession(offline);
  await network.send("Network.enable");
  await network.send("Network.setCacheDisabled", { cacheDisabled: true });
  await context.setOffline(true);
  await offline.goto("/#/chat");
  await expect(offline.locator("#connect-heading")).toHaveText("OpenMirasim");
  await expect(offline.locator(".connect-card")).toHaveCSS("border-radius", radius);
  expect(await offline.evaluate(async () => (await caches.match("/another-app/marker"))?.text())).toBe("retained");
});
