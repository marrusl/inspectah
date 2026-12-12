import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { applyMockApi, clearMocks } from "./helpers/mock-api";

// The export's warnings travel in the x-export-warnings response header
// (process-docs/skills/refine-export-warnings-header.md), so the tarball
// route is fulfilled inline here: mockPostResponse sets no custom headers.
test.describe("Export warnings", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function exportWith(
    page: import("@playwright/test").Page,
    header: string,
  ) {
    await page.route("**/api/tarball", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/gzip",
        headers: { "x-export-warnings": header },
        body: Buffer.from([0x1f, 0x8b, 0x08, 0x00]),
      }),
    );
    await page.getByRole("button", { name: /export/i }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible({ timeout: 3000 });
    const downloadPromise = page.waitForEvent("download");
    await dialog.getByRole("button", { name: /export/i }).first().click();
    await downloadPromise;
    return dialog;
  }

  test("downloads and keeps the dialog open listing the warnings", async ({
    page,
  }) => {
    const dialog = await exportWith(
      page,
      JSON.stringify([
        {
          kind: "notice",
          text: "1 package that owns a unit enabled on the source host is not carried: cronie.",
        },
        {
          kind: "failure",
          text: "epel-release.noarch: staged RPM not verified, not exported",
        },
      ]),
    );

    await expect(dialog.getByText("Downloaded, with warnings")).toBeVisible();
    await expect(dialog.locator(".pf-v6-c-alert.pf-m-info")).toContainText(
      "cronie",
    );
    await expect(dialog.locator(".pf-v6-c-alert.pf-m-warning")).toContainText(
      "staged RPM not verified",
    );

    // The footer button; the modal's X is also labelled "Close".
    await dialog
      .getByRole("button", { name: "Close" })
      .filter({ hasText: "Close" })
      .click();
    await expect(dialog).toBeHidden();
  });

  // The two entries ownership_notice::export_warnings sends, as the
  // server writes them: the counts, then the after-deployment text.
  test("lists the ownership notice's counts and after-deployment entries", async ({
    page,
  }) => {
    const counts =
      "Carried file ownership: 2 paths falling back to root for an owner or group; 1 setuid or setgid file carried. See audit-report.md.";
    const after =
      "Carried file ownership after deployment: /etc files. The image's ownership of an /etc file is the default every later image updates. A host where someone changes that file's owner, group or mode keeps its own copy, content included, and takes no later image change to it, with no warning. Copying the image default back (cp -a /usr/etc/<file> /etc/<file>) makes it follow the image again. /etc directories. A directory's owner and mode stop following the image on any host with a modified or added file directly inside it: the merge copies the host's directory metadata over the image's. /var directories. A host's change to the owner or mode of a directory a recorded migrated-var.conf line names is reverted at the next boot. A create-only fallback line leaves an existing directory alone. /opt and /usr/local. Read-only on a deployed host, so the image is the only place to change them. So a wrong owner or a fallback is fixed in the Containerfile and rebuilt before deployment, not with chown on hosts.";
    const dialog = await exportWith(
      page,
      JSON.stringify([
        { kind: "notice", text: counts },
        { kind: "notice", text: after },
      ]),
    );

    await expect(dialog.getByText("Downloaded, with warnings")).toBeVisible();
    const notices = dialog.locator(".pf-v6-c-alert.pf-m-info");
    await expect(notices).toHaveCount(2);
    await expect(notices.nth(0)).toContainText(counts);
    await expect(notices.nth(1)).toContainText(after);

    // Let the alerts' entry transition finish: mid-fade text reads as low
    // contrast.
    await page.waitForTimeout(500);
    const results = await new AxeBuilder({ page })
      .include('[role="dialog"]')
      .analyze();
    expect(results.violations).toEqual([]);
  });

  test("downloads and closes when there is nothing to say", async ({
    page,
  }) => {
    const dialog = await exportWith(page, "[]");
    await expect(dialog).toBeHidden();
  });

  // The server names the tarball after the host; the browser must keep it.
  test("saves the download under the server's file name", async ({ page }) => {
    await page.route("**/api/tarball", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/gzip",
        headers: {
          "x-export-warnings": "[]",
          "content-disposition":
            'attachment; filename="inspectah-web01-refined.tar.gz"',
        },
        body: Buffer.from([0x1f, 0x8b, 0x08, 0x00]),
      }),
    );
    await page.getByRole("button", { name: /export/i }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible({ timeout: 3000 });
    const downloadPromise = page.waitForEvent("download");
    await dialog.getByRole("button", { name: /export/i }).first().click();
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toBe("inspectah-web01-refined.tar.gz");
  });
});
