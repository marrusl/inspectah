import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { sidebarLink } from "./helpers/assertions";

// The Scheduled Tasks page's switch for a personal crontab, in a browser,
// against server recordings (crates/web/tests/system_tuning_fixtures_test.rs):
// a host with a cron file under /etc, a personal crontab the export carries
// and one it cannot carry, and the same host with the carried one off.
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

const SWITCH = "Carry /var/spool/cron/appuser";
const NARROW_DESKTOP = { width: 800, height: 800 };

test.describe("Scheduled Tasks", () => {
  let view: string;
  let opBodies: unknown[];
  let nextOp: { status: number; body: string };
  /** Lets the op in flight answer. */
  let release: () => void;

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host", {});
    view = recorded("row-families.view");
    opBodies = [];
    nextOp = { status: 200, body: recorded("row-families-crontab-excluded.op") };
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const serve = (url: string, body: () => string) =>
      page.route(url, (route) =>
        route.fulfill({ status: 200, contentType: "application/json", body: body() }),
      );
    await serve("**/api/groups", () => recorded("row-families.groups"));
    await serve("**/api/health", () => recorded("row-families.health"));
    await serve("**/api/snapshot/sections", () => recorded("row-families.sections"));
    await serve("**/api/view", () => view);
    await page.route("**/api/op", async (route) => {
      opBodies.push(route.request().postDataJSON());
      await held;
      if (nextOp.status === 200) view = nextOp.body;
      return route.fulfill({ ...nextOp, contentType: "application/json" });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await sidebarLink(
      page.getByRole("navigation", { name: "Sections" }),
      "Scheduled Tasks",
    ).click();
    // Opening a section moves focus to its first row.
    await expect(page.getByTestId("context-item-cron:etc/cron.d/backup")).toBeFocused();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("switches the crontab off from the keyboard and keeps focus", async ({ page }) => {
    const control = page.getByRole("checkbox", { name: SWITCH });
    await expect(control).toBeChecked();
    await expect(page.getByRole("main").getByRole("checkbox")).toHaveCount(1);
    await control.focus();
    await page.keyboard.press("Space");
    await expect(control).toBeDisabled();
    await expect(control).not.toBeFocused();
    release();
    await expect(control).not.toBeChecked();
    await expect(control).toBeFocused();
    expect(opBodies).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: {
          item_id: { kind: "CronJob", key: { path: "var/spool/cron/appuser" } },
          include: false,
          acknowledged: false,
        },
      },
    ]);
  });

  for (const outcome of ["succeeds", "fails"]) {
    test(`leaves focus alone when the operator moved on and the request ${outcome}`, async ({
      page,
    }) => {
      if (outcome === "fails") {
        nextOp = { status: 500, body: JSON.stringify({ error: "connection reset" }) };
      }
      const control = page.getByRole("checkbox", { name: SWITCH });
      await control.focus();
      await page.keyboard.press("Space");
      await expect(control).toBeDisabled();
      await page.evaluate(() => {
        const link = document.querySelector<HTMLElement>("nav a");
        link?.focus();
        link?.blur();
      });
      release();
      await expect(control).toBeEnabled();
      if (outcome === "fails") await expect(control).toBeChecked();
      else await expect(control).not.toBeChecked();
      expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
    });
  }

  test("a failed request with a hint passes axe and fits a narrow desktop", async ({ page }) => {
    const hinted = JSON.parse(view) as {
      generation: number;
      cron_files: { path: string; advisories?: unknown[] }[];
    };
    for (const row of hinted.cron_files) {
      row.advisories?.push({ key: "unresolved_redaction_hint" });
    }
    view = JSON.stringify(hinted);
    await page.setViewportSize(NARROW_DESKTOP);
    await page.reload();
    nextOp = { status: 500, body: JSON.stringify({ error: "connection reset" }) };
    release();
    const control = page.getByRole("checkbox", { name: SWITCH });
    await control.click();
    const row = page.getByTestId("context-item-cron:var/spool/cron/appuser");
    await expect(row).toContainText("The change was not saved: connection reset");
    await expect(row).toContainText("Unresolved redaction hint");
    await expect(control).toBeFocused();
    expect(await row.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);

    // Let transitions settle: a fading section reads as low contrast.
    await page.evaluate(() =>
      Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
    );
    const results = await new AxeBuilder({ page }).include("main").analyze();
    expect(
      results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`),
    ).toEqual([]);
  });
});
