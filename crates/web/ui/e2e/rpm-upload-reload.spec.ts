import { test, expect } from "@playwright/test";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";

// The single-host view as the server reports it after an earlier page load
// uploaded an RPM for httpd, beside custom-agent, whose RPM came from the
// host's dnf cache. The server marks an upload both `uploaded` and
// `repoless_cached`. No fixture carries either, so the view is adjusted here
// rather than in the hand-maintained fixture.
const VIEW = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "fixtures",
  "single-host",
  "view.json",
);

interface ViewPackage {
  entry: Record<string, unknown> & { name: string };
}

function view(httpdUploaded: boolean): unknown {
  const body = JSON.parse(fs.readFileSync(VIEW, "utf-8")) as {
    generation: number;
    packages: ViewPackage[];
  };
  // The removal moves the generation, as every change does.
  if (!httpdUploaded) body.generation += 1;
  for (const pkg of body.packages) {
    if (pkg.entry.name === "httpd") {
      pkg.entry.repoless_annotation = "No repo source: upload the RPM";
      pkg.entry.repoless_cached = httpdUploaded;
      if (httpdUploaded) pkg.entry.uploaded = true;
    }
    if (pkg.entry.name === "custom-agent") {
      pkg.entry.repoless_annotation = "No repo source: cached RPM bundled";
      pkg.entry.repoless_cached = true;
    }
  }
  return body;
}

test.describe("An RPM uploaded before the page loaded", () => {
  let removed = false;

  test.beforeEach(async ({ page }) => {
    removed = false;
    await applyMockApi(page, "single-host");
    await page.route("**/api/view", (route) =>
      route.request().method() === "GET"
        ? route.fulfill({ json: view(!removed) })
        : route.continue(),
    );
    await page.route("**/api/upload-rpm/*", (route) => {
      if (route.request().method() !== "DELETE") return route.continue();
      removed = true;
      return route.fulfill({
        json: { removed: "httpd.x86_64", status: "removed", generation: 1 },
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("reads as provided and can be removed, beside a host-cache RPM", async ({
    page,
  }) => {
    const httpd = page.getByTestId("package-row-httpd.x86_64");
    const agent = page.getByTestId("package-row-custom-agent.x86_64");
    await expect(httpd).toContainText("RPM provided");
    await expect(httpd).not.toContainText("RPM from host cache");
    await expect(agent).toContainText("RPM from host cache");
    await expect(
      agent.getByRole("button", { name: /Remove uploaded RPM/ }),
    ).toHaveCount(0);

    await httpd
      .getByRole("button", { name: "Remove uploaded RPM for httpd.x86_64" })
      .click();
    await expect(
      httpd.getByRole("button", { name: "Upload RPM for httpd.x86_64" }),
    ).toBeVisible();
    await expect(httpd).not.toContainText("RPM from host cache");
    await expect(agent).toContainText("RPM from host cache");
  });
});
