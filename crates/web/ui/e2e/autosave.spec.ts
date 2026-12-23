// The save alert beside the connection notice (autosave spec § 2.6): while
// the server is lost, dismissed to the banner, and restored awaiting a
// reload, the save state and the alert's collapsed form hold, the order top
// down is banner, save alert, "Change not applied", and Export's POST is
// still held back by the change gate.
import { test, expect, type Page, type Route } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks, type Preset } from "./helpers/mock-api";
import AxeBuilder from "@axe-core/playwright";

/** `HEALTH_POLL_INTERVAL_MS` in src/hooks/useServerConnection.ts. */
const POLL_MS = 10_000;
const TITLE = "Not saved: refine cannot write the session file";
const FAILED = {
  state: "failed",
  path: "/scans/.inspectah-session-web.json",
  error: "Permission denied (os error 13)",
  retrying: false,
};

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");

/** The preset's view, as served with the failed save state. */
function failedView(file: string): string {
  const view = JSON.parse(fs.readFileSync(path.join(FIXTURES, file), "utf-8"));
  return JSON.stringify({ ...view, autosave: FAILED });
}

const BANNER = '[data-testid="server-connection-banner"]';
const ALERT = '[data-testid="autosave-alert"]';
const OP_FAILURE = '[data-testid="op-failure"]';

/** axe over the save alert and the toolbar: the fleet rows carry a known
 * violation of their own, so the scan is scoped to what this change adds. */
async function expectAccessibleAlert(page: Page) {
  const results = await new AxeBuilder({ page })
    .include(ALERT)
    .include(".inspectah-statsbar")
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
    .analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
}

const refuse = (route: Route) => route.abort("connectionrefused");

/**
 * Stop the server answering, and wait for the dialog that says so: an
 * Escape sent after the failed request but before the dialog does nothing.
 */
async function loseServer(page: Page) {
  await page.route("**/api/health", refuse);
  await Promise.all([
    page.waitForEvent("requestfailed", (r) => r.url().endsWith("/api/health")),
    page.clock.fastForward(POLL_MS),
  ]);
  await expect(
    page.getByRole("dialog", { name: /Lost connection to inspectah refine$/ }),
  ).toBeVisible();
}

async function restoreServer(page: Page) {
  await page.unroute("**/api/health", refuse);
  await page.clock.fastForward(POLL_MS);
}

/** Whether `a` comes before `b` in the document. */
async function precedes(page: Page, a: string, b: string): Promise<boolean> {
  return page.evaluate(
    ([sa, sb]) => {
      const ea = document.querySelector(sa);
      const eb = document.querySelector(sb);
      if (!ea || !eb) throw new Error(`missing ${ea ? sb : sa}`);
      return (ea.compareDocumentPosition(eb) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    },
    [a, b],
  );
}

for (const [mode, preset, route, file, url, change] of [
  [
    "single host",
    "single-host",
    "**/api/view",
    "single-host/view.json",
    "/",
    async (page: Page) => {
      await page
        .locator('[data-testid^="package-row-"] input[type="checkbox"]:checked')
        .first()
        .click({ force: true });
    },
  ],
  [
    "fleet",
    "aggregate-3",
    "**/api/aggregate/view",
    "aggregate/aggregate-view.json",
    "/#config",
    async (page: Page) => {
      await page.keyboard.press("Control+z");
    },
  ],
] as const) {
  test(`${mode}: the save alert holds through the connection notice`, async ({ page }) => {
    await page.clock.install();
    await applyMockApi(page, preset as Preset);
    const body = failedView(file);
    await page.route(route, (r) =>
      r.fulfill({ status: 200, contentType: "application/json", body }),
    );
    let exportsSent = 0;
    page.on("request", (r) => {
      if (r.url().endsWith("/api/tarball")) exportsSent += 1;
    });
    await page.goto(url);

    const toggle = page.getByRole("button", { name: TITLE });
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(page.locator(".inspectah-statsbar").getByText("Not saved")).toBeVisible();
    await expectAccessibleAlert(page);
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toBeFocused();
    await expectAccessibleAlert(page);

    // Lost: the dialog, then dismissed to the banner.
    await loseServer(page);
    await page.keyboard.press("Escape");
    await expect(page.locator(BANNER)).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(page.locator(".inspectah-statsbar").getByText("Not saved")).toBeVisible();

    // A refused change shows below the save alert.
    await change(page);
    await expect(page.locator(OP_FAILURE)).toContainText("Changes are paused");
    expect(await precedes(page, BANNER, ALERT)).toBe(true);
    expect(await precedes(page, ALERT, OP_FAILURE)).toBe(true);

    // Restored, awaiting a reload: the same, and Export is still held back.
    await restoreServer(page);
    await expect(page.locator(BANNER)).toContainText("Connection restored. Reload to continue.");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await page.locator(".inspectah-statsbar").getByRole("button", { name: "Export" }).click();
    const dialog = page.getByRole("dialog", { name: "Export tarball" });
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: /export/i }).first().click();
    await expect(dialog).toContainText("Changes are paused until the page is reloaded.");
    expect(exportsSent).toBe(0);

    await clearMocks(page);
  });
}
