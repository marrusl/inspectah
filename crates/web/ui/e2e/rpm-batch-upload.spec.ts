import { test, expect } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks } from "./helpers/mock-api";

// The single-host view with two packages that have no repo source, so the
// toolbar offers "Upload RPMs (2)". No fixture carries one, so the view is
// adjusted here rather than in the hand-maintained fixture.
const VIEW = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "fixtures",
  "single-host",
  "view.json",
);
const NEEDS_UPLOAD = ["httpd", "custom-agent"];

test.describe("Batch RPM upload", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    const view = JSON.parse(fs.readFileSync(VIEW, "utf-8"));
    for (const pkg of view.packages) {
      if (NEEDS_UPLOAD.includes(pkg.entry.name)) {
        pkg.entry.repoless_annotation = "No repo source: upload the RPM";
        pkg.entry.repoless_cached = false;
      }
    }
    await page.route("**/api/view", (route) =>
      route.request().method() === "GET"
        ? route.fulfill({ json: view })
        : route.continue(),
    );
    // The first file is refused, the second accepted: the refusal must not
    // stop the second, and must stay on screen.
    let posts = 0;
    await page.route("**/api/upload-rpm", (route) => {
      posts += 1;
      return posts === 1
        ? route.fulfill({
            status: 413,
            json: { error: "failed to read stream" },
          })
        : route.fulfill({
            json: { uploaded: 1, matched: "custom-agent.x86_64", status: "matched" },
          });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("a refused file is named with the server's reason, and the rest still upload", async ({
    page,
  }) => {
    await page.getByRole("button", { name: "Upload RPMs (2)" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await dialog.locator("#rpm-batch-file-input").setInputFiles([
      {
        name: "httpd-2.4.57-11.el9_4.1.x86_64.rpm",
        mimeType: "application/x-rpm",
        buffer: Buffer.from("rpm"),
      },
      {
        name: "custom-agent-1.0.0-1.el9.x86_64.rpm",
        mimeType: "application/x-rpm",
        buffer: Buffer.from("rpm"),
      },
    ]);
    await dialog.getByRole("button", { name: "Confirm upload" }).click();

    const failures = dialog.getByTestId("rpm-batch-upload-failures");
    await expect(failures).toContainText("1 of 2 uploads failed");
    await expect(failures).toContainText(
      "httpd-2.4.57-11.el9_4.1.x86_64.rpm: Upload failed (413): failed to read stream",
    );
    await expect(dialog.getByRole("status")).toHaveText("1 of 2 uploads failed");
    // Only the refused file is left to retry.
    await expect(dialog.getByRole("list", { name: "Matched RPMs" })).toHaveText(
      /httpd-2\.4\.57/,
    );
    await expect(
      dialog.getByRole("list", { name: "Matched RPMs" }),
    ).not.toContainText("custom-agent");
    // The accepted file's package no longer needs an RPM.
    await expect(dialog).toContainText("Packages needing RPMs (1)");

    const results = await new AxeBuilder({ page })
      .include('[role="dialog"]')
      .analyze();
    expect(
      results.violations.map(
        (v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`,
      ),
    ).toEqual([]);
  });

  test("the file list is locked while the uploads run", async ({ page }) => {
    // Hold the upload open; a route added later takes precedence.
    let release: () => void = () => {};
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    await page.route("**/api/upload-rpm", async (route) => {
      await held;
      await route.fulfill({
        json: { uploaded: 1, matched: "httpd.x86_64", status: "matched" },
      });
    });

    await page.getByRole("button", { name: "Upload RPMs (2)" }).click();
    const dialog = page.getByRole("dialog");
    // The picker is reachable from the keyboard.
    const browse = dialog.getByRole("button", { name: "browse" });
    await browse.focus();
    await expect(browse).toBeFocused();
    await dialog.locator("#rpm-batch-file-input").setInputFiles([
      {
        name: "httpd-2.4.57-11.el9_4.1.x86_64.rpm",
        mimeType: "application/x-rpm",
        buffer: Buffer.from("rpm"),
      },
    ]);
    await dialog.getByRole("button", { name: "Confirm upload" }).click();

    try {
      await expect(dialog.getByRole("status")).toHaveText("Uploading 1 RPM");
      await expect(browse).toBeDisabled();
      await expect(dialog.locator("#rpm-batch-file-input")).toBeDisabled();
      await expect(
        dialog.getByRole("button", {
          name: "Remove httpd-2.4.57-11.el9_4.1.x86_64.rpm",
        }),
      ).toBeDisabled();

      const results = await new AxeBuilder({ page })
        .include('[role="dialog"]')
        .analyze();
      expect(
        results.violations.map(
          (v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`,
        ),
      ).toEqual([]);
    } finally {
      // A failed assertion must not leave the route, and the test, hanging.
      release();
    }
    await expect(dialog).toBeHidden();
  });
});
