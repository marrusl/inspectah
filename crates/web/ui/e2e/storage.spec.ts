// Mount points and /var directories (storage mounts spec § 12), on the
// `mounts` recording: fstab `/` and `/boot`, two swap lines, a repeated
// line, a CIFS mount with credentials and a long option string, a device
// given by a long `/dev/disk/by-id/` path, `/` and `/boot` mounted at scan
// time, and no LVM volumes. Served as the real router answered
// (crates/web/tests/system_tuning_fixtures_test.rs).
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";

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

const MAIN = ".inspectah-layout__main";

/** The row id the server gives a mount row (spec § 11.3). */
function rowId(...parts: (string | number)[]): string {
  return JSON.stringify(parts);
}

/** The fstab row whose device is the long `/dev/disk/by-id/` path. */
const LONG_DEVICE_ROW = rowId("fstab", "/srv/data", 0);
/** The CIFS row, whose option string is long and has no spaces. */
const CIFS_ROW = rowId("fstab", "/mnt/share", 0);

async function serveMounts(page: Page) {
  await applyMockApi(page, "single-host", {});
  for (const [route, file] of [
    ["**/api/health", "mounts.health"],
    ["**/api/groups", "mounts.groups"],
    ["**/api/view", "mounts.view"],
    ["**/api/snapshot/sections", "mounts.sections"],
  ] as const) {
    const body = recorded(file);
    await page.route(route, (r) =>
      r.fulfill({ status: 200, contentType: "application/json", body }),
    );
  }
}

async function open(page: Page, url = "/") {
  await page.goto(url);
  await expect(page.locator(".inspectah-statsbar")).toBeVisible();
}

function nav(page: Page) {
  return page.getByRole("navigation", { name: "Sections" });
}

function heading(page: Page, name: string) {
  return page.locator(MAIN).getByRole("heading", { level: 2, name, exact: true });
}

/** No violation of any impact, under any rule, inside the main content. */
async function expectMainClean(page: Page) {
  await page.evaluate(() =>
    Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
  );
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .include(MAIN)
    .analyze();
  expect(
    results.violations.map(
      (v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => `${n.target} ${n.failureSummary}`).join(" ")}`,
    ),
  ).toEqual([]);
}

/** Tab from where focus is until `target` has it, at most `limit` presses. */
async function tabTo(page: Page, target: ReturnType<Page["locator"]>, limit = 40) {
  for (let i = 0; i < limit; i++) {
    if (await target.evaluate((el) => el === document.activeElement)) return;
    await page.keyboard.press("Tab");
  }
  await expect(target).toBeFocused();
}

test.describe("Storage: Mount points and /var directories", () => {
  test.beforeEach(async ({ page }) => {
    await serveMounts(page);
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("the three mount groups render in order, LVM with its empty line", async ({ page }) => {
    await open(page);
    await nav(page).getByRole("link", { name: "Mount points" }).click();
    await expect(heading(page, "Mount points")).toBeFocused();
    const main = page.locator(MAIN);
    await expect(main.getByRole("heading", { level: 3 })).toHaveText([
      "fstab entries",
      "Mounted at scan time",
      "LVM volumes",
      "Mount credentials",
    ]);
    const lvm = main.locator("section", {
      has: page.getByRole("heading", { level: 3, name: "LVM volumes" }),
    });
    await expect(lvm).toContainText("No entries recorded in this snapshot.");
    await expect(lvm.getByRole("list")).toHaveCount(0);
  });

  test("a detail button expands its row; axe is clean collapsed and expanded", async ({ page }) => {
    await open(page);
    await nav(page).getByRole("link", { name: "Mount points" }).click();
    await expect(heading(page, "Mount points")).toBeFocused();
    await expectMainClean(page);

    const row = page.getByTestId(`context-item-${CIFS_ROW}`);
    const button = row.getByRole("button");
    await expect(button).toHaveAttribute("aria-expanded", "false");
    await button.click();
    await expect(button).toHaveAttribute("aria-expanded", "true");
    await expect(row.locator(".inspectah-context-row__detail")).toContainText(
      "credentials=/etc/myapp/cifs.creds",
    );
    await expectMainClean(page);
  });

  test("/var directories shows its empty state and is axe clean", async ({ page }) => {
    await open(page);
    await nav(page).getByRole("link", { name: "/var directories" }).click();
    await expect(heading(page, "/var directories")).toBeFocused();
    await expect(page.locator(MAIN)).toContainText("No /var directories recorded");
    await expectMainClean(page);
  });

  test("search reveals the fstab / and the mounted / as rows of their own", async ({ page }) => {
    await open(page);
    const search = page.getByLabel("Search all sections");
    for (const [label, id] of [
      ["Mount points · fstab entries", rowId("fstab", "/", 0)],
      ["Mount points · Mounted at scan time", rowId("mount", "/", 0)],
    ] as const) {
      await search.fill("rhel-root");
      const result = page
        .getByTestId("global-search-results")
        .getByRole("option")
        .filter({ hasText: label })
        .filter({ hasText: /\/$/ });
      await expect(result).toHaveCount(1);
      await result.click();
      await expect(page.getByTestId(`context-item-${id}`)).toBeFocused();
    }
  });

  test("key 6 with the Storage group collapsed opens Mount points, focus on its link", async ({
    page,
  }) => {
    await open(page);
    const toggle = nav(page).getByRole("button", { name: "Storage" });
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await page.locator(MAIN).click({ position: { x: 5, y: 5 } });
    await page.keyboard.press("6");
    await expect(heading(page, "Mount points")).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    const link = nav(page).getByRole("link", { name: "Mount points" });
    await expect(link).toHaveAttribute("aria-current", "page");
    await expect(link).toBeFocused();
  });

  test("key 6 on Mount points with Storage collapsed expands it, and the next click focuses its heading", async ({
    page,
  }) => {
    await open(page, "/#storage");
    await expect(heading(page, "Mount points")).toBeVisible();
    const toggle = nav(page).getByRole("button", { name: "Storage" });
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await page.locator(MAIN).click({ position: { x: 5, y: 5 } });
    await page.keyboard.press("6");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    const link = nav(page).getByRole("link", { name: "Mount points" });
    await expect(link).toHaveAttribute("aria-current", "page");
    await expect(link).toBeFocused();

    await nav(page).getByRole("link", { name: "/var directories" }).click();
    await expect(page).toHaveURL(/#var_directories$/);
    await expect(heading(page, "/var directories")).toBeFocused();
  });

  test("#var_directories survives Back, Forward and reload, focus on the heading", async ({
    page,
  }) => {
    await open(page, "/#var_directories");
    await expect(heading(page, "/var directories")).toBeVisible();

    await nav(page).getByRole("link", { name: "Mount points" }).click();
    await expect(page).toHaveURL(/#storage$/);
    await expect(heading(page, "Mount points")).toBeFocused();

    await page.goBack();
    await expect(page).toHaveURL(/#var_directories$/);
    await expect(heading(page, "/var directories")).toBeFocused();
    await expect(
      nav(page).getByRole("link", { name: "/var directories" }),
    ).toHaveAttribute("aria-current", "page");

    await page.goForward();
    await expect(page).toHaveURL(/#storage$/);
    await expect(heading(page, "Mount points")).toBeFocused();

    await page.goBack();
    await page.reload();
    await expect(page).toHaveURL(/#var_directories$/);
    await expect(heading(page, "/var directories")).toBeVisible();
  });

  for (const { width, height, panelOpen } of [
    { width: 1280, height: 800, panelOpen: true },
    { width: 1024, height: 768, panelOpen: false },
  ]) {
    test(`long values wrap inside their rows at ${width} px`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await open(page);
      const panel = page.locator(".inspectah-cf-panel");
      await expect(panel).toHaveClass(
        panelOpen ? /inspectah-cf-panel--open/ : /inspectah-cf-panel--collapsed/,
      );
      await nav(page).getByRole("link", { name: "Mount points" }).click();
      await expect(heading(page, "Mount points")).toBeFocused();

      // Expand the row with the longest option string too.
      await page.getByTestId(`context-item-${CIFS_ROW}`).getByRole("button").click();

      const main = page.locator(MAIN);
      const overflow = await main.evaluate((el) => el.scrollWidth - el.clientWidth);
      expect(overflow).toBeLessThanOrEqual(0);

      const list = page.getByRole("list", { name: "fstab entries context items" });
      const listBox = (await list.boundingBox())!;
      for (const id of [LONG_DEVICE_ROW, CIFS_ROW]) {
        const row = page.getByTestId(`context-item-${id}`);
        const rowBox = (await row.boundingBox())!;
        expect(rowBox.x + rowBox.width).toBeLessThanOrEqual(listBox.x + listBox.width + 0.5);
        const button = row.getByRole("button");
        const box = (await button.boundingBox())!;
        expect(box.x).toBeGreaterThanOrEqual(listBox.x);
        expect(box.x + box.width).toBeLessThanOrEqual(listBox.x + listBox.width + 0.5);
      }

      await heading(page, "Mount points").focus();
      await tabTo(page, page.getByTestId(`context-item-${LONG_DEVICE_ROW}`).getByRole("button"));
      // Kept with the run's output, for a reviewer to look at the wrap.
      await page.screenshot({ path: test.info().outputPath(`storage-wrap-${width}.png`) });
    });
  }
});
