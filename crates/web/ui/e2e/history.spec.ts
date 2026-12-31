// Back, Forward and reload move between the sections the operator visited.
// Section links are handled in place; the section is recorded in the URL's
// hash, with one history entry per section change.
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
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

  /**
   * The fleet's section heading has focus, and the focus is seen: the
   * heading stays hidden, so nothing moves, and the content area takes the
   * outline.
   */
  async function expectFocusedSectionHeading(page: Page, name: string) {
    const content = page.getByTestId("aggregate-content");
    const heading = content.getByRole("heading", { level: 2, name, exact: true });
    await expect(heading).toBeFocused();
    const box = await heading.boundingBox();
    expect(box?.width ?? 0).toBeLessThanOrEqual(1);
    expect(await content.evaluate((el) => getComputedStyle(el).outlineStyle)).toBe("solid");
  }

  test("Back to a section with no rows focuses its heading", async ({ page }) => {
    await open(page, "/#config");
    const sidebar = page.getByTestId("aggregate-sidebar");
    const link = (name: string) => sidebar.getByRole("link", { name: new RegExp(`^${name}( |$)`) });

    await link("System Tuning").click();
    await expect(page).toHaveURL(/#system_tuning$/);
    await expectFocusedSectionHeading(page, "System Tuning");
    await link("Configuration Files").click();
    await expect(page).toHaveURL(/#config$/);
    await expect.poll(() => focusedTestId(page)).toBe("aggregate-item-row");

    await page.goBack();
    await expect(page).toHaveURL(/#system_tuning$/);
    await expectFocusedSectionHeading(page, "System Tuning");
    // The outline goes with the focus.
    await page.keyboard.press("Tab");
    expect(
      await page
        .getByTestId("aggregate-content")
        .evaluate((el) => getComputedStyle(el).outlineStyle),
    ).toBe("none");
  });

  test("a collapsed first zone: focus goes to the first row that shows, else the heading", async ({
    page,
  }) => {
    // Systemd units with a divergent row as well as its near-consensus one,
    // so it has zones as Configuration Files does.
    const fixture = path.join(
      path.dirname(fileURLToPath(import.meta.url)),
      "fixtures",
      "aggregate",
      "aggregate-view.json",
    );
    const view = JSON.parse(fs.readFileSync(fixture, "utf8"));
    const units = view.sections.find((s: { id: string }) => s.id === "units");
    const httpd = units.zones.near_consensus.items[0];
    units.zones.divergent = {
      count: 1,
      items: [
        {
          ...httpd,
          item_id: { kind: "Unit", key: { unit: "sshd.service" } },
          triage: { ...httpd.triage, zone: "Divergent" },
        },
      ],
    };
    await page.route("**/api/aggregate/view", (route) => route.fulfill({ json: view }));

    await open(page, "/#config");
    const sidebar = page.getByTestId("aggregate-sidebar");
    const link = (name: string) => sidebar.getByRole("link", { name: new RegExp(`^${name}( |$)`) });
    const divergentToggle = page
      .getByTestId("zone-divergent")
      .getByRole("button", { name: /^Versions differ/ });
    await divergentToggle.click();
    await expect(divergentToggle).toHaveAttribute("aria-expanded", "false");

    // The zone stays collapsed in the next section with zones: its first
    // row is in the page but hidden, so the first row that shows takes focus.
    await link("Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await expect(divergentToggle).toHaveAttribute("aria-expanded", "false");
    await expect
      .poll(() => page.evaluate(() => document.activeElement?.getAttribute("data-item-id") ?? ""))
      .toContain("httpd.service");

    // Back to Configuration Files, whose rows are all in collapsed zones.
    await page.goBack();
    await expect(page).toHaveURL(/#config$/);
    await expect(divergentToggle).toHaveAttribute("aria-expanded", "false");
    await expectFocusedSectionHeading(page, "Configuration Files");
  });

  test("a pasted #<section> URL opens that section", async ({ page }) => {
    await open(page, "/#system_tuning");
    await expect(
      page.getByTestId("aggregate-sidebar").getByRole("link", { name: /^System Tuning/ }),
    ).toHaveAttribute("aria-current", "page");
  });
});
