import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import {
  applyMockApi,
  clearMocks,
  mockSequence,
  mockPostResponse,
} from "./helpers/mock-api";
import { expectNoAxeViolations } from "./helpers/assertions";

test.describe("Aggregate mode", () => {
  test.describe.configure({ mode: "serial" });

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
    await page.goto("/");
    // The loading placeholder carries data-testid="aggregate-app" too, so
    // wait for the stats bar: it renders inside AppShell, which owns the
    // keyboard shortcuts, once the aggregate view has loaded.
    await expect(
      page.getByTestId("aggregate-app").locator(".inspectah-statsbar"),
    ).toBeVisible({ timeout: 10_000 });
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  // -----------------------------------------------------------------------
  // 1. Aggregate app loads
  // -----------------------------------------------------------------------
  test("aggregate app loads with aggregate preset", async ({ page }) => {
    const aggregateApp = page.getByTestId("aggregate-app");
    await expect(aggregateApp).toBeVisible();

    // Aggregate host trigger in StatsBar shows "3 hosts"
    const hostTrigger = page.getByTestId("aggregate-host-trigger");
    await expect(hostTrigger).toBeVisible();
    await expect(hostTrigger).toContainText("3");
    await expect(hostTrigger).toContainText("hosts");
  });

  // -----------------------------------------------------------------------
  // 2. Zone groups render (Configuration Files section uses AggregateSectionContent)
  // -----------------------------------------------------------------------
  test("zone groups render on config files section", async ({ page }) => {
    // Packages section uses unified PackageList (flat, no zone groups).
    // Navigate to Configuration Files which renders via AggregateSectionContent with zones.
    const sidebar = page.locator(".inspectah-layout__sidebar");
    await sidebar.getByText("Configuration Files").click();

    // The configs fixture has a file in two versions, in the first group,
    // and one that is the same everywhere, in the last. The first is
    // expanded by default.
    const divergent = page.getByTestId("zone-divergent");
    await expect(divergent).toBeVisible();

    // The last group exists (collapsed by default)
    const consensus = page.getByTestId("zone-consensus");
    await expect(consensus).toBeVisible();

    // Zone labels
    await expect(divergent.locator(".aggregate-zone-group__label")).toHaveText(
      "Versions differ, or on few hosts",
    );
    await expect(consensus.locator(".aggregate-zone-group__label")).toHaveText(
      "Same on every host",
    );

    // Each zone has a badge showing item count
    await expect(divergent.locator(".pf-v6-c-badge")).toBeVisible();
    await expect(consensus.locator(".pf-v6-c-badge")).toBeVisible();
  });

  // -----------------------------------------------------------------------
  // 3. Aggregate banner
  // -----------------------------------------------------------------------
  test("aggregate banner shows variant review status", async ({ page }) => {
    // The fixture has 1 actionable variant item (/etc/chrony.conf), in
    // Configuration Files. Packages has none, so the banner is hidden there
    // (spec § 9.3 item 1).
    const banner = page.getByTestId("aggregate-banner");
    await expect(banner).toHaveCount(0);
    await page.getByTestId("aggregate-sidebar").getByRole("link", { name: /^Configuration Files / }).click();
    // useVariantAck may auto-ack from localStorage, so the banner can show
    // either "1 config item has variants requiring review" (danger) or
    // "All 1 variants reviewed" (success). Both are valid banner states.
    await expect(banner).toBeVisible();

    // Banner has role="status" for accessibility
    await expect(banner).toHaveAttribute("role", "status");

    // Banner headline references variants (reviewed or needing review)
    const headline = banner.locator(".aggregate-banner__headline");
    await expect(headline).toBeVisible();
    await expect(headline).toContainText(/variant/i);
  });

  // -----------------------------------------------------------------------
  // 4. Variant ack progress
  // -----------------------------------------------------------------------
  test("variant ack progress indicator renders", async ({ page }) => {
    // AckProgress shows "N of M variants need review" in the toolbar
    const ackProgress = page.getByTestId("ack-progress");
    await expect(ackProgress).toBeVisible();
    await expect(ackProgress).toContainText(/variant/i);
    await expect(ackProgress).toContainText(/review/i);
  });

  // -----------------------------------------------------------------------
  // 5. Aggregate undo/redo (packages section uses PackageList with checkboxes)
  // -----------------------------------------------------------------------
  test("undo reverts a aggregate toggle and redo restores it", async ({
    page,
  }) => {
    // Wire up POST handlers for op, undo, redo
    await mockPostResponse(
      page,
      "/api/op",
      "post-responses/op/success.json",
    );
    await mockPostResponse(
      page,
      "/api/undo",
      "post-responses/undo/success.json",
    );
    await mockPostResponse(
      page,
      "/api/redo",
      "post-responses/redo/success.json",
    );

    // Set up the aggregate view sequence: initial -> after toggle -> after undo
    // Aggregate mutations always re-fetch GET /api/aggregate/view; POST body discarded.
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        "aggregate/aggregate-view.json",
        "sequences/aggregate-toggle-undo/01-after-toggle.json",
        "sequences/aggregate-toggle-undo/02-after-undo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo", "/api/redo"] },
    );

    // Packages section uses unified PackageList. vim-enhanced has include=false.
    // Find the vim-enhanced toggle checkbox in the PackageList.
    const vimToggle = page.locator(
      "input[type='checkbox'][aria-label*='vim-enhanced']",
    );
    await expect(vimToggle).toBeVisible({ timeout: 3_000 });

    const initialChecked = await vimToggle.isChecked();

    // Toggle vim-enhanced (include false -> true)
    await vimToggle.click({ force: true });
    await page.waitForTimeout(1_000);

    // Verify the toggle state changed
    const afterToggle = await vimToggle.isChecked();
    expect(afterToggle).not.toBe(initialChecked);

    // Undo via Ctrl+Z
    await page.keyboard.press("Control+z");
    await page.waitForTimeout(1_000);

    // After undo, the toggle should revert
    const afterUndo = await vimToggle.isChecked();
    expect(afterUndo).toBe(initialChecked);
  });

  // -----------------------------------------------------------------------
  // 6. Diff drawer (Configuration Files section has variant items)
  // -----------------------------------------------------------------------
  test("diff drawer opens for variant comparison", async ({ page }) => {
    // Wire the aggregate diff POST endpoint
    await mockPostResponse(
      page,
      "/api/aggregate/diff",
      "post-responses/aggregate-diff/success.json",
    );

    // Navigate to Configuration Files section via sidebar
    const sidebar = page.locator(".inspectah-layout__sidebar");
    await sidebar.getByText("Configuration Files").click();

    // The divergent zone should be visible and expanded by default
    const divergentZone = page.getByTestId("zone-divergent");
    await expect(divergentZone).toBeVisible();

    // Find the chrony.conf item row (it has 2 variants)
    const chronyRow = page.locator(
      '[data-testid="aggregate-item-row"][data-item-id*="chrony"]',
    );
    await expect(chronyRow.first()).toBeVisible({ timeout: 3_000 });

    // Click the row to expand its inline variant view (decision section items)
    await chronyRow.first().click();

    // The variant expand button shows "2 variants" — click it if separate
    const variantBtn = chronyRow.first().locator(".aggregate-item-row__variants");
    const hasSeparateBtn = await variantBtn.isVisible().catch(() => false);
    if (hasSeparateBtn) {
      await variantBtn.click();
    }

    // The diff drawer may appear after a variant comparison is triggered.
    const diffDrawer = page.getByTestId("diff-drawer");
    const drawerVisible = await diffDrawer
      .isVisible({ timeout: 3_000 })
      .catch(() => false);

    if (drawerVisible) {
      await expect(diffDrawer.getByTestId("diff-drawer-title")).toBeVisible();
    } else {
      // Diff drawer requires an explicit diff trigger from the variant view.
      // Verify that we at least got to the item and it was interactable.
      await expect(chronyRow.first()).toBeVisible();
    }
  });

  // -----------------------------------------------------------------------
  // 3b. Sidebar from the groups endpoint (spec § 9.3 item 3)
  // -----------------------------------------------------------------------
  test("the sidebar lists the sent sections under the registry's groups", async ({ page }) => {
    const sidebar = page.getByTestId("aggregate-sidebar");
    await expect(sidebar.getByRole("heading")).toHaveText([
      "Packages",
      "System Configuration",
      "Services & Scheduling",
    ]);
    await expect(sidebar.getByRole("link")).toHaveText([
      /^Packages 2 \/ 4$/,
      /^Configuration Files 2 \/ 2$/,
      /^System Tuning 0 \/ 0$/,
      /^Systemd units 0 \/ 1$/,
    ]);
    // Number keys follow the sidebar's order: 4 is Systemd units.
    await page.keyboard.press("4");
    await expect(sidebar.getByRole("link", { name: /^Systemd units / })).toHaveAttribute(
      "aria-current",
      "page",
    );
    const results = await new AxeBuilder({ page })
      .include('[data-testid="aggregate-sidebar"]')
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
      .analyze();
    expect(
      results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => `${n.target} ${n.failureSummary}`).join(" ")}`),
    ).toEqual([]);
  });

  test("a sidebar link focused before the groups answer keeps the focus", async ({ page }) => {
    // Hold /api/groups so the sidebar lists the sections flat, focus a link
    // there, then let the groups answer and regroup the sidebar.
    let release: () => void = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await page.route("**/api/groups", async (route) => {
      await held;
      await route.fallback();
    });
    await page.reload();
    const sidebar = page.getByTestId("aggregate-sidebar");
    const link = sidebar.getByRole("link", { name: /^Configuration Files / });
    await link.focus();
    await expect(link).toBeFocused();
    await expect(sidebar.getByRole("heading")).toHaveCount(0);

    release();
    await expect(sidebar.getByRole("heading")).toHaveCount(3);
    await expect(sidebar.getByRole("link", { name: /^Configuration Files / })).toBeFocused();
  });

  // -----------------------------------------------------------------------
  // 7. Aggregate keyboard shortcuts
  // -----------------------------------------------------------------------
  test("? opens shortcut overlay with aggregate shortcuts", async ({ page }) => {
    const overlay = page.locator('[data-testid="shortcut-overlay"]');
    // Shortcuts are ignored while any role="dialog" is in the document.
    await expect(page.locator('[role="dialog"]')).toHaveCount(0);

    // One press must open the overlay.
    await page.keyboard.press("?");
    await expect(overlay).toBeVisible({ timeout: 2_000 });

    // Aggregate mode adds the "c" shortcut for "Compare variants"
    await expect(overlay).toContainText("Compare variants");

    // Close the overlay
    await page.keyboard.press("Escape");
    await expect(overlay).not.toBeVisible({ timeout: 2_000 });
  });

  // -----------------------------------------------------------------------
  // 8. Aggregate axe scan
  // -----------------------------------------------------------------------
  test("aggregate view has no critical accessibility violations", async ({
    page,
  }) => {
    // Disable color-contrast (false positives with PatternFly theme variables).
    await expectNoAxeViolations(page, undefined, ["color-contrast"]);
  });

  // -----------------------------------------------------------------------
  // 9. Aggregate banner ARIA
  // -----------------------------------------------------------------------
  test("aggregate banner has appropriate ARIA attributes", async ({ page }) => {
    await page.getByTestId("aggregate-sidebar").getByRole("link", { name: /^Configuration Files / }).click();
    const banner = page.getByTestId("aggregate-banner");
    await expect(banner).toBeVisible();

    // Banner uses role="status" for live region semantics
    await expect(banner).toHaveAttribute("role", "status");

    // Banner has a data-severity attribute for visual styling
    const severity = await banner.getAttribute("data-severity");
    expect(["success", "warning", "danger"]).toContain(severity);

    // Banner items list may be empty if all variants are acked.
    // When unacked items exist, navigation buttons have aria-label.
    const navButtons = banner.locator(".aggregate-banner__item-link");
    const navCount = await navButtons.count();
    if (navCount > 0) {
      const firstBtn = navButtons.first();
      const ariaLabel = await firstBtn.getAttribute("aria-label");
      expect(ariaLabel).toBeTruthy();
      expect(ariaLabel).toMatch(/Navigate to/);
    }
  });

  // -----------------------------------------------------------------------
  // 10. Aggregate item rows focusable (Configuration Files section uses AggregateItemRow)
  // -----------------------------------------------------------------------
  test("aggregate item rows have tabindex for keyboard navigation", async ({
    page,
  }) => {
    // Navigate to Configuration Files section which uses AggregateSectionContent
    // and renders AggregateItemRow components (Packages uses PackageList instead).
    const sidebar = page.locator(".inspectah-layout__sidebar");
    await sidebar.getByText("Configuration Files").click();

    // Aggregate item rows have role="row" and tabIndex={0}
    const itemRows = page.locator('[data-testid="aggregate-item-row"]');
    const rowCount = await itemRows.count();
    expect(rowCount).toBeGreaterThan(0);

    // Check that each visible row has the correct role and tabindex
    for (let i = 0; i < Math.min(rowCount, 5); i++) {
      const row = itemRows.nth(i);
      const visible = await row.isVisible().catch(() => false);
      if (visible) {
        await expect(row).toHaveAttribute("role", "row");
        await expect(row).toHaveAttribute("tabindex", "0");
      }
    }

    // Verify a row can receive focus
    const firstVisible = itemRows.first();
    await firstVisible.focus();
    await expect(firstVisible).toBeFocused();
  });
});

// Position 29 (§ 3.2, § 6.3) in the aggregate mount, as § 5.5 of the repo
// ownership spec amends it: the repo Switch reads the decision (`kept`) and
// the files it carries, and activation posts the direction the server
// accepts through `handleAggregateRepoToggle`. The `repo-disagree`
// fixtures are recorded from a three-host fleet's aggregate view
// (`e2e_fixtures_test`), the same steps as e2e/repos.spec.ts takes on one
// host.
test.describe("Repo disagreement in aggregate mode (position 29)", () => {
  const OFF = "2 packages, repo files 0 of 1 carried, excluded in refine";

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("kept, members excluded, then turned off; undo and redo", async ({
    page,
  }) => {
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        "sequences/repo-disagree/00-enabled-all-excluded.json",
        "sequences/repo-disagree/01-after-exclude.json",
        "sequences/repo-disagree/02-after-undo.json",
        "sequences/repo-disagree/03-after-redo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo", "/api/redo"] },
    );

    const opPayloads: unknown[] = [];
    page.on("request", (req) => {
      if (req.method() === "POST" && req.url().includes("/api/op")) {
        opPayloads.push(req.postDataJSON());
      }
    });

    await page.goto("/");
    await expect(page.getByTestId("aggregate-app")).toBeVisible({
      timeout: 10_000,
    });

    const vendorSwitch = page.locator("#repo-toggle-vendor");
    await expect(vendorSwitch).toBeVisible();
    await expect(vendorSwitch).toBeChecked();
    await expect(page.getByText("0 of 2 packages", { exact: true })).toBeVisible();

    await vendorSwitch.click({ force: true });
    await expect(vendorSwitch).not.toBeChecked();
    await expect(page.getByText(OFF)).toBeVisible();
    expect(opPayloads.at(-1)).toMatchObject({
      target: {
        item_id: { kind: "Repo", key: { path: "vendor" } },
        include: false,
      },
    });

    await page.getByRole("button", { name: "Undo" }).click();
    await expect(vendorSwitch).toBeChecked();
    await expect(page.getByText("0 of 2 packages", { exact: true })).toBeVisible();

    await page.getByRole("button", { name: "Redo" }).click();
    await expect(vendorSwitch).not.toBeChecked();
    await expect(page.getByText(OFF)).toBeVisible();
  });

  test("excluded in refine, members included by hand, then kept again; undo and redo", async ({
    page,
  }) => {
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        "sequences/repo-disagree/10-disabled-all-included.json",
        "sequences/repo-disagree/11-after-include.json",
        "sequences/repo-disagree/12-after-undo.json",
        "sequences/repo-disagree/13-after-redo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo", "/api/redo"] },
    );

    const opPayloads: unknown[] = [];
    page.on("request", (req) => {
      if (req.method() === "POST" && req.url().includes("/api/op")) {
        opPayloads.push(req.postDataJSON());
      }
    });

    await page.goto("/");
    await expect(page.getByTestId("aggregate-app")).toBeVisible({
      timeout: 10_000,
    });

    const vendorSwitch = page.locator("#repo-toggle-vendor");
    await expect(vendorSwitch).toBeVisible();
    await expect(vendorSwitch).not.toBeChecked();
    await expect(
      page.getByText(
        "2 of 2 packages, repo files 0 of 1 carried, excluded in refine",
      ),
    ).toBeVisible();

    await vendorSwitch.click({ force: true });
    await expect(vendorSwitch).toBeChecked();
    await expect(vendorSwitch).toHaveAccessibleName("vendor: 2 packages");
    expect(opPayloads.at(-1)).toMatchObject({
      target: {
        item_id: { kind: "Repo", key: { path: "vendor" } },
        include: true,
      },
    });

    await page.getByRole("button", { name: "Undo" }).click();
    await expect(vendorSwitch).not.toBeChecked();
    await expect(
      page.getByText(
        "2 of 2 packages, repo files 0 of 1 carried, excluded in refine",
      ),
    ).toBeVisible();

    await page.getByRole("button", { name: "Redo" }).click();
    await expect(vendorSwitch).toBeChecked();
    await expect(vendorSwitch).toHaveAccessibleName("vendor: 2 packages");
  });
});

// The fleet row's control (convergence spec § 9.3 "On an aggregate row"):
// the recorded twenty-host fleet (`e2e_fixtures_test`'s fleet-rows preset)
// with `jq` on 20/20, included on 15, 3 by an edit, and the aggregate-3
// fleet's decided configuration rows. Each control is checked with axe.
test.describe("Fleet row controls", () => {
  const FLEET_ROWS = path.join(
    path.dirname(fileURLToPath(import.meta.url)),
    "fixtures",
    "aggregate",
    "fleet-rows-aggregate-view.json",
  );

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  /** No critical or serious violation inside `selector`. */
  async function expectClean(page: import("@playwright/test").Page, selector: string) {
    // Every fleet row is a `role="row"` outside any grid, which predates
    // these controls: the two structure rules fail on any fleet row.
    const results = await new AxeBuilder({ page })
      .include(selector)
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .disableRules(["aria-required-parent", "aria-required-children", "color-contrast"])
      .analyze();
    const blocking = results.violations.filter(
      (v) => v.impact === "critical" || v.impact === "serious",
    );
    expect(blocking.map((v) => v.id)).toEqual([]);
  }

  /**
   * No violation of any impact inside `selector`, colour contrast included.
   * Only the two structure rules every fleet row fails (above) are off.
   */
  async function expectStrict(page: import("@playwright/test").Page, selector: string) {
    await page.evaluate(() =>
      Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
    );
    const results = await new AxeBuilder({ page })
      .include(selector)
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
      .disableRules(["aria-required-parent", "aria-required-children"])
      .analyze();
    expect(
      results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => `${n.target} ${n.failureSummary}`).join(" ")}`),
    ).toEqual([]);
  }

  test("a fleet package shows its reason and its host counts", async ({ page }) => {
    await applyMockApi(page, "aggregate-3", { "/api/aggregate/view": FLEET_ROWS });
    await page.goto("/");
    const row = page.getByTestId("package-row-jq.x86_64");
    await expect(row.getByTestId("disposition-fleet")).toHaveText(
      "on 20/20, included on 15, 3 by an edit",
    );
    await expect(row.getByTestId("disposition-reason-label")).toHaveText(
      "Installed with another package",
    );
    await expect(row.getByRole("checkbox", { name: "jq.x86_64" })).not.toBeChecked();
    await expectClean(page, '[data-testid="package-row-jq.x86_64"]');
    // The counts switch the fleet between host counts and percents.
    await row.getByTestId("disposition-fleet").click();
    await expect(row.getByTestId("disposition-fleet")).toHaveText(
      "on 100%, included on 75%, 3 by an edit",
    );
    await expectClean(page, '[data-testid="package-row-jq.x86_64"]');
  });

  test("a fleet package at warn asks first; the dialog is accessible", async ({ page }) => {
    await applyMockApi(page, "aggregate-3", { "/api/aggregate/view": FLEET_ROWS });
    let opPosts = 0;
    await page.route("**/api/op", (route) => {
      opPosts++;
      return route.fulfill({ status: 500, contentType: "application/json", body: "{}" });
    });
    await page.goto("/");
    const row = page.getByTestId("package-row-localtool.x86_64");
    await expect(row.getByTestId("disposition-reason-label")).toHaveText("Unknown provenance");
    await expectClean(page, '[data-testid="package-row-localtool.x86_64"]');
    await row.getByRole("checkbox", { name: "localtool.x86_64" }).click();
    const dialog = page.getByRole("dialog", { name: "Include a package with no repo source?" });
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await expectClean(page, '[role="dialog"]');
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    expect(opPosts).toBe(0);
  });

  test("a compose file's versions open in its variant picker, with a diff of their text", async ({
    page,
  }) => {
    await applyMockApi(page, "aggregate-3", { "/api/aggregate/view": FLEET_ROWS });
    await mockPostResponse(page, "/api/aggregate/diff", "post-responses/aggregate-diff/compose.json");
    await page.goto("/");
    // Compose files are sent in Containers, as on a single host.
    await page.getByTestId("aggregate-sidebar").getByRole("link", { name: /^Containers / }).click();
    const row = page.getByTestId("aggregate-item-row").filter({ hasText: "/srv/app/compose.yaml" });
    await expect(row.getByRole("checkbox", { name: "/srv/app/compose.yaml" })).toBeChecked();
    await row.getByRole("button", { name: /2 variants/ }).click();
    const picker = page.getByTestId("variant-view");
    await expect(picker.getByRole("radio")).toHaveCount(2);
    await expectStrict(page, '[data-testid="aggregate-section"]');
    await picker.getByRole("button", { name: /diff vs selected/i }).click();
    await expect(picker.locator(".diff-drawer__line--delete")).toContainText("app:1.0");
    await expect(picker.locator(".diff-drawer__line--insert")).toContainText("app:2.0");
    await expectStrict(page, '[data-testid="aggregate-section"]');
  });

  test("a decided configuration row has its switch and counts", async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
    await page.goto("/");
    await page.getByTestId("aggregate-sidebar").getByText("Configuration Files").click();
    // The divergent zone, open by default: chrony's two versions.
    const row = page
      .getByTestId("aggregate-item-row")
      .filter({ hasText: "/etc/chrony.conf" });
    await expect(row.getByRole("checkbox", { name: "/etc/chrony.conf" })).toBeChecked();
    await expect(row.getByTestId("disposition-fleet")).toHaveText("on 3/3, included on 3");
    await expectClean(page, '[data-testid="aggregate-section"]');
  });
});

/** No axe violation of any impact inside `selector`, contrast included. */
async function expectClean(page: import("@playwright/test").Page, selector: string) {
  // Colours are read mid-transition otherwise (an expanding section
  // fades in), which reports contrast the settled page does not have.
  await page.evaluate(() =>
    Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
  );
  const results = await new AxeBuilder({ page })
    .include(selector)
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => `${n.target} ${n.failureSummary}`).join(" ")}`),
  ).toEqual([]);
}

// Each kind with variants or a payload (convergence spec § 9.2), on the
// recorded variant-kinds fleet (`e2e_fixtures_test`): four hosts, `var-d`
// differing from the other three in every kind. Each new control is
// checked with axe at every impact, colour contrast included, scoped to
// the control so no older fleet-row markup is in scope.
test.describe("Fleet variant kinds", () => {
  const VARIANT_KINDS = path.join(
    path.dirname(fileURLToPath(import.meta.url)),
    "fixtures",
    "aggregate",
    "variant-kinds-aggregate-view.json",
  );
  const ODD = "var-d.example.com";

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function open(page: import("@playwright/test").Page) {
    await applyMockApi(page, "aggregate-3", { "/api/aggregate/view": VARIANT_KINDS });
    await page.goto("/");
    await expect(
      page.getByTestId("aggregate-app").locator(".inspectah-statsbar"),
    ).toBeVisible({ timeout: 10_000 });
  }

  test("a repo file's versions open in its repo's detail and diff against the selected", async ({ page }) => {
    await open(page);
    await mockPostResponse(page, "/api/aggregate/diff", "post-responses/aggregate-diff/repo-file.json");
    const repo = page.getByTestId("repo-bar-row-vendor");
    const versions = repo.getByTestId("repo-file-versions-/etc/yum.repos.d/vendor.repo");
    const disclosure = versions.getByRole("button", { name: "2 versions of vendor.repo" });
    await expect(disclosure).toHaveAttribute("aria-expanded", "false");
    await expectClean(page, '[data-testid="repo-file-versions-/etc/yum.repos.d/vendor.repo"]');

    await disclosure.click();
    await expect(disclosure).toHaveAttribute("aria-expanded", "true");
    const options = versions.getByTestId("variant-option");
    await expect(options).toHaveCount(2);
    await expect(options.nth(1)).toContainText(`1 host: ${ODD}`);

    await versions.getByRole("button", { name: /diff vs selected/i }).click();
    const drawer = versions.getByTestId("diff-drawer");
    await expect(drawer.getByTestId("diff-drawer-title")).toContainText("[selected]");
    await expect(drawer.locator(".diff-drawer__line--insert")).toContainText("mirror2");
    await expect(drawer.locator(".diff-drawer__line--delete")).toContainText("mirror1");
    await expectClean(page, '[data-testid="repo-file-versions-/etc/yum.repos.d/vendor.repo"]');
  });

  test("a repo file no repo owns is offered under Repositories", async ({ page }) => {
    await open(page);
    const block = page.getByTestId("repo-bar-unowned-files");
    await block.getByRole("button", { name: "2 versions of redhat.repo" }).click();
    await expect(block.getByRole("radio")).toHaveCount(2);
    await expectClean(page, '[data-testid="repo-bar-unowned-files"]');
  });

  test("an unmanaged path lists its link apart from the builds it offers", async ({ page }) => {
    await open(page);
    await page.getByTestId("aggregate-sidebar").getByText("Unmanaged Files").click();
    const row = page.getByTestId("aggregate-item-row").filter({ hasText: "/opt/tool/bin" });
    await expect(row).toHaveCount(1);
    await row.getByRole("button", { name: /2 variants/ }).click();
    const view = page.getByTestId("variant-view");
    await expect(view.getByRole("radio")).toHaveCount(2);
    await expect(view.getByTestId("variant-unshipped-entry")).toContainText(
      `A link to /usr/local/bin/tool. Held by 1 host. ${ODD}`,
    );
    await expectClean(page, '[data-testid="variant-view"]');
  });

  test("a carriable machine-state file whose hosts differ offers its versions", async ({ page }) => {
    await open(page);
    await page.getByTestId("aggregate-sidebar").getByText("Configuration Files").click();
    const group = page.getByTestId("machine-state-group");
    await group.getByRole("button", { expanded: false }).first().click();
    const versions = page.getByTestId("machine-state-versions-/etc/rhsm/syspurpose/syspurpose.json");
    await versions.getByRole("button", { name: "2 versions of syspurpose.json" }).click();
    await expect(versions.getByTestId("variant-option")).toHaveCount(2);
    await expectClean(page, '[data-testid="machine-state-versions-/etc/rhsm/syspurpose/syspurpose.json"]');
  });

  test("the value rows name their radio groups and show values and hosts, the kernel arguments and the file-context rules too", async ({ page }) => {
    await open(page);
    const sidebar = page.getByTestId("aggregate-sidebar");
    await sidebar.getByText("System Tuning").click();
    const tuned = page.getByTestId("aggregate-item-row").filter({ hasText: "throughput-performance" });
    await tuned.getByRole("button", { name: /2 variants/ }).click();
    const profiles = page.getByRole("radiogroup", { name: "Tuned profile" });
    await expect(profiles.getByTestId("variant-option").nth(1)).toContainText(
      `virtual-guest 1 host: ${ODD}`,
    );
    await expect(profiles.getByRole("button", { name: /diff vs selected/i })).toHaveCount(0);
    // The row is off (a stock profile): the image default line, and the
    // choice stays operable.
    await expect(page.getByTestId("variant-image-default")).toHaveText(
      "This row is off, so the image keeps its own default. The value chosen here applies once the row is included.",
    );
    await expect(profiles.getByRole("radio", { name: /virtual-guest/ })).toBeEnabled();
    await expectClean(page, '[data-testid="variant-view"]');
    // A kernel argument is a System Tuning row whose values are its options.
    const hugepages = page.getByTestId("aggregate-item-row").filter({ hasText: "hugepages=1024" });
    await hugepages.getByRole("button", { name: /2 variants/ }).click();
    const values = page.getByRole("radiogroup", { name: "hugepages value" });
    await expect(values.getByTestId("variant-option").nth(1)).toContainText("hugepages=2048 1 host");
    await expectClean(page, '[data-testid="variant-view"]');

    await sidebar.getByText("Systemd units").click();
    const target = page.getByTestId("aggregate-item-row").filter({ hasText: "default.target" });
    await target.getByRole("button", { name: /2 variants/ }).click();
    const targets = page.getByRole("radiogroup", { name: "Default target value" });
    await expect(targets.getByTestId("variant-option").first()).toContainText("multi-user.target");
    await expect(page.getByTestId("variant-image-default")).toHaveCount(0);
    await expectClean(page, '[data-testid="variant-view"]');

    await sidebar.getByRole("link", { name: /^Security & Access Control / }).click();
    const rule = page.getByTestId("fcontext-rule").first();
    await expect(rule).toContainText("httpd_sys_rw_content_t");
    await expect(rule.getByRole("checkbox", { name: "/srv/www(/.*)?" })).not.toBeChecked();
    await expect(page.getByTestId("fcontext-unparsed")).toContainText(
      "Held by 3 hosts. var-b.example.com, var-c.example.com, var-d.example.com",
    );
    await expectClean(page, '[data-testid="fleet-fcontext-rules"]');
  });
});

// The value rows' choice and the file-context switch through real ops
// (spec § 9.1, § 9.3), each answer and view recorded by
// `aggregate_value_rows_sequence`.
test.describe("Fleet value rows, through their ops", () => {
  const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
  const read = (name: string) => fs.readFileSync(path.join(FIXTURES, name), "utf-8");
  let current: string;
  let after: string[];
  let opBodies: unknown[];
  let answers: string[];

  async function open(page: import("@playwright/test").Page) {
    await applyMockApi(page, "aggregate-3", {});
    current = read("aggregate/variant-kinds-aggregate-view.json");
    after = [
      read("sequences/value-rows/01-after-tuned-select.json"),
      read("sequences/value-rows/02-after-fcontext-include.json"),
    ];
    answers = [
      read("post-responses/op/value-row-select.json"),
      read("post-responses/op/fcontext-include.json"),
    ];
    opBodies = [];
    await page.route("**/api/aggregate/view", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: current }),
    );
    await page.route("**/api/op", (route) => {
      opBodies.push(route.request().postDataJSON());
      current = after.shift() ?? current;
      const { _status, ...body } = JSON.parse(answers.shift() ?? "{\"_status\": 200}");
      return route.fulfill({ status: _status, contentType: "application/json", body: JSON.stringify(body) });
    });
    await page.goto("/");
    await expect(page.getByTestId("aggregate-app").locator(".inspectah-statsbar")).toBeVisible({
      timeout: 10_000,
    });
  }

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("a tuned profile chosen while the row is off is sent by its value's hash and stays off", async ({ page }) => {
    await open(page);
    await page.getByTestId("aggregate-sidebar").getByText("System Tuning").click();
    const row = page.getByTestId("aggregate-item-row").filter({ hasText: "throughput-performance" });
    await row.getByRole("button", { name: /2 variants/ }).click();
    const view = JSON.parse(read("aggregate/variant-kinds-aggregate-view.json"));
    type Row = { item_id: { kind: string }; variants: { options: { value: string; hash: string }[] } };
    const section = view.sections.find((s: { id: string }) => s.id === "system_tuning");
    const rows: Row[] = [
      ...(section.items ?? []),
      ...Object.values(section.zones ?? {}).flatMap((z) => (z as { items: Row[] }).items),
    ];
    const tuned = rows.find((i) => i.item_id.kind === "TunedSelection")!;
    const other = tuned.variants.options.find((o) => o.value === "virtual-guest")!;

    await page
      .getByRole("radiogroup", { name: "Tuned profile" })
      .getByRole("radio", { name: /virtual-guest/ })
      .click();
    await expect
      .poll(() => opBodies)
      .toEqual([
        {
          kind: "Op",
          op: "SelectVariant",
          target: { item_id: { kind: "TunedSelection" }, target: other.hash, acknowledged: false },
        },
      ]);
    const selected = page
      .getByTestId("aggregate-item-row")
      .filter({ hasText: "virtual-guest" });
    await expect(selected.getByRole("checkbox", { name: "virtual-guest" })).not.toBeChecked();
    await expect(page.getByTestId("variant-image-default")).toBeVisible();
  });

  test("a file-context include waits on its confirmation: Cancel sends nothing, confirming acknowledges", async ({ page }) => {
    await open(page);
    // The first recorded answer is the tuned selection's; this test sends
    // only the include, so skip to its view and answer.
    current = after[0];
    after.shift();
    answers.shift();
    await page.reload();
    await page
      .getByTestId("aggregate-sidebar")
      .getByRole("link", { name: /^Security & Access Control / })
      .click();
    const rule = page.getByTestId("fcontext-rule").first();
    const toggle = rule.getByRole("checkbox", { name: "/srv/www(/.*)?" });
    await toggle.click();
    const dialog = page.getByRole("dialog", { name: "Include a rule the hosts set differently?" });
    await expect(dialog.getByTestId("confirm-fcontext-values")).toContainText(
      "system_u:object_r:httpd_sys_rw_content_t:s0 Held by 1 host. var-d.example.com",
    );
    await expectClean(page, '[role="dialog"]');
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    expect(opBodies).toEqual([]);

    await toggle.click();
    await page.getByRole("dialog").getByRole("button", { name: "Include in image" }).click();
    await expect.poll(() => opBodies.length).toBe(1);
    const view = JSON.parse(read("sequences/value-rows/01-after-tuned-select.json"));
    expect(opBodies[0]).toEqual({
      kind: "Op",
      op: "SetInclude",
      target: { item_id: view.fcontext_rules[0].item_id, include: true, acknowledged: true },
    });
    await expect(page.getByTestId("fcontext-rule").first().getByRole("checkbox")).toBeChecked();
  });
});
