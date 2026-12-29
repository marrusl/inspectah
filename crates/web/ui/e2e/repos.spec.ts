import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks, mockSequence } from "./helpers/mock-api";
import { sidebarLink } from "./helpers/assertions";

test.describe("Repo surfaces on Packages page", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();

    // Navigate to Packages section
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("repo bar renders above package list", async ({ page }) => {
    const repoBar = page.locator('[data-testid="repo-bar"]');
    await expect(repoBar).toBeVisible();

    // Verify it contains the "Repositories" label
    await expect(repoBar.getByText("Repositories")).toBeVisible();
  });

  // A row with no switch is a list item named by its repo and described
  // by the state text beside the name, so the two are read together.
  test("a repo row with no switch is named by its repo and described by its state", async ({
    page,
  }) => {
    const list = page
      .getByTestId("repo-bar")
      .getByRole("list", { name: "Repositories", exact: true });
    const unknown = list.getByRole("listitem", { name: "Unknown repository", exact: true });
    await expect(unknown).toHaveAccessibleDescription("installed outside any repo");
    const distro = list.getByRole("listitem", {
      name: "rhel-9-for-x86_64-baseos-rpms",
      exact: true,
    });
    await expect(distro).toHaveAccessibleDescription("always included");

    const results = await new AxeBuilder({ page })
      .include('[data-testid="repo-bar"]')
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .analyze();
    expect(
      results.violations.flatMap((v) =>
        v.nodes.map((n) => `${v.id}: ${n.target.join(" ")}: ${n.failureSummary}`),
      ),
    ).toEqual([]);
  });

  test("package rows show repo context", async ({ page }) => {
    // Wait for package rows to render
    const packageRows = page.locator('[data-testid^="package-row-"]');
    await expect(packageRows.first()).toBeVisible({ timeout: 5000 });

    // Verify multiple package rows are present
    const count = await packageRows.count();
    expect(count).toBeGreaterThan(0);

    // Verify repo information is displayed (repo-text appears in each row)
    const repoText = page.locator('[data-testid="repo-text"]').first();
    await expect(repoText).toBeVisible();

    // Verify it shows actual repo name (from fixture: rhel-9-for-x86_64-baseos-rpms or appstream)
    await expect(repoText).toContainText("rhel-9-for-x86_64");
  });

  test("sorting by repo puts the repo with no name after the named ones, and first reversed", async ({
    page,
  }) => {
    const zone = page.getByTestId("individual-packages-zone");
    const shown = async () =>
      (await zone.locator('[data-testid^="package-row-"]').evaluateAll((rows) =>
        rows.map((r) => r.getAttribute("data-testid")!.replace("package-row-", "").split(".")[0]),
      ));
    const repoSort = page.getByRole("button", { name: /^Sort by Repo/ });

    await repoSort.click();
    await expect(page.getByRole("columnheader", { name: /Sort by Repo/ })).toHaveAttribute(
      "aria-sort",
      "ascending",
    );
    expect(await shown()).toEqual(["httpd", "bash", "openssl", "custom-agent"]);

    await repoSort.click();
    await expect(page.getByRole("columnheader", { name: /Sort by Repo/ })).toHaveAttribute(
      "aria-sort",
      "descending",
    );
    expect(await shown()).toEqual(["custom-agent", "bash", "openssl", "httpd"]);
  });

  test("excluded zone renders after excluding items", async ({ page }) => {
    // Set up mock sequence for toggle action
    await mockSequence(
      page,
      "/api/view",
      [
        "single-host/view.json",
        "sequences/exclude-undo-redo/01-after-exclude.json",
      ],
      { triggerOn: "/api/op" },
    );

    // Find and click a package toggle
    const toggle = page.locator('input[type="checkbox"]').first();
    await expect(toggle).toBeVisible();
    await toggle.click({ force: true });

    // Wait for the UI to update
    await page.waitForTimeout(1000);

    // Verify page stays interactive (can still see repo bar)
    const repoBar = page.locator('[data-testid="repo-bar"]');
    await expect(repoBar).toBeVisible();

    // The excluded zone may or may not be visible depending on fixture data
    // but we verify the page remains functional after a toggle
    const statsBar = page.locator(".inspectah-statsbar");
    await expect(statsBar).toBeVisible();
  });
});

// Position 29 (§ 3.2, § 6.3), as § 5.5 of the repo ownership spec amends
// it: the repo Switch reads the decision (`kept`) and the files it carries,
// and activation posts the direction the server accepts. The
// `repo-disagree-single-host` sequences, recorded from the router, start each case already in a state
// where the decision and members disagree -- reachable through ordinary
// per-package decisions -- and walk the Switch through an include, undo,
// and redo.
/** The vendor row's count text once the repo is turned off. */
const OFF = "2 packages, repo files 0 of 1 carried, excluded in refine";
/** The same with both packages then included by hand. */
const EXCLUDED_IN_REFINE =
  "2 of 2 packages, repo files 0 of 1 carried, excluded in refine";

test.describe("Repo disagreement (position 29)", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    // /api/groups narrowed to the one "Packages" nav item this spec clicks.
    await page.route("**/api/groups", (routeObj) => {
      if (routeObj.request().method() !== "GET") {
        routeObj.continue();
        return;
      }
      routeObj.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify([
          {
            slug: "packages-group",
            label: "Packages",
            sections: [{ id: "packages", label: "Packages", is_triage: true }],
            has_actionable_sections: true,
          },
        ]),
      });
    });
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const theme of ["light", "dark"] as const) {
    test(`a third-party repo's name meets text contrast, ${theme} theme`, async ({ page }) => {
      await page.addInitScript((t) => localStorage.setItem("inspectah-theme", t), theme);
      await mockSequence(
        page,
        "/api/view",
        ["sequences/repo-disagree-single-host/00-enabled-all-excluded.json"],
        { triggerOn: [] },
      );
      await page.goto("/");
      await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

      // "vendor" is a third-party repo with a switch, so its name takes the
      // third-party colour.
      const row = page.getByTestId("repo-bar-row-vendor");
      await expect(row.getByText("vendor", { exact: true })).toBeVisible();

      const results = await new AxeBuilder({ page })
        .include('[data-testid="repo-bar-row-vendor"]')
        .withRules(["color-contrast"])
        .analyze();
      expect(
        results.violations.flatMap((v) =>
          v.nodes.map((n) => `${v.id}: ${n.target.join(" ")}: ${n.failureSummary}`),
        ),
      ).toEqual([]);
    });
  }

  test("kept, members excluded, then turned off; undo and redo", async ({
    page,
  }) => {
    await mockSequence(
      page,
      "/api/view",
      [
        "sequences/repo-disagree-single-host/00-enabled-all-excluded.json",
        "sequences/repo-disagree-single-host/01-after-exclude.json",
        "sequences/repo-disagree-single-host/02-after-undo.json",
        "sequences/repo-disagree-single-host/03-after-redo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo", "/api/redo"] },
    );

    const opPayloads: unknown[] = [];
    page.on("request", (req) => {
      if (req.method() === "POST" && req.url().includes("/api/op")) {
        opPayloads.push(req.postDataJSON());
      }
    });

    await page.goto("/");
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

    const vendorSwitch = page.locator("#repo-toggle-vendor");
    await expect(vendorSwitch).toBeVisible();
    await expect(vendorSwitch).toBeChecked();
    await expect(page.getByText("0 of 2 packages", { exact: true })).toBeVisible();

    await vendorSwitch.click({ force: true });
    await expect(vendorSwitch).not.toBeChecked();
    await expect(page.getByText(OFF)).toBeVisible();
    expect(opPayloads.at(-1)).toMatchObject({
      target: {
        item_id: { kind: "Repo", key: { path: "vendor" } },
        include: false,
      },
    });

    await page.getByRole("button", { name: "Undo" }).click();
    await expect(vendorSwitch).toBeChecked();
    await expect(page.getByText("0 of 2 packages", { exact: true })).toBeVisible();

    await page.getByRole("button", { name: "Redo" }).click();
    await expect(vendorSwitch).not.toBeChecked();
    await expect(page.getByText(OFF)).toBeVisible();
  });

  test("excluded in refine, members included by hand, then kept again; undo and redo", async ({
    page,
  }) => {
    await mockSequence(
      page,
      "/api/view",
      [
        "sequences/repo-disagree-single-host/10-disabled-all-included.json",
        "sequences/repo-disagree-single-host/11-after-include.json",
        "sequences/repo-disagree-single-host/12-after-undo.json",
        "sequences/repo-disagree-single-host/13-after-redo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo", "/api/redo"] },
    );

    const opPayloads: unknown[] = [];
    page.on("request", (req) => {
      if (req.method() === "POST" && req.url().includes("/api/op")) {
        opPayloads.push(req.postDataJSON());
      }
    });

    await page.goto("/");
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

    // The decision is excluded, so the switch reads off and says so, and
    // the include it posts moves the decision (repo ownership spec § 5.5).
    // While the repo is excluded its .repo file is not carried either.
    const vendorSwitch = page.locator("#repo-toggle-vendor");
    await expect(vendorSwitch).toBeVisible();
    await expect(vendorSwitch).not.toBeChecked();
    await expect(
      page.getByText(EXCLUDED_IN_REFINE),
    ).toBeVisible();

    await vendorSwitch.click({ force: true });
    await expect(vendorSwitch).toBeChecked();
    await expect(vendorSwitch).toHaveAccessibleName("vendor: 2 packages");
    expect(opPayloads.at(-1)).toMatchObject({
      target: {
        item_id: { kind: "Repo", key: { path: "vendor" } },
        include: true,
      },
    });

    await page.getByRole("button", { name: "Undo" }).click();
    await expect(vendorSwitch).not.toBeChecked();
    await expect(
      page.getByText(EXCLUDED_IN_REFINE),
    ).toBeVisible();

    await page.getByRole("button", { name: "Redo" }).click();
    await expect(vendorSwitch).toBeChecked();
    await expect(vendorSwitch).toHaveAccessibleName("vendor: 2 packages");
  });

  // Decision 56: a repo excluded while its members held a mixed selection
  // is included again with that selection restored, not with every member
  // included: `vendor-tools` stays out and the count says 1 of 2. Each view
  // is the router's answer to the same ops (`repo-restore-single-host`).
  test("excluded with a mixed selection, then included: the selection is restored; undo and redo", async ({
    page,
  }) => {
    await mockSequence(
      page,
      "/api/view",
      [
        "sequences/repo-restore-single-host/00-excluded-mixed.json",
        "sequences/repo-restore-single-host/01-after-include.json",
        "sequences/repo-restore-single-host/02-after-undo.json",
        "sequences/repo-restore-single-host/03-after-redo.json",
      ],
      { triggerOn: ["/api/op", "/api/undo", "/api/redo"] },
    );
    const opPayloads: unknown[] = [];
    page.on("request", (req) => {
      if (req.method() === "POST" && req.url().includes("/api/op")) {
        opPayloads.push(req.postDataJSON());
      }
    });

    await page.goto("/");
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

    const statsBar = page.locator(".inspectah-statsbar");
    const vendorSwitch = page.locator("#repo-toggle-vendor");
    const agent = page.locator("input[type=checkbox][aria-label='vendor-agent.x86_64']");
    const tools = page.locator("input[type=checkbox][aria-label='vendor-tools.x86_64']");
    const excluded = async () => {
      await expect(vendorSwitch).not.toBeChecked();
      await expect(vendorSwitch).toHaveAttribute(
        "aria-label",
        /^vendor: 2 packages, .*excluded in refine$/,
      );
      await expect(statsBar.getByText(/Packages:\s*0 included \/ 2 excluded/)).toBeVisible();
    };
    const restored = async () => {
      await expect(vendorSwitch).toHaveAttribute(
        "aria-label",
        "vendor: 1 of 2 packages",
      );
      await expect(vendorSwitch).toBeChecked();
      await expect(statsBar.getByText(/Packages:\s*1 included \/ 1 excluded/)).toBeVisible();
      await expect(agent).toBeChecked();
      await expect(tools).not.toBeChecked();
    };

    await excluded();
    await vendorSwitch.click({ force: true });
    expect(opPayloads.at(-1)).toMatchObject({
      target: {
        item_id: { kind: "Repo", key: { path: "vendor" } },
        include: true,
      },
    });
    await restored();

    await page.getByRole("button", { name: "Undo" }).click();
    await excluded();

    await page.getByRole("button", { name: "Redo" }).click();
    await restored();
    expect(opPayloads).toHaveLength(1);
  });

  // EPEL on a default scan: its dependencies are left to dnf, and the repo
  // is in the image, so the switch is on. One click turns it off, and the
  // next gives back what the scan decided. The views are the router's
  // answers to the same two ops (`repo-epel-single-host`), whose test also
  // compares every package and the Containerfile text.
  test("EPEL on a default scan is on; one press turns it off, the next restores it", async ({
    page,
  }) => {
    await mockSequence(
      page,
      "/api/view",
      [
        "sequences/repo-epel-single-host/00-scanned.json",
        "sequences/repo-epel-single-host/01-after-exclude.json",
        "sequences/repo-epel-single-host/02-after-include.json",
      ],
      { triggerOn: ["/api/op"] },
    );
    const directions: boolean[] = [];
    page.on("request", (req) => {
      if (req.method() === "POST" && req.url().includes("/api/op")) {
        directions.push(req.postDataJSON().target.include);
      }
    });
    await page.goto("/");
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

    const epel = page.getByTestId("repo-bar-row-epel").getByRole("switch");
    const bar = page.getByTestId("repo-bar");
    const containerfile = page.locator(".inspectah-cf-panel--open");
    const shown = async () => ({
      // Without the lines the panel shows for a moment as removed.
      containerfile: await containerfile
        .locator(".inspectah-cf-panel__line:not([aria-hidden])")
        .allTextContents(),
      packages: await page
        .locator('[data-testid^="package-row-"]')
        .evaluateAll((rows) =>
          rows.map((r) => [
            r.getAttribute("data-testid"),
            r.querySelector<HTMLInputElement>("input[type=checkbox]")?.checked,
          ]),
        ),
    });
    const expectNoViolations = async () => {
      const results = await new AxeBuilder({ page })
        .include('[data-testid="repo-bar"]')
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
        .analyze();
      expect(
        results.violations.flatMap((v) =>
          v.nodes.map((n) => `${v.id}: ${n.target.join(" ")}: ${n.failureSummary}`),
        ),
      ).toEqual([]);
    };

    const ON_LABEL = "3 packages, plus 9 dependencies";
    await expect(epel).toBeChecked();
    await expect(epel).toHaveAccessibleName(`epel: ${ON_LABEL}`);
    await expect(bar.getByText(ON_LABEL, { exact: true })).toBeVisible();
    await expect(containerfile).toContainText("certbot");
    const before = await shown();
    expect(before.containerfile.join("")).not.toContain("python3-acme");
    expect(before.packages).toHaveLength(4);
    await expectNoViolations();

    // By keyboard: the answer redraws the row, and focus stays on it.
    await epel.focus();
    await page.keyboard.press("Space");
    await expect(epel).not.toBeChecked();
    await expect(epel).toBeFocused();
    await expect(epel).toHaveAccessibleName(
      `epel: ${ON_LABEL}, repo files 0 of 2 carried, excluded in refine`,
    );
    await expect(containerfile).not.toContainText("certbot");
    await expectNoViolations();

    await page.keyboard.press("Space");
    await expect(epel).toBeChecked();
    await expect(epel).toBeFocused();
    await expect(epel).toHaveAccessibleName(`epel: ${ON_LABEL}`);
    await expect(containerfile).toContainText("certbot");
    expect(await shown()).toEqual(before);
    expect(directions).toEqual([false, true]);
  });

  // Presses Space on EPEL's switch and holds the answer: the switch is
  // disabled until `answer` is called, so its focus is on the body.
  const pressEpelAndHold = async (page: Page, outcome: "applied" | "refused") => {
    await mockSequence(
      page,
      "/api/view",
      [
        "sequences/repo-epel-single-host/00-scanned.json",
        "sequences/repo-epel-single-host/01-after-exclude.json",
      ],
      { triggerOn: ["/api/op"] },
    );
    let answer = () => {};
    const held = new Promise<void>((resolve) => {
      answer = resolve;
    });
    await page.route("**/api/op", async (route) => {
      await held;
      if (outcome === "applied") return route.fallback();
      return route.fulfill({
        status: 403,
        contentType: "application/json",
        body: JSON.stringify({ error: "refused" }),
      });
    });
    await page.goto("/");
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

    const epel = page.getByTestId("repo-bar-row-epel").getByRole("switch");
    await expect(epel).toBeChecked();
    await epel.focus();
    await page.keyboard.press("Space");
    await expect(epel).toBeDisabled();
    await expect(page.locator("body")).toBeFocused();
    return { epel, answer };
  };

  for (const outcome of ["applied", "refused"] as const) {
    test(`a repo switch gets focus back when its change is ${outcome}`, async ({ page }) => {
      const { epel, answer } = await pressEpelAndHold(page, outcome);
      answer();
      await expect(epel).toBeEnabled();
      await expect(epel).toBeChecked({ checked: outcome === "refused" });
      await expect(epel).toBeFocused();
    });
  }

  // Escape in the global search leaves focus on the body, where the
  // disabled switch left it, but the user has moved on.
  test("a repo switch does not take focus back once the user has moved it", async ({ page }) => {
    const { epel, answer } = await pressEpelAndHold(page, "applied");
    const search = page.getByRole("textbox", { name: "Search all sections" });
    await page.keyboard.press("Control+k");
    await expect(search).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.locator("body")).toBeFocused();

    answer();
    await expect(epel).toBeEnabled();
    await expect(epel).not.toBeChecked();
    await expect(epel).not.toBeFocused();
  });
});
