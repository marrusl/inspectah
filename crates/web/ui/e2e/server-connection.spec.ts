// The page keeps polling /api/health once loaded. When the server stops
// answering, a dialog covers the page; when it answers again, the dialog
// closes, focus returns, and the reconnect is announced.
import { test, expect, type Page, type Route } from "@playwright/test";
import { applyMockApi, clearMocks, type Preset } from "./helpers/mock-api";
import { expectNoAxeViolations } from "./helpers/assertions";

/** `HEALTH_POLL_INTERVAL_MS` in src/hooks/useServerConnection.ts. */
const POLL_MS = 10_000;

const refuse = (route: Route) => route.abort("connectionrefused");

async function open(page: Page, preset: Preset) {
  await page.clock.install();
  await applyMockApi(page, preset);
  await page.goto("/");
  await expect(page.locator(".inspectah-statsbar")).toBeVisible({ timeout: 10_000 });
}

function dialog(page: Page) {
  return page.getByRole("dialog", { name: /Lost connection to inspectah refine$/ });
}

test.describe("Server connection", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("single host: the dialog opens when the server stops answering and closes when it answers", async ({
    page,
  }) => {
    await open(page, "single-host");
    const link = page
      .locator(".inspectah-layout__sidebar")
      .getByRole("link", { name: /^Containers( |$)/ });
    await link.focus();

    await page.route("**/api/health", refuse);
    await page.clock.fastForward(POLL_MS);
    await expect(dialog(page)).toBeVisible();
    await expect(dialog(page).getByRole("button", { name: "Check now" })).toBeFocused();
    await expectNoAxeViolations(page);

    // Escape does not dismiss it, and a check that gets no answer keeps it.
    await page.keyboard.press("Escape");
    // Wait for the check's refused request, so its next poll is scheduled
    // before the clock moves on.
    await Promise.all([
      page.waitForEvent("requestfailed", (r) => r.url().endsWith("/api/health")),
      dialog(page).getByRole("button", { name: "Check now" }).click(),
    ]);
    await expect(dialog(page)).toBeVisible();

    await page.unroute("**/api/health", refuse);
    await page.clock.fastForward(POLL_MS);
    await expect(dialog(page)).toHaveCount(0);
    await expect(link).toBeFocused();
    await expect(page.getByTestId("server-connection-status")).toHaveText(
      "Reconnected to inspectah refine.",
    );
  });

  test("single host: Check now reconnects without waiting for the next poll", async ({ page }) => {
    await open(page, "single-host");
    await page.route("**/api/health", refuse);
    await page.clock.fastForward(POLL_MS);
    await expect(dialog(page)).toBeVisible();

    await page.unroute("**/api/health", refuse);
    await dialog(page).getByRole("button", { name: "Check now" }).click();
    await expect(dialog(page)).toHaveCount(0);
  });

  test("single host: no dialog while the server answers", async ({ page }) => {
    await open(page, "single-host");
    await page.clock.fastForward(POLL_MS);
    await page.clock.fastForward(POLL_MS);
    await expect(page.getByTestId("server-connection-status")).toHaveText("");
    await expect(dialog(page)).toHaveCount(0);
  });

  test("fleet: the dialog opens and closes the same way", async ({ page }) => {
    await open(page, "aggregate-3");
    await page.route("**/api/health", refuse);
    await page.clock.fastForward(POLL_MS);
    await expect(dialog(page)).toBeVisible();

    await page.unroute("**/api/health", refuse);
    await page.clock.fastForward(POLL_MS);
    await expect(dialog(page)).toHaveCount(0);
  });
});
