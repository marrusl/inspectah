// A repo's name in the repo bar narrows the package list to its packages;
// pressing it again, or "Show all repos", lists every repo again.
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { test, expect, type Page } from "@playwright/test";
import { applyMockApi, clearMocks, type Preset } from "./helpers/mock-api";
import { expectNoAxeViolations, sidebarLink } from "./helpers/assertions";

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");

const BASEOS = "rhel-9-for-x86_64-baseos-rpms";
const APPSTREAM = "rhel-9-for-x86_64-appstream-rpms";

/** How many rows a repo has in the package list, from a recorded view. */
function countFrom(file: string, repo: string | null, rows: (v: any) => { repo: string }[]): number {
  const view = JSON.parse(fs.readFileSync(path.join(FIXTURES, file), "utf-8"));
  return rows(view).filter((r) => repo === null || r.repo === repo).length;
}

const singleHostRows = (v: any) =>
  v.packages.map((p: any) => ({ repo: p.entry.source_repo as string }));

async function open(page: Page, preset: Preset) {
  await applyMockApi(page, preset);
  await page.goto("/");
  await expect(page.locator(".inspectah-statsbar")).toBeVisible({ timeout: 10_000 });
}

function rows(page: Page) {
  return page
    .getByTestId("individual-packages-zone")
    .locator('[data-testid^="package-row-"]');
}

function toggle(page: Page, repo: string) {
  return page.getByTestId("repo-bar").getByRole("button", {
    name: `Show only packages from ${repo}`,
  });
}

test.describe("Repo filter", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("single host: a repo click filters the list, a second click clears it", async ({ page }) => {
    await open(page, "single-host");
    const all = countFrom("single-host/view.json", null, singleHostRows);
    const baseos = countFrom("single-host/view.json", BASEOS, singleHostRows);
    await expect(rows(page)).toHaveCount(all);

    await toggle(page, BASEOS).click();
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "true");
    await expect(rows(page)).toHaveCount(baseos);
    await expect(page.getByTestId("package-list-summary")).toContainText(`from ${BASEOS}`);
    await expect(page.getByTestId("repo-bar-announcement")).toHaveText(
      `Package list shows only ${BASEOS}`,
    );
    await expectNoAxeViolations(page);

    await toggle(page, BASEOS).click();
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "false");
    await expect(rows(page)).toHaveCount(all);
  });

  test("single host: keyboard, another repo, and the summary's clear control", async ({ page }) => {
    await open(page, "single-host");
    const all = countFrom("single-host/view.json", null, singleHostRows);
    const appstream = countFrom("single-host/view.json", APPSTREAM, singleHostRows);

    await toggle(page, BASEOS).focus();
    await page.keyboard.press("Enter");
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "true");

    await toggle(page, APPSTREAM).focus();
    await page.keyboard.press("Space");
    await expect(toggle(page, APPSTREAM)).toHaveAttribute("aria-pressed", "true");
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "false");
    await expect(rows(page)).toHaveCount(appstream);

    await page.getByRole("button", { name: "Show all repos" }).click();
    await expect(rows(page)).toHaveCount(all);
    await expect(page.getByRole("button", { name: "Show all repos" })).toHaveCount(0);
    // The clear control went with the filter; focus is on the repo toggle.
    await expect(toggle(page, APPSTREAM)).toBeFocused();
    await expect(toggle(page, APPSTREAM)).toHaveAttribute("aria-pressed", "false");
  });

  test("single host: the filter combines with the section search", async ({ page }) => {
    const view = JSON.parse(
      fs.readFileSync(path.join(FIXTURES, "single-host/view.json"), "utf-8"),
    );
    const baseosName: string = view.packages.find(
      (p: any) => p.entry.source_repo === BASEOS,
    ).entry.name;
    await open(page, "single-host");
    await toggle(page, APPSTREAM).click();
    // A search for a baseos package finds nothing under the appstream filter,
    await page.keyboard.press("/");
    await page.keyboard.type(baseosName);
    await expect(rows(page)).toHaveCount(0);
    // and finds it once the filter is cleared.
    await page.getByRole("button", { name: "Show all repos" }).click();
    await expect(rows(page).first()).toBeVisible();
  });

  test("fleet: a repo click filters the list and clears again", async ({ page }) => {
    await open(page, "aggregate-3");
    const before = await rows(page).count();
    await toggle(page, BASEOS).click();
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "true");
    const filtered = await rows(page).count();
    expect(filtered).toBeGreaterThan(0);
    expect(filtered).toBeLessThan(before);
    await expectNoAxeViolations(page);

    await toggle(page, BASEOS).click();
    await expect(rows(page)).toHaveCount(before);
  });
  test("single host: the filter stays when the operator leaves Packages and comes back", async ({
    page,
  }) => {
    await open(page, "single-host");
    const baseos = countFrom("single-host/view.json", BASEOS, singleHostRows);
    await toggle(page, BASEOS).click();
    await expect(rows(page)).toHaveCount(baseos);

    const sidebar = page.locator(".inspectah-layout__sidebar");
    await sidebarLink(sidebar, "Systemd units").click();
    await expect(page).toHaveURL(/#units$/);
    await sidebarLink(sidebar, "Packages").click();
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "true");
    await expect(rows(page)).toHaveCount(baseos);
    await expect(page.getByTestId("repo-filter-marker")).toBeVisible();

    // Back returns to Systemd units and Forward to the filtered list.
    await page.goBack();
    await expect(page).toHaveURL(/#units$/);
    await page.goForward();
    await expect(page).toHaveURL(/#packages$/);
    await expect(rows(page)).toHaveCount(baseos);
  });

  test("fleet: the filter stays when the operator leaves Packages and comes back", async ({
    page,
  }) => {
    await open(page, "aggregate-3");
    await toggle(page, BASEOS).click();
    const filtered = await rows(page).count();
    const sidebar = page.getByTestId("aggregate-sidebar");
    const link = (name: string) => sidebar.getByRole("link", { name: new RegExp(`^${name}( |$)`) });

    await link("Configuration Files").click();
    await expect(page).toHaveURL(/#config$/);
    await link("Packages").click();
    await expect(toggle(page, BASEOS)).toHaveAttribute("aria-pressed", "true");
    await expect(rows(page)).toHaveCount(filtered);
    await expect(page.getByTestId("repo-filter-marker")).toBeVisible();
  });

  test("fleet: the filter combines with the section search", async ({ page }) => {
    await open(page, "aggregate-3");
    await toggle(page, BASEOS).click();
    const filtered = await rows(page).count();
    expect(filtered).toBeGreaterThan(0);
    const name = await rows(page).first().getAttribute("data-testid");
    const bare = name!.replace("package-row-", "").split(".")[0];

    await page.keyboard.press("/");
    const search = page.getByRole("textbox", { name: "Filter section items" });
    await expect(search).toBeFocused();
    await search.fill("no-such-package");
    await expect(rows(page)).toHaveCount(0);
    await search.fill(bare);
    await expect(rows(page).first()).toBeVisible();
    // Search alone narrows the fleet list too: a query for one package.
    await page.getByRole("button", { name: "Show all repos" }).click();
    await expect(rows(page)).toHaveCount(1);
  });

  test("single host: a repo with no name reads Unknown repository and is not a filter", async ({
    page,
  }) => {
    await open(page, "single-host");
    const row = page.getByTestId("repo-bar-row-");
    await expect(row).toContainText("Unknown repository");
    await expect(row.getByRole("button")).toHaveCount(0);
    await expect(
      page.getByTestId("individual-packages-zone").getByTestId("repo-text").filter({
        hasText: "Unknown repository",
      }),
    ).toHaveCount(countFrom("single-host/view.json", "", singleHostRows));
  });

  test("fleet: a repo with no name reads Unknown repository and is not a filter", async ({
    page,
  }) => {
    await applyMockApi(page, "aggregate-3", {
      "/api/aggregate/view": path.join(FIXTURES, "aggregate", "fleet-rows-aggregate-view.json"),
    });
    await page.goto("/");
    await expect(page.getByTestId("aggregate-app").locator(".inspectah-statsbar")).toBeVisible({
      timeout: 10_000,
    });
    const row = page.getByTestId("repo-bar-row-");
    await expect(row).toContainText("Unknown repository");
    await expect(row.getByRole("button")).toHaveCount(0);
  });
});
