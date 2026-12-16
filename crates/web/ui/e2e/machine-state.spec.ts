import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";

// The machine-state block and the Export dialog's machine-state notices,
// end to end in a browser, against server recordings
// (crates/web/tests/system_tuning_fixtures_test.rs): a host with one class
// file per override level, before and after the IQN and hostname are
// included.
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

const IQN = "/etc/iscsi/initiatorname.iscsi";
const HOSTNAME = "/etc/hostname";
const KEYTAB = "/etc/krb5.keytab";

test.describe("Machine state", () => {
  let current: string;
  let opBodies: unknown[];
  // The reply to the next op: the included view, or a refusal.
  let nextOp: { status: number; body: string };

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host", {});
    const groups = recorded("machine-state.groups");
    const health = recorded("machine-state.health");
    current = recorded("machine-state.view");
    opBodies = [];
    nextOp = { status: 200, body: recorded("machine-state-included.view") };
    await page.route("**/api/groups", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: groups }),
    );
    await page.route("**/api/health", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: health }),
    );
    await page.route("**/api/view", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: current }),
    );
    await page.route("**/api/op", (route) => {
      opBodies.push(route.request().postDataJSON());
      if (nextOp.status === 200) current = nextOp.body;
      return route.fulfill({
        status: nextOp.status,
        contentType: "application/json",
        body: nextOp.body,
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await page
      .getByRole("navigation", { name: "Sections" })
      .getByRole("link", { name: /^Configuration Files / })
      .click();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function expandBlock(page: import("@playwright/test").Page) {
    const block = page.getByTestId("machine-state-group");
    await block.getByRole("button", { name: /^Machine state \(6\)/ }).click();
    return block;
  }

  test("shows the counts collapsed and the rows in three sub-lists", async ({
    page,
  }) => {
    const block = page.getByTestId("machine-state-group");
    await expect(
      block.getByRole("button", { name: /^Machine state/ }),
    ).toHaveText(
      "Machine state (6) · 2 host credentials · 2 provisioning steps",
    );
    await expandBlock(page);
    await expect(block.getByRole("heading", { level: 3 })).toHaveText([
      "Host credentials",
      "Host identity",
      "Generated",
    ]);
    const keytab = block.getByTestId(`machine-state-row-${KEYTAB}`);
    await expect(keytab).toContainText("Not carried");
    await expect(keytab).toContainText(
      "At provisioning: ipa-client-install, realm join or adcli join",
    );
    await expect(keytab.getByRole("button")).toHaveCount(0);
    await expect(keytab.getByRole("checkbox")).toHaveCount(0);
  });

  test("includes a warn row through the dialog, and focus returns to its switch", async ({
    page,
  }) => {
    const block = await expandBlock(page);
    const iqn = block.getByTestId(`machine-state-row-${IQN}`);
    await iqn.getByRole("checkbox", { name: `Include ${IQN}` }).click();

    const dialog = page.getByRole("dialog", {
      name: "Include this host's identity in the image?",
    });
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await dialog.getByRole("button", { name: "Include in image" }).click();

    await expect(dialog).toBeHidden();
    expect(opBodies).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: {
          item_id: { kind: "Config", key: { path: IQN } },
          include: true,
          // A `warn` row's include carries the dialog's acknowledgement.
          acknowledged: true,
        },
      },
    ]);
    await expect(iqn).toContainText("Included by you");
    const toggle = iqn.getByRole("checkbox", { name: `Include ${IQN}` });
    await expect(toggle).toBeChecked();
    await expect(toggle).toBeFocused();
  });

  test("shows a not-carried refusal on the row", async ({ page }) => {
    nextOp = {
      status: 422,
      body: JSON.stringify({ error: `not carried: ${HOSTNAME} is withheld` }),
    };
    const block = await expandBlock(page);
    const row = block.getByTestId(`machine-state-row-${HOSTNAME}`);
    await row.getByRole("checkbox", { name: `Include ${HOSTNAME}` }).click();

    await expect(row.getByTestId(`machine-state-failure-${HOSTNAME}`)).toContainText(
      `inspectah does not carry this file: ${HOSTNAME} is withheld. Nothing was changed.`,
    );
    await expect(
      row.getByRole("checkbox", { name: `Include ${HOSTNAME}` }),
    ).toBeEnabled();
    await expect(row).not.toContainText("Included by you");
  });

  test("the Export dialog lists the steps and links back to the block", async ({
    page,
  }) => {
    await page
      .getByRole("navigation", { name: "Sections" })
      .getByRole("link", { name: /^System Tuning / })
      .click();
    await page.getByRole("button", { name: /export/i }).click();
    const dialog = page.getByRole("dialog");
    const notice = dialog.getByTestId("machine-state-notice");
    await expect(notice).toContainText(
      "6 machine-state files left out · 2 provisioning steps",
    );
    await expect(notice.getByTestId("machine-state-step")).toHaveCount(0);
    await notice.getByRole("button", { name: "Show details" }).click();
    await expect(notice.getByTestId("machine-state-step")).toHaveCount(2);

    await notice
      .getByRole("button", {
        name: "See all 6 machine-state files in Configuration Files",
      })
      .click();
    await expect(dialog).toBeHidden();
    await expect(
      page.getByTestId("machine-state-group").getByRole("button", {
        name: /^Machine state/,
      }),
    ).toHaveAttribute("aria-expanded", "true");
  });

  test("has no axe violations and no horizontal scroll at a narrow desktop width", async ({
    page,
  }) => {
    await page.setViewportSize({ width: 900, height: 900 });
    await expandBlock(page);
    // Let the expand transition finish: mid-fade text reads as low contrast.
    await page.waitForTimeout(500);
    const results = await new AxeBuilder({ page })
      .include("#machine-state-group")
      .analyze();
    expect(results.violations).toEqual([]);
    const overflow = await page
      .getByTestId("machine-state-group")
      .evaluate((el) => el.scrollWidth - el.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
  });
});

// The fleet's machine-state rows, against the recorded `machine-state`
// fleet (crates/web/tests/e2e_fixtures_test.rs,
// `aggregate_machine_state_preset`): `initiatorname.iscsi` captured on
// `ms-a`, unread on `ms-b` and absent from `ms-c`; `/etc/hostname` locked
// with each host's value; `syspurpose.json` whose hosts differ.
const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");

function fixture(name: string): string {
  return fs.readFileSync(path.join(FIXTURES, name), "utf-8");
}

const SYSPURPOSE = "/etc/rhsm/syspurpose/syspurpose.json";

/** No axe violation of any impact inside `selector`, contrast included. */
async function expectClean(page: import("@playwright/test").Page, selector: string) {
  // Colours are read mid-transition otherwise (an expanding section fades
  // in), which reports contrast the settled page does not have.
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

test.describe("Machine state, fleet", () => {
  let current: string;
  // Each view the next op leads to, in order.
  let after: string[];
  let opBodies: unknown[];

  async function open(page: import("@playwright/test").Page, start: string, next: string[]) {
    await applyMockApi(page, "aggregate-3", {});
    current = fixture(start);
    after = next.map(fixture);
    opBodies = [];
    await page.route("**/api/aggregate/view", (route) =>
      route.fulfill({ status: 200, contentType: "application/json", body: current }),
    );
    await page.route("**/api/op", (route) => {
      opBodies.push(route.request().postDataJSON());
      current = after.shift() ?? current;
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: fixture("post-responses/op/machine-state-include.json"),
      });
    });
    await page.goto("/");
    await expect(page.getByTestId("aggregate-app").locator(".inspectah-statsbar")).toBeVisible({
      timeout: 10_000,
    });
    const sidebar = page.getByTestId("aggregate-sidebar");
    await expect(sidebar.getByText("System Configuration")).toBeVisible();
    await sidebar.getByRole("link", { name: /^Configuration Files/ }).click();
    const block = page.getByTestId("machine-state-group");
    await block.getByRole("button", { name: /^Machine state \(3\)/ }).click();
    return block;
  }

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("an identity include names its hosts, sends nothing on Cancel and the acknowledgement on confirm", async ({
    page,
  }) => {
    const block = await open(page, "aggregate/machine-state-aggregate-view.json", [
      "sequences/machine-state/01-after-include.json",
    ]);
    const toggle = block
      .getByTestId(`machine-state-row-${IQN}`)
      .getByRole("checkbox", { name: `Include ${IQN}` });
    await toggle.click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByTestId("confirm-shared-hosts")).toContainText("ms-a.example.com");
    await expect(dialog.getByTestId("confirm-shared-hosts")).not.toContainText("ms-b.example.com");
    await expect(dialog.getByTestId("confirm-unread-hosts")).toContainText(
      "copy could not be read, so whether it holds this value is not known: ms-b.example.com",
    );
    await expect(dialog.getByTestId("confirm-absent-hosts")).toContainText(
      "never held the file, and a machine built from the image in its place gets this value: ms-c.example.com",
    );
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await expectClean(page, '[role="dialog"]');

    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(toggle).toBeFocused();
    expect(opBodies).toEqual([]);

    await toggle.click();
    await page.getByRole("dialog").getByRole("button", { name: "Include in image" }).click();
    await expect(toggle).toBeChecked();
    expect(opBodies).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: { item_id: { kind: "Config", key: { path: IQN } }, include: true, acknowledged: true },
      },
    ]);
  });

  test("a locked identity row shows each host's value read-only", async ({ page }) => {
    const block = await open(page, "aggregate/machine-state-aggregate-view.json", []);
    const row = block.getByTestId(`machine-state-row-${HOSTNAME}`);
    await expect(row.getByRole("checkbox")).toHaveCount(0);
    const disclosure = row.getByRole("button", { name: "Each host's value (3)" });
    await expect(disclosure).toHaveAttribute("aria-expanded", "false");
    await expectClean(page, `[data-testid="machine-state-values-${HOSTNAME}"]`);
    await disclosure.click();
    await expect(disclosure).toHaveAttribute("aria-expanded", "true");
    const values = row.getByTestId("machine-state-value");
    await expect(values).toHaveCount(3);
    await expect(values.first()).toContainText("ms-a.example.com");
    await expect(row.getByRole("radio")).toHaveCount(0);
    await expectClean(page, `[data-testid="machine-state-values-${HOSTNAME}"]`);
  });

  test("a version chosen on an included warn row waits on the confirmation", async ({ page }) => {
    const block = await open(
      page,
      "sequences/machine-state/02-after-syspurpose-include.json",
      [],
    );
    const row = block.getByTestId(`machine-state-row-${SYSPURPOSE}`);
    await row.getByRole("button", { name: "2 versions of syspurpose.json" }).click();
    const other = row.getByRole("radio").nth(1);
    const hash = await other.inputValue();
    await other.click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("heading")).toContainText("Change the version in the image?");
    await expect(dialog.getByTestId("confirm-version-hosts")).toContainText("ms-c.example.com");
    await expect(dialog).not.toContainText("identity");
    await expectClean(page, '[role="dialog"]');
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    expect(opBodies).toEqual([]);

    await other.click();
    await page.getByRole("dialog").getByRole("button", { name: "Use this version in image" }).click();
    await expect.poll(() => opBodies.length).toBe(1);
    expect(opBodies).toEqual([
      {
        kind: "Op",
        op: "SelectVariant",
        target: { item_id: { kind: "Config", key: { path: SYSPURPOSE } }, target: hash, acknowledged: true },
      },
    ]);
  });
});
