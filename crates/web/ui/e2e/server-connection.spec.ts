// The page keeps polling /api/health once loaded. When the server stops
// answering, a dialog covers the page; Close or Escape turn it into a
// warning banner, and changes are paused throughout. When the server
// answers again the page asks for a reload, and changes stay paused until
// the operator reloads.
import { test, expect, type Page, type Route } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks, type Preset } from "./helpers/mock-api";
import { expectNoAxeViolations, sidebarLink } from "./helpers/assertions";

/** `HEALTH_POLL_INTERVAL_MS` in src/hooks/useServerConnection.ts. */
const POLL_MS = 10_000;
/** `HEALTH_CHECK_TIMEOUT_MS` in src/hooks/useServerConnection.ts. */
const TIMEOUT_MS = 5_000;
const SIDEBAR = ".inspectah-layout__sidebar";
const MAIN = ".inspectah-layout__main";

const refuse = (route: Route) => route.abort("connectionrefused");

async function open(page: Page, preset: Preset, url = "/") {
  await page.clock.install();
  await applyMockApi(page, preset);
  await page.goto(url);
  await expect(page.locator(".inspectah-statsbar")).toBeVisible({ timeout: 10_000 });
}

/**
 * Stop the server answering, and wait for the dialog that says so. The
 * failed request alone is too early: the browser reports it before the page
 * has opened the dialog, and an Escape sent in between does nothing.
 */
async function loseServer(page: Page) {
  await page.route("**/api/health", refuse);
  await Promise.all([
    page.waitForEvent("requestfailed", (r) => r.url().endsWith("/api/health")),
    page.clock.fastForward(POLL_MS),
  ]);
  await expect(lostDialog(page)).toBeVisible();
}

async function restoreServer(page: Page) {
  await page.unroute("**/api/health", refuse);
  await page.clock.fastForward(POLL_MS);
}

const lostDialog = (page: Page) =>
  page.getByRole("dialog", { name: /Lost connection to inspectah refine$/ });
const restoredDialog = (page: Page) =>
  page.getByRole("dialog", { name: /Connection restored$/ });
const banner = (page: Page) => page.getByTestId("server-connection-banner");

/** Whether focus is inside the element the selector names. */
async function focusIsInside(page: Page, selector: string): Promise<boolean> {
  return page.evaluate(
    (sel) => document.querySelector(sel)?.contains(document.activeElement) ?? false,
    selector,
  );
}

const LOST_DIALOG = '[role="dialog"][aria-labelledby="server-connection-title"]';
const EXPORT_DIALOG = '[role="dialog"][aria-label="Export tarball"]';

/** Whether the element the selector names sits under `aria-hidden="true"`. */
async function hiddenFromScreenReaders(page: Page, selector: string): Promise<boolean> {
  return page.evaluate((sel) => {
    const el = document.querySelector(sel);
    if (el === null) throw new Error(`nothing matches ${sel}`);
    return el.closest('[aria-hidden="true"]') !== null;
  }, selector);
}

/** Count the requests to `/api/op` the page sends from now on. */
function countOps(page: Page): () => number {
  let sent = 0;
  page.on("request", (r) => {
    if (r.url().endsWith("/api/op")) sent += 1;
  });
  return () => sent;
}

/** Try to exclude the first included package. */
async function tryAChange(page: Page) {
  const toggle = page
    .locator('[data-testid^="package-row-"] input[type="checkbox"]:checked')
    .first();
  await toggle.click({ force: true });
}

test.describe("Server connection", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("single host: the dialog keeps focus, and Escape turns it into a banner", async ({ page }) => {
    await open(page, "single-host");
    const link = sidebarLink(page.locator(SIDEBAR), "Containers");
    await link.focus();

    await loseServer(page);
    const dialog = lostDialog(page);
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("button", { name: "Check now" })).toBeFocused();
    await expectNoAxeViolations(page);

    // Tab and Shift+Tab stay inside the dialog.
    for (const key of ["Tab", "Tab", "Shift+Tab", "Shift+Tab", "Shift+Tab"]) {
      await page.keyboard.press(key);
      expect(await focusIsInside(page, '[role="dialog"]')).toBe(true);
    }

    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(banner(page)).toBeVisible();
    await expect(banner(page)).toContainText("Lost connection to inspectah refine");
    await expect(banner(page)).toContainText("Changes are paused");
    // Focus is back where it was, the page is no longer hidden from screen
    // readers, and Tab and Shift+Tab move through the page.
    await expect(link).toBeFocused();
    await expect(page.locator("#root")).not.toHaveAttribute("aria-hidden", "true");
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => document.activeElement !== document.body)).toBe(true);
    await page.keyboard.press("Shift+Tab");
    await expect(link).toBeFocused();
    await expectNoAxeViolations(page);

    // Another failed poll in the same outage does not open it again.
    await Promise.all([
      page.waitForEvent("requestfailed", (r) => r.url().endsWith("/api/health")),
      page.clock.fastForward(POLL_MS),
    ]);
    await expect(dialog).toHaveCount(0);
    await expect(banner(page)).toBeVisible();
  });

  test("single host: Close turns the dialog into the banner, whose Check now says when nothing answers", async ({
    page,
  }) => {
    await open(page, "single-host");
    await loseServer(page);
    await lostDialog(page).getByRole("button", { name: /close/i }).click();
    await expect(lostDialog(page)).toHaveCount(0);

    await Promise.all([
      page.waitForEvent("requestfailed", (r) => r.url().endsWith("/api/health")),
      banner(page).getByRole("button", { name: "Check now" }).click(),
    ]);
    await expect(page.getByTestId("server-connection-status-banner")).toHaveText(
      "Still no answer from the refine server.",
    );
  });

  test("single host: a manual check that fails is said in the dialog", async ({ page }) => {
    await open(page, "single-host");
    await loseServer(page);
    await Promise.all([
      page.waitForEvent("requestfailed", (r) => r.url().endsWith("/api/health")),
      lostDialog(page).getByRole("button", { name: "Check now" }).click(),
    ]);
    await expect(page.getByTestId("server-connection-status-dialog")).toHaveText(
      "Still no answer from the refine server.",
    );
    await expect(lostDialog(page)).toBeVisible();
  });

  test("single host: a server that never answers counts as lost", async ({ page }) => {
    await open(page, "single-host");
    // Accept the request and never answer it.
    const held: Route[] = [];
    const hold = (route: Route) => {
      held.push(route);
    };
    await page.route("**/api/health", hold);
    await page.clock.fastForward(POLL_MS);
    await expect.poll(() => held.length).toBe(1);
    await expect(lostDialog(page)).toHaveCount(0);
    await page.clock.fastForward(TIMEOUT_MS);
    await expect(lostDialog(page)).toBeVisible();

    // Let the held request go, so the mocks can be cleared.
    await page.unroute("**/api/health", hold);
    for (const route of held) {
      await route.abort().catch(() => {
        // The page already aborted it at its deadline.
      });
    }
  });

  test("single host: no change is sent while the server is lost", async ({ page }) => {
    await open(page, "single-host");
    const ops = countOps(page);
    await loseServer(page);
    await page.keyboard.press("Escape");
    await expect(banner(page)).toBeVisible();

    // The findings stay readable, and a change is refused on the page.
    await expect(page.locator('[data-testid^="package-row-"]').first()).toBeVisible();
    await tryAChange(page);
    await expect(page.getByTestId("op-failure")).toContainText(
      "Changes are paused while the refine server is not answering.",
    );
    expect(ops()).toBe(0);
  });

  test("single host: when the server answers again, the page asks for a reload and keeps changes paused", async ({
    page,
  }) => {
    await open(page, "single-host");
    const sidebar = page.locator(SIDEBAR);
    await sidebarLink(sidebar, "Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await sidebarLink(sidebar, "Packages").click();
    await expect(page).toHaveURL(/#packages$/);
    const ops = countOps(page);

    await loseServer(page);
    const check = lostDialog(page).getByRole("button", { name: "Check now" });
    await expect(check).toBeFocused();
    await restoreServer(page);

    const dialog = restoredDialog(page);
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText("Connection restored. Reload to continue.");
    await expect(page.getByTestId("server-connection-status-dialog")).toHaveText(
      "Connection restored. Reload to continue.",
    );
    // Check now became Reload in place, so focus stayed on it.
    await expect(dialog.getByRole("button", { name: "Reload" })).toBeFocused();
    await expectNoAxeViolations(page);

    // Dismissed, the banner keeps the prompt, and changes stay paused.
    await page.keyboard.press("Escape");
    await expect(banner(page)).toContainText("Connection restored. Reload to continue.");
    await expectNoAxeViolations(page);
    await tryAChange(page);
    await expect(page.getByTestId("op-failure")).toContainText(
      "Changes are paused until the page is reloaded.",
    );
    expect(ops()).toBe(0);

    // Back to Systemd units, then Reload: the same section opens again,
    // with no banner, and changes are sent again.
    await page.goBack();
    await expect(page).toHaveURL(/#units$/);
    await Promise.all([
      page.waitForEvent("load"),
      banner(page).getByRole("button", { name: "Reload" }).click(),
    ]);
    await expect(page.locator(".inspectah-statsbar")).toBeVisible({ timeout: 10_000 });
    await expect(page).toHaveURL(/#units$/);
    await expect(
      page.locator(MAIN).getByRole("heading", { level: 2, name: "Systemd units", exact: true }),
    ).toBeVisible();
    await expect(banner(page)).toHaveCount(0);
  });

  test("single host: Back during an outage keeps focus in the dialog, and Escape focuses the new section", async ({
    page,
  }) => {
    await open(page, "single-host");
    const sidebar = page.locator(SIDEBAR);
    await sidebarLink(sidebar, "Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await expect.poll(() => focusIsInside(page, MAIN)).toBe(true);

    await loseServer(page);
    await expect(lostDialog(page).getByRole("button", { name: "Check now" })).toBeFocused();
    await page.goBack();
    await expect(page).toHaveURL(/#packages$/);
    // The section changed behind the dialog; focus did not leave it.
    await page.clock.runFor(100);
    expect(await focusIsInside(page, '[role="dialog"]')).toBe(true);

    // The row focus would return to has gone with its section: the new
    // section's first row takes it.
    await page.keyboard.press("Escape");
    await expect(lostDialog(page)).toHaveCount(0);
    await expect
      .poll(() => page.evaluate(() => document.activeElement?.getAttribute("data-testid") ?? ""))
      .toMatch(/^(group|package)-row-/);
  });

  // An outage while another dialog is open: the notice is the one dialog a
  // screen reader reaches, and dismissing it gives the dialog underneath
  // back with the page still hidden, until that dialog closes too.
  for (const [mode, preset, url] of [
    ["single host", "single-host", "/"],
    ["fleet", "aggregate-3", "/#config"],
  ] as const) {
    for (const how of ["Escape", "Close"] as const) {
      test(`${mode}: over the Export dialog, ${how} leaves that dialog reachable and the page hidden`, async ({
        page,
      }) => {
        await open(page, preset, url);
        const exportDialog = page.getByRole("dialog", { name: "Export tarball" });
        await page.locator(".inspectah-statsbar").getByRole("button", { name: "Export" }).click();
        await expect(exportDialog).toBeVisible();
        const close = exportDialog.getByRole("button", { name: /close/i });
        await close.focus();

        await loseServer(page);
        const notice = lostDialog(page);
        await expect(notice).toBeVisible();
        await expect(notice.getByRole("button", { name: "Check now" })).toBeFocused();
        expect(await hiddenFromScreenReaders(page, LOST_DIALOG)).toBe(false);
        expect(await hiddenFromScreenReaders(page, EXPORT_DIALOG)).toBe(true);
        expect(await hiddenFromScreenReaders(page, "#root")).toBe(true);
        for (const key of ["Tab", "Tab", "Shift+Tab", "Shift+Tab", "Shift+Tab"]) {
          await page.keyboard.press(key);
          expect(await focusIsInside(page, LOST_DIALOG)).toBe(true);
        }

        if (how === "Escape") {
          await page.keyboard.press("Escape");
        } else {
          await notice.getByRole("button", { name: /close/i }).click();
        }
        await expect(notice).toHaveCount(0);
        await expect(exportDialog).toBeVisible();
        await expect(close).toBeFocused();
        expect(await hiddenFromScreenReaders(page, EXPORT_DIALOG)).toBe(false);
        expect(await hiddenFromScreenReaders(page, "#root")).toBe(true);
        for (const key of ["Tab", "Shift+Tab", "Shift+Tab"]) {
          await page.keyboard.press(key);
          expect(await focusIsInside(page, EXPORT_DIALOG)).toBe(true);
        }

        // Closing the Export dialog gives the page back.
        await page.keyboard.press("Escape");
        await expect(exportDialog).toHaveCount(0);
        expect(await hiddenFromScreenReaders(page, "#root")).toBe(false);
        await expect(banner(page)).toBeVisible();
      });
    }
  }

  test("fleet: Back during an outage to a section with no rows, then Escape, focuses its heading", async ({
    page,
  }) => {
    await open(page, "aggregate-3", "/#system_tuning");
    await page
      .getByTestId("aggregate-sidebar")
      .getByRole("link", { name: /^Configuration Files/ })
      .click();
    await expect(page).toHaveURL(/#config$/);
    await expect
      .poll(() => page.evaluate(() => document.activeElement?.getAttribute("data-testid") ?? ""))
      .toBe("aggregate-item-row");

    await loseServer(page);
    await expect(lostDialog(page).getByRole("button", { name: "Check now" })).toBeFocused();
    await page.goBack();
    await expect(page).toHaveURL(/#system_tuning$/);
    await page.clock.runFor(100);
    expect(await focusIsInside(page, LOST_DIALOG)).toBe(true);

    // The row focus would return to went with its section, and the new
    // section has no row: its heading takes focus.
    await page.keyboard.press("Escape");
    await expect(lostDialog(page)).toHaveCount(0);
    await expect(
      page
        .getByTestId("aggregate-content")
        .getByRole("heading", { level: 2, name: "System Tuning", exact: true }),
    ).toBeFocused();
  });

  for (const [name, opensLast, lands] of [
    ["takes the first row that shows", true, "/etc/sysconfig/network"],
    ["with every row in a closed group, takes the heading", false, null],
  ] as const) {
    test(`fleet: focus that has nowhere to return to ${name}`, async ({ page }) => {
      await open(page, "aggregate-3", "/#config");
      const content = page.getByTestId("aggregate-content");
      const group = (label: RegExp) => content.getByRole("button", { name: label });
      await group(/^Versions differ/).click();
      await expect(group(/^Versions differ/)).toHaveAttribute("aria-expanded", "false");
      if (opensLast) await group(/^Same on every host/).click();
      await expect(group(/^Same on every host/)).toHaveAttribute(
        "aria-expanded",
        String(opensLast),
      );

      // Focus is on the body when the dialog opens, so its close leaves
      // focus to the section, whose first row is in the page but hidden.
      await page.evaluate(() => (document.activeElement as HTMLElement).blur());
      await loseServer(page);
      await page.keyboard.press("Escape");
      await expect(lostDialog(page)).toHaveCount(0);
      await page.clock.runFor(100);
      await expect(content.getByTestId("aggregate-item-row").first()).toBeHidden();
      if (lands === null) {
        await expect(
          content.getByRole("heading", { level: 2, name: "Configuration Files", exact: true }),
        ).toBeFocused();
      } else {
        await expect(
          content.getByTestId("aggregate-item-row").filter({ hasText: lands }),
        ).toBeFocused();
      }
    });
  }

  test("fleet: the dialog, the banner and the reload prompt work the same way", async ({ page }) => {
    await open(page, "aggregate-3", "/#config");
    await loseServer(page);
    await expect(lostDialog(page)).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(lostDialog(page)).toHaveCount(0);
    await expect(banner(page)).toBeVisible();
    // Scoped to the banner and the sidebar: the fleet item rows carry a
    // known aria-required-parent/children violation of their own.
    const results = await new AxeBuilder({ page })
      .include('[data-testid="server-connection-banner"]')
      .include('[data-testid="aggregate-sidebar"]')
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .analyze();
    expect(results.violations.map((v) => v.id)).toEqual([]);

    await restoreServer(page);
    await expect(banner(page)).toContainText("Connection restored. Reload to continue.");
    await expect(page.getByTestId("server-connection-status-banner")).toHaveText(
      "Connection restored. Reload to continue.",
    );
    // Polled: the banner's colours change with a transition when it turns
    // from warning to info, and a check mid-transition reads a mixed colour.
    await expect
      .poll(async () => {
        const results = await new AxeBuilder({ page })
          .include('[data-testid="server-connection-banner"]')
          .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
          .analyze();
        return results.violations.map((v) => v.id);
      })
      .toEqual([]);
    await Promise.all([
      page.waitForEvent("load"),
      banner(page).getByRole("button", { name: "Reload" }).click(),
    ]);
    await expect(page).toHaveURL(/#config$/);
    await expect(
      page.getByTestId("aggregate-sidebar").getByRole("link", { name: /^Configuration Files/ }),
    ).toHaveAttribute("aria-current", "page");
    await expect(banner(page)).toHaveCount(0);
  });
});
