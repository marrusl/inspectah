import { test, expect } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks, mockSequence } from "./helpers/mock-api";
import { recordedPackage } from "./helpers/recorded-rows";
import {
  CHRONY_CHANGED,
  CRONIE,
  FIREWALLD,
  NOTICE_BOTH,
  PYTHON3_FIREWALL,
} from "./helpers/not-carried-rows";

// Server recordings (crates/web/tests/system_tuning_fixtures_test.rs), not
// the hand-kept preset, whose package rows predate the disposition field.
const RECORDED = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "src",
  "__tests__",
  "fixtures",
  "system-tuning",
);

function recorded(name: string): string {
  return path.join(RECORDED, `${name}.json`);
}

// The Not carried group and the Export dialog's pre-download notice, end to
// end in a browser. The view is a recorded server payload with the two
// not-carried fields set per the projection contract in
// process-docs/skills/not-carried-auto-packages.md (Refine projection
// contract).

/** firewalld as the package list shows it once included. */
const FIREWALLD_INCLUDED = {
  ...recordedPackage(),
  entry: {
    ...recordedPackage().entry,
    arch: "noarch",
    epoch: "0",
    name: "firewalld",
    release: "1.el9",
    source_repo: "baseos",
    version: "1.3.4",
  },
  triage: {
    primary_reason: "package_baseline_match",
    triage: { investigate: null, mode: "single_host" },
  },
};

const NOTICE_CRONIE = {
  kind: "notice",
  text: "1 package that owns a unit enabled on the source host is not carried: cronie. See the Not carried table in audit-report.md and the # Not carried block in the Containerfile.",
};
const FAILURE = {
  kind: "failure",
  text: "epel-release.noarch: staged RPM not verified, not exported",
};

test.describe("Not carried", () => {
  // The single-host view the server would send, with only the not-carried
  // fields varying. Stateful: an include changes what POST /api/op and
  // GET /api/view return.
  let current: Record<string, unknown>;
  let opBodies: unknown[];

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host", {
      "/api/health": recorded("files-no-tuned.health"),
    });
    const groups = fs.readFileSync(recorded("files-no-tuned.groups"), "utf-8");
    await page.route("**/api/groups", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: groups,
      }),
    );
    const base = JSON.parse(
      fs.readFileSync(recorded("files-no-tuned.view"), "utf-8"),
    );
    // Server order: unit owners first, then the rest; each by name, then arch.
    current = {
      ...base,
      not_carried_packages: [CRONIE, FIREWALLD, PYTHON3_FIREWALL],
      not_carried_notice: NOTICE_BOTH,
    };
    opBodies = [];
    await page.route("**/api/view", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(current),
      }),
    );
    await page.route("**/api/op", (route) => {
      opBodies.push(route.request().postDataJSON());
      // firewalld included: its row leaves, python3-firewall stays (the
      // known limit), the notice drops its name, and firewalld joins the
      // package list as an included decision in a new generation.
      const view = current as {
        packages: unknown[];
        generation: number;
      };
      current = {
        ...current,
        packages: [...view.packages, FIREWALLD_INCLUDED],
        generation: view.generation + 1,
        not_carried_packages: [CRONIE, PYTHON3_FIREWALL],
        not_carried_notice: NOTICE_CRONIE,
      };
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(current),
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("lists the rows in server order and includes one with a click", async ({
    page,
  }) => {
    const group = page.getByTestId("not-carried-group");
    await group.getByRole("button", { name: /not carried \(3\)/i }).click();

    // The notable rows are named; the rest is one collapsed count line.
    await expect(group.getByTestId(/^not-carried-row-/)).toHaveCount(2);
    const rest = group.getByRole("button", {
      name: "1 other package with no enabled unit and no changed files",
    });
    await expect(rest).toHaveAttribute("aria-expanded", "false");
    await rest.click();
    await expect(rest).toHaveAttribute("aria-expanded", "true");

    await expect(group.getByTestId(/^not-carried-row-/)).toHaveCount(3);
    const ids = await group
      .getByTestId(/^not-carried-row-/)
      .evaluateAll((els) => els.map((e) => e.getAttribute("data-testid")));
    expect(ids).toEqual([
      "not-carried-row-cronie.x86_64",
      "not-carried-row-firewalld.noarch",
      "not-carried-row-python3-firewall.noarch",
    ]);
    await expect(
      group.getByTestId("not-carried-row-firewalld.noarch"),
    ).toHaveClass(/inspectah-not-carried__row--owner/);
    await expect(
      group.getByTestId("not-carried-row-python3-firewall.noarch"),
    ).not.toHaveClass(/inspectah-not-carried__row--owner/);

    await group.getByRole("button", { name: "Include firewalld" }).click();

    await expect(
      group.getByTestId("not-carried-row-firewalld.noarch"),
    ).toHaveCount(0);
    expect(opBodies).toEqual([
      {
        kind: "Op",
        op: "SetInclude",
        target: {
          item_id: {
            kind: "Package",
            key: { name: "firewalld", arch: "noarch" },
          },
          include: true,
          acknowledged: false,
        },
      },
    ]);
    await expect(
      group.getByTestId("not-carried-row-python3-firewall.noarch"),
    ).toBeVisible();
    await expect(
      page.getByRole("checkbox", { name: "firewalld.noarch" }),
    ).toBeChecked();
  });

  test("Include from the keyboard keeps focus in the list when its row leaves", async ({
    page,
  }) => {
    const group = page.getByTestId("not-carried-group");
    const toggle = group.getByRole("button", { name: /not carried \(3\)/i });
    await toggle.focus();
    await page.keyboard.press("Enter");
    const include = group.getByRole("button", { name: "Include firewalld" });
    await include.focus();
    await page.keyboard.press("Enter");

    await expect(
      group.getByTestId("not-carried-row-firewalld.noarch"),
    ).toHaveCount(0);
    // firewalld was the last named row, so focus goes back to cronie's.
    await expect(
      group.getByRole("button", { name: "Include cronie" }),
    ).toBeFocused();
  });

  async function exportWith(
    page: import("@playwright/test").Page,
    header: unknown[],
  ) {
    await page.route("**/api/tarball", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/gzip",
        headers: { "x-export-warnings": JSON.stringify(header) },
        body: Buffer.from([0x1f, 0x8b, 0x08, 0x00]),
      }),
    );
    await page.getByRole("button", { name: /export/i }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible({ timeout: 3000 });
    await expect(dialog.getByTestId("not-carried-notice")).toBeVisible();
    const downloadPromise = page.waitForEvent("download");
    await dialog.getByRole("button", { name: /^export$/i }).click();
    await downloadPromise;
    return dialog;
  }

  test("the Export dialog shows a compact info notice before download", async ({
    page,
  }) => {
    await page.getByRole("button", { name: /export/i }).click();
    const notice = page.getByRole("dialog").getByTestId("not-carried-notice");

    await expect(notice).toHaveClass(/pf-m-info/);
    await expect(notice).toContainText(
      "2 packages that own enabled units will not be carried",
    );
    await expect(notice.getByText("crond.service")).toHaveCount(0);

    await notice.getByRole("button", { name: "Show details" }).click();
    await expect(notice.getByText("crond.service")).toBeVisible();
  });

  test("the review link closes the dialog and shows the group", async ({
    page,
  }) => {
    // Short enough that the group starts below the fold, so the link has to
    // scroll to it.
    await page.setViewportSize({ width: 1280, height: 280 });
    await expect(page.getByTestId("not-carried-group")).not.toBeInViewport();
    // Start elsewhere, so the link has to switch sections too.
    await page
      .getByRole("navigation", { name: "Sections" })
      .getByRole("link", { name: /^System Tuning / })
      .click();
    await expect(page.getByTestId("not-carried-group")).toHaveCount(0);

    await page.getByRole("button", { name: /export/i }).click();
    const dialog = page.getByRole("dialog");
    const notice = dialog.getByTestId("not-carried-notice");
    await notice.getByRole("button", { name: "Show details" }).click();
    await notice
      .getByRole("button", { name: "See all 3 not-carried packages in Packages" })
      .click();

    await expect(dialog).toBeHidden();
    const group = page.getByTestId("not-carried-group");
    const toggle = group.getByRole("button", { name: /not carried \(3\)/i });
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(group).toBeInViewport();
    await expect(toggle).toBeFocused();
    await expect(
      group.getByRole("button", { name: "Include firewalld" }),
    ).toBeVisible();
    // "See all": the rest opens with the group.
    await expect(
      group.getByRole("button", {
        name: "1 other package with no enabled unit and no changed files",
      }),
    ).toHaveAttribute("aria-expanded", "true");
    await expect(
      group.getByRole("button", { name: "Include python3-firewall" }),
    ).toBeVisible();
  });

  test("a row notable for its changed files is named and says so", async ({
    page,
  }) => {
    current = {
      ...current,
      not_carried_packages: [CRONIE, FIREWALLD, CHRONY_CHANGED, PYTHON3_FIREWALL],
    };
    await page.reload();
    const group = page.getByTestId("not-carried-group");
    await group.getByRole("button", { name: /not carried \(4\)/i }).click();

    const chrony = group.getByTestId("not-carried-row-chrony.x86_64");
    await expect(chrony).toBeVisible();
    await expect(chrony.getByTestId("not-carried-changed-label")).toHaveText(
      "Has changed files",
    );
    await expect(
      group
        .getByTestId("not-carried-row-firewalld.noarch")
        .getByTestId("not-carried-changed-label"),
    ).toHaveCount(0);
    await expect(
      group.getByTestId("not-carried-row-python3-firewall.noarch"),
    ).toHaveCount(0);
  });

  test("after download, the notice already shown is not repeated", async ({
    page,
  }) => {
    const dialog = await exportWith(page, [NOTICE_BOTH, FAILURE]);
    await expect(dialog.getByText("Downloaded, with warnings")).toBeVisible();
    await expect(dialog.getByTestId("export-warning-0")).toContainText(
      "staged RPM not verified",
    );
    await expect(dialog.getByTestId("export-warning-1")).toHaveCount(0);
  });

  test("after download, the dialog closes when only the shown notice came back", async ({
    page,
  }) => {
    const dialog = await exportWith(page, [NOTICE_BOTH]);
    await expect(dialog).toBeHidden();
  });

  test("long names, repos and units wrap clear of the Include button", async ({
    page,
  }) => {
    // Host strings longer than the row. The package name and the repo's tail
    // are unbroken tokens, with no hyphen for the browser to wrap at, so only
    // an explicit breaking rule keeps them clear of the button.
    const longName = "python3-" + "averyveryverylongpackagename".repeat(3);
    const LONG = {
      item_id: { kind: "Package", key: { name: longName, arch: "x86_64" } },
      display_name: longName,
      source_repo: "rhel-9-for-x86_64-appstream-eus-rpms-" + "mirror".repeat(8),
      enabled_units: [
        `${"long-running-agent-".repeat(4)}worker@primary.service`,
      ],
      owns_enabled_unit: true,
      changed_files: false,
      notable: true,
    };
    current = { ...current, not_carried_packages: [LONG, PYTHON3_FIREWALL] };
    await page.setViewportSize({ width: 480, height: 900 });
    await page.reload();
    const group = page.getByTestId("not-carried-group");
    await group.getByRole("button", { name: /not carried \(2\)/i }).click();

    const row = group.getByTestId(`not-carried-row-${longName}.x86_64`);
    const button = row.getByRole("button", { name: `Include ${longName}` });
    await expect(button).toBeVisible();

    const rowBox = (await row.boundingBox())!;
    const buttonBox = (await button.boundingBox())!;
    // The button keeps its natural width and stays inside the row.
    expect(buttonBox.x + buttonBox.width).toBeLessThanOrEqual(
      rowBox.x + rowBox.width + 0.5,
    );
    expect(
      await button.evaluate((el) => el.scrollWidth <= el.clientWidth),
    ).toBe(true);
    // No text box reaches into the button.
    for (const text of [
      row.locator(".inspectah-not-carried__name"),
      row.locator(".inspectah-not-carried__repo"),
      row.locator(".inspectah-not-carried__units code"),
    ]) {
      const box = (await text.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(buttonBox.x);
    }
    expect(await row.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(
      true,
    );
  });
});

// The same group and link on a fleet, from the recorded two-host fleet that
// leaves out `rhc` (`e2e_fixtures_test::aggregate_not_carried_preset`).
test.describe("Not carried on a fleet", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        "aggregate/not-carried-aggregate-view.json",
        "sequences/not-carried-fleet/01-after-include.json",
      ],
      { triggerOn: "/api/op" },
    );
    await page.goto("/");
    await expect(page.getByTestId("package-row-rhc.x86_64")).toBeVisible({
      timeout: 10_000,
    });
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const from of ["Packages", "System Tuning"]) {
    test(`the review link opens the group and focuses it, from ${from}`, async ({ page }) => {
      await page.setViewportSize({ width: 1280, height: 280 });
      await page
        .getByTestId("aggregate-sidebar")
        .getByRole("link", { name: new RegExp(`^${from}`) })
        .click();

      await page.getByRole("button", { name: /^export$/i }).click();
      const dialog = page.getByRole("dialog");
      const notice = dialog.getByTestId("not-carried-notice");
      await notice.getByRole("button", { name: "Show details" }).click();
      await notice
        .getByRole("button", { name: "See the not-carried package in Packages" })
        .click();

      await expect(dialog).toBeHidden();
      const group = page.getByTestId("not-carried-group");
      const toggle = group.getByRole("button", { name: /^Not carried \(1\)/ });
      await expect(toggle).toHaveAttribute("aria-expanded", "true");
      await expect(group).toBeInViewport();
      await expect(toggle).toBeFocused();
      // Nothing that runs later takes the focus away.
      await page.waitForTimeout(300);
      await expect(toggle).toBeFocused();
    });
  }

  test("Include from the keyboard empties the group and leaves focus on the section", async ({
    page,
  }) => {
    const group = page.getByTestId("not-carried-group");
    await group.getByRole("button", { name: /^Not carried \(1\)/ }).click();
    const op = page.waitForRequest("**/api/op");
    await group.getByRole("button", { name: "Include rhc" }).press("Enter");
    expect((await op).postDataJSON()).toMatchObject({
      op: "SetInclude",
      target: {
        item_id: { kind: "Package", key: { name: "rhc", arch: "x86_64" } },
        include: true,
        acknowledged: false,
      },
    });
    await expect(group).toHaveCount(0);
    await expect(page.getByRole("checkbox", { name: "rhc.x86_64" })).toBeChecked();
    await expect(page.getByTestId("aggregate-section-heading")).toBeFocused();
  });

  test("a search hit opens the package's list row, not the group", async ({ page }) => {
    await page
      .getByTestId("aggregate-sidebar")
      .getByRole("link", { name: /^System Tuning/ })
      .click();
    await page.getByLabel("Search all sections").fill("rhc");
    await page.getByLabel("Search all sections").press("Enter");
    await expect(page.getByTestId("package-row-rhc.x86_64")).toBeFocused();
    await expect(
      page.getByTestId("not-carried-group").getByRole("button", { name: /^Not carried/ }),
    ).toHaveAttribute("aria-expanded", "false");
  });
});
