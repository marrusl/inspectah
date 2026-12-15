// Back, Forward and reload move between the sections the operator visited.
// Section links are handled in place; the section is recorded in the URL's
// hash, with one history entry per section change.
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { expectNoAxeViolations, sidebarLink } from "./helpers/assertions";

/** The `data-testid` of the focused element, or "" when it has none. */
async function focusedTestId(page: Page): Promise<string> {
  return page.evaluate(() => document.activeElement?.getAttribute("data-testid") ?? "");
}

/** Whether keyboard focus is inside the element the locator names. */
async function focusIsInside(page: Page, selector: string): Promise<boolean> {
  return page.evaluate(
    (sel) => document.querySelector(sel)?.contains(document.activeElement) ?? false,
    selector,
  );
}

test.describe("Section history: single host", () => {
  const SIDEBAR = ".inspectah-layout__sidebar";
  const MAIN = ".inspectah-layout__main";

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function open(page: Page, url: string) {
    await page.goto(url);
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  }

  function heading(page: Page, name: string) {
    return page.locator(MAIN).getByRole("heading", { level: 2, name, exact: true });
  }

  test("Back and Forward return to visited sections, focus in the content", async ({ page }) => {
    await open(page, "/");
    await expect(page).toHaveURL(/#packages$/);
    const sidebar = page.locator(SIDEBAR);

    await sidebarLink(sidebar, "Configuration Files").click();
    await expect(heading(page, "Config Files")).toBeVisible();
    await expect(page).toHaveURL(/#config$/);
    await sidebarLink(sidebar, "Systemd units").click();
    await expect(heading(page, "Systemd units")).toBeVisible();
    await expect(page).toHaveURL(/#units$/);

    await page.goBack();
    await expect(page).toHaveURL(/#config$/);
    await expect(heading(page, "Config Files")).toBeVisible();
    await expect(sidebarLink(sidebar, "Configuration Files")).toHaveAttribute(
      "aria-current",
      "page",
    );
    // Where a sidebar click puts it: in the section's content.
    await expect.poll(() => focusIsInside(page, MAIN)).toBe(true);

    await page.goBack();
    await expect(page).toHaveURL(/#packages$/);
    await expect(heading(page, "Packages")).toBeVisible();

    await page.goForward();
    await expect(page).toHaveURL(/#config$/);
    await expect(heading(page, "Config Files")).toBeVisible();

    await expectNoAxeViolations(page);
  });

  test("a reload opens the section the URL names", async ({ page }) => {
    await open(page, "/");
    await sidebarLink(page.locator(SIDEBAR), "Systemd units").click();
    await expect(heading(page, "Systemd units")).toBeVisible();
    await page.reload();
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await expect(heading(page, "Systemd units")).toBeVisible();
  });

  test("a pasted #<section> URL opens that section", async ({ page }) => {
    await open(page, "/#users_groups");
    await expect(heading(page, "Users & Groups")).toBeVisible();
    await expect(sidebarLink(page.locator(SIDEBAR), "Users & Groups")).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  test("a URL naming no section opens Packages and leaves no entry to go back to", async ({
    page,
  }) => {
    await open(page, "/#no_such_section");
    await expect(heading(page, "Packages")).toBeVisible();
    await expect(page).toHaveURL(/#packages$/);
    await sidebarLink(page.locator(SIDEBAR), "Configuration Files").click();
    await expect(page).toHaveURL(/#config$/);
    await page.goBack();
    await expect(page).toHaveURL(/#packages$/);
    // The unknown URL was written over, not kept behind Packages.
    await page.goBack();
    await expect(page).not.toHaveURL(/no_such_section/);
  });

  test("Back and Forward to Packages put focus on its first row", async ({ page }) => {
    await open(page, "/");
    const sidebar = page.locator(SIDEBAR);
    await sidebarLink(sidebar, "Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await expect.poll(() => focusIsInside(page, MAIN)).toBe(true);

    await page.goBack();
    await expect(page).toHaveURL(/#packages$/);
    await expect.poll(() => focusedTestId(page)).toMatch(/^(group|package)-row-/);

    await page.goForward();
    await expect(page).toHaveURL(/#units$/);
    await page.goBack();
    await expect(page).toHaveURL(/#packages$/);
    await expect.poll(() => focusedTestId(page)).toMatch(/^(group|package)-row-/);
  });

  test("the configs section is kept in history and on reload", async ({ page }) => {
    // Global search opens `configs`, which /api/groups does not list.
    await open(page, "/#configs");
    await expect(page).toHaveURL(/#configs$/);
    await expect(heading(page, "Config Files")).toBeVisible();

    await sidebarLink(page.locator(SIDEBAR), "Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await page.goBack();
    await expect(page).toHaveURL(/#configs$/);
    await expect(heading(page, "Config Files")).toBeVisible();

    await page.reload();
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await expect(page).toHaveURL(/#configs$/);
    await expect(heading(page, "Config Files")).toBeVisible();
  });

  test("the compose section is kept in history and on reload", async ({ page }) => {
    await open(page, "/#compose");
    await expect(page).toHaveURL(/#compose$/);
    await expect(heading(page, "Compose")).toBeVisible();

    await sidebarLink(page.locator(SIDEBAR), "Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await page.goBack();
    await expect(page).toHaveURL(/#compose$/);
    await expect(heading(page, "Compose")).toBeVisible();

    await page.reload();
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await expect(page).toHaveURL(/#compose$/);
    await expect(heading(page, "Compose")).toBeVisible();
  });
});

test.describe("Section history: fleet", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function open(page: Page, url: string) {
    await page.goto(url);
    await expect(
      page.getByTestId("aggregate-app").locator(".inspectah-statsbar"),
    ).toBeVisible({ timeout: 10_000 });
  }

  test("Back and Forward return to visited sections, focus on the first row", async ({ page }) => {
    await open(page, "/");
    const sidebar = page.getByTestId("aggregate-sidebar");
    const link = (name: string) => sidebar.getByRole("link", { name: new RegExp(`^${name}( |$)`) });

    await link("Configuration Files").click();
    await expect(page).toHaveURL(/#config$/);
    await link("Systemd units").click();
    await expect(page).toHaveURL(/#units$/);

    await page.goBack();
    await expect(page).toHaveURL(/#config$/);
    await expect(link("Configuration Files")).toHaveAttribute("aria-current", "page");
    await expect.poll(() => focusIsInside(page, '[data-testid="aggregate-content"]')).toBe(true);

    await page.goForward();
    await expect(link("Systemd units")).toHaveAttribute("aria-current", "page");

    // The navigation this flow drives. The fleet units rows carry a known
    // aria-required-parent/children violation of their own, outside it.
    const results = await new AxeBuilder({ page })
      .include('[data-testid="aggregate-sidebar"]')
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .analyze();
    expect(results.violations.map((v) => v.id)).toEqual([]);
  });

  test("Back to Packages puts focus on its first package row", async ({ page }) => {
    await open(page, "/");
    const sidebar = page.getByTestId("aggregate-sidebar");
    const link = (name: string) => sidebar.getByRole("link", { name: new RegExp(`^${name}( |$)`) });

    await link("Configuration Files").click();
    await expect(page).toHaveURL(/#config$/);
    await page.goBack();
    await expect(page).toHaveURL(/#packages$/);
    await expect(link("Packages")).toHaveAttribute("aria-current", "page");
    await expect.poll(() => focusedTestId(page)).toMatch(/^(group|package)-row-/);

    await page.goForward();
    await expect(page).toHaveURL(/#config$/);
    await expect.poll(() => focusIsInside(page, '[data-testid="aggregate-content"]')).toBe(true);
  });

  test("a pasted #<section> URL opens that section", async ({ page }) => {
    await open(page, "/#system_tuning");
    await expect(
      page.getByTestId("aggregate-sidebar").getByRole("link", { name: /^System Tuning/ }),
    ).toHaveAttribute("aria-current", "page");
  });
});
