import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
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
  let removals: string[] = [];

  test.beforeEach(async ({ page }) => {
    removed = false;
    removals = [];
    await applyMockApi(page, "single-host");
    await page.route("**/api/view", (route) =>
      route.request().method() === "GET"
        ? route.fulfill({ json: view(!removed) })
        : route.continue(),
    );
    // The removal names the package by name and arch, two path segments.
    await page.route("**/api/upload-rpm/*/*", (route) => {
      if (route.request().method() !== "DELETE") return route.continue();
      removed = true;
      removals.push(new URL(route.request().url()).pathname);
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
    expect(removals).toEqual(["/api/upload-rpm/httpd/x86_64"]);
    await expect(httpd).not.toContainText("RPM from host cache");
    await expect(agent).toContainText("RPM from host cache");
  });
});

// The repo host's view with its repository excluded, as the server recorded it.
const EXCLUDED_VIEW = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "../src/__tests__/fixtures/system-tuning/repos-excluded.view.json",
);

test("an upload under From excluded repos is removed from the keyboard", async ({ page }) => {
  let uploaded = true;
  // The view after the removal waits for the test. In it, the host's own
  // RPM, which the upload had displaced, is back.
  let answerView = () => {};
  const viewHeld = new Promise<void>((resolve) => {
    answerView = resolve;
  });
  await applyMockApi(page, "single-host");
  await page.route("**/api/view", async (route) => {
    const body = JSON.parse(fs.readFileSync(EXCLUDED_VIEW, "utf-8")) as {
      generation: number;
      packages: ViewPackage[];
    };
    if (!uploaded) {
      body.generation += 1;
      await viewHeld;
    }
    const entry = body.packages.find((p) => p.entry.name === "tool-a")!.entry;
    entry.repoless_annotation = "No repo source: upload the RPM";
    entry.repoless_cached = true;
    entry.uploaded = uploaded;
    return route.fulfill({ json: body });
  });
  await page.route("**/api/upload-rpm/*/*", (route) => {
    uploaded = false;
    const { generation } = JSON.parse(fs.readFileSync(EXCLUDED_VIEW, "utf-8"));
    return route.fulfill({
      json: { removed: "tool-a.x86_64", status: "removed", generation: generation + 1 },
    });
  });
  await page.goto("/");

  const row = page.getByTestId("excluded-package-row-tool-a.x86_64");
  const remove = row.getByRole("button", { name: "Remove uploaded RPM for tool-a.x86_64" });
  await expect(remove).toBeVisible();
  for (const colorScheme of ["light", "dark"] as const) {
    await page.evaluate(
      (dark) => document.documentElement.classList.toggle("pf-v6-theme-dark", dark),
      colorScheme === "dark",
    );
    await page.waitForTimeout(300);
    const { violations } = await new AxeBuilder({ page })
      .include('[data-testid="excluded-zone"]')
      .analyze();
    expect(violations.map((v) => v.id), colorScheme).toEqual([]);
  }

  await remove.focus();
  await page.keyboard.press("Enter");
  await expect(row).toContainText("RPM needed");
  await expect(row).toBeFocused();
  await expect(page.getByTestId("page-announcement")).toHaveText(
    "RPM removed for tool-a.x86_64",
  );

  answerView();
  await expect(row).toContainText("RPM from host cache");
  await expect(row).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(row.getByRole("checkbox")).toBeFocused();
  await clearMocks(page);
});

// A repo-less package the defaults left out with `unknown_provenance`, its
// RPM in the host's dnf cache: the server sends that reason at `warn` until
// an upload matches, and with a matched upload sends the row at `plain`
// with no reason, since the export installs it from the upload.
function excludedRepolessView(uploaded: boolean): unknown {
  const body = JSON.parse(fs.readFileSync(VIEW, "utf-8")) as {
    packages: (ViewPackage & { level: string })[];
  };
  for (const pkg of body.packages) {
    if (pkg.entry.name !== "custom-agent") continue;
    pkg.entry.repoless_annotation = "No repo source: upload the RPM";
    pkg.entry.repoless_cached = true;
    if (uploaded) pkg.entry.uploaded = true;
    pkg.entry.disposition = uploaded
      ? { kind: "decided", include: false, edited: false }
      : {
          kind: "decided",
          include: false,
          edited: false,
          reason: { kind: "unknown_provenance" },
        };
    pkg.level = uploaded ? "plain" : "warn";
  }
  return body;
}

test.describe("The provenance warning on a repo-less package", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const uploaded of [false, true]) {
    test(
      uploaded
        ? "a matched upload shows no warning and includes without a confirmation"
        : "with no upload, the warning shows and an include asks first",
      async ({ page }) => {
        await applyMockApi(page, "single-host");
        await page.route("**/api/view", (route) =>
          route.request().method() === "GET"
            ? route.fulfill({ json: excludedRepolessView(uploaded) })
            : route.continue(),
        );
        const ops: unknown[] = [];
        await page.route("**/api/op", (route) => {
          ops.push(route.request().postDataJSON());
          return route.fulfill({
            json: { view: excludedRepolessView(uploaded), left_unchanged: [] },
          });
        });
        await page.goto("/");
        await expect(page.locator(".inspectah-statsbar")).toBeVisible();

        const agent = page.getByTestId("package-row-custom-agent.x86_64");
        await expect(agent).toBeVisible();
        if (uploaded) {
          await expect(agent).toContainText("RPM provided");
          await expect(agent).not.toContainText("Unknown provenance");
          await expect(agent).not.toContainText(
            "may not be able to install it",
          );
        } else {
          await expect(agent).toContainText("RPM from host cache");
          await expect(agent).toContainText("Unknown provenance");
        }

        await agent.getByTestId("disposition-switch").click();
        const dialog = page.getByRole("dialog", {
          name: "Include a package with no repo source?",
        });
        if (uploaded) {
          await expect.poll(() => ops.length).toBe(1);
          await expect(dialog).toHaveCount(0);
          expect(JSON.stringify(ops[0])).toContain('"include":true');
        } else {
          await expect(dialog).toBeVisible();
          expect(ops).toHaveLength(0);
        }
      },
    );
  }
});
