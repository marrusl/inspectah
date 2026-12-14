import { test, expect, type Page } from "@playwright/test";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { expectNoAxeViolations, sidebarLink } from "./helpers/assertions";
import { recordedLanguageEnv } from "./helpers/recorded-rows";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";

const SINGLE_HOST_VIEW = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "fixtures",
  "single-host",
  "view.json",
);

// A change the server refuses is shown on the page. The refusal here is
// the one an operator meets through an SSH forward to another local port:
// the page loads, and every write answers 403 from the origin guard.

/** Answers every POST to `route` with the origin guard's 403. */
async function refuseOrigin(page: Page, route: string): Promise<void> {
  await page.route(`**${route}`, (routeObj) => {
    if (routeObj.request().method() !== "POST") {
      routeObj.continue();
      return;
    }
    routeObj.fulfill({
      status: 403,
      contentType: "application/json",
      body: JSON.stringify({ error: "origin not allowed" }),
    });
  });
}

async function expectOriginRefusal(page: Page): Promise<void> {
  const alert = page.getByTestId("op-failure");
  await expect(alert).toBeVisible();
  await expect(alert).toContainText("Change not applied");
  await expect(alert).toContainText("refuses changes from this page's address");
  await expectNoAxeViolations(page);
  await alert.getByRole("button", { name: "Dismiss the failure" }).click();
  await expect(alert).toHaveCount(0);
}

test.describe("refused change", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("single host: a refused package exclude is shown and can be dismissed", async ({
    page,
  }) => {
    await applyMockApi(page, "single-host");
    await refuseOrigin(page, "/api/op");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();

    const toggle = page
      .locator('[data-testid^="package-row-"] input[type="checkbox"]:checked')
      .first();
    await expect(toggle).toBeVisible();
    await toggle.click({ force: true });

    await expectOriginRefusal(page);
  });

  test("single host: a refused Exclude all is shown, not only announced", async ({
    page,
  }) => {
    await applyMockApi(page, "single-host");
    await refuseOrigin(page, "/api/batch-toggle/config");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    const entry = sidebarLink(
      page.locator(".inspectah-layout__sidebar"),
      "Configuration Files",
    );
    await entry.focus();
    await page.keyboard.press("Control+Shift+X");

    await expectOriginRefusal(page);
    await expect(page.getByTestId("batch-toggle-announce")).toHaveText("");
  });

  test("single host: a configuration refusal that lands after leaving the section is shown", async ({
    page,
  }) => {
    await applyMockApi(page, "single-host");
    // Hold the op until the operator has moved to another section.
    let answer: () => void = () => {};
    const answered = new Promise<void>((resolve) => {
      answer = resolve;
    });
    await page.route("**/api/op", async (route) => {
      await answered;
      await route.fulfill({
        status: 403,
        contentType: "application/json",
        body: JSON.stringify({ error: "origin not allowed" }),
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    const sidebar = page.locator(".inspectah-layout__sidebar");
    await sidebarLink(sidebar, "Configuration Files").click();
    const toggle = page
      .locator('[data-testid^="decision-item-configs:"] input[type="checkbox"]:not([disabled])')
      .first();
    await expect(toggle).toBeVisible();
    await toggle.click({ force: true });
    await sidebarLink(sidebar, "Packages").click();
    await expect(page.getByRole("heading", { level: 2, name: "Packages" })).toBeVisible();

    answer();
    await expectOriginRefusal(page);
  });

  test("single host: a refused pin is shown and not announced as pinned", async ({
    page,
  }) => {
    await applyMockApi(page, "single-host");
    // Served as `npm global`, the recorded environment's packages get pins.
    const view = JSON.parse(fs.readFileSync(SINGLE_HOST_VIEW, "utf-8"));
    view.language_packages = [{ ...recordedLanguageEnv(), method: "npm global" }];
    await page.route("**/api/view", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(view),
      }),
    );
    // Hold the pin until the test has checked nothing was announced.
    let answer: () => void = () => {};
    const answered = new Promise<void>((resolve) => {
      answer = resolve;
    });
    let sent = false;
    await page.route("**/api/set-package-pin", async (route) => {
      sent = true;
      await answered;
      await route.fulfill({
        status: 403,
        contentType: "application/json",
        body: JSON.stringify({ error: "origin not allowed" }),
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Language Packages").click();
    const expand = page.getByTestId("lang-env-expand-npm:/opt/node-app");
    await expand.click();
    await page
      .getByRole("checkbox", { name: "Pin express to version 4.18.2" })
      .click();

    await expect.poll(() => sent).toBe(true);
    const announcer = page.getByTestId("lang-pkg-announcement");
    await expect(announcer).toHaveText("");

    answer();
    await expect(page.getByTestId("op-failure")).toBeVisible();
    await expect(announcer).toHaveText("");
    // The open package list holds its Pin all button directly in a
    // `role="list"`, which axe rejects; close it before the page-wide check.
    await expand.click();
    await expectOriginRefusal(page);
  });

  test("fleet: a refused Undo is shown and can be dismissed", async ({ page }) => {
    await applyMockApi(page, "aggregate-3");
    await refuseOrigin(page, "/api/undo");
    await page.goto("/");
    await expect(
      page.getByTestId("aggregate-app").locator(".inspectah-statsbar"),
    ).toBeVisible({ timeout: 10_000 });

    await page.keyboard.press("Control+z");

    await expectOriginRefusal(page);
    await expect(page.getByTestId("aggregate-content")).toBeVisible();
  });
});
