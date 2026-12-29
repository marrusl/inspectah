import { test, expect, type Page } from "@playwright/test";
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
const WIDE_DESKTOP = { width: 1600, height: 1000 };

async function expectNoViolations(page: Page) {
  // Let transitions settle: a fading section reads as low contrast.
  await page.evaluate(() =>
    Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
  );
  const results = await new AxeBuilder({ page }).include("main").analyze();
  expect(
    results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`),
  ).toEqual([]);
}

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
    // Opening the section moves focus to its heading.
    await expect(
      page.getByRole("heading", { level: 2, name: "Scheduled Tasks" }),
    ).toBeFocused();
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

    await expectNoViolations(page);
  });
});

/** The host with every kind of row, opened on the page. */
test.describe("Scheduled Tasks, every kind of row", () => {
  let view: string;

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host", {});
    view = recorded("scheduled-kinds.view");
    for (const [url, body] of [
      ["**/api/groups", () => recorded("scheduled-kinds.groups")],
      ["**/api/health", () => recorded("scheduled-kinds.health")],
      ["**/api/snapshot/sections", () => recorded("scheduled-kinds.sections")],
      ["**/api/view", () => view],
      ["**/api/op", () => (view = recorded("scheduled-kinds-crond-masked.op"))],
    ] as const) {
      await page.route(url, (route) =>
        route.fulfill({ status: 200, contentType: "application/json", body: body() }),
      );
    }
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await sidebarLink(
      page.getByRole("navigation", { name: "Sections" }),
      "Scheduled Tasks",
    ).click();
    await expect(
      page.getByRole("heading", { level: 2, name: "Scheduled Tasks" }),
    ).toBeFocused();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const [width, size] of [
    ["wide", WIDE_DESKTOP],
    ["narrow", NARROW_DESKTOP],
  ] as const) {
    test(`passes axe and cuts nothing off at a ${width} desktop width`, async ({ page }) => {
      await page.setViewportSize(size);
      await expectNoViolations(page);
      const toggle = page.getByRole("button", { name: /^From packages/ });
      await toggle.click();
      await expect(toggle).toHaveAttribute("aria-expanded", "true");
      await expect(page.getByTestId("context-item-timer:usr/lib/systemd/system/fstrim.timer")).toBeVisible();
      await expectNoViolations(page);
      await page.getByRole("checkbox", { name: SWITCH }).click();
      await expect(page.getByText("Nothing runs it", { exact: true })).toHaveCount(5);
      await expectNoViolations(page);

      const cut = await page.getByRole("main").evaluate((main) =>
        Array.from(main.querySelectorAll("[data-testid^='context-item-'], [role='listitem']"))
          .filter((row) => row.scrollWidth > row.clientWidth)
          .map((row) => row.textContent),
      );
      expect(cut).toEqual([]);
    });
  }

  for (const [width, size] of [
    ["wide", WIDE_DESKTOP],
    ["narrow", NARROW_DESKTOP],
  ] as const) {
    test(`a timer's details open from the keyboard at a ${width} desktop width`, async ({
      page,
    }) => {
      await page.setViewportSize(size);
      const local = page.getByRole("button", { name: "Details for driftify-backup.timer" });
      await page
        .getByRole("link", {
          name: "/etc/systemd/system/driftify-backup.timer in Configuration Files",
        })
        .focus();
      await page.keyboard.press("Tab");
      await expect(local).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(local).toHaveAttribute("aria-expanded", "true");
      await expect(page.getByText("Daily backup job")).toBeVisible();

      const toggle = page.getByRole("button", { name: /^From packages/ });
      await toggle.focus();
      await page.keyboard.press("Enter");
      await page.keyboard.press("Tab"); // To the group's link to Packages.
      await page.keyboard.press("Tab");
      const packaged = page.getByRole("button", { name: "Details for fstrim.timer" });
      await expect(packaged).toBeFocused();
      const command = page.getByText("--quiet-unsupported");
      await expect(command).toBeHidden();
      await page.keyboard.press("Space");
      await expect(command).toBeVisible();
      await expect(packaged).toBeFocused();
      await expectNoViolations(page);

      const row = page.getByTestId("context-item-timer:usr/lib/systemd/system/fstrim.timer");
      expect(await row.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
      await page.keyboard.press("Space");
      await expect(command).toBeHidden();
    });
  }

  test("links wrap under the path when the page is narrow", async ({ page }) => {
    const row = page.getByTestId("context-item-cron:etc/cron.d/backup-daily");
    const title = row.getByText("/etc/cron.d/backup-daily", { exact: true });
    const link = row.getByRole("link", { name: /in Configuration Files$/ });
    await page.setViewportSize(WIDE_DESKTOP);
    const top = async () => ({
      title: (await title.boundingBox())!,
      link: (await link.boundingBox())!,
    });
    const wide = await top();
    expect(wide.link.y).toBeLessThan(wide.title.y + wide.title.height);
    // Narrower than a desktop window usually is, so the row has to wrap.
    await page.setViewportSize({ width: 600, height: 800 });
    const narrow = await top();
    expect(narrow.link.y).toBeGreaterThanOrEqual(narrow.title.y + narrow.title.height);
  });

  test("the keyboard alone reads down the page and works every control", async ({ page }) => {
    const focused = () =>
      page.evaluate(() => {
        const el = document.activeElement;
        return el?.getAttribute("aria-label") ?? el?.textContent ?? "";
      });
    const tab = async () => {
      await page.keyboard.press("Tab");
      return focused();
    };
    expect(await tab()).toBe("/etc/cron.d/backup-daily in Configuration Files");
    expect(await tab()).toBe("dbuser in Users & Groups");
    expect(await tab()).toBe("appuser in Users & Groups");
    expect(await tab()).toBe("Show 2 more jobs in /etc/cron.d/backup-daily");

    await page.keyboard.press("Enter");
    const jobs = page
      .getByRole("list", { name: "Jobs in /etc/cron.d/backup-daily" })
      .getByRole("listitem");
    await expect(jobs).toHaveCount(7);
    await expect(jobs.nth(5)).toBeFocused();
    expect(await tab()).toBe("/etc/crontab in Configuration Files");
    expect(await tab()).toBe("/etc/cron.daily/cleanup.sh in Configuration Files");
    // A crontab's switch comes before its links.
    expect(await tab()).toBe(SWITCH);
    await page.keyboard.press("Space");
    await expect(page.getByTestId("scheduled-tasks-announcer")).toContainText(
      "/etc/cron.d/backup-daily: Nothing runs it.",
    );
    await expect(page.getByRole("checkbox", { name: SWITCH })).toBeFocused();
    expect(await tab()).toBe("crond.service in Systemd units");

    const toggle = page.getByRole("button", { name: /^From packages/ });
    await toggle.focus();
    await page.keyboard.press("Enter");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(await tab()).toBe("Packages");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("heading", { level: 2, name: "Packages" })).toBeVisible();
  });
});
