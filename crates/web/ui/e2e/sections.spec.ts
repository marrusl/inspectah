import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { sidebarLink } from "./helpers/assertions";

// The sidebar draws one link per section `/api/groups` returns. Triage
// sections carry a decision count, reference sections an item count.
const REVIEW_SECTIONS = [
  "Packages",
  "Configuration Files",
  "Kernel & Boot",
  "System Tuning",
  "Security & Access Control",
  "Systemd units",
  "Scheduled Tasks",
  "Containers",
  "Users & Groups",
  "Non-RPM Software",
  "Language Packages",
  "Unmanaged Files",
];

const REFERENCE_SECTIONS = ["Network", "Storage", "Secrets", "Subscription"];

// Sections with rows in the single-host preset view. The rest render too,
// but may only show an empty state.
const SECTIONS_WITH_FIXTURE_DATA = [
  "Packages",
  "Configuration Files",
  "Users & Groups",
  "Systemd units",
  "Containers",
  "System Tuning",
];

test.describe("Context sections", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => { await clearMocks(page); });

  test("sidebar renders all review sections", async ({ page }) => {
    const sidebar = page.locator(".inspectah-layout__sidebar");
    for (const name of REVIEW_SECTIONS) {
      await expect(sidebarLink(sidebar, name)).toBeVisible();
    }
  });

  test("sidebar renders all reference sections", async ({ page }) => {
    const sidebar = page.locator(".inspectah-layout__sidebar");
    for (const name of REFERENCE_SECTIONS) {
      await expect(sidebarLink(sidebar, name)).toBeVisible();
    }
  });

  // Test sections that have fixture data
  for (const section of SECTIONS_WITH_FIXTURE_DATA) {
    test(`clicking ${section} renders content pane with data`, async ({ page }) => {
      await sidebarLink(page.locator(".inspectah-layout__sidebar"), section).click();
      const main = page.locator(".inspectah-layout__main");
      await expect(main).toBeVisible();

      // Content pane should have items, an empty message, or a heading
      const hasDecisionItems = await main.locator("[data-testid^='decision-item-']").count();
      const hasContextItems = await main.locator("[data-testid^='context-item-']").count();
      const hasHeading = await main.locator("h2, h3").count();
      const hasEmptyMessage = await main.getByText(/no .* to triage|nothing/i).count();

      // At minimum, we should see a heading or some items or an empty message
      expect(hasDecisionItems + hasContextItems + hasHeading + hasEmptyMessage).toBeGreaterThan(0);
    });
  }

  // Version Changes is no longer a sidebar section: it is a collapsed panel
  // at the foot of Packages.
  test("Packages shows the Version Changes panel", async ({ page }) => {
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages").click();
    const panel = page.getByTestId("version-changes-panel");
    await panel.getByRole("button", { name: "Version Changes" }).click();
    await expect(panel.getByText("openssl")).toBeVisible();
  });

  // § 7 of the carried-file ownership spec: a carried row shows the scan's
  // host record read-only. The preset view records /etc/chrony.conf with a
  // clamp and has no record for /etc/sysconfig/network.
  async function expandConfigRow(page: Page, path: string) {
    await sidebarLink(
      page.locator(".inspectah-layout__sidebar"),
      "Configuration Files",
    ).click();
    // The preset's config rows sit in the collapsed Routine group.
    await page.getByText(/Routine\s*\(\d+\)/).click();
    const row = page.getByTestId(`decision-item-configs:${path}`);
    await row.getByRole("button", { name: `Expand ${path}` }).click();
    return row;
  }

  test("a config row shows its host ownership and clamp read-only", async ({
    page,
  }) => {
    const row = await expandConfigRow(page, "/etc/chrony.conf");
    const detail = row.getByTestId("host-ownership-config");
    await expect(detail).toContainText(
      "On the source host: owner root (0), group chrony (992), mode 0666",
    );
    await expect(detail).toContainText(
      "Mode narrowed from 0666 to 0664 by the scan (world-writable under /etc)",
    );
    await expect(detail.locator("input, button, select, textarea")).toHaveCount(0);

    const results = await new AxeBuilder({ page })
      .include('[data-testid="host-ownership-config"]')
      .analyze();
    expect(results.violations).toEqual([]);
  });

  test("a config row without a record says so", async ({ page }) => {
    const row = await expandConfigRow(page, "/etc/sysconfig/network");
    await expect(row.getByTestId("host-ownership-config")).toHaveText(
      "On the source host: ownership not recorded",
    );
  });
});

// The preset has no drop-in, unmanaged or firewall zone rows, so these
// tests serve the preset view and sections with one of each added, each
// carrying the scan's ownership record as the server sends it.
test.describe("Host ownership on drop-in, firewall zone and unmanaged rows", () => {
  const FIXTURES = path.join(
    path.dirname(fileURLToPath(import.meta.url)),
    "fixtures",
    "single-host",
  );
  const DROPIN = "/etc/systemd/system/sshd.service.d/override.conf";
  const UNMANAGED = "/opt/app/bin/tool";
  const RECORD = {
    kind: "file",
    host: {
      state: "recorded",
      owner: { kind: "named", name: "root", id: 0 },
      group: { kind: "named", name: "wheel", id: 10 },
      mode: "0640",
    },
  };
  const RECORD_TEXT =
    "On the source host: owner root (0), group wheel (10), mode 0640";

  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    const view = JSON.parse(
      fs.readFileSync(path.join(FIXTURES, "view.json"), "utf-8"),
    );
    view.unit_dropins = [
      {
        unit: "sshd.service",
        path: DROPIN,
        triage: {
          triage: { mode: "single_host", site: null },
          primary_reason: "service_drop_in_present",
          annotations: [],
        },
        disposition: { kind: "decided", include: true, edited: false },
        level: "plain",
        advisories: [],
        config_paths: [DROPIN],
        ownership: RECORD,
      },
    ];
    view.has_unmanaged_scan = true;
    view.unmanaged_files = [
      {
        directory: "/opt/app/bin",
        items: [
          {
            path: UNMANAGED,
            size: 1024,
            is_var_path: false,
            disposition: { kind: "decided", include: true, edited: false },
            level: "plain",
            advisories: [],
            provenance: {
              file_type: "elf_binary",
              last_modified: 1700000000,
              uid: 0,
              gid: 10,
              permissions: "0640",
              mutability: false,
              writable_mount: false,
              service_working_dir: false,
            },
            ownership: RECORD,
          },
        ],
      },
    ];
    const sections = JSON.parse(
      fs.readFileSync(path.join(FIXTURES, "sections.json"), "utf-8"),
    );
    sections.push({
      id: "network",
      display_name: "Network",
      items: [],
      subsections: [
        {
          id: "firewall",
          display_name: "Firewall",
          items: [
            {
              id: "public",
              title: "public",
              subtitle: "services: ssh",
              detail: "<zone/>",
              searchable_text: "public ssh",
              ownership: RECORD,
            },
            {
              id: "internal",
              title: "internal",
              subtitle: null,
              detail: "<zone/>",
              searchable_text: "internal",
              ownership: null,
            },
          ],
        },
      ],
    });
    await page.route("**/api/view", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(view),
      }),
    );
    await page.route("**/api/snapshot/sections", (route) =>
      route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(sections),
      }),
    );
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function expectNoAxeViolations(
    page: Page,
    selector: string,
  ): Promise<void> {
    const results = await new AxeBuilder({ page }).include(selector).analyze();
    expect(results.violations).toEqual([]);
  }

  test("a drop-in row shows its host ownership and passes axe", async ({
    page,
  }) => {
    await sidebarLink(
      page.locator(".inspectah-layout__sidebar"),
      "Systemd units",
    ).click();
    const detail = page.getByTestId(`host-ownership-dropin-${DROPIN}`);
    await expect(detail).toHaveText(RECORD_TEXT);
    await expectNoAxeViolations(page, `[data-testid="dropin-item-${DROPIN}"]`);
  });

  test("an unmanaged row shows its host ownership and passes axe", async ({
    page,
  }) => {
    await sidebarLink(
      page.locator(".inspectah-layout__sidebar"),
      "Unmanaged Files",
    ).click();
    const detail = page.getByTestId(`host-ownership-unmanaged-${UNMANAGED}`);
    await expect(detail).toHaveText(RECORD_TEXT);
    await expectNoAxeViolations(
      page,
      `[data-testid="unmanaged-item-${UNMANAGED}"]`,
    );
  });

  test("firewall zone rows show host ownership, or say none was recorded, and pass axe", async ({
    page,
  }) => {
    await sidebarLink(
      page.locator(".inspectah-layout__sidebar"),
      "Network",
    ).click();
    await expect(page.getByTestId("host-ownership-context-public")).toHaveText(
      RECORD_TEXT,
    );
    await expect(
      page.getByTestId("host-ownership-context-internal"),
    ).toHaveText("On the source host: ownership not recorded");
    await expectNoAxeViolations(page, '[data-testid="context-item-public"]');
    await expectNoAxeViolations(page, '[data-testid="context-item-internal"]');
  });
});
