// "Exclude all" on the fleet page, and its failed refresh's Retry, in a
// browser: jsdom does not drop a disabled control's focus.
import { test, expect, type Page, type Route } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks, mockSequence } from "./helpers/mock-api";

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
const VIEWS = [
  "aggregate/aggregate-view.json",
  "sequences/fleet-exclude-all/01-after-config.json",
  "sequences/fleet-exclude-all/02-after-undo.json",
  "sequences/fleet-exclude-all/03-after-packages.json",
];
const CONFIG = "Configuration Files";

const sidebar = (page: Page) => page.getByTestId("aggregate-sidebar");
const entry = (page: Page, name: string) =>
  sidebar(page).getByRole("link", { name: new RegExp(`^${name} `) });
const menu = (page: Page, name: string) =>
  sidebar(page).getByRole("button", { name: `Actions for ${name}` });
const announced = (page: Page) => page.getByTestId("batch-toggle-announce");

/** Opens the fleet; each change moves to the view recorded after it. */
async function openFleet(page: Page): Promise<string[]> {
  const sent: string[] = [];
  await applyMockApi(page, "aggregate-3");
  await mockSequence(page, "/api/aggregate/view", VIEWS, {
    triggerOn: ["/api/batch-toggle/*", "/api/undo", "/api/op"],
  });
  page.on("request", (request) => {
    if (request.method() === "POST" && !request.url().endsWith("/api/viewed")) {
      sent.push(new URL(request.url()).pathname);
    }
  });
  await page.goto("/");
  await expect(page.getByTestId("review-count")).toBeVisible();
  return sent;
}

/** Holds the next answer to `url` until the returned function is called. */
async function hold(page: Page, url: string): Promise<() => Promise<void>> {
  let held: Route | undefined;
  await page.route(url, (route) => void (held = route), { times: 1 });
  return async () => {
    await expect.poll(() => held !== undefined).toBe(true);
    await held!.fallback();
  };
}

test.describe("Fleet Exclude all", () => {
  test.afterEach(async ({ page }) => clearMocks(page));

  test("excludes a section from its menu, gives the focus back, and is one undo", async ({
    page,
  }) => {
    const sent = await openFleet(page);
    const reviewed = await page.getByTestId("review-count").textContent();
    await expect(entry(page, CONFIG)).toContainText("2 / 2");
    const answer = await hold(page, "**/api/batch-toggle/*");
    await menu(page, CONFIG).focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("menuitem", { name: "Exclude all" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menuitem", { name: "Exclude all" })).toHaveCount(0);
    await expect(menu(page, CONFIG)).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("menuitem", { name: "Exclude all" })).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Exclude all" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(menu(page, CONFIG)).toBeDisabled();
    await expect(announced(page)).toHaveText("");
    await answer();
    await expect(announced(page)).toHaveText(`All items excluded from ${CONFIG}`);
    await expect(entry(page, CONFIG)).toContainText("0 / 2");
    await expect(menu(page, CONFIG)).toBeFocused();
    await expect(page.getByTestId("review-count")).toHaveText(reviewed!);

    await page.keyboard.press("Control+z");
    await expect(entry(page, CONFIG)).toContainText("2 / 2");
    expect(sent).toEqual(["/api/batch-toggle/config", "/api/undo"]);
  });

  test("the shortcut keeps the focus on the section's link", async ({ page }) => {
    const sent = await openFleet(page);
    await entry(page, CONFIG).focus();
    await page.keyboard.press("Control+Shift+X");
    await expect(entry(page, CONFIG)).toContainText("0 / 2");
    await expect(entry(page, CONFIG)).toBeFocused();
    // No item takes a decision in this section.
    await expect(menu(page, "System Tuning")).toHaveCount(0);
    await entry(page, "System Tuning").focus();
    await page.keyboard.press("Control+Shift+X");
    await page.waitForTimeout(300);
    expect(sent).toEqual(["/api/batch-toggle/config"]);
  });

  test("Packages asks first, and a cancelled one gives the focus back", async ({ page }) => {
    const sent = await openFleet(page);
    const dialog = page.getByRole("dialog", { name: "Confirm package exclusion" });
    await menu(page, "Packages").click();
    await page.getByRole("menuitem", { name: "Exclude all" }).click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(menu(page, "Packages")).toBeFocused();
    expect(sent).toEqual([]);

    const answer = await hold(page, "**/api/batch-toggle/*");
    await menu(page, "Packages").click();
    await page.getByRole("menuitem", { name: "Exclude all" }).click();
    await dialog.getByRole("button", { name: "Exclude all" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(menu(page, "Packages")).toBeDisabled();
    await answer();
    await expect(announced(page)).toHaveText("All items excluded from Packages");
    await expect(menu(page, "Packages")).toBeFocused();
    expect(sent).toEqual(["/api/batch-toggle/packages"]);
  });

  test("a refusal is shown on the page and the menu takes the focus back", async ({ page }) => {
    await openFleet(page);
    await page.route("**/api/batch-toggle/*", (route) =>
      route.fulfill({ status: 500, json: { error: "internal error" } }),
    );
    await menu(page, CONFIG).click();
    await page.getByRole("menuitem", { name: "Exclude all" }).click();
    await expect(page.getByTestId("op-failure")).toContainText("internal error");
    await expect(menu(page, CONFIG)).toBeFocused();
    await expect(announced(page)).toHaveText("");
  });
});

test.describe("Fleet Retry", () => {
  test.afterEach(async ({ page }) => clearMocks(page));

  test("keeps its focus while it runs and when it fails, and leaves it to the content", async ({
    page,
  }) => {
    await openFleet(page);
    const view = fs.readFileSync(path.join(FIXTURES, VIEWS[1]), "utf-8");
    const failed = { status: 500, json: { error: "down" } };
    const requests: Route[] = [];
    await page.route("**/api/aggregate/view", (route) => void requests.push(route));
    const answer = async (n: number, response: Parameters<Route["fulfill"]>[0]) => {
      await expect.poll(() => requests.length).toBe(n);
      await requests[n - 1].fulfill(response);
    };
    await entry(page, CONFIG).focus();
    await page.keyboard.press("Control+Shift+X");
    await answer(1, failed);

    const failure = page.getByTestId("refetch-error");
    const retry = failure.getByRole("button", { name: "Retry" });
    await expect(failure).toContainText("could not be refreshed");
    await retry.focus();
    await page.keyboard.press("Enter");
    await expect(failure).toContainText("Refreshing the view.");
    await expect(retry).toHaveAttribute("aria-busy", "true");
    await expect(retry).toBeFocused();
    await answer(2, failed);
    await expect(failure).toContainText("could not be refreshed");
    await expect(retry).toBeFocused();

    await page.keyboard.press("Enter");
    await answer(3, { status: 200, contentType: "application/json", body: view });
    await expect(failure).toHaveCount(0);
    await expect(page.getByTestId("aggregate-content")).toBeFocused();
  });
});
