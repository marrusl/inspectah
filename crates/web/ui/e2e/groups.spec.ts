import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as fs from "fs";
import {
  applyMockApi,
  clearMocks,
  mockSequence,
} from "./helpers/mock-api";
import * as path from "path";
import { fileURLToPath } from "url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const FIXTURES = path.join(__dirname, "fixtures");

/**
 * Apply the single-host preset with group-aware view fixture overridden.
 * This loads the standard routes (health, sections, etc.) from the
 * single-host preset but swaps /api/view for view-with-groups.json.
 */
async function applyGroupMock(page: import("@playwright/test").Page) {
  await applyMockApi(page, "single-host", {
    "/api/view": path.join(
      FIXTURES,
      "single-host",
      "view-with-groups.json",
    ),
  });
}

test.describe("Group rendering", () => {
  test.beforeEach(async ({ page }) => {
    await applyGroupMock(page);
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  // ── 1. Group row expand/collapse ──────────────────────────────────
  test("group row expand/collapse", async ({ page }) => {
    const groupRow = page.getByTestId("group-row-Web Server");
    await expect(groupRow).toBeVisible();

    // Group should start collapsed — members not visible
    const memberList = groupRow.locator('[role="list"]');
    await expect(memberList).not.toBeVisible();

    // Click chevron to expand
    const chevron = groupRow.locator(".inspectah-group-row__chevron");
    await chevron.click();

    // Members should now be visible
    await expect(memberList).toBeVisible();
    await expect(page.getByTestId("group-member-httpd")).toBeVisible();
    await expect(page.getByTestId("group-member-mod_ssl")).toBeVisible();

    // Click chevron again to collapse
    await chevron.click();

    // Members should be hidden again
    await expect(memberList).not.toBeVisible();
  });

  test("a search hit for a member opens its group on it", async ({ page }) => {
    await page.getByLabel("Search all sections").fill("mod_ssl");
    await page.getByLabel("Search all sections").press("Enter");
    const member = page.getByTestId("group-member-mod_ssl");
    await expect(member).toBeFocused();
    await expect(member).toBeInViewport();
    // Nothing that runs later takes the focus away.
    await page.waitForTimeout(300);
    await expect(member).toBeFocused();
    const { violations } = await new AxeBuilder({ page })
      .include('[data-testid="group-row-Web Server"]')
      .analyze();
    expect(violations).toEqual([]);
  });

  // ── 2. Ungroup converts to individual rows ────────────────────────
  test("ungroup converts to individual rows", async ({ page }) => {
    const groupRow = page.getByTestId("group-row-Web Server");
    await expect(groupRow).toBeVisible();

    // Set up sequence: initial view → after-ungroup (group removed, members individual)
    await mockSequence(
      page,
      "/api/view",
      [
        "single-host/view-with-groups.json",
        "sequences/group-ungroup/01-after-ungroup.json",
      ],
      { triggerOn: "/api/op" },
    );

    // Click the ungroup button
    const ungroupBtn = groupRow.getByRole("button", { name: /ungroup/i });
    await ungroupBtn.click();

    // Group row should disappear
    await expect(groupRow).not.toBeVisible({ timeout: 5000 });

    // Former member packages should appear as individual rows (name.arch format)
    const individualZone = page.getByTestId("individual-packages-zone");
    await expect(
      individualZone.getByTestId("package-row-httpd.x86_64"),
    ).toBeVisible({ timeout: 5000 });
    await expect(
      individualZone.getByTestId("package-row-mod_ssl.x86_64"),
    ).toBeVisible({ timeout: 5000 });
  });

  // ── 3. Search highlights group member ─────────────────────────────
  test("search highlights group member", async ({ page }) => {
    // Open section search with /
    await page.locator(".inspectah-layout__main").click();
    await page.keyboard.press("/");
    const searchInput = page.locator('[data-testid="section-search"] input');
    await expect(searchInput).toBeVisible({ timeout: 2000 });

    // Type a member name that exists inside the group
    await searchInput.fill("mod_ssl");

    // The group should auto-expand and the member should be visible
    await expect(page.getByTestId("group-member-mod_ssl")).toBeVisible({
      timeout: 5000,
    });

    // The member row should have data-search-match attribute
    const memberRow = page.getByTestId("group-member-mod_ssl");
    await expect(memberRow).toHaveAttribute("data-search-match", "true");
  });

  // ── 4. Optional spillover shows provenance ────────────────────────
  test("optional spillover shows provenance", async ({ page }) => {
    // The fixture has optional_spillover_count: 1 on the "Web Server" group:
    // mod_security, which the export installs by name, and not the local
    // install custom-agent. The summary line should reflect this.
    const summary = page.getByTestId("package-list-summary");
    await expect(summary).toBeVisible();
    await expect(summary).toContainText("1 optional from groups");

    // The spillover package (custom-agent) should appear in the individual zone
    const individualZone = page.getByTestId("individual-packages-zone");
    const customAgentRow = individualZone.getByTestId(
      "package-row-custom-agent.x86_64",
    );
    await expect(customAgentRow).toBeVisible();
  });

  // ── 5. Excluded-group optional spillover remains visible ──────────
  // The group row has no include toggle any more (GroupRow.tsx), so the
  // excluded state is served directly rather than reached by a click.
  test("excluded-group optional spillover remains visible and toggleable", async ({
    page,
  }) => {
    await applyMockApi(page, "single-host", {
      "/api/view": path.join(
        FIXTURES,
        "sequences",
        "group-exclude",
        "01-after-group-exclude.json",
      ),
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();

    // The group members (httpd, mod_ssl) are excluded, but the optional
    // spillover package (custom-agent) stays visible and independently
    // toggleable in the individual zone.
    const groupRow = page.getByTestId("group-row-Web Server");
    await expect(groupRow.getByText("1 optional still included")).toBeVisible();
    const individualZone = page.getByTestId("individual-packages-zone");
    const customAgentRow = individualZone.getByTestId(
      "package-row-custom-agent.x86_64",
    );
    await expect(customAgentRow).toBeVisible({ timeout: 5000 });

    // The custom-agent package should still have a working checkbox and be included
    const checkbox = customAgentRow.locator("input[type=checkbox]");
    await expect(checkbox).toBeVisible();
    await expect(checkbox).toBeChecked();

    // Toggling it sends one op, for that package alone, so the excluded
    // members are untouched; the group stays rendered around them.
    await mockSequence(
      page,
      "/api/view",
      [
        "sequences/group-exclude/01-after-group-exclude.json",
        "sequences/group-exclude/02-after-optional-exclude.json",
      ],
      { triggerOn: "/api/op" },
    );
    const opBodies: unknown[] = [];
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === "/api/op") {
        opBodies.push(r.postDataJSON());
      }
    });
    await checkbox.click();
    await expect(checkbox).not.toBeChecked();
    expect(opBodies).toHaveLength(1);
    expect(opBodies[0]).toEqual({
      kind: "Op",
      op: "SetInclude",
      target: {
        item_id: {
          kind: "Package",
          key: { name: "custom-agent", arch: "x86_64" },
        },
        include: false,
        acknowledged: false,
      },
    });

    const statsBar = page.locator(".inspectah-statsbar");
    await expect(statsBar.getByText(/Packages:\s*3 included/)).toBeVisible();
    await groupRow.locator(".inspectah-group-row__chevron").click();
    for (const member of ["httpd", "mod_ssl"]) {
      await expect(page.getByTestId(`group-member-${member}`)).toBeVisible();
    }
  });

  // ── 6. Native tab traversal follows chevron → ungroup ─────────────
  test("native tab traversal follows chevron → ungroup order", async ({
    page,
  }) => {
    const groupRow = page.getByTestId("group-row-Web Server");
    await expect(groupRow).toBeVisible();

    // Focus the chevron button first
    const chevron = groupRow.locator(".inspectah-group-row__chevron");
    await chevron.focus();
    await expect(chevron).toBeFocused();

    // Tab to ungroup button
    await page.keyboard.press("Tab");
    const ungroupBtn = groupRow.getByRole("button", { name: /ungroup/i });
    await expect(ungroupBtn).toBeFocused();
  });
});

/**
 * A group row's header text (name, package count, locked count) holds
 * WCAG AA contrast on the row in both themes, and so does a degraded
 * row's, which is dimmed. The recorded groups have no locked member, so
 * one is locked here to show the locked count.
 */
test.describe("Group row contrast", () => {
  async function openLockedGroup(page: import("@playwright/test").Page, degraded: boolean) {
    await applyGroupMock(page);
    const view = JSON.parse(
      fs.readFileSync(path.join(FIXTURES, "single-host", "view-with-groups.json"), "utf8"),
    );
    const group = view.package_groups[0];
    group.locked_count = 1;
    group.members[1].locked = true;
    if (degraded) group.render_state = "degraded";
    await page.route("**/api/view", (r) =>
      r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(view) }),
    );
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  }

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  for (const dark of [false, true]) for (const degraded of [false, true]) {
    test(`a ${degraded ? "degraded " : ""}group row with a locked count holds contrast in the ${dark ? "dark" : "light"} theme`, async ({ page }) => {
      // Set before the page loads: toggling the class on a loaded page
      // scans PatternFly's colour transition mid-way.
      await page.emulateMedia({ colorScheme: dark ? "dark" : "light" });
      await openLockedGroup(page, degraded);
      await expect(page.locator("html")).toHaveClass(
        dark ? /pf-v6-theme-dark/ : /^(?!.*pf-v6-theme-dark)/,
      );
      const row = page.getByTestId("group-row-Web Server");
      await expect(row.locator(".inspectah-group-row__locked-count")).toHaveText("1 locked");
      const results = await new AxeBuilder({ page })
        .withRules(["color-contrast"])
        .include('[data-testid="group-row-Web Server"]')
        .analyze();
      expect(
        results.violations.flatMap((v) =>
          v.nodes.map((n) => `${v.id}: ${n.target.join(" ")}: ${n.any.map((c) => c.message).join("; ")}`),
        ),
      ).toEqual([]);
    });
  }
});
