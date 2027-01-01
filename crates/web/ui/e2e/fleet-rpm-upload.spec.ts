// A fleet package's RPM: upload, batch, removal, and where focus goes, in a
// browser: jsdom has neither a dialog's focus trap nor a real Tab.
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";

const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), "fixtures");
const read = (name: string) => JSON.parse(fs.readFileSync(path.join(FIXTURES, name), "utf-8"));
const SEQUENCE = "sequences/rpm-needed-fleet";
const NAME = "vendor-tool.x86_64";
const FILE = {
  name: "vendor-tool-2.0-1.el9.x86_64.rpm",
  mimeType: "application/x-rpm",
  buffer: Buffer.from("rpm"),
};

const row = (page: Page) => page.getByTestId(`package-row-${NAME}`);
const uploadButton = (page: Page) => page.getByRole("button", { name: `Upload RPM for ${NAME}` });
const removeButton = (page: Page) =>
  page.getByRole("button", { name: `Remove uploaded RPM for ${NAME}` });
const dialog = (page: Page) => page.getByRole("dialog");

/** Opens the fleet; an upload and a removal each move it to the view recorded after it. */
async function openFleet(page: Page, start = "01-after-include.json") {
  await applyMockApi(page, "aggregate-3");
  const state = { view: read(`${SEQUENCE}/${start}`), refuse: false, viewFails: false };
  await page.route("**/api/aggregate/view", (route) =>
    state.viewFails
      ? route.fulfill({ status: 500, json: { error: "down" } })
      : route.fulfill({ json: state.view }),
  );
  await page.route("**/api/upload-rpm", (route) => {
    if (state.refuse) {
      return route.fulfill({ status: 422, json: { error: "the RPM is other-tool" } });
    }
    state.view = read(`${SEQUENCE}/03-after-upload.json`);
    return route.fulfill({ json: read("post-responses/upload-rpm/fleet-matched.json") });
  });
  await page.route("**/api/upload-rpm/*/*", (route) => {
    state.view = read(`${SEQUENCE}/04-after-remove.json`);
    return route.fulfill({
      json: { removed: NAME, status: "removed", generation: state.view.generation },
    });
  });
  await page.goto("/");
  await expect(row(page)).toBeVisible();
  return state;
}

/** No axe violation in `selector`, in the light theme and the dark one. */
async function expectAccessible(page: Page, selector: string) {
  for (const dark of [false, true]) {
    await page.evaluate(
      (on) => document.documentElement.classList.toggle("pf-v6-theme-dark", on),
      dark,
    );
    await page.waitForTimeout(300);
    const { violations } = await new AxeBuilder({ page }).include(selector).analyze();
    expect(
      violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`),
      dark ? "dark" : "light",
    ).toEqual([]);
  }
  await page.evaluate(() => document.documentElement.classList.remove("pf-v6-theme-dark"));
}

test.describe("Fleet RPM upload", () => {
  test.afterEach(async ({ page }) => clearMocks(page));

  test("from the keyboard: the row, its dialog, and back to the row", async ({ page }) => {
    await openFleet(page);
    await expectAccessible(page, `[data-testid="package-row-${NAME}"]`);
    // Tab reaches the button from the current row, not from another one.
    await row(page).focus();
    await expect(async () => {
      await page.keyboard.press("Tab");
      await expect(uploadButton(page)).toBeFocused({ timeout: 100 });
    }).toPass();
    await page.keyboard.press("Enter");
    await expect(dialog(page)).toHaveAccessibleName(`Upload RPM for ${NAME}`);
    await expect(dialog(page)).toContainText("serves every host in the fleet");
    // The dialog's focus trap leaves the focus on the upload area.
    await expect(dialog(page).locator('[tabindex="-1"]:has(input[type=file])')).toBeFocused();
    await dialog(page).locator("input[type=file]").setInputFiles(FILE);
    await dialog(page).getByRole("button", { name: "Confirm upload" }).focus();
    await page.keyboard.press("Enter");
    await expect(dialog(page).getByRole("status")).toContainText(`Matched to ${NAME}`);
    await expect(dialog(page).getByRole("button", { name: "Done" })).toBeFocused();
    await expectAccessible(page, '[role="dialog"]');
    await page.keyboard.press("Enter");

    await expect(dialog(page)).toHaveCount(0);
    await expect(row(page)).toBeFocused();
    await expect(row(page)).toContainText("RPM provided");
    await expect(row(page)).toContainText("Uploaded: 2.0-1.el9 (scanned: 1.0-1.el9)");
    await expect(page.getByRole("button", { name: /^Upload RPMs/ })).toHaveCount(0);
    await expectAccessible(page, `[data-testid="package-row-${NAME}"]`);

    await removeButton(page).focus();
    await page.keyboard.press("Enter");
    await expect(uploadButton(page)).toBeVisible();
    await expect(row(page)).toBeFocused();
    await expect(page.getByTestId("page-announcement")).toHaveText(`RPM removed for ${NAME}`);
  });

  test("a refused file stays in the dialog, and focus returns to the button", async ({ page }) => {
    const state = await openFleet(page);
    state.refuse = true;
    await uploadButton(page).click();
    await dialog(page).locator("input[type=file]").setInputFiles(FILE);
    await dialog(page).getByRole("button", { name: "Confirm upload" }).click();
    await expect(dialog(page).getByRole("status")).toContainText(
      "Upload failed (422): the RPM is other-tool",
    );
    await expectAccessible(page, '[role="dialog"]');
    await page.keyboard.press("Escape");
    await expect(uploadButton(page)).toBeFocused();
    await expect(page.getByTestId("op-failure")).toHaveCount(0);
  });

  test("a failed refresh after a good upload is said as that, with Retry", async ({ page }) => {
    const state = await openFleet(page);
    state.viewFails = true;
    await uploadButton(page).click();
    await dialog(page).locator("input[type=file]").setInputFiles(FILE);
    await dialog(page).getByRole("button", { name: "Confirm upload" }).click();
    await expect(dialog(page).getByRole("status")).toContainText(`Matched to ${NAME}`);
    await dialog(page).getByRole("button", { name: "Done" }).click();
    await expect(page.getByTestId("refetch-error")).toBeVisible();
    await expect(row(page)).toContainText("RPM provided");
    state.viewFails = false;
    await page.getByRole("button", { name: "Retry" }).click();
    await expect(page.getByTestId("refetch-error")).toHaveCount(0);
    await expect(row(page)).toContainText("Uploaded: 2.0-1.el9");
  });

  test("Escape, Undo and Export wait for an upload under way", async ({ page }) => {
    await openFleet(page);
    const sent: string[] = [];
    page.on("request", (r) => {
      if (r.method() === "POST") sent.push(new URL(r.url()).pathname);
    });
    let release: () => void = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await page.route("**/api/upload-rpm", async (route) => {
      await held;
      await route.fallback();
    });
    await uploadButton(page).click();
    await dialog(page).locator("input[type=file]").setInputFiles(FILE);
    const confirm = dialog(page).getByRole("button", { name: "Confirm upload" });
    await confirm.click();
    await expect(confirm).toBeFocused();
    await page.keyboard.press("Escape");
    await page.keyboard.press("Control+z");
    await page.keyboard.press("Control+Shift+E");
    await expect(dialog(page)).toHaveCount(1);
    await expect(dialog(page)).toHaveAccessibleName(`Upload RPM for ${NAME}`);
    release();
    await expect(dialog(page).getByRole("status")).toContainText(`Matched to ${NAME}`);
    expect(sent.filter((p) => p !== "/api/viewed")).toEqual(["/api/upload-rpm"]);

    // The same keys open Export once the upload dialog is closed.
    await dialog(page).getByRole("button", { name: "Done" }).click();
    await expect(dialog(page)).toHaveCount(0);
    await page.keyboard.press("Control+Shift+E");
    await expect(dialog(page)).toHaveAccessibleName("Export tarball");
  });

  test("the batch upload names what it did, then leaves focus in the list", async ({ page }) => {
    await openFleet(page);
    await page.getByRole("button", { name: "Upload RPMs (1)" }).click();
    await expect(dialog(page)).toContainText("serves every host in the fleet");
    await dialog(page).locator("#rpm-batch-file-input").setInputFiles([FILE]);
    await expectAccessible(page, '[role="dialog"]');
    await dialog(page).getByRole("button", { name: "Confirm upload" }).click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByTestId("page-announcement")).toHaveText("1 RPM uploaded");
    await expect(row(page)).toContainText("RPM provided");
    // The toolbar's button went with the last package that needed an RPM.
    await expect
      .poll(() => page.evaluate(() => document.activeElement?.hasAttribute("data-item-id")))
      .toBe(true);
  });

  test("a narrow window keeps the row's text and buttons on the page", async ({ page }) => {
    await page.setViewportSize({ width: 640, height: 800 });
    await openFleet(page);
    const width = await page.evaluate(() => document.documentElement.clientWidth);
    for (const start of [uploadButton(page), page.getByRole("button", { name: /^Upload RPMs/ })]) {
      const box = (await start.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(width);
    }
  });
});
