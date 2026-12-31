// The fleet's review of items with versions: the counter, the marks and the
// banner's links.
import { test, expect, type Page } from "@playwright/test";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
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
