// The fleet page's lists of rows: their structure, the one row of each that
// is in the Tab order, and the keys on a row. And an accessibility check of
// each whole section, in both themes, with every group and each detail open.
import { test, expect, type Locator, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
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

  test("Escape in the filter returns focus to the row, or to the list's current one", async ({
    page,
  }) => {
    await openFleet(page, VARIANT_KINDS, "units");
    const rows = page.getByRole("list", { name: "Systemd units" }).getByTestId(ROW);
    const filter = page.getByRole("textbox", { name: "Filter section items" });
    await rows.nth(1).focus();
    await page.keyboard.press("/");
    await expect(filter).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(filter).toHaveCount(0);
    await expect(rows.nth(1)).toBeFocused();
    // With every row filtered away and drawn again.
    await page.keyboard.press("/");
    await filter.fill("no such unit");
    await expect(rows).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect
      .poll(() => page.evaluate(() => document.activeElement?.matches('[data-item-id][tabindex="0"]')))
      .toBe(true);
  });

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

  for (const [left, after] of [
    ["no row", {}],
    ["closed groups only", { near_consensus: ["/n"], consensus: ["/x", "/a"] }],
  ] as const) {
    test(`the section heading takes a gone row's focus with ${left} left`, async ({ page }) => {
      const recorded = JSON.parse(fs.readFileSync(path.join(FIXTURES, VARIANT_KINDS), "utf-8"));
      type Zones = Partial<Record<"divergent" | "near_consensus" | "consensus", readonly string[]>>;
      /** The recorded view, its Configuration Files being `zones`' paths. */
      const viewOf = (generation: number, zones: Zones) => {
        const view = structuredClone(recorded);
        const config = view.sections.find((s: { id: string }) => s.id === "config");
        const row = config.zones.consensus.items[0];
        for (const zone of Object.keys(config.zones)) {
          const items = (zones[zone as keyof Zones] ?? []).map((file) => ({
            ...row,
            item_id: { kind: "Config", key: { path: file } },
          }));
          config.zones[zone] = { count: items.length, items };
        }
        return { ...view, generation };
      };
      await applyMockApi(page, "aggregate-3");
      let shown = viewOf(1, { divergent: ["/a"], near_consensus: ["/n"], consensus: ["/x"] });
      await page.route("**/api/aggregate/view", (route) => route.fulfill({ json: shown }));
      await page.route("**/api/op", (route) => {
        shown = viewOf(2, after);
        return route.fulfill({ json: shown });
      });
      await page.goto("/#config");
      await page.getByRole("button", { name: /^On at least half the hosts/ }).click();
      await page.getByRole("listitem", { name: /^\/a, / }).focus();
      await page.keyboard.press("Space");
      await expect(page.getByRole("button", { name: /^Versions differ/ })).toHaveCount(0);
      const heading = page.getByRole("heading", { name: "Configuration Files", level: 2 });
      await expect(heading).toBeFocused();
      await expect(page.getByTestId(ROW).filter({ visible: true })).toHaveCount(0);
    });
  }

  test("a row a filter hides leaves the focus in the filter's field", async ({ page }) => {
    await openFleet(page, VARIANT_KINDS, "units");
    await page.getByTestId(ROW).first().focus();
    await page.keyboard.press("/");
    await page.keyboard.type("no such unit");
    await expect(page.getByTestId(ROW)).toHaveCount(0);
    await expect(page.getByLabel("Filter section items")).toBeFocused();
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

/** Every section the recorded fleets have, by the view that fills it, with
 * the name of each control in it that opens a detail once its groups are open. */
const SECTIONS: [string, Record<string, string[]>][] = [
  [
    VARIANT_KINDS,
    {
      packages: [
        "2 versions of archive.repo",
        "2 versions of extra.repo",
        "2 versions of vendor.repo",
        "2 versions of redhat.repo",
      ],
      config: [
        "3 variants of /etc/app/tier.conf",
        "Details of /etc/app/db.conf",
        "2 versions of syspurpose.json",
      ],
      units: ["2 variants of default.target", "Details of chronyd.service"],
      system_tuning: ["2 variants of throughput-performance", "2 variants of hugepages=1024"],
      selinux: ["Details of tcp:8080", "Details of tcp:8443"],
      non_rpm_software: [
        "Details of /opt/app/venv",
        "Details of /opt/a/tool",
        "Details of /opt/b/tool",
      ],
      language_packages: ["2 variants of pip:/opt/app/venv"],
      unmanaged_files: [
        "2 variants of /opt/tool/bin",
        "Details of /opt/tool/current",
        "Details of /opt/tool/helper",
      ],
    },
  ],
  [
    "aggregate/aggregate-view.json",
    {
      packages: [],
      config: ["2 variants of /etc/chrony.conf", "Details of /etc/sysconfig/network"],
      units: ["Details of httpd.service"],
    },
  ],
  [
    "aggregate/fleet-rows-aggregate-view.json",
    {
      packages: [
        "Repo conflict for tmux.x86_64: 2 sources",
        "1 package with no enabled unit and no changed files",
      ],
      containers: ["2 variants of /srv/app/compose.yaml"],
    },
  ],
  [
    "aggregate/machine-state-aggregate-view.json",
    {
      config: ["Each host's value (3)", "2 versions of syspurpose.json"],
      users_groups: [],
    },
  ],
];

/** The controls that open a group of rows, or the review list. */
const GROUPS = /^(Same on every host|Machine state|Not carried|Not reviewed in other sections)/;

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
      for (const [section, details] of Object.entries(sections)) {
        test(`${section} of ${path.basename(view, ".json")}`, async ({ page }) => {
          test.slow(); // One scan of the page for each detail.
          await openFleet(page, view, section);
          const closed = page
            .getByTestId("aggregate-content")
            .locator('button[aria-expanded="false"]');
          const groups = closed.filter({ hasText: GROUPS });
          while (await groups.count()) await groups.first().click();
          expect(await violations(page)).toEqual([]);

          // And with each detail open. A row's closes the row's before it.
          await expect(closed).toHaveCount(details.length);
          for (const name of details) {
            const button = page.getByRole("button", { name, exact: true });
            await button.click();
            await expect(button).toHaveAttribute("aria-expanded", "true");
            const panel = await button.getAttribute("aria-controls");
            const detail =
              panel === null ? page.getByRole("dialog") : page.locator(`[id="${panel}"]`);
            await expect(detail).toBeVisible();
            await expect(detail).toHaveText(/\S/);
            expect(await violations(page)).toEqual([]);
            if (panel === null) await page.keyboard.press("Escape");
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
