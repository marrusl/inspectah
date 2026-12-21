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
    // The first file is refused, the second matched, the third staged with
    // no package: the refusal must not stop the rest, and each file's
    // outcome, from the server's answer, must stay on screen.
    let posts = 0;
    await page.route("**/api/upload-rpm", (route) => {
      posts += 1;
      if (posts === 1) {
        return route.fulfill({
          status: 413,
          json: { error: "failed to read stream" },
        });
      }
      if (posts === 2) {
        // As the server does: the matched package's entry now carries the
        // upload, which the page reads from the next view.
        const agent = view.packages.find(
          (pkg: { entry: { name: string } }) => pkg.entry.name === "custom-agent",
        );
        agent.entry.uploaded = true;
        agent.entry.repoless_cached = true;
        view.generation += 1;
      }
      // An unmatched file changes no package and leaves the generation.
      return route.fulfill({
        json:
          posts === 2
            ? {
                uploaded: 1,
                matched: "custom-agent.x86_64",
                matched_name: "custom-agent",
                matched_arch: "x86_64",
                status: "matched",
                generation: view.generation,
              }
            : {
                uploaded: 1,
                matched: null,
                matched_name: null,
                matched_arch: null,
                status: "unmatched",
                generation: view.generation,
              },
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("each file's outcome comes from the server, and a refusal does not stop the rest", async ({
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
        // A filename that names no package: the header decides.
        name: "vendor_current_x86_64.rpm",
        mimeType: "application/x-rpm",
        buffer: Buffer.from("rpm"),
      },
      {
        name: "download.rpm",
        mimeType: "application/x-rpm",
        buffer: Buffer.from("rpm"),
      },
    ]);
    await expect(dialog.getByRole("list", { name: "RPMs to upload" })).toContainText(
      "download.rpm",
    );
    await dialog.getByRole("button", { name: "Confirm upload" }).click();

    const summary =
      "1 of 3 RPMs matched a package; 1 staged without a match; 1 failed";
    const results = dialog.getByTestId("rpm-batch-upload-results");
    await expect(results).toContainText(summary);
    await expect(results).toContainText(
      "httpd-2.4.57-11.el9_4.1.x86_64.rpm: Upload failed (413): failed to read stream",
    );
    await expect(results).toContainText(
      "vendor_current_x86_64.rpm: matched custom-agent.x86_64",
    );
    await expect(results).toContainText(
      "download.rpm: staged, but its RPM header matches no package that needs an RPM",
    );
    await expect(dialog.getByRole("status")).toHaveText(summary);
    // Only the refused file is left to retry.
    const listed = dialog.getByRole("list", { name: "RPMs to upload" });
    await expect(listed).toHaveText(/httpd-2\.4\.57/);
    await expect(listed).not.toContainText("vendor_current");
    await expect(listed).not.toContainText("download.rpm");
    // The package the server matched no longer needs an RPM.
    await expect(dialog).toContainText("Packages needing RPMs (1)");

    const axe = await new AxeBuilder({ page })
      .include('[role="dialog"]')
      .analyze();
    expect(
      axe.violations.map(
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
        json: {
          uploaded: 1,
          matched: "httpd.x86_64",
          matched_name: "httpd",
          matched_arch: "x86_64",
          status: "matched",
          generation: 0,
        },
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
