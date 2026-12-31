import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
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
// The fleet's rows, on the fleet `e2e_fixtures_test::kernel_arguments_fleet_and_its_ops`
// records: `nosmt` on every host, and `memmap` repeated past 120
// characters on forty hosts and written once on the forty-first.
const FLEET_VIEW = path.join(FIXTURES, "aggregate", "kernel-arguments-aggregate-view.json");
const FLEET_SEQUENCE = "sequences/kernel-arguments-fleet";
// The same fleet after `nosmt`, which every host holds, is edited from its
// disclosure (`e2e_fixtures_test::kernel_arguments_fleet_one_value_edit`).
const FLEET_ONE_VALUE_SEQUENCE = "sequences/kernel-arguments-fleet-one-value";
/** The value forty hosts of the fleet hold. */
const FLEET_MEMMAP =
  "memmap=64M!0x100000000 memmap=128M!0x200000000 memmap=256M!0x300000000 " +
  "memmap=512M!0x400000000 memmap=1G!0x500000000 memmap=2G!0x600000000";
/** The value the forty-first host holds. */
const FLEET_MEMMAP_ODD = "memmap=64M!0x100000000";
/** The value the keyboard flow types. */
const FLEET_MEMMAP_TYPED = "memmap=64M!0x100000000 memmap=32M!0x700000000";

/** The fleet kernel argument row `name`'s item id, as the UI sends it. */
function kernelArgumentId(name: string) {
  return { kind: "KernelArgument", key: { name } };
}

/**
 * The hash of the option whose value is `value` on the kernel argument
 * row `name` of the recorded fleet view `file`.
 */
function fleetOptionHash(file: string, name: string, value: string): string {
  type Row = {
    item_id: { kind: string; key: { name?: string } };
    variants: { options: { hash: string; value: string }[] };
  };
  const view = JSON.parse(fs.readFileSync(file, "utf8")) as {
    sections: { id: string; items?: Row[]; zones?: Record<string, { items: Row[] }> }[];
  };
  const tuning = view.sections.find((s) => s.id === "system_tuning")!;
  const rows = [
    ...(tuning.items ?? []),
    ...Object.values(tuning.zones ?? {}).flatMap((zone) => zone.items),
  ];
  const row = rows.find((r) => r.item_id.kind === "KernelArgument" && r.item_id.key.name === name);
  const option = row?.variants.options.find((o) => o.value === value);
  if (!option) throw new Error(`no ${name} option ${value} in ${file}`);
  return option.hash;
}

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

test.describe("Fleet kernel argument rows", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "aggregate-3", { "/api/aggregate/view": FLEET_VIEW });
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  /** Open System Tuning from the sidebar, from the keyboard. */
  async function openFleetSystemTuning(page: Page) {
    const entry = page
      .getByTestId("aggregate-sidebar")
      .getByRole("link", { name: /^System Tuning / });
    await tabTo(page, entry);
    await page.keyboard.press("Enter");
    await expect(entry).toHaveAttribute("aria-current", "page");
    await expect(fleetRow(page, "memmap")).toBeVisible();
  }

  function fleetRow(page: Page, name: string) {
    return page.locator(
      `[data-testid="aggregate-item-row"][data-item-id='${JSON.stringify({ key: { name }, kind: "KernelArgument" })}']`,
    );
  }

  /** Tab to the list's current row, then move to `name`'s with the row keys. */
  async function moveToRow(page: Page, name: string) {
    const rows = page.locator("[data-fleet-list]", { has: fleetRow(page, name) });
    await tabTo(page, rows.locator('[data-item-id][tabindex="0"]'));
    await page.keyboard.press("g");
    for (let i = 0; i < (await rows.locator("[data-item-id]").count()); i += 1) {
      if (await fleetRow(page, name).evaluate((el) => el === document.activeElement)) return;
      await page.keyboard.press("j");
    }
    await expect(fleetRow(page, name)).toBeFocused();
  }

  /** Open a fleet row's chooser from the keyboard. */
  async function openChooser(page: Page, name: string) {
    await moveToRow(page, name);
    await page.keyboard.press("Enter");
    await expect(page.getByRole("radiogroup", { name: `${name} value` })).toBeVisible();
  }

  for (const width of WIDTHS) {
    test(`at ${width} px a long value wraps whole, its hosts disclose, and the editor and its refusal fit`, async ({
      page,
    }) => {
      await page.setViewportSize({ width, height: HEIGHT });
      await page.goto("/");
      await openFleetSystemTuning(page);
      await openChooser(page, "memmap");

      const option = page.getByTestId("variant-option").first();
      const value = option.locator(".variant-view__option-value");
      await expect(value).toHaveText(FLEET_MEMMAP);
      const cut = await value.evaluate(
        (el) => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight,
      );
      expect(cut).toBe(false);
      await expectInside(option, value);
      const lineHeight = await value.evaluate((el) => parseFloat(getComputedStyle(el).lineHeight));
      expect((await value.boundingBox())!.height).toBeGreaterThan(lineHeight * 1.5);
      await expectNoSidewaysScroll(page);

      // The forty hosts open and close behind their disclosure.
      const disclosure = option.getByRole("button", { name: "Show 40 hosts" });
      await expect(disclosure).toHaveAttribute("aria-expanded", "false");
      await expect(option.getByText("kf-01.example.com", { exact: false })).toHaveCount(0);
      await tabTo(page, disclosure);
      await page.keyboard.press("Enter");
      await expect(disclosure).toHaveAttribute("aria-expanded", "true");
      const hosts = option.getByText("kf-01.example.com", { exact: false });
      await expect(hosts).toContainText("kf-40.example.com");
      await expectInside(option, hosts);
      await expectNoSidewaysScroll(page);
      await page.keyboard.press("Enter");
      await expect(disclosure).toHaveAttribute("aria-expanded", "false");
      await expect(hosts).toHaveCount(0);

      // The editor with a refusal shown stays inside the chooser.
      await mockPostResponse(page, "/api/op", "post-responses/op/kernel-argument-fleet-refused.json");
      const view = page.getByTestId("variant-view");
      await tabTo(page, view.getByRole("button", { name: "Edit memmap value" }));
      await page.keyboard.press("Enter");
      const field = view.getByRole("textbox", { name: "New memmap value" });
      await expect(field).toBeFocused();
      await expect(field).toHaveValue(FLEET_MEMMAP);
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.type("nosmt");
      await page.keyboard.press("Enter");
      await expect(
        view.getByText("Type only memmap, once or more, as a kernel command line writes it."),
      ).toBeVisible();
      await expect(field).toHaveAttribute("aria-invalid", "true");
      await expect(field).toBeFocused();
      await expectInside(view, view.locator(".inspectah-kernel-argument-editor"));
      await expectNoSidewaysScroll(page);
    });
  }

  test("toggle, choose, edit, cancel, discard and undo, from the keyboard alone", async ({ page }) => {
    await page.setViewportSize({ width: WIDTHS[0], height: HEIGHT });
    await page.goto("/");
    await openFleetSystemTuning(page);
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        FLEET_VIEW,
        `${FLEET_SEQUENCE}/01-after-exclude.json`,
        `${FLEET_SEQUENCE}/02-after-select.json`,
        `${FLEET_SEQUENCE}/03-after-edit.json`,
        `${FLEET_SEQUENCE}/04-after-discard.json`,
        `${FLEET_SEQUENCE}/05-after-undo.json`,
      ],
      { triggerOn: ["/api/op", "/api/undo"] },
    );
    // Every op the flow sends, as the server receives it.
    const posts: unknown[] = [];
    page.on("request", (r) => {
      if (r.method() === "POST" && r.url().endsWith("/api/op")) posts.push(r.postDataJSON());
    });
    const memmap = kernelArgumentId("memmap");

    // Toggle: exclude nosmt.
    const nosmt = fleetRow(page, "nosmt").getByRole("checkbox");
    await expect(nosmt).toBeChecked();
    await moveToRow(page, "nosmt");
    await tabTo(page, nosmt);
    await page.keyboard.press("Space");
    await expect(nosmt).not.toBeChecked();
    expect(posts).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: { item_id: kernelArgumentId("nosmt"), include: false, acknowledged: false },
      },
    ]);

    // Choose the forty-first host's value with the arrow keys.
    await openChooser(page, "memmap");
    const values = page.getByRole("radiogroup", { name: "memmap value" });
    const held = values.getByRole("radio", { name: new RegExp(`^${FLEET_MEMMAP}`) });
    const odd = values.getByRole("radio", { name: new RegExp(`^${FLEET_MEMMAP_ODD} 1 host`) });
    await tabTo(page, held);
    await page.keyboard.press("ArrowDown");
    await expect(odd).toBeChecked();
    expect(posts[1]).toEqual({
      kind: "Op",
      op: "SelectVariant",
      target: {
        item_id: memmap,
        target: fleetOptionHash(FLEET_VIEW, "memmap", FLEET_MEMMAP_ODD),
        acknowledged: false,
      },
    });

    // Edit and apply: a typed value is selected.
    const view = page.getByTestId("variant-view");
    const edit = view.getByRole("button", { name: "Edit memmap value" });
    await tabTo(page, edit);
    await page.keyboard.press("Enter");
    const field = view.getByRole("textbox", { name: "New memmap value" });
    await expect(field).toBeFocused();
    await expect(field).toHaveValue(FLEET_MEMMAP_ODD);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type(FLEET_MEMMAP_TYPED);
    await page.keyboard.press("Enter");
    const typed = values.getByRole("radio", { name: new RegExp(`^${FLEET_MEMMAP_TYPED} Typed in refine`) });
    await expect(typed).toBeChecked();
    await expect(edit).toBeFocused();
    expect(posts[2]).toEqual({
      kind: "Op",
      op: "EditVariant",
      target: { item_id: memmap, content: FLEET_MEMMAP_TYPED, based_on: null },
    });

    // Cancel: Escape closes the editor and sends nothing.
    await page.keyboard.press("Enter");
    await expect(field).toBeFocused();
    await page.keyboard.type(" nosmt");
    await page.keyboard.press("Escape");
    await expect(field).toHaveCount(0);
    await expect(edit).toBeFocused();
    expect(posts).toHaveLength(3);

    // Discard the typed value: the forty hosts' value is selected again.
    await page.keyboard.press("Enter");
    await tabTo(page, view.getByRole("button", { name: "Discard typed memmap value" }));
    await page.keyboard.press("Enter");
    await expect(typed).toHaveCount(0);
    await expect(held).toBeChecked();
    expect(posts.slice(3)).toEqual([
      {
        kind: "Op",
        op: "DiscardVariant",
        target: {
          item_id: memmap,
          variant: fleetOptionHash(
            path.join(FIXTURES, FLEET_SEQUENCE, "03-after-edit.json"),
            "memmap",
            FLEET_MEMMAP_TYPED,
          ),
        },
      },
    ]);

    // Undo from the page control brings the typed value back.
    await tabTo(page, page.getByRole("button", { name: "Undo" }), true);
    await page.keyboard.press("Enter");
    await expect(typed).toBeChecked();
  });

  test("a one-value row opens from its named disclosure and edits, from the keyboard alone", async ({
    page,
  }) => {
    await page.setViewportSize({ width: WIDTHS[0], height: HEIGHT });
    await page.goto("/");
    await openFleetSystemTuning(page);
    await mockSequence(
      page,
      "/api/aggregate/view",
      [FLEET_VIEW, `${FLEET_ONE_VALUE_SEQUENCE}/01-after-edit.json`],
      { triggerOn: ["/api/op"] },
    );
    const posts: unknown[] = [];
    page.on("request", (r) => {
      if (r.method() === "POST" && r.url().endsWith("/api/op")) posts.push(r.postDataJSON());
    });

    // Every host holds nosmt: no variant count, a disclosure named by the
    // argument that says whether the chooser is open.
    const nosmt = fleetRow(page, "nosmt");
    await expect(nosmt.getByText(/variants/)).toHaveCount(0);
    const disclosure = nosmt.getByRole("button", { name: "nosmt value", exact: true });
    await expect(disclosure).toHaveAttribute("aria-expanded", "false");
    await moveToRow(page, "nosmt");
    await tabTo(page, disclosure);
    await page.keyboard.press("Enter");
    await expect(disclosure).toHaveAttribute("aria-expanded", "true");
    const values = page.getByRole("radiogroup", { name: "nosmt value" });
    await expect(values.getByRole("radio", { name: /^nosmt 41 hosts/ })).toBeChecked();
    const chooser = '[data-testid="variant-view"]';
    await expectClean(page, chooser);

    const view = page.getByTestId("variant-view");
    const edit = view.getByRole("button", { name: "Edit nosmt value" });
    await tabTo(page, edit);
    await page.keyboard.press("Enter");
    const field = view.getByRole("textbox", { name: "New nosmt value" });
    await expect(field).toBeFocused();
    await expect(field).toHaveValue("nosmt");
    await expectClean(page, chooser);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("nosmt=force");
    await page.keyboard.press("Enter");
    await expect(values.getByRole("radio", { name: /^nosmt=force Typed in refine/ })).toBeChecked();
    await expect(edit).toBeFocused();
    expect(posts).toEqual([
      {
        kind: "Op",
        op: "EditVariant",
        target: {
          item_id: { kind: "KernelArgument", key: { name: "nosmt" } },
          content: "nosmt=force",
          based_on: null,
        },
      },
    ]);
  });

  test("the chooser, its disclosure, an open editor and a refusal have no axe violation", async ({
    page,
  }) => {
    await page.setViewportSize({ width: WIDTHS[0], height: HEIGHT });
    await page.goto("/");
    await openFleetSystemTuning(page);
    await openChooser(page, "memmap");
    const chooser = '[data-testid="variant-view"]';
    await expectClean(page, chooser);

    const view = page.getByTestId("variant-view");
    await view.getByRole("button", { name: "Show 40 hosts" }).click();
    await expectClean(page, chooser);

    await mockPostResponse(page, "/api/op", "post-responses/op/kernel-argument-fleet-refused.json");
    await tabTo(page, view.getByRole("button", { name: "Edit memmap value" }));
    await page.keyboard.press("Enter");
    await expectClean(page, chooser);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("nosmt");
    await page.keyboard.press("Enter");
    await expect(
      view.getByText("Type only memmap, once or more, as a kernel command line writes it."),
    ).toBeVisible();
    await expectClean(page, chooser);
  });
});
