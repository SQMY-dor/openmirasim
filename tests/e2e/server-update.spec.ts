import { expect, test, type Page } from "@playwright/test";

declare global {
  interface Window {
    __OM_MOCK_UPDATE__?: unknown;
  }
}

async function openAppUpdateSettings(page: Page): Promise<void> {
  await page.goto("/");
  await expect(page.locator("#enter-demo-btn")).toBeVisible();
  await page.locator("#enter-demo-btn").click();
  await expect(page.locator("#open-settings-btn")).toBeVisible({
    timeout: 10_000,
  });
  await page.locator("#open-settings-btn").click();
  await expect(page.locator("#settings-modal")).toBeVisible();
  await page.locator("#settings-nav-app").click();
  await expect(page.locator("#settings-version-card")).toBeVisible();
}

test.describe("Settings -> 应用与更新 Server Update UI 3-State Verification", () => {
  test("displays up_to_date state cleanly without update action", async ({ page }) => {
    await page.addInitScript(() => {
      window.__OM_MOCK_UPDATE__ = {
        scenario: "up_to_date",
        currentVersion: "0.1.0-mock",
      };
    });

    await openAppUpdateSettings(page);

    const card = page.locator("#settings-version-card");
    await expect(card.locator("#check-server-update-btn")).toBeEnabled();
    await card.locator("#check-server-update-btn").click();

    await expect(card.locator("#server-update-chip")).toHaveText("已是最新");
    await expect(card.locator("#server-update-notice")).toBeVisible();
    await expect(card.locator("#server-update-error")).toHaveCount(0);
    await expect(card.locator("#apply-server-update-btn")).toHaveCount(0);
  });

  test("displays update_available state, RBAC blocker, and applies update to up_to_date", async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.__OM_MOCK_UPDATE__ = {
        scenario: "update_available",
        currentVersion: "0.1.0-mock",
        latestVersion: "0.1.20261217",
        latestTag: "v0.1.20261217",
        releaseUrl:
          "https://github.com/SQMY-dor/openmirasim/releases/tag/v0.1.20261217",
        releaseNotes: "每日自动化构建发布验证",
        canApply: true,
        healthzFailCount: 1,
      };
    });

    await openAppUpdateSettings(page);

    const card = page.locator("#settings-version-card");
    await card.locator("#check-server-update-btn").click();

    await expect(card.locator("#server-update-chip")).toContainText(
      "发现新版本 v0.1.20261217"
    );
    const releaseLink = card.locator(
      'a[href="https://github.com/SQMY-dor/openmirasim/releases/tag/v0.1.20261217"]'
    );
    await expect(releaseLink).toBeVisible();
    await expect(releaseLink).toHaveAttribute("rel", /noopener/);

    const applyBtn = card.locator("#apply-server-update-btn");
    await expect(applyBtn).toBeEnabled();
    await applyBtn.click();

    await expect(card.locator("#server-update-chip")).toHaveText("已是最新", {
      timeout: 10_000,
    });
    await expect(card.locator("#server-update-notice")).toBeVisible();
    await expect(card).toContainText("0.1.20261217");

    // Non-Owner / blocked state keeps update button disabled and shows reason
    await page.evaluate(() => {
      window.__OM_MOCK_UPDATE__ = {
        scenario: "update_available",
        currentVersion: "0.1.0-mock",
        latestVersion: "0.2.0",
        latestTag: "v0.2.0",
        canApply: false,
        blockerReason: "仅空间所有者（Owner）可执行服务端更新",
      };
    });
    await card.locator("#check-server-update-btn").click();
    await expect(card.locator("#server-update-chip")).toContainText(
      "发现新版本 v0.2.0"
    );
    await expect(card.locator("#apply-server-update-btn")).toBeDisabled();
    await expect(card).toContainText("仅空间所有者（Owner）可执行服务端更新");
  });

  test("displays accurate status chips and error alerts on check and apply failures", async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.__OM_MOCK_UPDATE__ = {
        scenario: "check_error",
        checkError: "GitHub API 请求受限（速率限制）",
      };
    });

    await openAppUpdateSettings(page);

    const card = page.locator("#settings-version-card");
    await card.locator("#check-server-update-btn").click();

    await expect(card.locator("#server-update-chip")).toHaveText("检查失败");
    const errBanner = card.locator("#server-update-error");
    await expect(errBanner).toBeVisible();
    await expect(errBanner).toHaveAttribute("role", "alert");
    await expect(errBanner).toContainText("GitHub API 请求受限（速率限制）");

    // Switch to available update that fails during apply (e.g. SHA-256 verification error)
    await page.evaluate(() => {
      window.__OM_MOCK_UPDATE__ = {
        scenario: "update_available",
        currentVersion: "0.1.0-mock",
        latestVersion: "0.1.20261218",
        latestTag: "v0.1.20261218",
        canApply: true,
        applyError: "更新包 SHA-256 校验失败，已回滚并保留当前版本",
      };
    });

    await card.locator("#check-server-update-btn").click();
    await expect(card.locator("#server-update-chip")).toContainText(
      "发现新版本 v0.1.20261218"
    );
    await card.locator("#apply-server-update-btn").click();

    await expect(card.locator("#server-update-chip")).toHaveText("更新失败");
    await expect(errBanner).toBeVisible();
    await expect(errBanner).toContainText("SHA-256 校验失败");
  });
});
