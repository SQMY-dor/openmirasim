import { expect, test } from "@playwright/test";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import type { ListApprovalsResponse } from "../../apps/web/src/generated/ListApprovalsResponse";
import type { ListEventsResponse } from "../../apps/web/src/generated/ListEventsResponse";
import type { ListScheduleRunsResponse } from "../../apps/web/src/generated/ListScheduleRunsResponse";
import type { ListSessionsResponse } from "../../apps/web/src/generated/ListSessionsResponse";
import type { Principal } from "../../apps/web/src/generated/Principal";
import type { Schedule } from "../../apps/web/src/generated/Schedule";
import type { SessionConfig } from "../../apps/web/src/generated/SessionConfig";
import type { SessionSummary } from "../../apps/web/src/generated/SessionSummary";
import type { SubmitPromptResponse } from "../../apps/web/src/generated/SubmitPromptResponse";
import type { WorkspaceSummary } from "../../apps/web/src/generated/WorkspaceSummary";
import type { WorktreeInfo } from "../../apps/web/src/generated/WorktreeInfo";

const REPO_ROOT = path.resolve(import.meta.dirname, "../..");
const SERVER_BIN =
  process.env.OM_SERVER_BIN ?? path.join(REPO_ROOT, "target/debug/om-server");
const STATIC_DIR = path.join(REPO_ROOT, "apps/web/dist");
const TOKEN = "phase0-fullstack-e2e-token";

async function findFreePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      if (!addr || typeof addr === "string") {
        srv.close(() => reject(new Error("failed to allocate port")));
        return;
      }
      const { port } = addr;
      srv.close(() => resolve(port));
    });
  });
}

async function waitForHealthz(baseUrl: string, timeoutMs = 15_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${baseUrl}/healthz`);
      if (res.ok) return;
    } catch {
      // keep polling until listening
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`om-server did not become healthy at ${baseUrl}/healthz`);
}

function startServer(port: number, dataDir: string): ChildProcess {
  const child = spawn(SERVER_BIN, [], {
    cwd: REPO_ROOT,
    env: {
      ...process.env,
      OM_BIND: `127.0.0.1:${port}`,
      OM_DATA_DIR: dataDir,
      OM_TOKEN: TOKEN,
      OM_ALLOW_DIRECT_SANDBOX: "1",
      OM_STATIC_DIR: STATIC_DIR,
      RUST_LOG: "info",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  return child;
}

async function stopServer(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null) return;
  const exited = new Promise<void>((resolve) => {
    child.once("exit", () => resolve());
  });
  child.kill("SIGTERM");
  await Promise.race([
    exited,
    new Promise<void>((resolve) =>
      setTimeout(() => {
        child.kill("SIGKILL");
        resolve();
      }, 5_000)
    ),
  ]);
}

test("automation, attention inbox and conversation branches use the live gateway", async ({ browser }) => {
  test.setTimeout(90_000);
  const external = process.env.OM_WORKFLOW_E2E_URL;
  const dataDir = external ? null : fs.mkdtempSync(path.join(os.tmpdir(), "om-workflow-e2e-"));
  const repo = dataDir ? path.join(dataDir, "repo") : process.env.OM_WORKFLOW_E2E_REPO;
  if (!repo) throw new Error("Set OM_WORKFLOW_E2E_REPO to a temporary Git repository on the test server.");
  const port = external ? 0 : await findFreePort();
  const url = external ?? "http://127.0.0.1:" + port;
  const context = await browser.newContext({ timezoneId: "Asia/Shanghai", viewport: { width: 1280, height: 720 } });
  const page = await context.newPage();
  let server: ChildProcess | null = null;
  try {
    if (dataDir) {
      fs.mkdirSync(repo);
      const git = (...args: string[]) => execFileSync("git", args, { cwd: repo, stdio: "ignore" });
      git("init", "-q", "-b", "main");
      fs.writeFileSync(path.join(repo, "README.md"), "Workflow fixture\n");
      git("add", "README.md");
      git("-c", "user.name=OpenMira Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture");
      server = startServer(port, dataDir);
    }
    await waitForHealthz(url);
    async function api<T>(method: string, pathname: string, body?: unknown, status = 200): Promise<T> {
      const response = await fetch(url + "/api/v1" + pathname, {
        method, headers: { Authorization: "Bearer " + TOKEN, "Content-Type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      const text = await response.text();
      expect(response.status, method + " " + pathname + " " + text).toBe(status);
      return text ? JSON.parse(text) as T : undefined as T;
    }
    const unique = Date.now().toString(36);
    const workspace = await api<WorkspaceSummary>("POST", "/workspaces", {
      name: "工作流测试 " + unique, repo_path: repo,
    }, 201);
    const config: SessionConfig = { harness_id: "mock", cwd: repo, workspace_id: workspace.id, sandbox: "direct" };
    const startSession = (title: string) => api<SessionSummary>("POST", "/team/sessions", {
      config: { ...config, title }, shared: false,
    }, 201);
    const submit = async (session: string, text: string) => {
      await expect.poll(async () => (await api<SessionSummary>("GET", "/sessions/" + session)).status).toBe("idle");
      return (await api<SubmitPromptResponse>("POST", "/sessions/" + session + "/prompts", {
        prompt: { content: [{ type: "text", text }] },
      }, 202)).turn_id;
    };
    const turns = async (session: string) => (await api<ListEventsResponse>("GET", "/sessions/" + session + "/events")).events
      .filter(event => event.payload.type === "turn_ended");
    const origin = await startSession("来源会话 " + unique);
    const prompts = ["前序背景 " + unique, "待重跑指令 " + unique, "来源的后续对话 " + unique];
    const sourceTurns: string[] = [];
    for (const text of prompts) {
      sourceTurns.push(await submit(origin.id, text));
      await expect.poll(async () => (await turns(origin.id)).length).toBe(sourceTurns.length);
    }
    const approvalSession = await startSession("待审批会话 " + unique);
    await submit(approvalSession.id, "申请审批 " + unique);
    await expect.poll(async () => (await api<ListApprovalsResponse>("GET", "/sessions/" + approvalSession.id + "/approvals")).approvals
      .some(record => record.status === "pending")).toBeTruthy();
    const owner = await api<Principal>("GET", "/me");
    const issueTitle = "我的待办 " + unique;
    await api("POST", "/team/issues", { title: issueTitle, assignee_id: owner.member_id }, 201);
    await api("POST", "/team/issues", { title: "其他事项 " + unique }, 201);

    await page.goto(url);
    await page.locator("#server-url-input").fill(url);
    await page.locator("#access-token-input").fill(TOKEN);
    await page.locator("#connect-submit-btn").click();

    await test.step("通过浏览器设置和触发自动化，并核对真正到点的运行", async () => {
      await page.locator("#open-team-workspace").click();
      await page.locator("#nav-team-automation").click();
      await page.locator("#team-new-automation").click();
      const name = "自动运行验收 " + unique;
      const instruction = "整理本地运行结果 " + unique;
      await page.locator("#team-sched-name-input").fill(name);
      await page.locator("#team-sched-prompt-input").fill(instruction);
      await page.locator("#team-sched-frequency").selectOption("every");
      await page.locator("#team-sched-interval-input").fill("600");
      await page.locator("#team-sched-target-kind").selectOption("new_session");
      await page.locator("#team-sched-harness").selectOption("mock");
      await page.getByLabel("工作区").selectOption(workspace.id);
      await page.getByLabel("运行环境").selectOption("direct");
      await page.locator("#team-confirm-create-schedule-btn").click();
      const schedule = page.locator("[data-schedule-id]").filter({ hasText: name });
      await schedule.getByRole("button", { name: "暂停 " + name }).click();
      await schedule.getByRole("button", { name: "恢复 " + name }).click();
      await schedule.getByRole("button", { name: "立即触发" }).click();
      const runs = page.locator("#team-schedule-runs");
      await expect(runs).toContainText("已完成", { timeout: 15_000 });
      await runs.getByRole("button", { name: "打开会话" }).click();
      await expect(page.locator('[data-turn-kind="assistant"]').first()).toContainText(instruction);

      await page.locator("#open-automation-console-btn").click();
      const legacy = page.locator("#automation-console-modal");
      await legacy.locator("[data-schedule-id]").filter({ hasText: name }).getByRole("button", { name: "立即触发" }).click();
      await expect(legacy.locator("#schedule-runs-list [data-run-session]")).toHaveCount(2);
      await legacy.getByRole("button", { name: "关闭自动化编排面板" }).click();

      const once = await api<Schedule>("POST", "/schedules", {
        name: "到点验收 " + unique, spec: { kind: "once", at: Date.now() + 3000 },
        target: { kind: "new_session", config, prompt: { content: [{ type: "text", text: "定时运行 " + unique }] } },
      }, 201);
      await expect.poll(async () => (await api<ListScheduleRunsResponse>("GET", "/schedules/" + once.id + "/runs")).runs
        .some(run => !run.manual && run.execution?.state === "finished" && run.execution.stop_reason === "end_turn"),
        { timeout: 15_000 }).toBeTruthy();
    });

    await test.step("待处理打开正确事项和审批，并保留已读回执", async () => {
      await page.locator("#open-attention-inbox").click();
      const issue = page.locator('[data-attention-kind="issue"]').filter({ hasText: issueTitle });
      await issue.getByRole("button", { name: "标为已读" }).click();
      await expect(issue).toHaveAttribute("data-unread", "false");
      await page.reload();
      await page.locator("#open-attention-inbox").click();
      await expect(issue).toHaveAttribute("data-unread", "false");
      await issue.getByRole("button", { name: "打开事项 · " + issueTitle }).click();
      await expect(page.getByRole("region", { name: "事项详情" })).toContainText(issueTitle);
      await page.locator("#nav-team-attention").click();
      const pending = page.locator('[data-attention-kind="approval"]').filter({ hasText: "待审批会话 " + unique });
      await pending.getByRole("button", { name: /打开审批/ }).click();
      await expect(page.locator("#active-session-title")).toHaveText("待审批会话 " + unique);
      const card = page.locator("[data-approval-id]");
      await expect(card).toHaveAttribute("style", /outline/);
      await card.getByRole("button", { name: "允许一次" }).click();
      await expect(card).toContainText("已放行");
      await page.locator("#open-attention-inbox").click();
      await expect(pending).toHaveCount(0);
    });

    await test.step("从同一历史轮分叉和重跑，核对各自的对话和 Git 工作树", async () => {
      await page.locator("#open-work-sessions").click();
      await page.locator(".sidebar").getByText("来源会话 " + unique, { exact: true }).click();
      const turn = page.locator('[data-session-turn-id="' + sourceTurns[1] + '"]');
      await turn.getByRole("button", { name: "从这里分叉" }).click();
      const forkTitle = "独立分叉 " + unique;
      const fork = page.getByRole("dialog", { name: "从这里分叉" });
      await fork.getByLabel("会话名称").fill(forkTitle);
      await fork.getByLabel("第一条指令").fill("试另一种做法 " + unique);
      await fork.getByRole("button", { name: "创建分叉" }).click();
      await expect(page.locator("#active-session-title")).toHaveText(forkTitle);
      await expect(page.locator('[data-turn-kind="assistant"]').first()).toContainText("试另一种做法 " + unique);
      await page.locator(".branch-lineage > summary").click();
      await page.getByText("查看带入的对话记录", { exact: true }).click();
      await expect(page.locator(".branch-history")).toContainText(prompts[1]);
      await expect(page.locator(".branch-history")).not.toContainText(prompts[2]);
      await page.getByRole("button", { name: /打开原会话/ }).click();
      await turn.getByRole("button", { name: "重跑本轮" }).click();
      await page.getByRole("dialog", { name: "重跑本轮" }).getByRole("button", { name: "开始重跑" }).click();
      await expect(page.locator("#active-session-title")).toContainText("重跑");
      await expect(page.locator('[data-turn-kind="user"]').first()).toContainText(prompts[1]);
      await expect(page.locator('[data-turn-kind="assistant"]').first()).toContainText(prompts[1]);
      await page.locator(".branch-lineage > summary").click();
      await page.getByText("查看带入的对话记录", { exact: true }).click();
      await expect(page.locator(".branch-history")).toContainText(prompts[0]);
      await expect(page.locator(".branch-history")).not.toContainText(prompts[1]);

      const live = (await api<ListSessionsResponse>("GET", "/sessions")).sessions;
      const rerunTitle = await page.locator("#active-session-title").textContent();
      const sessionIds = [origin.id, live.find(s => s.config.title === forkTitle)?.id, live.find(s => s.config.title === rerunTitle)?.id];
      expect(sessionIds.every(Boolean)).toBeTruthy();
      const worktrees = await Promise.all(sessionIds.map(id => api<WorktreeInfo>("GET", "/sessions/" + id + "/worktree")));
      expect(new Set(worktrees.map(tree => tree.path)).size).toBe(3);
      expect(new Set(worktrees.map(tree => tree.branch)).size).toBe(3);
      expect(worktrees[0].base_commit).toBeTruthy();
      expect(new Set(worktrees.map(tree => tree.base_commit)).size).toBe(1);
      expect(await turns(origin.id)).toHaveLength(3);
    });
  } finally {
    await context.close();
    if (server) await stopServer(server);
    if (dataDir) {
      const resolved = path.resolve(dataDir);
      if (path.dirname(resolved) === path.resolve(os.tmpdir()) && path.basename(resolved).startsWith("om-workflow-e2e-")) {
        fs.rmSync(resolved, { recursive: true, force: true });
      }
    }
  }
});

test("members join and follow Mira Bot's work in the same browser space", async ({ page, browser }) => {
  test.setTimeout(60_000);
  const external = process.env.OM_TEAM_E2E_URL;
  const dataDir = external ? null : fs.mkdtempSync(path.join(os.tmpdir(), "om-team-e2e-"));
  const port = external ? 0 : await findFreePort();
  const url = external ?? "http://127.0.0.1:" + port;
  const server = dataDir ? startServer(port, dataDir) : null;
  const colleagueContext = await browser.newContext();
  const colleague = await colleagueContext.newPage();
  try {
    await waitForHealthz(url);
    await page.goto(url);
    await page.locator("#server-url-input").fill(url);
    await page.locator("#access-token-input").fill(TOKEN);
    await page.locator("#connect-submit-btn").click();
    await page.getByRole("button", { name: "协作空间", exact: true }).click();
    await expect(page.locator("#team-workspace")).toBeVisible();
    expect(await page.locator("#team-workspace").evaluate(node => node.clientWidth)).toBe(
      await page.evaluate(() => window.innerWidth),
    );
    await page.getByRole("button", { name: "成员邀请", exact: true }).click();
    await page.getByLabel("加入前需要管理员批准").check();
    await page.getByRole("button", { name: "生成邀请链接" }).click();
    const invite = page.getByLabel("新邀请链接");
    await expect(invite).toBeVisible();
    const link = await invite.inputValue();
    expect(new URL(link).hash).toMatch(/^#join=/);

    await colleague.goto(link);
    await colleague.locator("#join-name").fill("协作者小柏");
    await colleague.locator("#join-submit").click();
    await expect(colleague.getByText("已提交加入申请", { exact: false })).toBeVisible();
    await page.getByRole("button", { name: "刷新加入申请" }).click();
    await expect(page.getByText("协作者小柏", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "批准", exact: true }).click();
    await expect(page.getByText("协作者小柏", { exact: true })).not.toBeVisible();
    await colleague.locator("#join-submit").click();
    const entry = colleague.getByRole("button", { name: "协作空间", exact: true });
    const lobby = colleague.getByRole("button", { name: "大厅", exact: true });
    await expect(entry.or(lobby).first()).toBeVisible();
    if (await entry.isVisible()) await entry.click();
    await expect(lobby).toBeVisible();

    await page.getByRole("button", { name: "空间助手", exact: true }).click();
    for (const [name, description] of [["工程助手", "检查接口"], ["复核助手", "检查说明"]]) {
      await page.getByRole("button", { name: "新建助手", exact: true }).click();
      await page.locator("#assistant-name").fill(name);
      await page.locator("#assistant-description").fill(description);
      await page.locator("#assistant-harness").selectOption("mock");
      await page.getByRole("button", { name: "保存助手" }).click();
      await expect(page.getByRole("button", { name: "编辑 " + name })).toBeVisible();
    }
    await page.getByRole("button", { name: "大厅", exact: true }).click();
    await lobby.click();
    await colleague.getByLabel("聊天内容", { exact: true }).fill("浏览器实时协作验收");
    await colleague.getByRole("button", { name: "发送消息", exact: true }).click();
    await expect(page.getByText("浏览器实时协作验收", { exact: true })).toBeVisible();

    const work = "@Mira Bot：@工程助手 检查接口；@复核助手 检查说明";
    await colleague.getByLabel("聊天内容", { exact: true }).fill(work);
    await colleague.getByRole("button", { name: "发送消息", exact: true }).click();
    const opening = colleague.locator(".team-message").filter({ hasText: work });
    await expect(opening.getByRole("button", { name: "3 条回复" })).toBeVisible();
    await opening.getByRole("button", { name: "3 条回复" }).click();
    const thread = colleague.locator('[aria-label="话题回复"]');
    await expect(thread.getByText(/已交给.*共 2 件/)).toBeVisible();
    await expect(thread.getByRole("button", { name: "打开工作会话" })).toHaveCount(2);
    await thread.getByRole("button", { name: "打开工作会话" }).first().click();
    await expect(colleague.locator("#active-session-title")).toBeVisible();
    await expect(colleague.locator('[data-turn-kind="assistant"]').first()).toContainText("mock echo:");
  } finally {
    await colleagueContext.close();
    if (server) await stopServer(server);
    if (dataDir) {
      const resolved = path.resolve(dataDir);
      if (path.dirname(resolved) === path.resolve(os.tmpdir()) && path.basename(resolved).startsWith("om-team-e2e-")) {
        fs.rmSync(resolved, { recursive: true, force: true });
      }
    }
  }
});

test.describe("OpenMirasim Full-Stack Phase 0 E2E (real om-server + SQLite + Web)", () => {
  test("static token login, streaming, approval, reload catchup, server process restart recovery, and resume", async ({
    page,
  }) => {
    expect(fs.existsSync(SERVER_BIN)).toBe(true);
    expect(fs.existsSync(path.join(STATIC_DIR, "index.html"))).toBe(true);

    const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), "om-fullstack-e2e-"));
    const port = await findFreePort();
    const baseUrl = `http://127.0.0.1:${port}`;
    let server = startServer(port, dataDir);

    const consoleErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      consoleErrors.push(err.message);
    });

    try {
      await waitForHealthz(baseUrl);
      await page.goto(baseUrl);

      // 1. Login with wrong token fails cleanly, valid token succeeds
      await page.locator("#server-url-input").fill(baseUrl);
      await page.locator("#access-token-input").fill("wrong-token");
      await page.locator("#connect-submit-btn").click();
      await expect(page.locator("#connect-error")).toBeVisible();

      await page.locator("#access-token-input").fill(TOKEN);
      await page.locator("#connect-submit-btn").click();
      await expect(page.locator("#new-session-btn")).toBeVisible({
        timeout: 10_000,
      });

      // 2. Create a real `mock` session backed by Orchestrator + rusqlite WAL
      await page.locator("#new-session-btn").click();
      await page.locator("#new-session-title").fill("真实服务端全栈验收");
      await page.locator("#new-session-harness").selectOption("mock");
      await page.locator("#new-session-cwd").fill(dataDir);
      await page.locator("#confirm-create-session-btn").click();

      await expect(page.locator("#active-session-title")).toHaveText(
        "真实服务端全栈验收"
      );
      await expect(page.locator("#sync-status-chip")).toContainText("已同步", {
        timeout: 10_000,
      });
      await expect(page.locator("#prompt-textarea")).toBeEnabled({
        timeout: 10_000,
      });

      // 3. Send prompt -> real streaming Plan + ToolCall + MessageChunk over /ws/events
      await page.locator("#prompt-textarea").fill("验证真实服务端流式输出");
      await page.locator("#send-prompt-btn").click();

      const firstAssistant = page
        .locator('[data-turn-kind="assistant"]')
        .first();
      await expect(firstAssistant).toHaveAttribute("data-completed", "true", {
        timeout: 10_000,
      });
      await expect(firstAssistant).toContainText("mock echo: 验证真实服务端流式输出");
      await expect(
        firstAssistant.locator('[data-plan-strip="true"]')
      ).toContainText("2/2");

      // 4. Trigger real approval gate -> approve via REST POST /api/v1/approvals/:id/resolve
      await page.locator("#prompt-textarea").fill("please approve deploy");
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

      // 5. Browser reload restores full transcript from SQLite via Subscribe { last_seq: 0 }
      await page.reload();
      await expect(page.locator("#active-session-title")).toHaveText(
        "真实服务端全栈验收",
        { timeout: 10_000 }
      );
      await expect(page.locator("#session-stream")).toContainText(
        "mock echo: 验证真实服务端流式输出"
      );
      await expect(page.locator("#session-stream")).toContainText("审批已通过");

      // 6. Kill real `om-server` and restart a brand-new process against the SAME SQLite DB
      await stopServer(server);
      server = startServer(port, dataDir);
      await waitForHealthz(baseUrl);

      await page.reload();
      await expect(page.locator("#active-session-title")).toHaveText(
        "真实服务端全栈验收",
        { timeout: 10_000 }
      );
      await expect(page.locator("#session-stream")).toContainText("审批已通过");
      await expect(page.locator("#resume-session-btn")).toBeVisible({
        timeout: 10_000,
      });

      // 7. Click "恢复会话" -> POST /api/v1/sessions/:id/resume -> session returns to Idle and runs a new turn!
      await page.locator("#resume-session-btn").click();
      await expect(page.locator("#prompt-textarea")).toBeEnabled({
        timeout: 10_000,
      });

      await page.locator("#prompt-textarea").fill("重启恢复后的新回合");
      await page.locator("#send-prompt-btn").click();

      const thirdAssistant = page
        .locator('[data-turn-kind="assistant"]')
        .nth(2);
      await expect(thirdAssistant).toHaveAttribute("data-completed", "true", {
        timeout: 10_000,
      });
      await expect(thirdAssistant).toContainText("mock echo: 重启恢复后的新回合");

      // Ignore the intentional 401 console error from the wrong-token login check
      const unexpectedErrors = consoleErrors.filter(
        (e) => !e.includes("status of 401")
      );
      expect(unexpectedErrors).toEqual([]);
    } finally {
      await stopServer(server);
      fs.rmSync(dataDir, { recursive: true, force: true });
    }
  });

  test("Phase 1: multi-harness catalog, inline Git workspace registration, live worktree diff, file tree, and approval rules", async ({
    page,
  }) => {
    expect(fs.existsSync(SERVER_BIN)).toBe(true);
    expect(fs.existsSync(path.join(STATIC_DIR, "index.html"))).toBe(true);

    const { execFileSync } = await import("node:child_process");
    const rootTmp = fs.mkdtempSync(path.join(os.tmpdir(), "om-phase1-e2e-"));
    const dataDir = path.join(rootTmp, "data");
    const repoDir = path.join(rootTmp, "sample-repo");
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(repoDir, { recursive: true });

    const git = (args: string[]) =>
      execFileSync("git", args, { cwd: repoDir, stdio: "pipe" });
    git(["init", "-b", "main"]);
    git(["config", "user.email", "e2e@openmirasim.dev"]);
    git(["config", "user.name", "OpenMirasim E2E"]);
    fs.writeFileSync(path.join(repoDir, "README.md"), "# Phase 1 Repo\n");
    git(["add", "README.md"]);
    git(["commit", "-m", "initial"]);

    const port = await findFreePort();
    const baseUrl = `http://127.0.0.1:${port}`;
    const server = startServer(port, dataDir);

    const consoleErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      consoleErrors.push(err.message);
    });

    try {
      await waitForHealthz(baseUrl);
      await page.goto(baseUrl);

      await page.locator("#server-url-input").fill(baseUrl);
      await page.locator("#access-token-input").fill(TOKEN);
      await page.locator("#connect-submit-btn").click();
      await expect(page.locator("#new-session-btn")).toBeVisible({
        timeout: 10_000,
      });

      // 1. Open NewSessionModal and verify all 5 Phase 1 harnesses are registered
      await page.locator("#new-session-btn").click();
      const harnessValues = await page
        .locator("#new-session-harness option")
        .evaluateAll((opts) =>
          opts.map((o) => (o as HTMLOptionElement).value)
        );
      for (const expected of ["mock", "opencode", "dsh", "cc", "codexcli"]) {
        expect(harnessValues).toContain(expected);
      }

      // 2. Register the temporary Git repo inline & create a worktree-isolated session
      await page.locator("#toggle-register-workspace-btn").click();
      await page.locator("#register-ws-name").fill("phase1-demo");
      await page.locator("#register-ws-path").fill(repoDir);
      await page.locator("#confirm-register-ws-btn").click();
      await expect(page.locator("#new-session-workspace")).not.toHaveValue("");

      await page.locator("#new-session-title").fill("Phase 1 Worktree 会话");
      await page.locator("#new-session-harness").selectOption("mock");
      await page.locator("#confirm-create-session-btn").click();

      await expect(page.locator("#active-session-title")).toHaveText(
        "Phase 1 Worktree 会话",
        { timeout: 10_000 }
      );
      await expect(page.locator("#prompt-textarea")).toBeEnabled({
        timeout: 10_000,
      });

      // 3. Modify README.md inside the provisioned session worktree so Diff has real content
      const sessionsRes = await fetch(`${baseUrl}/api/v1/sessions`, {
        headers: { Authorization: `Bearer ${TOKEN}` },
      });
      const sessionsBody = (await sessionsRes.json()) as {
        sessions: Array<{ id: string }>;
      };
      const sid = sessionsBody.sessions[0].id;
      const wtRes = await fetch(`${baseUrl}/api/v1/sessions/${sid}/worktree`, {
        headers: { Authorization: `Bearer ${TOKEN}` },
      });
      const wt = (await wtRes.json()) as { path: string };
      fs.writeFileSync(
        path.join(wt.path, "README.md"),
        "# Phase 1 Repo\nphase1-e2e-live-diff\n"
      );

      // 4. Open WorktreeDrawer -> inspect Git Diff, File Tree + preview, Approval Rules
      await page.locator("#toggle-worktree-btn").click();
      await expect(page.locator("#worktree-drawer")).toBeVisible();
      await expect(page.locator("#worktree-drawer")).toContainText(
        "+phase1-e2e-live-diff",
        { timeout: 10_000 }
      );

      await page.locator("#tab-worktree-files").click();
      const readmeBtn = page
        .locator("#worktree-drawer")
        .getByRole("button", { name: /README\.md/ });
      await expect(readmeBtn).toBeVisible({ timeout: 10_000 });
      await readmeBtn.click();
      await expect(page.locator("#worktree-drawer")).toContainText(
        "phase1-e2e-live-diff",
        { timeout: 10_000 }
      );

      await page.locator("#tab-approval-rules").click();
      await expect(page.locator("#worktree-drawer")).toContainText(
        "0 条记忆规则",
        { timeout: 10_000 }
      );

      expect(consoleErrors).toEqual([]);
    } finally {
      await stopServer(server);
      fs.rmSync(rootTmp, { recursive: true, force: true });
    }
  });

  test("Phase 2: PWA manifest/SW, RBAC Team Console + Viewer device-token login + Audit Log + Antigravity GUI bridge noVNC takeover", async ({
    page,
  }) => {
    const GUI_BRIDGE_BIN =
      process.env.OM_GUI_BRIDGE_BIN ??
      path.join(REPO_ROOT, "target/debug/om-gui-bridge");
    expect(fs.existsSync(SERVER_BIN)).toBe(true);
    expect(fs.existsSync(GUI_BRIDGE_BIN)).toBe(true);
    expect(fs.existsSync(path.join(STATIC_DIR, "index.html"))).toBe(true);

    const rootTmp = fs.mkdtempSync(path.join(os.tmpdir(), "om-phase2-e2e-"));
    const dataDir = path.join(rootTmp, "data");
    const guiProfiles = path.join(rootTmp, "gui-profiles");
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(guiProfiles, { recursive: true });

    const bridgePort = await findFreePort();
    const bridgeUrl = `http://127.0.0.1:${bridgePort}`;
    const bridge = spawn(
      GUI_BRIDGE_BIN,
      [
        "--bind",
        `127.0.0.1:${bridgePort}`,
        "--profile-root",
        guiProfiles,
        "--driver",
        "simulated",
        "--max-sessions",
        "2",
      ],
      {
        cwd: REPO_ROOT,
        stdio: ["ignore", "pipe", "pipe"],
      }
    );

    const port = await findFreePort();
    const baseUrl = `http://127.0.0.1:${port}`;
    const server = spawn(SERVER_BIN, [], {
      cwd: REPO_ROOT,
      env: {
        ...process.env,
        OM_BIND: `127.0.0.1:${port}`,
        OM_DATA_DIR: dataDir,
        OM_TOKEN: TOKEN,
        OM_ALLOW_DIRECT_SANDBOX: "1",
        OM_STATIC_DIR: STATIC_DIR,
        OM_GUI_BRIDGE_URL: bridgeUrl,
        RUST_LOG: "info",
      },
      stdio: ["ignore", "pipe", "pipe"],
    });

    const consoleErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      consoleErrors.push(err.message);
    });

    try {
      await waitForHealthz(bridgeUrl);
      await waitForHealthz(baseUrl);

      // 1. Verify PWA manifest and Service Worker are served cleanly
      const manifestRes = await fetch(`${baseUrl}/manifest.webmanifest`);
      expect(manifestRes.ok).toBe(true);
      const manifest = (await manifestRes.json()) as { short_name: string };
      expect(manifest.short_name).toBe("OpenMirasim");

      const swRes = await fetch(`${baseUrl}/sw.js`);
      expect(swRes.ok).toBe(true);
      expect(await swRes.text()).toContain("notificationclick");

      // 2. Owner logs in and sees OWNER role badge + Team Console button
      await page.goto(baseUrl);
      await page.locator("#server-url-input").fill(baseUrl);
      await page.locator("#access-token-input").fill(TOKEN);
      await page.locator("#connect-submit-btn").click();
      await expect(page.locator("#principal-role-badge")).toHaveText("OWNER", {
        timeout: 10_000,
      });

      // 3. Create an `antigravity-gui` session and verify message forwarding + noVNC takeover link
      await page.locator("#new-session-btn").click();
      await page.locator("#new-session-title").fill("Antigravity GUI 远程桥接");
      await page
        .locator("#new-session-harness")
        .selectOption("antigravity-gui");
      await page.locator("#new-session-cwd").fill(dataDir);
      await page.locator("#confirm-create-session-btn").click();

      await expect(page.locator("#open-remote-screen-btn")).toBeVisible({
        timeout: 10_000,
      });
      const takeoverHref = await page
        .locator("#open-remote-screen-btn")
        .getAttribute("href");
      expect(takeoverHref).toContain("/takeover/");
      const takeoverHtml = await (await fetch(takeoverHref!)).text();
      expect(takeoverHtml).toContain("Antigravity GUI 远程人工接管");

      await page.locator("#prompt-textarea").fill("请打开项目配置页");
      await page.locator("#send-prompt-btn").click();
      const guiReply = page.locator('[data-turn-kind="assistant"]').first();
      await expect(guiReply).toHaveAttribute("data-completed", "true", {
        timeout: 10_000,
      });
      await expect(guiReply).toContainText("请打开项目配置页");

      // 4. Open Team Console -> add a Viewer member -> issue `omt_...` device token -> check Audit Log
      await page.locator("#open-team-console-btn").click();
      await expect(page.locator("#team-console-modal")).toBeVisible();
      await page.locator("#add-member-name").fill("Alice Viewer");
      await page.locator("#add-member-role").selectOption("viewer");
      await page.locator("#confirm-add-member-btn").click();
      await expect(page.locator("#team-members-list")).toContainText(
        "Alice Viewer",
        { timeout: 10_000 }
      );

      await page.locator("#tab-team-tokens").click();
      await page.locator("#issue-token-label").fill("Alice Mobile PWA");
      await page.locator("#confirm-issue-token-btn").click();
      const secretEl = page.locator("#issued-token-secret");
      await expect(secretEl).toBeVisible({ timeout: 10_000 });
      const viewerSecret = (await secretEl.innerText()).trim();
      expect(viewerSecret.startsWith("omt_")).toBe(true);

      await page.locator("#tab-team-security").click();
      await expect(page.locator("#audit-log-list")).toContainText(
        "member.created",
        { timeout: 10_000 }
      );
      await expect(page.locator("#audit-log-list")).toContainText(
        "token.issued",
        { timeout: 10_000 }
      );

      // 5. Disconnect and log in as Alice Viewer with her `omt_...` device token -> read-only enforced
      await page.locator('#team-console-modal button[aria-label="关闭团队控制台"]').click();
      await page.locator("#disconnect-btn").click();
      await page.locator("#server-url-input").fill(baseUrl);
      await page.locator("#access-token-input").fill(viewerSecret);
      await page.locator("#connect-submit-btn").click();

      await expect(page.locator("#principal-role-badge")).toHaveText("VIEWER", {
        timeout: 10_000,
      });
      await expect(page.locator("#viewer-readonly-hint")).toBeVisible();
      await expect(page.locator("#viewer-composer-banner")).toBeVisible();
      await expect(page.locator("#new-session-btn")).toHaveCount(0);

      expect(consoleErrors).toEqual([]);
    } finally {
      await stopServer(server);
      await stopServer(bridge);
      fs.rmSync(rootTmp, { recursive: true, force: true });
    }
  });

  test("Phase 3: multi-server profiles, xterm.js binary /ws/pty, asciicast v2 recording & replay, and non-blocking /ws/events", async ({
    page,
  }) => {
    expect(fs.existsSync(SERVER_BIN)).toBe(true);
    expect(fs.existsSync(path.join(STATIC_DIR, "index.html"))).toBe(true);

    const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), "om-phase3-e2e-"));
    const port = await findFreePort();
    const baseUrl = `http://127.0.0.1:${port}`;
    const server = startServer(port, dataDir);

    const consoleErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      consoleErrors.push(err.message);
    });

    try {
      await waitForHealthz(baseUrl);
      await page.goto(baseUrl);

      // 1. Save a named server profile, reload, and switch via the profile chip
      await page.locator("#server-url-input").fill(baseUrl);
      await page.locator("#profile-name-input").fill("Team Linux Bare-Metal");
      await page.locator("#save-profile-btn").click();
      await expect(page.locator("#server-profiles-bar")).toContainText(
        "Team Linux Bare-Metal"
      );

      await page.reload();
      await expect(page.locator("#server-profiles-bar")).toContainText(
        "Team Linux Bare-Metal"
      );
      await page
        .locator("#server-profiles-bar .profile-chip-select")
        .first()
        .click();
      await expect(page.locator("#server-url-input")).toHaveValue(baseUrl);

      // 2. Connect & create a real session
      await page.locator("#access-token-input").fill(TOKEN);
      await page.locator("#connect-submit-btn").click();
      await expect(page.locator("#new-session-btn")).toBeVisible({
        timeout: 10_000,
      });

      await page.locator("#new-session-btn").click();
      await page.locator("#new-session-title").fill("Phase 3 PTY 终端验收");
      await page.locator("#new-session-harness").selectOption("mock");
      await page.locator("#new-session-cwd").fill(dataDir);
      await page.locator("#confirm-create-session-btn").click();

      await expect(page.locator("#active-session-title")).toHaveText(
        "Phase 3 PTY 终端验收",
        { timeout: 10_000 }
      );
      await expect(page.locator("#prompt-textarea")).toBeEnabled({
        timeout: 10_000,
      });

      const sessionsRes = await fetch(`${baseUrl}/api/v1/sessions`, {
        headers: { Authorization: `Bearer ${TOKEN}` },
      });
      const sessionsBody = (await sessionsRes.json()) as {
        sessions: Array<{ id: string }>;
      };
      const sid = sessionsBody.sessions[0].id;

      // 3. Switch to xterm.js PTY view and send a real shell command over /ws/pty
      await page.locator("#view-mode-terminal").click();
      await expect(page.locator("#pty-terminal-view")).toBeVisible();
      await expect(page.locator("#pty-status-chip")).toContainText("PTY 已连接", {
        timeout: 10_000,
      });

      const xtermInput = page.locator("#pty-terminal-view .xterm-helper-textarea");
      await xtermInput.focus();
      await page.keyboard.type("echo phase3-xterm-ok");
      await page.keyboard.press("Enter");

      // Poll .cast recording endpoint until the shell echoed our marker
      let castBody = "";
      const deadline = Date.now() + 10_000;
      while (Date.now() < deadline) {
        const castRes = await fetch(
          `${baseUrl}/api/v1/sessions/${sid}/pty/recording`,
          { headers: { Authorization: `Bearer ${TOKEN}` } }
        );
        if (castRes.ok) {
          expect(castRes.headers.get("content-type")).toContain(
            "application/x-asciicast"
          );
          castBody = await castRes.text();
          if (castBody.includes("phase3-xterm-ok")) break;
        }
        await new Promise((r) => setTimeout(r, 200));
      }
      expect(castBody).toContain("phase3-xterm-ok");
      const firstLine = JSON.parse(castBody.split("\n")[0]) as {
        version: number;
      };
      expect(firstLine.version).toBe(2);

      // 4. Replay the asciicast v2 recording inside xterm.js
      await page.locator("#replay-cast-btn").click();
      await expect(page.locator("#pty-status-note")).toContainText(
        "asciicast v2 回放完成",
        { timeout: 10_000 }
      );

      // 5. Switch back to Chat view -> /ws/events remains live and unblocked
      await page.locator("#view-mode-chat").click();
      await expect(page.locator("#prompt-textarea")).toBeEnabled({
        timeout: 10_000,
      });
      await page
        .locator("#prompt-textarea")
        .fill("PTY切换后事件流保持畅通");
      await page.locator("#send-prompt-btn").click();

      const assistant = page.locator('[data-turn-kind="assistant"]').first();
      await expect(assistant).toHaveAttribute("data-completed", "true", {
        timeout: 10_000,
      });
      await expect(assistant).toContainText(
        "mock echo: PTY切换后事件流保持畅通"
      );

      expect(consoleErrors).toEqual([]);
    } finally {
      await stopServer(server);
      fs.rmSync(dataDir, { recursive: true, force: true });
    }
  });

  test("Phase 4: Schedules trigger & runs, Goals loop, Session-to-Session Dispatch, and two-tier Space/Workspace MCP Hub & Skills lifecycle", async ({
    page,
  }) => {
    expect(fs.existsSync(SERVER_BIN)).toBe(true);
    expect(fs.existsSync(path.join(STATIC_DIR, "index.html"))).toBe(true);

    const { execFileSync } = await import("node:child_process");
    const rootTmp = fs.mkdtempSync(path.join(os.tmpdir(), "om-phase4-e2e-"));
    const dataDir = path.join(rootTmp, "data");
    const repoDir = path.join(rootTmp, "hub-repo");
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(repoDir, { recursive: true });

    const git = (args: string[]) =>
      execFileSync("git", args, { cwd: repoDir, stdio: "pipe" });
    git(["init", "-b", "main"]);
    git(["config", "user.email", "phase4-e2e@openmirasim.dev"]);
    git(["config", "user.name", "OpenMirasim Phase 4 E2E"]);
    fs.writeFileSync(path.join(repoDir, "README.md"), "# Phase 4 Hub Repo\n");
    git(["add", "README.md"]);
    git(["commit", "-m", "initial"]);

    const port = await findFreePort();
    const baseUrl = `http://127.0.0.1:${port}`;
    const server = startServer(port, dataDir);

    const consoleErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      consoleErrors.push(err.message);
    });

    try {
      await waitForHealthz(baseUrl);

      // Register a workspace + seed two mock sessions via REST so the UI loads immediately with rich state
      const wsRes = await fetch(`${baseUrl}/api/v1/workspaces`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${TOKEN}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ name: "hub-demo", repo_path: repoDir }),
      });
      expect(wsRes.status).toBe(201);

      for (const title of ["Phase4 主控会话", "Phase4 协同会话"]) {
        const sRes = await fetch(`${baseUrl}/api/v1/sessions`, {
          method: "POST",
          headers: {
            Authorization: `Bearer ${TOKEN}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({
            config: {
              harness_id: "mock",
              cwd: dataDir,
              sandbox: "direct",
              title,
            },
          }),
        });
        expect(sRes.status).toBe(201);
      }

      await page.goto(baseUrl);
      await page.locator("#server-url-input").fill(baseUrl);
      await page.locator("#access-token-input").fill(TOKEN);
      await page.locator("#connect-submit-btn").click();
      await expect(page.locator("#open-automation-console-btn")).toBeVisible({
        timeout: 10_000,
      });

      // 1. Open Automation Console -> Schedules create + manual trigger -> runs recorded
      await page.locator("#open-automation-console-btn").click();
      await expect(page.locator("#automation-console-modal")).toBeVisible();

      await page.locator("#sched-name-input").fill("每日构建巡检");
      await page.locator("#sched-interval-input").fill("3600");
      await page.locator("#sched-prompt-input").fill("检查最新构建状态");
      await page.locator("#confirm-create-schedule-btn").click();
      await expect(page.locator("#schedules-list")).toContainText("每日构建巡检", {
        timeout: 10_000,
      });

      await page.locator("[data-trigger-schedule]").first().click();
      await expect(page.locator("#schedule-runs-list")).toContainText(
        "delivered",
        { timeout: 10_000 }
      );

      // 2. Goals tab -> launch a Goal loop on the active session
      await page.locator("#tab-auto-goals").click();
      await page.locator("#goal-objective-input").fill("确保所有接口验收通过");
      await page.locator("#goal-max-turns-input").fill("2");
      await page.locator("#confirm-set-goal-btn").click();
      await expect(page.locator("#goals-list")).toContainText(
        "确保所有接口验收通过",
        { timeout: 10_000 }
      );

      // 3. Dispatches tab -> dispatch a prompt from active session to the peer session
      await page.locator("#tab-auto-dispatches").click();
      await page.locator("#dispatch-prompt-input").fill("请协同复核 PR 改动");
      await page.locator("#confirm-send-dispatch-btn").click();
      await expect(page.locator("#dispatches-list")).toContainText("depth 1", {
        timeout: 10_000,
      });

      await page
        .locator('#automation-console-modal button[aria-label="关闭自动化编排面板"]')
        .click();

      // 4. Open MCP & Skills Hub Console -> create Space default + Workspace override -> Probe
      await page.locator("#open-hub-console-btn").click();
      await expect(page.locator("#hub-console-modal")).toBeVisible();

      await page.locator("#mcp-name-input").fill("github");
      await page.locator("#mcp-scope-select").selectOption("space");
      await page.locator("#mcp-transport-select").selectOption("streamable_http");
      await page
        .locator("#mcp-url-input")
        .fill("https://mcp.example.com/github");
      await page.locator("#mcp-env-keys-input").fill("GITHUB_TOKEN");
      await page.locator("#confirm-create-mcp-btn").click();
      await expect(page.locator("#mcp-servers-list")).toContainText("SPACE", {
        timeout: 10_000,
      });

      await page.locator("#mcp-name-input").fill("github");
      await page.locator("#mcp-scope-select").selectOption("workspace");
      await page.locator("#mcp-transport-select").selectOption("stdio");
      await page.locator("#mcp-command-input").fill("/bin/sh");
      await page.locator("#mcp-args-input").fill("-c true");
      await page.locator("#mcp-env-keys-input").fill("REPO_GH_TOKEN");
      await page.locator("#confirm-create-mcp-btn").click();
      await expect(page.locator("#mcp-servers-list")).toContainText(
        "WS:hub-demo",
        { timeout: 10_000 }
      );

      await page.locator("[data-probe-mcp]").first().click();
      await expect(page.locator("[data-mcp-probe]").first()).toContainText(
        "就绪",
        { timeout: 10_000 }
      );

      // 5. Skills tab -> install draft Skill and transition lifecycle to active
      await page.locator("#tab-hub-skills").click();
      await page.locator("#skill-name-input").fill("rust-reviewer");
      await page.locator("#skill-version-input").fill("1.2.0");
      await page.locator("#skill-lifecycle-select").selectOption("draft");
      await page.locator("#skill-desc-input").fill("Rust 安全与架构审查");
      await page
        .locator("#skill-instructions-input")
        .fill("# Rust Reviewer\nCheck RBAC and error boundaries.");
      await page.locator("#confirm-create-skill-btn").click();
      await expect(page.locator("#skills-list")).toContainText("rust-reviewer", {
        timeout: 10_000,
      });

      await page
        .locator("[data-skill-lifecycle]")
        .first()
        .selectOption("active");
      await expect(page.locator("#skills-list")).toContainText("active", {
        timeout: 10_000,
      });

      // 6. Effective merged view shows Workspace override & generated mcpServers JSON
      await page.locator("#tab-hub-effective").click();
      await expect(page.locator("#effective-mcp-list")).toContainText(
        "覆盖 Space 默认",
        { timeout: 10_000 }
      );
      await expect(page.locator("#effective-skills-list")).toContainText(
        "rust-reviewer"
      );
      await expect(page.locator("#effective-mcp-json")).toContainText(
        '"mcpServers"'
      );

      // 7. Browser reload preserves persisted Hub & Skills state from hub-registry.json
      await page.reload();
      await page.locator("#open-hub-console-btn").click();
      await expect(page.locator("#mcp-servers-list")).toContainText(
        "WS:hub-demo",
        { timeout: 10_000 }
      );
      await page.locator("#tab-hub-skills").click();
      await expect(page.locator("#skills-list")).toContainText("rust-reviewer");

      expect(consoleErrors).toEqual([]);
    } finally {
      await stopServer(server);
      fs.rmSync(rootTmp, { recursive: true, force: true });
    }
  });
});


