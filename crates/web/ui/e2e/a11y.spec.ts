import { test, expect, type Page } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { expectNoAxeViolations } from "./helpers/assertions";

// Server recordings (crates/web/tests/system_tuning_fixtures_test.rs).
const RECORDED = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "src",
  "__tests__",
  "fixtures",
  "system-tuning",
);

function recorded(name: string): string {
  return fs.readFileSync(path.join(RECORDED, `${name}.json`), "utf-8");
}

test.describe("Accessibility", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  // Known pre-existing violation: aria-sort on <button> in SortHeader
  // component (only valid on <th>/<td>/columnheader roles). The attribute
  // is correctly on the columnheader wrapper but redundantly on the button.
  // Exclude aria-allowed-attr until the component is fixed.
  const AXE_EXCLUDE_RULES = ["aria-allowed-attr"];

  test("single-host axe scan has no critical or serious violations", async ({
    page,
  }) => {
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });

  test("aggregate axe scan has no critical or serious violations", async ({
    page,
  }) => {
    await clearMocks(page);
    await applyMockApi(page, "aggregate-3");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });

  test("sidebar navigation is keyboard accessible", async ({ page }) => {
    await page.goto("/");
    await expect(page.locator(".inspectah-layout__sidebar")).toBeVisible();

    // Sidebar should use nav element
    const nav = page.locator(
      ".inspectah-layout__sidebar nav.inspectah-sidebar",
    );
    await expect(nav).toBeVisible();

    // Nav items should be focusable (PF NavItem renders as <a> or <button>)
    const navLinks = nav.locator("a");
    const navButtons = nav.locator("button");
    const linkCount = await navLinks.count();
    const buttonCount = await navButtons.count();
    expect(linkCount + buttonCount).toBeGreaterThan(0);
  });

  test("stats bar buttons have accessible names", async ({ page }) => {
    await page.goto("/");
    const statsBar = page.locator(".inspectah-statsbar");
    await expect(statsBar).toBeVisible();

    // Undo and redo buttons should have accessible labels
    const undoBtn = statsBar.getByRole("button", { name: /undo/i });
    const redoBtn = statsBar.getByRole("button", { name: /redo/i });
    await expect(undoBtn).toBeVisible();
    await expect(redoBtn).toBeVisible();
  });

  test("hamburger button has aria attributes at mobile viewport", async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1023, height: 768 });
    await page.goto("/");

    const hamburger = page.locator(".inspectah-hamburger");
    await expect(hamburger).toBeVisible();

    // Should have aria-label
    await expect(hamburger).toHaveAttribute("aria-label", /navigation/i);

    // Should have aria-expanded
    await expect(hamburger).toHaveAttribute("aria-expanded", "false");

    // After click, aria-expanded should be true
    await hamburger.click();
    await expect(hamburger).toHaveAttribute("aria-expanded", "true");
  });
});

/**
 * The shared disposition control (convergence spec § 9.3 item 2) in every
 * state, on the `row-families` recording: one row of each single-host
 * family, served as the real router answered.
 */
test.describe("Accessibility: the disposition control", () => {
  const AXE_EXCLUDE_RULES = ["aria-allowed-attr"];

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host", {});
    for (const [route, file] of [
      ["**/api/health", "row-families.health"],
      ["**/api/groups", "row-families.groups"],
      ["**/api/view", "row-families.view"],
      ["**/api/snapshot/sections", "row-families.sections"],
    ] as const) {
      const body = recorded(file);
      await page.route(route, (r) =>
        r.fulfill({ status: 200, contentType: "application/json", body }),
      );
    }
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  /**
   * No critical or serious violation inside `selectors`: the control's
   * rows and the dialog. Scoped, so a finding elsewhere on the page is
   * that page's test's to report.
   */
  async function expectControlClean(page: Page, selectors: string[]) {
    let builder = new AxeBuilder({ page })
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .disableRules(AXE_EXCLUDE_RULES);
    for (const selector of selectors) builder = builder.include(selector);
    const results = await builder.analyze();
    const blocking = results.violations.filter(
      (v) => v.impact === "critical" || v.impact === "serious",
    );
    expect(
      blocking.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`),
    ).toEqual([]);
  }

  async function open(page: Page, section: RegExp) {
    await page
      .getByRole("navigation", { name: "Sections" })
      .getByRole("link", { name: section })
      .click();
  }

  test("a warn package's reason and its confirmation", async ({ page }) => {
    await open(page, /^Packages /);
    const row = page.getByTestId("package-row-localtool.x86_64");
    await expect(row.getByTestId("disposition-reason-label")).toHaveText(
      "Unknown provenance",
    );
    // Scoped to the row's left column, which holds the control: the row's
    // third-party repo text fails colour contrast on main as well, apart
    // from this control.
    await expectControlClean(page, [
      '[data-testid="package-row-localtool.x86_64"] > [data-testid="left-column"]',
    ]);

    await row.getByRole("checkbox", { name: "localtool.x86_64" }).click();
    const dialog = page.getByRole("dialog", {
      name: "Include a package with no repo source?",
    });
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await expectControlClean(page, ['[role="dialog"]']);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await expect(
      row.getByRole("checkbox", { name: "localtool.x86_64" }),
    ).toBeFocused();
  });

  test("a locked unit's lock and a full shadow's advisory list", async ({
    page,
  }) => {
    await open(page, /^Systemd units /);
    const kdump = page.getByTestId("service-item-kdump.service");
    await expect(kdump.getByTestId("disposition-lock")).toHaveText(
      "Incompatible service",
    );
    await expect(kdump.getByRole("checkbox")).toHaveCount(0);
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });

  test("an informational config row's advisory list", async ({ page }) => {
    await open(page, /^Configuration Files /);
    await expect(
      page.getByRole("list", { name: "Advisories" }).first(),
    ).toBeVisible();
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });

  test("a reference row's advisory list", async ({ page }) => {
    await open(page, /^Storage /);
    const row = page.getByTestId("context-item-advisory-/var/lib/appone");
    await expect(row.getByRole("list", { name: "Advisories" })).toBeVisible();
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });
});
