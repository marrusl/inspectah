import { test, expect } from "@playwright/test";
import { applyMockApi, clearMocks } from "./helpers/mock-api";
import { sidebarLink } from "./helpers/assertions";

test.describe("Keyboard navigation", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    await page.goto("/");
    await expect(page.locator(".inspectah-page")).toBeVisible();
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  test("j/k navigate decision items", async ({ page }) => {
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Configuration Files").click();
    // The preset's modified configuration files are site rows, listed
    // without a collapsed group. Click the first visible decision item to give the DecisionList focus
    const firstItem = page.locator('[data-testid^="decision-item-"]').first();
    await expect(firstItem).toBeVisible();
    await firstItem.click();
    // Now j/k should navigate within the focused DecisionList
    await page.keyboard.press("j");
    const focusedRow = page.locator('[data-testid^="decision-item-"][tabindex="0"]');
    await expect(focusedRow.first()).toBeVisible();
    await page.keyboard.press("k");
    await expect(focusedRow.first()).toBeVisible();
  });

  test("/ opens section search", async ({ page }) => {
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Configuration Files").click();
    await page.locator(".inspectah-layout__main").click();
    await page.keyboard.press("/");
    const searchInput = page.locator('[data-testid="section-search"] input');
    await expect(searchInput).toBeVisible({ timeout: 2000 });
    await page.keyboard.press("Escape");
    await expect(searchInput).not.toBeVisible({ timeout: 2000 });
  });

  test("Escape in the filter returns focus to the row it was opened from", async ({ page }) => {
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Configuration Files").click();
    const rows = page.locator('.inspectah-layout__main [data-testid^="decision-item-"]');
    await rows.first().focus();
    await page.keyboard.press("/");
    const searchInput = page.locator('[data-testid="section-search"] input');
    await expect(searchInput).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(rows.first()).toBeFocused();
    // With the row filtered away and drawn again, the section's first row.
    await page.keyboard.press("/");
    await searchInput.fill("no such file");
    await expect(rows).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(rows.first()).toBeFocused();
  });

  test("Ctrl+K focuses global search", async ({ page }) => {
    await page.keyboard.press("Control+k");
    const searchInput = page.locator('[data-testid="global-search-input"] input');
    await expect(searchInput).toBeFocused({ timeout: 2000 });
  });

  test("? opens shortcut overlay", async ({ page }) => {
    await page.keyboard.press("?");
    await expect(page.locator('[data-testid="shortcut-overlay"]')).toBeVisible({ timeout: 2000 });
  });

  test("Escape closes shortcut overlay", async ({ page }) => {
    await page.keyboard.press("?");
    const overlay = page.locator('[data-testid="shortcut-overlay"]');
    await expect(overlay).toBeVisible({ timeout: 2000 });
    await page.keyboard.press("Escape");
    await expect(overlay).not.toBeVisible({ timeout: 2000 });
  });

  // A number key into a collapsed group expands it and focuses the link,
  // which sits in PatternFly's hidden subnav until the group renders open
  // (`focusActiveNavItem` retries until it can). Key 2 is the System
  // Configuration group, which opens Configuration Files.
  test("key 2 with System Configuration collapsed opens Configuration Files, focus on its link", async ({
    page,
  }) => {
    const sidebar = page.locator(".inspectah-layout__sidebar");
    const toggle = sidebar.getByRole("button", { name: "System Configuration" });
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await page.locator(".inspectah-layout__main").click({ position: { x: 5, y: 5 } });
    await page.keyboard.press("2");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    const link = sidebarLink(sidebar, "Configuration Files");
    await expect(link).toHaveAttribute("aria-current", "page");
    await expect(link).toBeFocused();
  });

  // Each number key is a request of its own, so a key for the section
  // already open still expands its collapsed group.
  test("key 2 on Configuration Files with its group collapsed expands it, focus on its link", async ({
    page,
  }) => {
    const sidebar = page.locator(".inspectah-layout__sidebar");
    const link = sidebarLink(sidebar, "Configuration Files");
    await link.click();
    await expect(link).toHaveAttribute("aria-current", "page");
    const toggle = sidebar.getByRole("button", { name: "System Configuration" });
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await page.locator(".inspectah-layout__main").click({ position: { x: 5, y: 5 } });
    await page.keyboard.press("2");
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(link).toHaveAttribute("aria-current", "page");
    await expect(link).toBeFocused();
  });
});

// "Include all" and its Ctrl or Cmd, Shift and A shortcut are removed;
// Shift and X still runs "Exclude all" (spec § 9.1, decision 46). The
// elements are the ones the shortcut reads: a section entry inside a
// multi-section group, and a singleton group's entry.
test.describe("Bulk shortcuts", () => {
  let batchBodies: { slug: string; body: unknown }[];

  test.beforeEach(async ({ page }) => {
    batchBodies = [];
    await applyMockApi(page, "single-host");
    await page.route("**/api/batch-toggle/**", async (route) => {
      const slug = route.request().url().split("/api/batch-toggle/")[1];
      batchBodies.push({ slug, body: route.request().postDataJSON() });
      // App refetches the view after a batch, so the body is not read.
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: "{}",
      });
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  const ENTRIES = ["Configuration Files", "Packages"];

  for (const label of ENTRIES) {
    test(`Ctrl or Cmd, Shift and A does nothing on ${label}`, async ({ page }) => {
      const entry = sidebarLink(page.locator(".inspectah-layout__sidebar"), label);
      await entry.focus();
      await page.keyboard.press("Control+Shift+A");
      await page.keyboard.press("Meta+Shift+A");
      await expect(page.getByTestId("packages-confirm-modal")).toHaveCount(0);
      // Give a stray request time to arrive before asserting none did.
      await page.waitForTimeout(300);
      expect(batchBodies).toEqual([]);
    });
  }

  test("Shift and X still runs Exclude all on a section entry", async ({ page }) => {
    const entry = sidebarLink(
      page.locator(".inspectah-layout__sidebar"),
      "Configuration Files",
    );
    await entry.focus();
    await page.keyboard.press("Control+Shift+X");
    await expect.poll(() => batchBodies.length).toBe(1);
    expect(batchBodies[0]).toEqual({ slug: "config", body: { include: false } });
  });

  // The recorded view gives Kernel & Boot no row to exclude (its loaded
  // modules are inventory), so it offers no Exclude all, by menu or key.
  test("a section with nothing to exclude offers no Exclude all", async ({ page }) => {
    const sidebar = page.locator(".inspectah-layout__sidebar");
    await expect(sidebar.getByTestId("kebab-config")).toBeVisible();
    await expect(sidebar.getByTestId("kebab-kernel_boot")).toHaveCount(0);
    const entry = sidebarLink(sidebar, "Kernel & Boot");
    await entry.focus();
    await page.keyboard.press("Control+Shift+X");
    // Give a stray request time to arrive before asserting none did.
    await page.waitForTimeout(300);
    expect(batchBodies).toEqual([]);
    await expect(page.getByTestId("batch-toggle-announce")).toHaveText("");
  });

  test("Shift and X on Packages asks first, then excludes", async ({ page }) => {
    const entry = sidebarLink(page.locator(".inspectah-layout__sidebar"), "Packages");
    await entry.focus();
    await page.keyboard.press("Control+Shift+X");
    await page.getByTestId("packages-confirm-yes").click();
    await expect.poll(() => batchBodies.length).toBe(1);
    expect(batchBodies[0]).toEqual({
      slug: "packages-group",
      body: { include: false },
    });
  });
});
