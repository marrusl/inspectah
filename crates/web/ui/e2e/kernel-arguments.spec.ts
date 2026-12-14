import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as path from "path";
import { fileURLToPath } from "url";
import {
  applyMockApi,
  clearMocks,
  mockPostResponse,
  mockSequence,
} from "./helpers/mock-api";

// A single host's kernel argument rows in a real browser, on the preset
// `e2e_fixtures_test::kernel_arguments_preset_and_its_ops` records from
// the real router: `hugepagesz`, `hugepages`, `nosmt`, a long `isolcpus`
// list holding a typed value, and `opt`, whose value cannot be written.
// The page is driven from the keyboard only.

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
const PRESET_VIEW = path.join(FIXTURES, "single-host", "view-kernel-arguments.json");

/** The desktop widths the rows must fit without cutting a value. */
const WIDTHS = [1280, 1440];
const HEIGHT = 900;

/** The most Tab presses one move through the page may take. */
const MAX_TABS = 120;

type Target = ReturnType<Page["getByRole"]>;

/**
 * Press Tab, or Shift+Tab when `backward`, until `target` has the focus,
 * as a keyboard user moves through the page.
 */
async function tabTo(page: Page, target: Target, backward = false) {
  await expect(target).toBeVisible();
  for (let presses = 0; presses < MAX_TABS; presses += 1) {
    if (await target.evaluate((el) => el === document.activeElement)) return;
    await page.keyboard.press(backward ? "Shift+Tab" : "Tab");
  }
  await expect(target).toBeFocused();
}

/** Open System Tuning from the sidebar, as a keyboard user would. */
async function openSystemTuning(page: Page) {
  const entry = page
    .getByRole("navigation", { name: "Sections" })
    .getByRole("link", { name: /^System Tuning / });
  // No tuned row; the five argument rows.
  await expect(entry.locator(".pf-v6-c-badge")).toHaveText("5");
  await tabTo(page, entry);
  await page.keyboard.press("Enter");
  await expect(entry).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("heading", { level: 3, name: "Kernel Arguments" })).toBeVisible();
}

function row(page: Page, name: string) {
  return page.getByTestId(`kernel-argument-${name}`);
}

/** Neither the page nor the main pane scrolls sideways. */
async function expectNoSidewaysScroll(page: Page) {
  const overflow = await page.evaluate(() => {
    const main = document.querySelector(".inspectah-layout__main") as HTMLElement;
    return {
      page: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      main: main.scrollWidth - main.clientWidth,
    };
  });
  expect(overflow).toEqual({ page: 0, main: 0 });
}

/** Every box of `inner` lies inside `outer`'s box. */
async function expectInside(
  outer: ReturnType<Page["getByTestId"]>,
  inner: ReturnType<Page["getByTestId"]>,
) {
  const o = await outer.boundingBox();
  const i = await inner.boundingBox();
  expect(o).not.toBeNull();
  expect(i).not.toBeNull();
  expect(i!.x).toBeGreaterThanOrEqual(o!.x);
  expect(i!.y).toBeGreaterThanOrEqual(o!.y);
  expect(i!.x + i!.width).toBeLessThanOrEqual(o!.x + o!.width + 0.5);
  expect(i!.y + i!.height).toBeLessThanOrEqual(o!.y + o!.height + 0.5);
}

/** No axe violation of any impact inside `selector`, contrast included. */
async function expectClean(page: Page, selector: string) {
  await page.evaluate(() =>
    Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
  );
  const results = await new AxeBuilder({ page })
    .include(selector)
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    results.violations.map(
      (v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => `${n.target} ${n.failureSummary}`).join(" ")}`,
    ),
  ).toEqual([]);
}

test.describe("Kernel argument rows", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host", { "/api/view": PRESET_VIEW });
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const width of WIDTHS) {
    test(`at ${width} px every value wraps inside its row, the editor and its refusal too`, async ({
      page,
    }) => {
      await page.setViewportSize({ width, height: HEIGHT });
      await page.goto("/");
      await openSystemTuning(page);

      const isolcpus = row(page, "isolcpus");
      const values = isolcpus.locator(".inspectah-kernel-argument__value");
      await expect(values).toHaveCount(2);
      await expect(isolcpus.getByText("Typed in refine")).toBeVisible();
      // The host's value and the typed one, each whole and on more than
      // one line inside the row.
      for (const value of await values.all()) {
        const cut = await value.evaluate(
          (el) => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight,
        );
        expect(cut).toBe(false);
        await expectInside(isolcpus, value);
      }
      const lineHeight = await values
        .first()
        .evaluate((el) => parseFloat(getComputedStyle(el).lineHeight));
      expect((await values.first().boundingBox())!.height).toBeGreaterThan(lineHeight * 1.5);
      await expectNoSidewaysScroll(page);

      // The editor with a refusal shown stays inside its row.
      await mockPostResponse(page, "/api/op", "post-responses/op/kernel-argument-refused.json");
      const hugepages = row(page, "hugepages");
      await tabTo(page, hugepages.getByRole("button", { name: "Edit hugepages value" }));
      await page.keyboard.press("Enter");
      const field = hugepages.getByRole("textbox", { name: "New hugepages value" });
      await expect(field).toBeFocused();
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.type("nosmt");
      await page.keyboard.press("Enter");
      const refusal = hugepages.getByText(
        "Type only hugepages, once or more, as a kernel command line writes it.",
      );
      await expect(refusal).toBeVisible();
      await expect(field).toHaveAttribute("aria-invalid", "true");
      await expect(field).toBeEnabled();
      await expect(field).toBeFocused();
      await expectInside(hugepages, hugepages.locator(".inspectah-kernel-argument-editor"));
      await expectNoSidewaysScroll(page);
    });
  }

  test("include, edit, cancel, discard and undo, from the keyboard alone", async ({ page }) => {
    await page.setViewportSize({ width: WIDTHS[0], height: HEIGHT });
    await page.goto("/");
    await openSystemTuning(page);
    await mockSequence(
      page,
      "/api/view",
      [
        PRESET_VIEW,
        "sequences/kernel-arguments/01-after-exclude.json",
        "sequences/kernel-arguments/02-after-edit.json",
        "sequences/kernel-arguments/03-after-discard.json",
        "sequences/kernel-arguments/04-after-undo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo"] },
    );

    // Toggle: exclude nosmt.
    const nosmt = row(page, "nosmt").getByRole("checkbox", { name: "Include nosmt" });
    await expect(nosmt).toBeChecked();
    await tabTo(page, nosmt);
    await page.keyboard.press("Space");
    await expect(nosmt).not.toBeChecked();

    // Edit and apply: hugepages gains a typed value.
    const hugepages = row(page, "hugepages");
    const edit = hugepages.getByRole("button", { name: "Edit hugepages value" });
    await tabTo(page, edit, true);
    await page.keyboard.press("Enter");
    const field = hugepages.getByRole("textbox", { name: "New hugepages value" });
    await expect(field).toBeFocused();
    await expect(field).toHaveValue("hugepages=4 hugepages=1500");
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("hugepages=8 hugepages=1500");
    await page.keyboard.press("Enter");
    await expect(hugepages.getByText("hugepages=8 hugepages=1500")).toBeVisible();
    await expect(hugepages.getByText("Typed in refine")).toBeVisible();
    await expect(edit).toBeFocused();

    // Cancel: Escape closes the editor and sends nothing, from the field
    // and from a button reached by Tab.
    let posted = 0;
    page.on("request", (r) => {
      if (r.method() === "POST" && r.url().endsWith("/api/op")) posted += 1;
    });
    await page.keyboard.press("Enter");
    await expect(field).toBeFocused();
    await page.keyboard.type(" nosmt");
    await page.keyboard.press("Escape");
    await expect(field).toHaveCount(0);
    await expect(edit).toBeFocused();
    for (const button of ["Apply hugepages value", "Cancel", "Discard typed hugepages value"]) {
      await page.keyboard.press("Enter");
      await expect(field).toBeFocused();
      await tabTo(page, hugepages.getByRole("button", { name: button }));
      await page.keyboard.press("Escape");
      await expect(field).toHaveCount(0);
      await expect(edit).toBeFocused();
    }
    expect(posted).toBe(0);

    // Discard isolcpus's typed value: the host's value is selected again.
    const isolcpus = row(page, "isolcpus");
    await tabTo(page, isolcpus.getByRole("button", { name: "Edit isolcpus value" }));
    await page.keyboard.press("Enter");
    await tabTo(page, isolcpus.getByRole("button", { name: "Discard typed isolcpus value" }));
    await page.keyboard.press("Enter");
    await expect(isolcpus.getByText("Typed in refine")).toHaveCount(0);
    await expect(isolcpus.locator(".inspectah-kernel-argument__value")).toHaveCount(1);
    expect(posted).toBe(1);

    // Undo from the page control brings the typed value back.
    await tabTo(page, page.getByRole("button", { name: "Undo" }), true);
    await page.keyboard.press("Enter");
    await expect(isolcpus.getByText("Typed in refine")).toBeVisible();
    await expect(isolcpus.locator(".inspectah-kernel-argument__value")).toHaveCount(2);
  });

  test("the rows, an open editor and a refusal have no axe violation", async ({ page }) => {
    await page.setViewportSize({ width: WIDTHS[0], height: HEIGHT });
    await page.goto("/");
    await openSystemTuning(page);
    const section = '[data-testid="kernel-argument-section"]';
    await expectClean(page, section);

    await mockPostResponse(page, "/api/op", "post-responses/op/kernel-argument-refused.json");
    const hugepages = row(page, "hugepages");
    await tabTo(page, hugepages.getByRole("button", { name: "Edit hugepages value" }));
    await page.keyboard.press("Enter");
    await expectClean(page, section);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("nosmt");
    await page.keyboard.press("Enter");
    await expect(
      hugepages.getByText("Type only hugepages, once or more, as a kernel command line writes it."),
    ).toBeVisible();
    await expectClean(page, section);
  });
});
