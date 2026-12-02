import { expect, test } from "@playwright/test";

test("the first worker is available for push before its offline shell recovers", async ({ context, page }) => {
  // One asset is still unavailable during a partial deployment.
  await context.route("**/icons/icon.svg", route => route.fulfill({ status: 503, body: "" }));
  await page.goto("/");
  await expect(page.locator("#connect-heading")).toHaveText("OpenMirasim");
  await expect.poll(() => page.evaluate(() => navigator.serviceWorker.controller?.state)).toBe("activated");
  expect(await page.evaluate(async () => Boolean(await caches.match("/")))).toBe(false);

  const canSubscribe = await page.evaluate(async () => {
    const registration = await navigator.serviceWorker.ready;
    return registration.active?.state === "activated" && await registration.pushManager.getSubscription() === null;
  });
  expect(canSubscribe).toBe(true);

  await context.unroute("**/icons/icon.svg");
  await page.reload();
  await expect.poll(() => page.evaluate(async () => Boolean(await caches.match("/")))).toBe(true);
  const network = await context.newCDPSession(page);
  await network.send("Network.enable");
  await network.send("Network.clearBrowserCache");
  await network.send("Network.setCacheDisabled", { cacheDisabled: true });
  await context.setOffline(true);
  await page.reload();
  await expect(page.locator("#connect-heading")).toHaveText("OpenMirasim");
});
