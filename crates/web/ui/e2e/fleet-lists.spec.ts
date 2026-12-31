// The fleet page's lists of rows: their structure, the one row of each that
// is in the Tab order, and the keys on a row. And an accessibility check of
// each whole section, in both themes, with every group and a detail open.
import { test, expect, type Locator, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks, mockSequence } from "./helpers/mock-api";

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
const VARIANT_KINDS = "aggregate/variant-kinds-aggregate-view.json";
const ROW = "aggregate-item-row";

async function openFleet(page: Page, view: string, section: string): Promise<void> {
  await applyMockApi(page, "aggregate-3", { "/api/aggregate/view": path.join(FIXTURES, view) });
  await page.goto(`/#${section}`);
  await expect(page.getByTestId("aggregate-content")).toBeVisible();
}

/** Tab from the sidebar into the section's content. */
async function tabIntoContent(page: Page): Promise<void> {
  await page.getByTestId("aggregate-sidebar").getByRole("link").last().focus();
  for (let presses = 0; presses < 30; presses += 1) {
    await page.keyboard.press("Tab");
    if (await page.evaluate(() => !!document.activeElement?.closest("[data-fleet-list]"))) return;
  }
  throw new Error("Tab reached no list");
}

const focusedIn = (row: Locator) => row.evaluate((el) => el.contains(document.activeElement));

test.describe("Fleet lists", () => {
  test.afterEach(async ({ page }) => clearMocks(page));

  test("Tab stops at one row, goes through its open detail, then leaves the list", async ({
    page,
  }) => {
    await openFleet(page, VARIANT_KINDS, "units");
    const rows = page.getByRole("list", { name: "Systemd units" }).getByTestId(ROW);
    expect(await rows.count()).toBeGreaterThan(1);
    const [first, second] = [rows.nth(0), rows.nth(1)];

    await tabIntoContent(page);
    await expect(first).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(first.getByTestId("variant-view")).toBeVisible();
    await expect(first).toBeFocused();

    await page.keyboard.press("Tab");
    await expect(first.getByTestId("disposition-switch")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(first.getByTestId("disposition-fleet")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(first.locator("[aria-expanded=true][aria-controls]").first()).toBeFocused();
    let inDetail = 0;
    for (; inDetail < 40; inDetail += 1) {
      await page.keyboard.press("Tab");
      if (!(await focusedIn(first))) break;
      expect(
        await page.evaluate(() => !!document.activeElement?.closest('[data-testid="variant-view"]')),
      ).toBe(true);
    }
    expect(inDetail).toBeGreaterThan(1);
    expect(await focusedIn(second)).toBe(false);

    // Back into the list by its end: the last control of the same row.
    await page.keyboard.press("Shift+Tab");
    expect(await focusedIn(first)).toBe(true);
  });

  test("j, k, g and G move the current row, and Tab follows it", async ({ page }) => {
    await openFleet(page, VARIANT_KINDS, "units");
    const rows = page.getByRole("list", { name: "Systemd units" }).getByTestId(ROW);
    const last = (await rows.count()) - 1;
    await tabIntoContent(page);
    await page.keyboard.press("j");
    await expect(rows.nth(1)).toBeFocused();
    await page.keyboard.press("k");
    await expect(rows.nth(0)).toBeFocused();
    await page.keyboard.press("G");
    await expect(rows.nth(last)).toBeFocused();
    await page.keyboard.press("Tab");
    expect(await focusedIn(rows.nth(last))).toBe(true);
    await page.keyboard.press("Shift+Tab");
    await expect(rows.nth(last)).toBeFocused();
    await page.keyboard.press("g");
    await expect(rows.nth(0)).toBeFocused();
    await expect(rows.and(page.locator('[tabindex="0"]'))).toHaveCount(1);
  });

  test("Space toggles, Enter opens and Escape closes, and focus stays on the row", async ({
    page,
  }) => {
    const view = "aggregate/kernel-arguments-aggregate-view.json";
    await openFleet(page, view, "system_tuning");
    await mockSequence(
      page,
      "/api/aggregate/view",
      [path.join(FIXTURES, view), "sequences/kernel-arguments-fleet/01-after-exclude.json"],
      { triggerOn: "/api/op" },
    );
    const nosmt = page.getByRole("listitem", { name: /^nosmt, / });
    await tabIntoContent(page);
    await expect(nosmt).toBeFocused();
    await page.keyboard.press("Space");
    await expect(nosmt).toHaveAccessibleName("nosmt, excluded");
    await expect(nosmt).toBeFocused();
    await expect(page.getByTestId("variant-view")).toHaveCount(0);

    await page.keyboard.press("Enter");
    await expect(nosmt.getByTestId("variant-view")).toBeVisible();
    await expect(nosmt).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("variant-view")).toHaveCount(0);
    await expect(nosmt).toBeFocused();
  });

  test("a package keeps focus through a toggle and its undo", async ({ page }) => {
    const view = "aggregate/aggregate-view.json";
    await openFleet(page, view, "packages");
    const sequence = "sequences/aggregate-toggle-undo";
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        path.join(FIXTURES, view),
        `${sequence}/01-after-toggle.json`,
        `${sequence}/02-after-undo.json`,
      ],
      { triggerOn: ["/api/op", "/api/undo"] },
    );
    const vim = page.getByTestId("package-row-vim-enhanced.x86_64");
    await tabIntoContent(page);
    const count = await page.locator('[data-fleet-list="packages"] > li').count();
    for (let i = 1; i < count; i += 1) {
      if (await vim.evaluate((el) => el === document.activeElement)) break;
      await page.keyboard.press("j");
    }
    await expect(vim).toBeFocused();
    await page.keyboard.press("Space");
    await expect(vim).toHaveAccessibleName("vim-enhanced.x86_64, included");
    await expect(vim).toBeFocused();
    await page.keyboard.press("ControlOrMeta+z");
    await expect(vim).toHaveAccessibleName("vim-enhanced.x86_64, excluded");
    await expect(vim).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(vim.getByTestId("disposition-switch")).toBeFocused();
  });

  test("holding Space on a package sends one change and never scrolls", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 320 });
    const view = "aggregate/aggregate-view.json";
    await openFleet(page, view, "packages");
    await mockSequence(
      page,
      "/api/aggregate/view",
      [path.join(FIXTURES, view), "sequences/aggregate-toggle-undo/01-after-toggle.json"],
      { triggerOn: "/api/op" },
    );
    let sent = 0;
    let answer = () => {};
    const held = new Promise<void>((resolve) => (answer = resolve));
    await page.route("**/api/op", async (route) => {
      sent += 1;
      await held;
      await route.fallback();
    });
    const vim = page.getByTestId("package-row-vim-enhanced.x86_64");
    await vim.focus();
    const content = page.getByTestId("aggregate-content");
    const below = () => content.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop);
    // It has somewhere to scroll to, or the check below says nothing.
    const before = await below();
    expect(before).toBeGreaterThan(50);
    // Each further `down` with no `up` is a repeat.
    for (let i = 0; i < 5; i += 1) await page.keyboard.down("Space");
    await expect(vim.getByTestId("disposition-switch")).toBeDisabled();
    for (let i = 0; i < 5; i += 1) await page.keyboard.down("Space");
    answer();
    await expect(vim).toHaveAccessibleName("vim-enhanced.x86_64, included");
    for (let i = 0; i < 5; i += 1) await page.keyboard.down("Space");
    await page.keyboard.up("Space");
    await expect(vim).toBeFocused();
    expect(await below()).toBe(before);
    expect(sent).toBe(1);
  });

  test("a review link makes its row the current one", async ({ page }) => {
    await openFleet(page, VARIANT_KINDS, "packages");
    const banner = page.getByRole("region", { name: "Versions to review" });
    await banner.getByRole("button", { name: /^Not reviewed in other sections/ }).click();
    await banner.getByRole("button", { name: "Navigate to /etc/app/tier.conf" }).click();
    const row = page.getByTestId(ROW).filter({ hasText: "/etc/app/tier.conf" });
    await expect(row).toBeFocused();
    await expect(row).toHaveAttribute("tabindex", "0");
    await page.keyboard.press("Tab");
    await expect(row.getByTestId("disposition-switch")).toBeFocused();
  });

  test("a click on a control makes its row the current one", async ({ page }) => {
    await openFleet(page, VARIANT_KINDS, "units");
    const rows = page.getByRole("list", { name: "Systemd units" }).getByTestId(ROW);
    await rows.nth(1).getByRole("button", { name: "Details of chronyd.service" }).click();
    await expect(rows.nth(1).getByTestId("item-detail-pane")).toBeVisible();
    await expect(rows.nth(1)).toHaveAttribute("tabindex", "0");
    await expect(rows.nth(0)).toHaveAttribute("tabindex", "-1");
  });
});

/** Every section the recorded fleets have, by the view that fills it. */
const SECTIONS: [string, string[]][] = [
  [
    VARIANT_KINDS,
    [
      "packages",
      "config",
      "units",
      "system_tuning",
      "selinux",
      "non_rpm_software",
      "language_packages",
      "unmanaged_files",
    ],
  ],
  ["aggregate/aggregate-view.json", ["packages", "config", "units"]],
  ["aggregate/fleet-rows-aggregate-view.json", ["packages", "containers"]],
  ["aggregate/machine-state-aggregate-view.json", ["config", "users_groups"]],
];

/** What a violation says, element by element. */
async function violations(page: Page): Promise<string[]> {
  // Let transitions settle: a fading section reads as low contrast.
  await page.evaluate(() =>
    Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
  );
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  return results.violations.flatMap((v) =>
    v.nodes.map((n) => `${v.id} (${v.impact}): ${n.target} ${n.failureSummary}`),
  );
}

for (const theme of ["light", "dark"] as const) {
  test.describe(`Whole-page accessibility, ${theme} theme`, () => {
    test.beforeEach(async ({ page }) => {
      await page.addInitScript((t) => localStorage.setItem("inspectah-theme", t), theme);
    });
    test.afterEach(async ({ page }) => clearMocks(page));

    for (const [view, sections] of SECTIONS) {
      for (const section of sections) {
        test(`${section} of ${path.basename(view, ".json")}`, async ({ page }) => {
          await openFleet(page, view, section);
          const content = page.getByTestId("aggregate-content");
          const group = content.getByRole("button", { name: /^Same on every host/ });
          if (await group.count()) await group.click();
          expect(await violations(page)).toEqual([]);

          // And with each row that opens, open: one is open at a time.
          for (const button of await content.locator("button.aggregate-item-row__variants").all()) {
            await button.click();
            await expect(button).toHaveAttribute("aria-expanded", "true");
            expect(await violations(page)).toEqual([]);
          }
        });
      }
    }

    test("a single host's package groups", async ({ page }) => {
      await applyMockApi(page, "single-host", {
        "/api/view": path.join(FIXTURES, "single-host/view-with-groups.json"),
      });
      await page.goto("/");
      const group = page.getByTestId("group-row-Web Server");
      await expect(group).toBeVisible();
      expect(await violations(page)).toEqual([]);
      await group.locator("[aria-expanded]").first().click();
      await expect(group.getByRole("list")).toBeVisible();
      expect(await violations(page)).toEqual([]);
    });
  });
}
