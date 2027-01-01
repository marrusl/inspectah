import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks, mockSequence } from "./helpers/mock-api";
import type { UnitFields } from "../src/components/unitOutcome";

// The Systemd units section in a real browser (spec § 10.3, P1 to P8).
//
// Every test calls setupUnits (§ 10.1): the view bodies are recorded from
// small snapshots by `e2e_fixtures_test` (the kitchen-sink one holds a
// kitchen-sink scan's units section), the sections body from one refine
// session serving that scan, and `/api/groups` is the preset's, the recorded
// body `system_tuning_fixtures_test` holds to the real handler. The hand-written preset view is not used: it has
// no unit rows.

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SINGLE_HOST = path.join(HERE, "fixtures", "single-host");
const VIEW_BODIES = {
  "kitchen-sink": path.join(SINGLE_HOST, "view-units-kitchen-sink.json"),
  stock10: path.join(SINGLE_HOST, "view-units-stock10.json"),
} as const;
const SECTIONS_BODY = path.join(SINGLE_HOST, "sections-units-kitchen-sink.json");
const AFTER_EXCLUDE_TMP_MOUNT = path.join(
  HERE,
  "fixtures",
  "sequences",
  "units-exclude-tmp-mount",
  "01-after-exclude.json",
);

/** Bound on Tab and `j` presses while walking to a target, so a miss fails instead of looping. */
const MAX_KEY_PRESSES = 60;

/** The WCAG tags and impacts `expectNoAxeViolations` checks. */
const AXE_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];
const BLOCKING_IMPACTS = ["critical", "serious"];
const SECTION_SELECTOR = '[data-testid="service-section"]';

/** The viewport `responsive.spec.ts` uses for a narrow layout, and a desktop one. */
const NARROW = { width: 768, height: 1024 };
const DESKTOP = { width: 1280, height: 800 };
/** A phone width, where the section is narrower than the bar's one-line width (WCAG 1.4.10 reflow). */
const PHONE = { width: 320, height: 800 };

/** A long row for the narrow layout: a 200-character unit name, and a reason and a command with a long path. */
const LONG_NAME_LENGTH = 200;
const LONG_UNIT = `${"long-unit-name-".repeat(13).slice(0, LONG_NAME_LENGTH - ".service".length)}.service`;
const LONG_PATH = `/etc/systemd/system/${"nested-directory/".repeat(20)}override.conf`;
const LONG_COMMAND = `RUN systemctl enable -- ${LONG_PATH}`;

/** A name part with no break opportunity, wider than a phone-width section. */
const UNBROKEN_LENGTH = 120;
const UNBROKEN = "x".repeat(UNBROKEN_LENGTH);

/** The planted Vitest fixture's mount finding: the record with every field shown. */
const PLANTED_UNITS = path.join(HERE, "..", "src", "__tests__", "fixtures", "systemd-units", "planted.units.json");
const PLANTED = JSON.parse(fs.readFileSync(PLANTED_UNITS, "utf-8")) as UnitFields;
const PLANTED_MOUNT_FINDING = PLANTED.mount_findings[0];
/** The planted fixture's locked unit row, `packagekit.service`. */
const PLANTED_LOCKED_UNIT = PLANTED.unit_states.find((u) => u.disposition.kind === "locked")!;

/** Axe over the given parts of the page; fails on any critical or serious violation. */
async function expectNoBlockingViolations(
  page: Page,
  include: string[],
  rules?: string[],
) {
  let builder = new AxeBuilder({ page });
  for (const selector of include) builder = builder.include(selector);
  builder = rules ? builder.withRules(rules) : builder.withTags(AXE_TAGS);
  const results = await builder.analyze();
  const blocking = results.violations.filter((v) => BLOCKING_IMPACTS.includes(v.impact ?? ""));
  const summary = blocking
    .map((v) => `[${v.impact}] ${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`)
    .join("\n");
  expect(blocking, `Accessibility violations:\n${summary}`).toEqual([]);
  return results;
}

/** The section's horizontal overflow: the page scrolls sideways when this is true. */
function pageScrollsSideways(page: Page): Promise<boolean> {
  return page.evaluate(() => {
    const root = document.scrollingElement!;
    return root.scrollWidth > root.clientWidth;
  });
}

/** The distinct `top` values of the bar's buttons: one per line they occupy. */
async function barLineCount(page: Page): Promise<number> {
  const tops = await filterButtons(page).evaluateAll((els) =>
    els.map((el) => Math.round(el.getBoundingClientRect().top)),
  );
  return new Set(tops).size;
}

/** Whether every bar button lies within the section's left and right edges. */
function barButtonsInsideSection(page: Page): Promise<boolean> {
  return page.evaluate((selector) => {
    const section = document.querySelector(selector)!.getBoundingClientRect();
    const buttons = document.querySelectorAll(`${selector} [aria-label="Show"] button`);
    return (
      buttons.length > 0 &&
      Array.from(buttons).every((b) => {
        const r = b.getBoundingClientRect();
        return r.left >= section.left && r.right <= section.right;
      })
    );
  }, SECTION_SELECTOR);
}

/** Whether the section itself scrolls sideways. */
function sectionScrollsSideways(page: Page): Promise<boolean> {
  return page.evaluate((selector) => {
    const section = document.querySelector(selector)!;
    return section.scrollWidth > section.clientWidth;
  }, SECTION_SELECTOR);
}

/** The test ids of shown rows whose name cell clips its content. */
function rowsWithClippedNames(page: Page): Promise<string[]> {
  return page.evaluate((selector) => {
    const cells = document.querySelectorAll<HTMLElement>(
      `${selector} [role="row"] > .inspectah-decision-row__main > .inspectah-decision-row__name`,
    );
    return Array.from(cells)
      .filter((cell) => cell.closest("[hidden]") === null && cell.scrollWidth > cell.clientWidth)
      .map((cell) => cell.closest('[role="row"]')!.getAttribute("data-testid") ?? "");
  }, SECTION_SELECTOR);
}

/** Uncaught page errors of the running test, asserted empty after it. */
let pageErrors: string[] = [];

async function setupUnits(page: Page, view: keyof typeof VIEW_BODIES = "kitchen-sink") {
  await applyMockApi(page, "single-host", {
    "/api/view": VIEW_BODIES[view],
    "/api/snapshot/sections": SECTIONS_BODY,
  });
  page.on("pageerror", (err) => pageErrors.push(err.message));
}

function sidebarEntry(page: Page, name: RegExp) {
  return page.getByRole("navigation", { name: "Sections" }).getByRole("link", { name });
}

/** Load the app and open the units section from the sidebar. */
async function openUnits(page: Page) {
  await page.goto("/");
  await sidebarEntry(page, /^Systemd units$/).click();
  const section = page.getByTestId("service-section");
  await expect(section).toBeVisible();
  return section;
}

/** The filter bar's buttons, each read as "<label> <count>". */
function filterButtons(page: Page) {
  return page.getByRole("group", { name: "Show" }).getByRole("button");
}

async function filterTexts(page: Page): Promise<string[]> {
  const texts = await filterButtons(page).allInnerTexts();
  return texts.map((t) => t.replace(/\s+/g, " ").trim());
}

/** The shown group headers' accessible names, in section order. */
async function groupHeaders(page: Page): Promise<string[]> {
  return page
    .getByTestId("service-section")
    .locator(".inspectah-unit-group > button")
    .evaluateAll((els) => els.map((el) => el.getAttribute("aria-label") ?? ""));
}

/**
 * Shown rows other than drop-ins: unit rows, the default target and the
 * reported rows. These are what the bar's counts count.
 */
function shownCountedRows(page: Page) {
  return page
    .getByTestId("service-section")
    .locator('[role="row"]:visible:not([data-testid^="dropin-item-"])');
}

/** Shown orphan drop-in rows: shown rows with no outcome, which the bar does not count. */
function shownOrphanRows(page: Page) {
  return page.getByTestId("service-section").locator('[data-testid="dropin-orphans"] [role="row"]:visible');
}

test.describe("Systemd units section", () => {
  test.beforeEach(() => {
    pageErrors = [];
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
    expect(pageErrors).toEqual([]);
  });

  test("P1: renders the groups in order, the bar's counts and the sidebar entry", async ({
    page,
  }) => {
    await setupUnits(page);
    await page.goto("/");

    // The section's row total is not a decision count: the entry carries
    // the grey empty badge, and its name is the label alone.
    const entry = sidebarEntry(page, /^Systemd units$/);
    const badge = entry.getByTestId("reference-badge-units");
    await expect(badge).toHaveText("");
    await expect(badge).toHaveClass(/pf-m-read/);

    await openUnits(page);
    await expect(
      page.locator(".inspectah-layout__main").getByRole("heading", { level: 2, name: "Systemd units" }),
    ).toBeVisible();
    expect(await groupHeaders(page)).toEqual([
      "Default target",
      "Services 11, 5 not carried",
      "Sockets 6",
      "Timers 1",
      "Other units 1, 1 not carried",
      "Other links and mounts 3",
    ]);
    expect(await filterTexts(page)).toEqual([
      "All 23",
      "Not carried 9",
      "Carried 14",
      "Excluded 0",
    ]);
    await expect(filterButtons(page).filter({ hasText: "Excluded" })).toBeDisabled();
  });

  test("P2: Not carried leaves 9 rows, All restores 24 beside the bar's All 23", async ({ page }) => {
    await setupUnits(page);
    const section = await openUnits(page);
    const live = section.locator('[aria-live="polite"]');

    await filterButtons(page).filter({ hasText: "Not carried" }).click();
    await expect(shownCountedRows(page)).toHaveCount(9);
    await expect(shownOrphanRows(page)).toHaveCount(0);
    expect(
      (await groupHeaders(page)).map((name) => name.replace(/ \d.*$/, "")),
    ).toEqual(["Services", "Other units", "Other links and mounts"]);
    await expect(live).toHaveText("Showing 9 rows that are not carried.");
    // Sentences and commands, not the Containerfile's comments.
    await expect(section.getByTestId("manual-link-note").first()).toHaveText(
      /^This link is not in the image: .* To add it:RUN systemctl add-wants -- /,
    );
    await expect(section).not.toContainText(/# (Advisory|FIXME|Omitted)/);

    await filterButtons(page).filter({ hasText: "All" }).click();
    // 24 rows shown: the 23 with an outcome and sshd.service's orphan drop-in.
    await expect(shownCountedRows(page)).toHaveCount(23);
    await expect(shownOrphanRows(page)).toHaveCount(1);
    await expect(
      page.getByTestId("service-section").locator('[data-testid="dropin-orphan-group-sshd.service"] [role="row"]'),
    ).toBeVisible();
    await expect(filterButtons(page).filter({ hasText: "All" })).toHaveText("All 23");
    expect(await groupHeaders(page)).toHaveLength(6);
    await expect(live).toHaveText("Showing all 24 rows.");
  });

  test("P3: keyboard only, a toggled row stays in place with focus", async ({ page }) => {
    await setupUnits(page);
    await mockSequence(
      page,
      "/api/view",
      [VIEW_BODIES["kitchen-sink"], AFTER_EXCLUDE_TMP_MOUNT],
      { triggerOn: "/api/op" },
    );
    await page.goto("/");
    const focusedTestId = () =>
      page.evaluate(() => document.activeElement?.getAttribute("data-testid") ?? null);

    // Open the section from its sidebar entry with Enter. Entering a section
    // focuses its first row (App's section-entry focus), which sits below
    // the bar, so the bar is reached with Shift+Tab.
    const entry = sidebarEntry(page, /^Systemd units$/);
    await entry.focus();
    await page.keyboard.press("Enter");
    const section = page.getByTestId("service-section");
    await expect(page.getByTestId("default-target")).toBeFocused();

    const followUp = filterButtons(page).filter({ hasText: "Not carried" });
    const isFollowUpFocused = () => followUp.evaluate((el) => el === document.activeElement);
    for (let i = 0; i < MAX_KEY_PRESSES && !(await isFollowUpFocused()); i++) {
      await page.keyboard.press("Shift+Tab");
    }
    await expect(followUp).toBeFocused();
    await page.keyboard.press("Space");
    await expect(followUp).toHaveAttribute("aria-pressed", "true");

    // Tab past the remaining bar buttons and the group headers into the rows.
    const isRowFocused = () =>
      page.evaluate(() => document.activeElement?.getAttribute("role") === "row");
    for (let i = 0; i < MAX_KEY_PRESSES && !(await isRowFocused()); i++) {
      await page.keyboard.press("Tab");
    }
    expect(await isRowFocused()).toBe(true);

    const tmpMount = page.getByTestId("service-item-tmp.mount");
    for (let i = 0; i < MAX_KEY_PRESSES && (await focusedTestId()) !== "service-item-tmp.mount"; i++) {
      await page.keyboard.press("j");
    }
    await expect(tmpMount).toBeFocused();

    const shownRowIds = () =>
      section
        .locator('[role="row"]:visible')
        .evaluateAll((els) => els.map((el) => el.getAttribute("data-testid")));
    const before = await shownRowIds();
    const at = before.indexOf("service-item-tmp.mount");
    const neighbours = [before[at - 1], before[at + 1]];

    const opSent = page.waitForRequest((r) => r.url().endsWith("/api/op") && r.method() === "POST");
    await page.keyboard.press("x");
    const op = await opSent;
    expect(op.postDataJSON()).toEqual({
      kind: "Op",
      op: "SetInclude",
      target: {
        item_id: { kind: "Unit", key: { unit: "tmp.mount" } },
        include: false,
        acknowledged: false,
      },
    });

    // Counted by hand from the recorded post-exclude body, not by the
    // section's own helpers. Before the op the bar read All 23, Not
    // carried 9, Carried 14, Excluded 0 (P1): 19 unit rows, the default
    // target and 3 reported rows; 6 declined unit rows and the 3 reported
    // rows are not carried. In the body tmp.mount is include false with no
    // declined: it moves from Not carried to Excluded, and the 14
    // carried rows and the total are unchanged.
    await expect
      .poll(() => filterTexts(page))
      .toEqual(["All 23", "Not carried 8", "Carried 14", "Excluded 1"]);

    await expect(tmpMount).toBeFocused();
    await expect(tmpMount.getByRole("checkbox")).not.toBeChecked();
    // The body sends target_needs_unit for it; the excluded row does not show it.
    await expect(tmpMount.getByTestId("disposition-advisories")).toHaveCount(0);
    const after = await shownRowIds();
    const atAfter = after.indexOf("service-item-tmp.mount");
    expect(atAfter).toBe(at);
    expect([after[atAfter - 1], after[atAfter + 1]]).toEqual(neighbours);
  });

  test("P4: a global search result for a unit lands on its row", async ({ page }) => {
    await setupUnits(page);
    await page.goto("/");
    await expect(sidebarEntry(page, /^Systemd units$/)).toBeVisible();

    await page.locator('[data-testid="global-search-input"] input').fill("wg0");
    const results = page.getByRole("listbox", { name: "Search results" }).getByRole("option");
    const unitResult = results.filter({ hasText: "wg-quick@wg0.service" });
    await expect(unitResult).toHaveCount(1);
    await expect(unitResult).toContainText("Systemd units");
    // The units reference section is not indexed, so nothing reads "Services".
    await expect(results.filter({ hasText: /^Services/ })).toHaveCount(0);

    await unitResult.click();
    await expect(page.getByTestId("service-item-wg-quick@wg0.service")).toBeFocused();
  });

  test("P5: a Scheduled Tasks timer row reaches its unit row", async ({ page }) => {
    // The recorded sections body must hold a timer with a unit row, or
    // this test would pass on nothing.
    const sections = JSON.parse(fs.readFileSync(SECTIONS_BODY, "utf-8")) as {
      id: string;
      subsections?: { items: { id: string; unit?: string; unit_row?: boolean }[] }[];
    }[];
    const timer = sections
      .find((s) => s.id === "scheduled_tasks")
      ?.subsections?.flatMap((group) => group.items)
      .find((item) => item.unit_row === true);
    expect(timer, "a scheduled_tasks timer row with unit_row: true").toBeDefined();

    await setupUnits(page);
    await page.goto("/");
    await sidebarEntry(page, /^Scheduled Tasks /).click();
    await page
      .getByTestId(`context-item-${timer!.id}`)
      .getByRole("link", { name: `${timer!.unit} in Systemd units` })
      .click();

    await expect(page.getByTestId("service-section")).toBeVisible();
    await expect(page.getByTestId(`service-item-${timer!.unit}`)).toBeFocused();
  });
  test("P6: no critical or serious axe violations in the section", async ({ page }) => {
    await setupUnits(page);
    await openUnits(page);
    await expectNoBlockingViolations(page, [SECTION_SELECTOR]);

    await filterButtons(page).filter({ hasText: "Not carried" }).click();
    await expect(shownCountedRows(page)).toHaveCount(9);
    await expectNoBlockingViolations(page, [SECTION_SELECTOR]);
  });

  test("P6: no critical or serious axe violations on a target-only host", async ({ page }) => {
    // A recorded stock RHEL 10 host: the default target and no unit rows.
    await setupUnits(page, "stock10");
    const section = await openUnits(page);
    await expect(page.getByTestId("default-target")).toBeVisible();
    await expect(section.getByRole("group", { name: "Show" })).toHaveCount(0);
    await expectNoBlockingViolations(page, [SECTION_SELECTOR]);
  });

  test("P6: a locked row and an excluded parent's drop-in keep a full-strength row when focused", async ({
    page,
  }) => {
    await setupUnits(page);
    // The kitchen-sink view has no locked row: add planted's, and exclude
    // httpd.service so its drop-ins sit under an excluded parent.
    const view = JSON.parse(fs.readFileSync(VIEW_BODIES["kitchen-sink"], "utf-8"));
    view.unit_states.push(PLANTED_LOCKED_UNIT);
    const httpd = view.unit_states.find((u: { unit: string }) => u.unit === "httpd.service");
    httpd.disposition = { kind: "decided", include: false, edited: false };
    const dropin = view.unit_dropins.find((d: { unit: string }) => d.unit === "httpd.service");
    // Registered last, so it answers before the preset route.
    await page.route("**/api/view", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(view) }),
    );
    await openUnits(page);
    await expect(filterButtons(page).filter({ hasText: "All" })).toHaveAttribute("aria-pressed", "true");

    const locked = page.getByTestId(`service-item-${PLANTED_LOCKED_UNIT.unit}`);
    const underExcluded = page.getByTestId(`dropin-item-${dropin.path}`);
    await expect(locked.getByText("Incompatible service")).toBeVisible();
    await expect(underExcluded.getByText("Unit excluded")).toBeVisible();
    // The name colour of a row that is not dimmed, and the subtle text token's.
    const colours = await page.evaluate((selector) => {
      const section = document.querySelector(selector)!;
      const probe = document.createElement("span");
      probe.style.color = "var(--pf-t--global--text--color--subtle)";
      section.appendChild(probe);
      const subtle = getComputedStyle(probe).color;
      probe.remove();
      const plain = section.querySelector(
        '[data-testid="service-item-nginx.service"] > .inspectah-decision-row__main > .inspectah-decision-row__name',
      )!;
      return { subtle, plain: getComputedStyle(plain).color };
    }, SECTION_SELECTOR);
    expect(colours.subtle).not.toBe(colours.plain);
    for (const row of [locked, underExcluded]) {
      // A key press first, so the browser draws the focus outline
      // (:focus-visible) on the row focused next, as a keyboard user sees it.
      await page.keyboard.press("Shift");
      await row.focus();
      await expect(row).toBeFocused();
      const style = await row.evaluate((el) => {
        const main = el.querySelector(":scope > .inspectah-decision-row__main")!;
        const cell = (name: string) => getComputedStyle(main.querySelector(`:scope > .inspectah-decision-row__${name}`)!);
        const toggle = main.querySelector(":scope > .inspectah-decision-row__toggle");
        const lock = el.querySelector('[data-testid="disposition-lock"]');
        return {
          row: getComputedStyle(el).opacity,
          focusVisible: el.matches(":focus-visible"),
          outline: getComputedStyle(el).outlineStyle,
          // A locked unit row has no switch: its control shows the lock.
          toggle: toggle === null ? null : getComputedStyle(toggle).opacity,
          lock: lock === null ? null : getComputedStyle(lock).opacity,
          name: { opacity: cell("name").opacity, color: cell("name").color },
          badges: Array.from(main.querySelectorAll(":scope > .inspectah-decision-row__badge")).map(
            (b) => getComputedStyle(b).opacity,
          ),
        };
      });
      // The row, its outline and its status badges at full strength; a
      // toggle cell keeps the dimmed look and the name the subtle text. A
      // locked unit row's lock is a status badge, at full strength.
      expect(style.row).toBe("1");
      expect(style.focusVisible).toBe(true);
      expect(style.outline).toBe("solid");
      if (style.lock !== null) {
        expect(style.toggle).toBeNull();
        expect(style.lock).toBe("1");
      } else {
        expect(style.badges.length).toBeGreaterThan(0);
        expect(Number(style.toggle)).toBeLessThan(1);
      }
      for (const badge of style.badges) expect(badge).toBe("1");
      expect(style.name).toEqual({ opacity: "1", color: colours.subtle });
    }
    await expectNoBlockingViolations(page, [SECTION_SELECTOR]);
  });

  test("P7: no horizontal scroll at 768 x 1024, and the bar on one line at 1280 x 800", async ({
    page,
  }) => {
    await setupUnits(page);
    await page.setViewportSize(DESKTOP);
    await openUnits(page);
    expect(await barLineCount(page)).toBe(1);
    expect(await pageScrollsSideways(page)).toBe(false);

    await page.setViewportSize(NARROW);
    await expect.poll(() => pageScrollsSideways(page)).toBe(false);
    expect(await sectionScrollsSideways(page)).toBe(false);
    expect(await barButtonsInsideSection(page)).toBe(true);
    // The bar fits on one line at 768 when the Containerfile panel is closed (section 700 px,
    // buttons 428 px) and wraps when the section is narrower than the bar, as here with the panel open.
  });

  test("P7: a long unit name and reason are laid out in full, with no horizontal scroll, at 768 x 1024", async ({
    page,
  }) => {
    await setupUnits(page);
    const view = JSON.parse(fs.readFileSync(VIEW_BODIES["kitchen-sink"], "utf-8"));
    const row = view.unit_states.find((u: { declined: unknown }) => u.declined);
    row.unit = LONG_UNIT;
    row.declined.reason = { kind: "instance_config_redacted", path: LONG_PATH };
    row.declined.commands = [LONG_COMMAND];
    // Registered last, so it answers before the preset route.
    await page.route("**/api/view", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(view) }),
    );
    await page.setViewportSize(DESKTOP);
    await openUnits(page);
    await page.setViewportSize(NARROW);

    const longRow = page.getByTestId(`service-item-${LONG_UNIT}`);
    await expect(longRow).toBeVisible();
    await expect(longRow).toContainText(LONG_PATH);
    await expect(longRow).toContainText(LONG_COMMAND);
    await expect.poll(() => pageScrollsSideways(page)).toBe(false);
    expect(await sectionScrollsSideways(page)).toBe(false);

    // The name cell clips nothing, and the whole name is laid out inside the section.
    const nameCell = longRow.locator(":scope > .inspectah-decision-row__main > .inspectah-decision-row__name");
    const layout = await nameCell.evaluate((cell, selector) => {
      const section = document.querySelector(selector)!.getBoundingClientRect();
      const name = cell.firstElementChild as HTMLElement;
      const box = name.getBoundingClientRect();
      const badge = cell.parentElement!.querySelector(":scope > .inspectah-decision-row__badge");
      return {
        clipped: cell.scrollWidth > cell.clientWidth,
        text: name.textContent,
        inside: box.left >= section.left && box.right <= section.right,
        firstLineBottom: name.getClientRects()[0].bottom,
        badgeTop: badge ? badge.getBoundingClientRect().top : null,
      };
    }, SECTION_SELECTOR);
    expect(layout.clipped).toBe(false);
    expect(layout.text).toBe(LONG_UNIT);
    expect(layout.inside).toBe(true);
    // The row's badge cell sits below the name's first line.
    expect(layout.badgeTop).not.toBeNull();
    expect(layout.badgeTop!).toBeGreaterThanOrEqual(layout.firstLineBottom);
  });

  test("P7: at 320 x 800 the bar wraps, no row name is clipped and nothing scrolls sideways", async ({
    page,
  }) => {
    await setupUnits(page);
    // Loaded at this width, as on a phone: the Containerfile panel starts
    // closed and the sections are behind the navigation button.
    await page.setViewportSize(PHONE);
    await page.goto("/");
    await page.getByRole("button", { name: "Open navigation" }).click();
    await sidebarEntry(page, /^Systemd units$/).click();
    await expect(page.getByTestId("service-section")).toBeVisible();

    await expect.poll(() => pageScrollsSideways(page)).toBe(false);
    expect(await sectionScrollsSideways(page)).toBe(false);
    expect(await rowsWithClippedNames(page)).toEqual([]);
    expect(await barButtonsInsideSection(page)).toBe(true);
    expect(await barLineCount(page)).toBeGreaterThan(1);
  });

  test("P7: at 320 x 800 a long file link, parent, install file and drop-in path wrap inside the section", async ({
    page,
  }) => {
    await setupUnits(page);
    // The kitchen-sink view has no mount finding: add planted's, and give
    // each row kind's long-valued field a value with no break opportunity.
    const view = JSON.parse(fs.readFileSync(VIEW_BODIES["kitchen-sink"], "utf-8"));
    const mount = { ...PLANTED_MOUNT_FINDING, unit_file_path: `/etc/systemd/system/${UNBROKEN}.mount` };
    view.mount_findings = [mount];
    view.manual_links[0].parent = `${UNBROKEN}.target`;
    view.undetermined_installs[0].install_files = [`/etc/systemd/system/${UNBROKEN}.service`];
    const dropin = view.unit_dropins.find((d: { unit: string }) => d.unit === "nginx.service");
    dropin.path = `/etc/systemd/system/nginx.service.d/${UNBROKEN}.conf`;
    // Registered last, so it answers before the preset route.
    await page.route("**/api/view", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(view) }),
    );
    await page.setViewportSize(PHONE);
    await page.goto("/");
    await page.getByRole("button", { name: "Open navigation" }).click();
    await sidebarEntry(page, /^Systemd units$/).click();
    const section = page.getByTestId("service-section");
    await expect(section).toBeVisible();

    const link = page.getByTestId(`mount-finding-file-${mount.unit}`);
    await expect(link).toHaveText(mount.unit_file_path);
    await expect(link).toHaveAttribute("href", `#configs:${mount.unit_file_path}`);
    const parts = [
      link,
      section.getByTestId("manual-link-parent").first(),
      section.getByTestId("install-file").first(),
      page.getByTestId(`dropin-item-${dropin.path}`).locator(".inspectah-decision-row__name > span"),
    ];
    await expect.poll(() => pageScrollsSideways(page)).toBe(false);
    expect(await sectionScrollsSideways(page)).toBe(false);
    for (const part of parts) {
      await expect(part).toBeVisible();
      const box = await part.evaluate((el, selector) => {
        const s = document.querySelector(selector)!.getBoundingClientRect();
        const r = el.getBoundingClientRect();
        return { left: r.left, right: r.right, sectionLeft: s.left, sectionRight: s.right, text: el.textContent };
      }, SECTION_SELECTOR);
      expect(box.text).toContain(UNBROKEN);
      expect(box.left, box.text ?? "").toBeGreaterThanOrEqual(box.sectionLeft);
      expect(box.right, box.text ?? "").toBeLessThanOrEqual(box.sectionRight);
    }
  });

  test("P8: dark theme keeps contrast on outcome labels, the follow-up flag and the preset", async ({
    page,
  }) => {
    // The theme main.tsx applies at load from the stored choice.
    await page.addInitScript(() => localStorage.setItem("inspectah-theme", "dark"));
    await setupUnits(page);
    await openUnits(page);
    await expect(page.locator("html")).toHaveClass(/pf-v6-theme-dark/);

    const parts = {
      outcomeLabels: `${SECTION_SELECTOR} [role="row"] .inspectah-decision-row__badge .pf-v6-c-label`,
      followUpFlag: `${SECTION_SELECTOR} .inspectah-unit-group > button .pf-v6-c-label`,
      presetText: `${SECTION_SELECTOR} [data-testid^="service-state-"]`,
    };
    for (const selector of Object.values(parts)) {
      await expect(page.locator(selector).first()).toBeVisible();
    }
    const results = await expectNoBlockingViolations(page, Object.values(parts), ["color-contrast"]);
    // Axe checked those nodes rather than finding nothing to check.
    expect(results.passes.find((r) => r.id === "color-contrast")?.nodes.length ?? 0).toBeGreaterThan(0);
  });
});
