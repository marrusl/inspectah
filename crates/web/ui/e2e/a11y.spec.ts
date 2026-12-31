import { test, expect, type Page } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { expectNoAxeViolations } from "./helpers/assertions";
import {
  CHRONY_CHANGED,
  CRONIE,
  FIREWALLD,
  NOTICE_BOTH,
  PYTHON3_FIREWALL,
} from "./helpers/not-carried-rows";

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

/** No violation of any impact, under any rule, inside `selectors`. */
async function expectStrict(page: Page, selectors: string[]) {
  // Let transitions settle: a fading section reads as low contrast.
  await page.evaluate(() =>
    Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
  );
  let builder = new AxeBuilder({ page }).withTags([
    "wcag2a",
    "wcag2aa",
    "wcag21a",
    "wcag21aa",
    "wcag22aa",
    "best-practice",
  ]);
  for (const selector of selectors) {
    // An include that matches nothing passes vacuously.
    expect(await page.locator(selector).count(), selector).toBeGreaterThan(0);
    builder = builder.include(selector);
  }
  const results = await builder.analyze();
  expect(
    results.violations.map(
      (v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => `${n.target} ${n.failureSummary}`).join(" ")}`,
    ),
  ).toEqual([]);
}

test.describe("Accessibility", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  const AXE_EXCLUDE_RULES: string[] = [];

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

  // Moderate, so the critical-or-serious scans above would not catch it: a
  // screen reader needs one top-level heading to jump to.
  for (const fixture of ["single-host", "aggregate-3"]) {
    test(`${fixture} has one top-level heading`, async ({ page }) => {
      await clearMocks(page);
      await applyMockApi(page, fixture);
      await page.goto("/");
      await expect(page.locator(".inspectah-statsbar")).toBeVisible();
      await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
      const results = await new AxeBuilder({ page })
        .withRules(["page-has-heading-one"])
        .analyze();
      expect(results.violations.map((v) => v.id)).toEqual([]);
    });
  }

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
    await expect(navLinks.or(navButtons).first()).toBeVisible();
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
    await open(page, /^Packages$/);
    const row = page.getByTestId("package-row-localtool.x86_64");
    await expect(row.getByTestId("disposition-reason-label")).toHaveText(
      "Unknown provenance",
    );
    // The whole row: its control and its third-party repo text, whose
    // colour is the status text token so it holds 4.5:1.
    await expectControlClean(page, ['[data-testid="package-row-localtool.x86_64"]']);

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
    await open(page, /^Systemd units$/);
    const kdump = page.getByTestId("service-item-kdump.service");
    await expect(kdump.getByTestId("disposition-lock")).toHaveText(
      "Incompatible service",
    );
    await expect(kdump.getByRole("checkbox")).toHaveCount(0);
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });

  test("an informational config row's advisory list", async ({ page }) => {
    await open(page, /^Configuration Files$/);
    await expect(
      page.getByRole("list", { name: "Advisories" }).first(),
    ).toBeVisible();
    await expectNoAxeViolations(page, undefined, AXE_EXCLUDE_RULES);
  });
});

/**
 * The shared disposition control (spec § 9.3 item 2) and the read-only
 * per-host disclosure in the fleet flows (spec § 12.4's axe item), on the
 * aggregate views the real merge, `decide_fleet` and router answered
 * (`e2e_fixtures_test`). Every check here runs every rule axe tags for
 * WCAG 2.0 to 2.2 A and AA plus best practice, colour contrast included,
 * reports every impact, and disables no rule. Each is scoped to the
 * controls and the disclosure, so the fleet row markup around them (a
 * `role="row"` outside any grid, which predates these controls) is that
 * row's test's to report.
 */
/**
 * The Export dialog's notices on a single host, each from the recording its
 * own flow spec loads (machine-state.spec.ts, not-carried.spec.ts), scanned
 * collapsed and then expanded with the details and the leave-the-dialog link.
 */
test.describe("Accessibility: the Export dialog notices", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function serve(page: Page, routes: [string, string][]) {
    for (const [route, body] of routes) {
      await page.route(route, (r) =>
        r.fulfill({ status: 200, contentType: "application/json", body }),
      );
    }
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  }

  async function scanCollapsedThenExpanded(page: Page, testId: string, link: string) {
    await page.getByRole("button", { name: /^export$/i }).click();
    const dialog = page.getByRole("dialog");
    const notice = dialog.getByTestId(testId);
    const toggle = notice.getByRole("button", { name: /^(Show|Hide) details$/ });
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expectStrict(page, ['[role="dialog"]']);

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(notice.getByRole("button", { name: link })).toBeVisible();
    await expectStrict(page, ['[role="dialog"]']);
  }

  test("the machine-state notice", async ({ page }) => {
    await applyMockApi(page, "single-host", {});
    await serve(page, [
      ["**/api/groups", recorded("machine-state.groups")],
      ["**/api/health", recorded("machine-state.health")],
      ["**/api/view", recorded("machine-state.view")],
    ]);
    await scanCollapsedThenExpanded(
      page,
      "machine-state-notice",
      "See all 6 machine-state files in Configuration Files",
    );
  });

  test("the not-carried notice", async ({ page }) => {
    await applyMockApi(page, "single-host", {
      "/api/health": path.join(RECORDED, "files-no-tuned.health.json"),
    });
    const view = {
      ...JSON.parse(recorded("files-no-tuned.view")),
      not_carried_packages: [CRONIE, FIREWALLD, PYTHON3_FIREWALL],
      not_carried_notice: NOTICE_BOTH,
    };
    await serve(page, [
      ["**/api/groups", recorded("files-no-tuned.groups")],
      ["**/api/view", JSON.stringify(view)],
    ]);
    await scanCollapsedThenExpanded(
      page,
      "not-carried-notice",
      "See all 3 not-carried packages in Packages",
    );
  });
});

test.describe("Accessibility: the Not carried group", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("its named rows and the count line, collapsed then expanded", async ({
    page,
  }) => {
    await applyMockApi(page, "single-host", {
      "/api/health": path.join(RECORDED, "files-no-tuned.health.json"),
    });
    const view = {
      ...JSON.parse(recorded("files-no-tuned.view")),
      not_carried_packages: [CRONIE, FIREWALLD, CHRONY_CHANGED, PYTHON3_FIREWALL],
      not_carried_notice: NOTICE_BOTH,
    };
    for (const [route, body] of [
      ["**/api/groups", recorded("files-no-tuned.groups")],
      ["**/api/view", JSON.stringify(view)],
    ]) {
      await page.route(route, (r) =>
        r.fulfill({ status: 200, contentType: "application/json", body }),
      );
    }
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();

    const group = page.getByTestId("not-carried-group");
    await group.getByRole("button", { name: /not carried \(4\)/i }).click();
    const rest = group.getByRole("button", {
      name: "1 other package with no enabled unit and no changed files",
    });
    await expect(rest).toHaveAttribute("aria-expanded", "false");
    await expectStrict(page, ['[data-testid="not-carried-group"]']);

    await rest.click();
    await expect(rest).toHaveAttribute("aria-expanded", "true");
    await expect(
      group.getByRole("button", { name: "Include python3-firewall" }),
    ).toBeVisible();
    await expectStrict(page, ['[data-testid="not-carried-group"]']);
  });
});

test.describe("Accessibility: the fleet flows", () => {
  const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
  const CONTROLS = '[data-testid="disposition-control"]';

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function openFleet(page: Page, view: string) {
    await applyMockApi(page, "aggregate-3", {
      "/api/aggregate/view": path.join(FIXTURES, "aggregate", view),
    });
    // Nothing here applies an op: a post would mean a control sent one
    // on its own.
    await page.route("**/api/op", (route) =>
      route.fulfill({ status: 500, contentType: "application/json", body: "{}" }),
    );
    await page.goto("/");
    await expect(page.getByTestId("aggregate-app").locator(".inspectah-statsbar")).toBeVisible({
      timeout: 10_000,
    });
  }

  async function section(page: Page, name: RegExp) {
    await page.getByTestId("aggregate-sidebar").getByRole("link", { name }).click();
  }

  test("the package rows' controls and the warn confirmation", async ({ page }) => {
    await openFleet(page, "fleet-rows-aggregate-view.json");
    const jq = page.getByTestId("package-row-jq.x86_64");
    await expect(jq.getByTestId("disposition-fleet")).toHaveText(
      "on 20/20, included on 15, 3 by an edit",
    );
    const localtool = page.getByTestId("package-row-localtool.x86_64");
    await expect(localtool.getByTestId("disposition-reason-label")).toHaveText(
      "Unknown provenance",
    );
    await expectStrict(page, [CONTROLS]);

    await localtool.getByRole("checkbox", { name: "localtool.x86_64" }).click();
    const dialog = page.getByRole("dialog", { name: "Include a package with no repo source?" });
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await expectStrict(page, ['[role="dialog"]']);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
  });

  test("the package rows' RPM labels, in the list and under an excluded repo", async ({
    page,
  }) => {
    const label = '[data-testid="fleet-rpm-state"]';
    await openFleet(page, "rpm-needed-aggregate-view.json");
    const needed = page.getByTestId("package-row-vendor-tool.x86_64");
    await expect(needed.getByText("RPM needed", { exact: true })).toBeVisible();
    await expect(needed.getByRole("checkbox", { name: "vendor-tool.x86_64" })).toBeEnabled();
    await expect(
      page.getByTestId("package-row-vendor-agent.x86_64").getByText("RPM from host cache"),
    ).toBeVisible();
    await expect(page.locator(label)).toHaveCount(2);
    await expect(page.getByRole("button", { name: /upload/i })).toHaveCount(0);
    await expectStrict(page, [label, '[data-testid="individual-packages-zone"]']);

    // One of the two is included.
    await openFleet(page, "../sequences/repo-disagree/20-disabled-one-included.json");
    const zone = page.getByTestId("excluded-zone");
    await expect(zone.locator(label)).toHaveText(["RPM needed", "RPM needed"]);
    await expect(zone.getByText(/Turn the repository on under Repositories/)).toBeVisible();
    await expectStrict(page, ['[data-testid="excluded-zone"]']);
  });

  test("the sidebar's Exclude all menus and the Packages confirmation", async ({ page }) => {
    await openFleet(page, "aggregate-view.json");
    await page.getByRole("button", { name: "Actions for Packages" }).click();
    await expect(page.getByRole("menuitem", { name: "Exclude all" })).toBeVisible();
    await expectStrict(page, [
      '[data-testid="aggregate-sidebar"]',
      ".pf-v6-c-menu:has([data-testid='exclude-all-packages'])",
    ]);
    await page.getByRole("menuitem", { name: "Exclude all" }).click();
    await expect(page.getByRole("dialog", { name: "Confirm package exclusion" })).toBeVisible();
    await expectStrict(page, ['[role="dialog"]']);
  });

  test("the configuration rows' controls, with their versions", async ({ page }) => {
    await openFleet(page, "aggregate-view.json");
    await section(page, /^Configuration Files /);
    const chrony = page.getByTestId("aggregate-item-row").filter({ hasText: "/etc/chrony.conf" });
    await expect(chrony.getByTestId("disposition-fleet")).toHaveText("on 3/3, included on 3");
    await expectStrict(page, [CONTROLS]);
  });

  test("the unit rows' controls", async ({ page }) => {
    await openFleet(page, "unit-states-aggregate-view.json");
    await section(page, /^Systemd units /);
    await expect(
      page.getByTestId("aggregate-item-row").filter({ hasText: "chronyd.service" }),
    ).toBeVisible();
    await expectStrict(page, [CONTROLS]);
  });

  test("the groups: rows whose hosts differ are first and open, and a key opens the last", async ({
    page,
  }) => {
    await openFleet(page, "variant-kinds-aggregate-view.json");
    const groups = page.locator(".aggregate-zone-group");
    const rows = page.getByTestId("aggregate-item-row");
    // Every unit row differs, so the section is one open list: the target
    // whose version is chosen, then the unit whose hosts disagree.
    await section(page, /^Systemd units /);
    await expect(rows).toHaveText([/default\.target/, /chronyd\.service/]);
    await expect(groups).toHaveCount(0);

    // An environment in two versions, over two programs on every host that
    // no scan compares. The closed group's name counts their notes.
    await section(page, /^Non-RPM Software /);
    await expect(groups.locator(".aggregate-zone-group__label")).toHaveText([
      "Versions differ, or on few hosts",
      "Same on every host",
    ]);
    await expect(rows.filter({ hasText: "/opt/app/venv" })).toBeVisible();
    await expect(rows.first()).toContainText("/opt/app/venv");
    await groups.getByRole("button", { name: "Same on every host 2 (2 with a note)" }).click();
    const program = rows.filter({ hasText: "/opt/a/tool" });
    await expect(program).toHaveAccessibleDescription("Not fully compared between hosts.");
    await expectStrict(page, [
      ".aggregate-zone-group .pf-v6-c-expandable-section__toggle",
      '[data-testid="aggregate-item-comparison-note"]',
    ]);

    // A file alike on every host but for a value that redaction replaced.
    await section(page, /^Configuration Files /);
    await groups.getByRole("button", { name: "Same on every host 1 (1 with a note)" }).click();
    await expect(
      rows.filter({ hasText: "/etc/app/db.conf" }).getByTestId("aggregate-item-comparison-note"),
    ).toHaveText("Redacted values may differ between hosts.");
    await expectStrict(page, ['[data-testid="aggregate-item-comparison-note"]']);

    // Only the last group starts closed, and the keyboard opens it.
    await openFleet(page, "aggregate-view.json");
    await section(page, /^Configuration Files /);
    const last = groups.getByRole("button", { name: /^Same on every host/ });
    await expect(last).toHaveAttribute("aria-expanded", "false");
    await expect(groups.getByRole("button", { name: /^Versions differ/ })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    await expectStrict(page, [".aggregate-zone-group .pf-v6-c-expandable-section__toggle"]);
    await last.press("Enter");
    await expect(rows.filter({ hasText: "/etc/sysconfig/network" })).toBeVisible();
  });

  test("the value rows' and the file-context rules' controls", async ({ page }) => {
    await openFleet(page, "variant-kinds-aggregate-view.json");
    await section(page, /^System Tuning /);
    const tuned = page.getByTestId("aggregate-item-row").filter({ hasText: "throughput-performance" });
    await tuned.getByRole("button", { name: /2 variants/ }).click();
    await expect(page.getByRole("radiogroup", { name: "Tuned profile" })).toBeVisible();
    await expectStrict(page, [CONTROLS, '[data-testid="variant-view"]']);

    await section(page, /^Systemd units /);
    await expect(
      page.getByTestId("aggregate-item-row").filter({ hasText: "default.target" }),
    ).toBeVisible();
    await expectStrict(page, [CONTROLS]);

    await section(page, /^Security & Access Control /);
    await expect(page.getByTestId("fcontext-rule").first()).toBeVisible();
    await expectStrict(page, [CONTROLS]);
  });

  test("the machine-state controls, the identity confirmation and the read-only per-host values", async ({
    page,
  }) => {
    await openFleet(page, "machine-state-aggregate-view.json");
    await section(page, /^Configuration Files/);
    const block = page.getByTestId("machine-state-group");
    await block.getByRole("button", { name: /^Machine state \(3\)/ }).click();
    const hostname = block.getByTestId("machine-state-row-/etc/hostname");
    const values = '[data-testid="machine-state-values-/etc/hostname"]';
    const disclosure = hostname.getByRole("button", { name: "Each host's value (3)" });
    await expect(disclosure).toHaveAttribute("aria-expanded", "false");
    await expectStrict(page, ['[data-testid="machine-state-group"]', values]);

    // The disclosure open: each host's value, read-only, no picker.
    await disclosure.click();
    await expect(disclosure).toHaveAttribute("aria-expanded", "true");
    await expect(hostname.getByTestId("machine-state-value")).toHaveCount(3);
    await expect(hostname.getByRole("radio")).toHaveCount(0);
    await expect(hostname.getByRole("checkbox")).toHaveCount(0);
    await expectStrict(page, ['[data-testid="machine-state-group"]', values]);

    // The identity file's include asks first, naming its hosts.
    await block
      .getByTestId("machine-state-row-/etc/iscsi/initiatorname.iscsi")
      .getByRole("checkbox", { name: "Include /etc/iscsi/initiatorname.iscsi" })
      .click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByTestId("confirm-shared-hosts")).toContainText("ms-a.example.com");
    await expectStrict(page, ['[role="dialog"]']);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
  });

  test("the excluded-repo members' controls and the grouped sort controls", async ({ page }) => {
    // The `vendor` repo excluded in refine with both members included by
    // hand: they are listed under excluded repos, each with the control.
    await openFleet(page, "../sequences/repo-disagree/10-disabled-all-included.json");
    const zone = page.getByTestId("excluded-zone");
    await expect(zone.getByTestId("disposition-fleet")).toHaveCount(2);
    await expectStrict(page, ['[data-testid="excluded-zone"]', ".inspectah-sort-header--grouped"]);
  });

  test("an excluded repository's package a search opens", async ({ page }) => {
    const recording = "../sequences/repo-disagree/01-after-exclude.json";
    await openFleet(page, recording);
    // Enough packages for the excluded area to start collapsed.
    const view = JSON.parse(
      fs.readFileSync(path.join(FIXTURES, "aggregate", recording), "utf-8"),
    );
    const rows = view.sections.find((s: { id: string }) => s.id === "packages").zones
      .near_consensus.items;
    const tools = rows.find(
      (r: { item_id: { key: { name: string } } }) => r.item_id.key.name === "vendor-tools",
    );
    for (let i = 0; i < 60; i++) {
      const copy = structuredClone(tools);
      copy.item_id.key.name = `filler-${i}`;
      rows.unshift(copy);
    }
    await page.route("**/api/aggregate/view", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(view),
      }),
    );
    await page.reload();
    const zone = page.getByTestId("excluded-zone");
    await expect(zone.getByRole("button", { name: "Show 62 excluded" })).toBeVisible();
    await section(page, /^System Tuning/);

    await page.getByLabel("Search all sections").fill("vendor-tools");
    await page.getByLabel("Search all sections").press("Enter");
    const checkbox = zone.getByRole("checkbox", { name: "vendor-tools.x86_64" });
    await expect(checkbox).toBeFocused();
    await expect(checkbox).toBeInViewport();
    await expect(zone.getByRole("button", { name: "Hide 62 excluded" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    // Nothing that runs later takes the focus away.
    await page.waitForTimeout(300);
    await expect(checkbox).toBeFocused();
    await expectStrict(page, ['[data-testid="excluded-zone"]']);
  });

  test("the not-carried notice before the download", async ({ page }) => {
    await openFleet(page, "not-carried-aggregate-view.json");
    await page.getByRole("button", { name: /^export$/i }).click();
    const notice = page.getByTestId("not-carried-notice");
    await expect(notice).toContainText("1 package that owns an enabled unit will not be carried");
    await expectStrict(page, ['[role="dialog"]']);

    // Expanded: the details in place, with the link to the group.
    await notice.getByRole("button", { name: "Show details" }).click();
    await expect(notice.getByRole("button", { name: "Hide details" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    const link = notice.getByRole("button", {
      name: "See the not-carried package in Packages",
    });
    await expect(link).toBeVisible();
    await expectStrict(page, ['[role="dialog"]']);

    // The group the link opens.
    await link.click();
    const group = page.getByTestId("not-carried-group");
    await expect(group.getByRole("button", { name: "Include rhc" })).toBeVisible();
    await expectStrict(page, ['[data-testid="not-carried-group"]']);
  });

  test("the notice of selected packages the image will not have", async ({ page }) => {
    await openFleet(page, "../sequences/rpm-needed-fleet/02-after-repo-exclude.json");
    await page.getByRole("button", { name: /^export$/i }).click();
    const dialog = page.getByRole("dialog");
    const notice = dialog.getByTestId("missing-rpm-notice");
    await expect(
      notice.getByRole("heading", { name: "2 selected packages will not be installed" }),
    ).toBeVisible();
    await expect(notice.getByRole("listitem")).toHaveText([
      "openh264.x86_64 from epel-cisco-openh264",
      "vendor-tool.x86_64",
    ]);
    await expect(dialog.getByRole("button", { name: "Export" })).toBeEnabled();
    await expectStrict(page, ['[role="dialog"]']);

    // A name leads to its row, which keeps the focus the dialog returns.
    await notice.getByRole("button", { name: "See vendor-tool.x86_64 in Packages" }).click();
    await expect(dialog).toHaveCount(0);
    const row = page.getByTestId("package-row-vendor-tool.x86_64");
    await expect(row).toBeFocused();
    await page.waitForTimeout(300);
    await expect(row).toBeFocused();
    await expect(row).toBeInViewport();
  });

  test("the tmpfiles.d owner notice", async ({ page }) => {
    await openFleet(page, "tmpfiles-owner-aggregate-view.json");
    await section(page, /^Configuration Files /);
    const notice = page.getByTestId("tmpfiles-owner-notice");
    await expect(notice.getByTestId("tmpfiles-owner-row")).toHaveCount(1);
    await expect(notice.getByTestId("tmpfiles-owner-remedy")).toBeVisible();
    await expectStrict(page, ['[data-testid="tmpfiles-owner-notice"]']);
  });

  test("the notification of packages a repo switch left unchanged", async ({ page }) => {
    await openFleet(page, "../sequences/repo-disagree/00-enabled-all-excluded.json");
    // The recorded op answer with `left_unchanged` set by hand: no recorded
    // fleet's cascade reaches a `warn` row (a fleet merges no package
    // groups, and the presets' repo members are not repo-less). The id is
    // the recorded fleet-rows `localtool` row's.
    const { _status: _, ...answer } = JSON.parse(
      fs.readFileSync(path.join(FIXTURES, "post-responses", "op", "success.json"), "utf-8"),
    );
    await page.route("**/api/op", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          ...answer,
          left_unchanged: [{ kind: "Package", key: { name: "localtool", arch: "x86_64" } }],
        }),
      }),
    );
    await page.getByRole("switch").first().click();
    const toasts = page.getByTestId("aggregate-toasts");
    await expect(toasts).toContainText(
      "1 package needs confirmation and stayed excluded: localtool.x86_64.",
    );
    await expectStrict(page, ['[data-testid="aggregate-toasts"]']);
  });
});

/**
 * Config reason pills are coloured by reason (Modified blue, Unowned
 * purple, Orphaned orange, a row that needs review red). Each colour's text
 * must hold contrast on its fill in both themes, so the rows are scanned
 * with every WCAG A and AA rule, colour contrast included, light and dark.
 */
test.describe("Accessibility: config reason pills", () => {
  const REASONS: [string, string, string, Record<string, null>][] = [
    ["/etc/modprobe.d/driftify.conf", "unowned", "config_unowned", { site: null }],
    ["/etc/systemd/system/sshd.service", "rpm_owned_modified", "config_modified", { site: null }],
    ["/etc/init.d/legacy-app", "orphaned", "config_orphaned", { site: null }],
    ["/etc/app/token.conf", "unowned", "unresolved_redaction_hint", { investigate: null }],
  ];

  /** Serve the recorded host with one config row per reason, then open Configuration Files. */
  async function openConfigRows(page: Page) {
    await applyMockApi(page, "single-host", {});
    const view = JSON.parse(recorded("row-families.view"));
    const template = view.config_files[0];
    view.config_files = REASONS.map(([path, kind, reason, bucket]) => {
      const base = view.config_files.find(
        (c: { entry: { path: string } }) => c.entry.path === path,
      ) ?? template;
      return {
        ...base,
        entry: { ...base.entry, path, kind },
        triage: { ...base.triage, primary_reason: reason, triage: { mode: "single_host", ...bucket } },
      };
    });
    for (const [route, body] of [
      ["**/api/health", recorded("row-families.health")],
      ["**/api/groups", recorded("row-families.groups")],
      ["**/api/view", JSON.stringify(view)],
      ["**/api/snapshot/sections", recorded("row-families.sections")],
    ] as const) {
      await page.route(route, (r) =>
        r.fulfill({ status: 200, contentType: "application/json", body }),
      );
    }
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await page
      .getByRole("navigation", { name: "Sections" })
      .getByRole("link", { name: /^Configuration Files$/ })
      .click();
  }

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const dark of [false, true]) {
    test(`the pills hold contrast in the ${dark ? "dark" : "light"} theme`, async ({ page }) => {
      // Set before the page loads: toggling the class on a loaded page
      // scans PatternFly's colour transition mid-way.
      await page.emulateMedia({ colorScheme: dark ? "dark" : "light" });
      await openConfigRows(page);
      await expect(page.locator("html")).toHaveClass(
        dark ? /pf-v6-theme-dark/ : /^(?!.*pf-v6-theme-dark)/,
      );
      for (const [text, colour] of [
        ["Unowned", "purple"],
        ["Modified", "blue"],
        ["Orphaned", "orange"],
        ["Unresolved redaction hint", "red"],
      ]) {
        await expect(
          page.locator(`.pf-v6-c-label.pf-m-${colour}`, { hasText: text }).first(),
        ).toBeVisible();
      }
      const results = await new AxeBuilder({ page })
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
        .include('[data-testid^="decision-item-configs:"]')
        .analyze();
      expect(
        results.violations.map(
          (v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`,
        ),
      ).toEqual([]);
    });
  }
});
