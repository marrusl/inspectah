// The fleet's review of items with versions: the counter, the marks and the
// banner's links; and Reset, which clears the marks too.
import { test, expect, type Page } from "@playwright/test";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks, mockSequence } from "./helpers/mock-api";
import { expectNoAxeViolations } from "./helpers/assertions";

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
const TIER = "/etc/app/tier.conf";
const SYSPURPOSE = "/etc/rhsm/syspurpose/syspurpose.json";
const VENDOR_REPO = "/etc/yum.repos.d/vendor.repo";

async function openFleet(page: Page): Promise<void> {
  await applyMockApi(page, "aggregate-3", {
    "/api/aggregate/view": path.join(FIXTURES, "aggregate/variant-kinds-aggregate-view.json"),
  });
  await page.goto("/");
  await expect(page.getByTestId("review-count")).toBeVisible();
}

const banner = (page: Page) => page.getByRole("region", { name: "Versions to review" });
const others = (page: Page) =>
  banner(page).getByRole("button", { name: /^Not reviewed in other sections/ });
const link = (page: Page, name: string) =>
  banner(page).getByRole("button", { name: `Navigate to ${name}` });

test.describe("Fleet review of versions", () => {
  test.beforeEach(async ({ page }) => openFleet(page));
  test.afterEach(async ({ page }) => clearMocks(page));

  test("a mark is counted, sends nothing, and is kept after a reload", async ({ page }) => {
    const sent: string[] = [];
    page.on("request", (request) => {
      if (request.method() === "POST" && !request.url().endsWith("/api/viewed")) {
        sent.push(request.url());
      }
    });
    const counter = page.getByTestId("review-count");
    await others(page).click();
    await link(page, TIER).click();
    await page.getByRole("button", { name: "Mark as reviewed" }).click();
    await expect(page.getByRole("button", { name: "Undo review" })).toBeFocused();
    await expect(counter).toHaveText("1 of 11 items with versions reviewed");
    await expect(banner(page)).toContainText("1 of 11 items with versions reviewed");
    await expect(link(page, TIER)).toHaveCount(0);
    expect(sent).toEqual([]);

    await page.reload();
    await expect(counter).toHaveText("1 of 11 items with versions reviewed");
  });

  test("a link opens a closed group and focuses its row", async ({ page }) => {
    const row = page.getByTestId("aggregate-item-row").filter({ hasText: TIER });
    await others(page).click();
    await link(page, TIER).click();
    await expect(row).toBeFocused();
    const group = page
      .getByTestId("zone-divergent")
      .getByRole("button", { name: /^Versions differ, or on few hosts/ });
    await group.click();
    await expect(row).toBeHidden();
    await link(page, TIER).click();
    await expect(row).toBeFocused();
    await expect(page.getByTestId("variant-view")).toBeVisible();
  });

  test("a link reaches a machine-state file and a repo file", async ({ page }) => {
    await others(page).click();
    await link(page, SYSPURPOSE).click();
    await expect(
      page.getByTestId(`machine-state-row-${SYSPURPOSE}`).getByRole("checkbox"),
    ).toBeFocused();

    await link(page, VENDOR_REPO).click();
    const versions = page
      .getByTestId(`repo-file-versions-${VENDOR_REPO}`)
      .getByRole("button", { name: "2 versions of vendor.repo" });
    await expect(versions).toBeFocused();
    await expect(versions).toBeInViewport();
  });

  test("the banner with its links has no accessibility violations", async ({ page }) => {
    await others(page).click();
    await expect(banner(page).getByRole("listitem")).toHaveCount(11);
    await expectNoAxeViolations(page, ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"], [
      "color-contrast",
    ]);
  });
});

test.describe("Fleet review in a narrow window", () => {
  // The page opens at this size, which leaves the Containerfile panel open.
  test.use({ viewport: { width: 720, height: 800 } });
  test.beforeEach(async ({ page }) => openFleet(page));
  test.afterEach(async ({ page }) => clearMocks(page));

  test("a long path stays inside the banner with large text", async ({ page }) => {
    await page.addStyleTag({ content: "html { font-size: 200% !important; }" });
    await others(page).click();
    await expect(link(page, SYSPURPOSE)).toBeVisible();
    // The panels take their new widths over a transition.
    await page.evaluate(() =>
      Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))),
    );
    const outside = await banner(page).evaluate((region) => {
      const edge = region.getBoundingClientRect().right;
      return [...region.querySelectorAll("button")]
        .filter((button) => button.getBoundingClientRect().right > edge)
        .map((button) => button.textContent);
    });
    expect(outside).toEqual([]);
  });
});

test.describe("Fleet reset", () => {
  const CHRONY = "/etc/chrony.conf";
  const EXCEPT_CONTRAST = ["color-contrast"];
  const counter = (page: Page) => page.getByTestId("review-count");
  const reset = (page: Page) => page.getByTestId("reset-defaults-btn");
  const exportButton = (page: Page) => page.getByRole("button", { name: "Export", exact: true });

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
    // Every POST the page sends moves to the view recorded after it.
    await mockSequence(
      page,
      "/api/aggregate/view",
      [
        "aggregate/aggregate-view.json",
        "sequences/fleet-reset/01-after-select.json",
        "sequences/fleet-reset/02-after-reset.json",
      ],
      { triggerOn: ["/api/op", "/api/reset"] },
    );
    await page.goto("/");
    await expect(counter(page)).toHaveText("0 of 1 item with versions reviewed");
    await others(page).click();
    await link(page, CHRONY).click();
  });
  test.afterEach(async ({ page }) => clearMocks(page));

  test("clears a picked version after a confirmation that says what goes", async ({ page }) => {
    await expect(reset(page)).toBeDisabled();
    const versions = page.getByTestId("variant-view").getByRole("radio");
    await versions.nth(1).click();
    await expect(counter(page)).toHaveText("1 of 1 item with versions reviewed");
    await expect(banner(page)).toContainText("The 1 item with versions is reviewed.");
    await expect(page.getByTestId("variant-picked")).toBeVisible();

    await reset(page).click();
    const dialog = page.getByRole("dialog", { name: "Reset confirmation" });
    await expect(dialog).toContainText("the versions you chose or edited");
    await expect(dialog).not.toContainText("password");
    await expectNoAxeViolations(page, undefined, EXCEPT_CONTRAST);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(reset(page)).toBeFocused();
    await expect(counter(page)).toHaveText("1 of 1 item with versions reviewed");

    await reset(page).click();
    await dialog.getByRole("button", { name: "Reset to defaults" }).click();
    await expect(page.getByTestId("reset-announcement")).toHaveText(
      "The fleet is back to its defaults, with no review marks.",
    );
    await expect(exportButton(page)).toBeFocused();
    await expect(counter(page)).toHaveText("0 of 1 item with versions reviewed");
    await expect(reset(page)).toBeDisabled();
    await expect(versions.nth(0)).toBeChecked();
  });

  test("clears marks alone without a request, in the browser's storage too", async ({ page }) => {
    const resets: string[] = [];
    page.on("request", (request) => {
      if (request.url().endsWith("/api/reset")) resets.push(request.url());
    });
    await page.getByRole("button", { name: "Mark as reviewed" }).click();
    await expect(counter(page)).toHaveText("1 of 1 item with versions reviewed");
    await reset(page).click();
    await page.getByTestId("reset-confirm-yes").click();
    await expect(counter(page)).toHaveText("0 of 1 item with versions reviewed");
    await expect(exportButton(page)).toBeFocused();
    await expect(page.getByTestId("reset-announcement")).toContainText("no review marks");
    expect(resets).toEqual([]);
    await page.reload();
    await expect(counter(page)).toHaveText("0 of 1 item with versions reviewed");
  });
});
