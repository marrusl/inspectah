import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import * as path from "path";
import { fileURLToPath } from "url";
import {
  applyMockApi,
  clearMocks,
  mockSequence,
} from "./helpers/mock-api";
import { sidebarLink } from "./helpers/assertions";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const FIXTURES_DIR = path.join(__dirname, "fixtures");

/**
 * The POST to /api/local-user-delivery, and the view refetch that follows
 * it, answer with the view at Image.
 */
async function mockImageDelivery(page: Page) {
  await mockSequence(
    page,
    "/api/view",
    [
      "single-host/view.json",
      "sequences/local-user-delivery/01-after-image.json",
    ],
    { triggerOn: "/api/local-user-delivery" },
  );
}

test.describe("Users & Groups", () => {
  test.beforeEach(async ({ page }) => {
    await applyMockApi(page, "single-host");
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();

    // Navigate to Users & Groups section
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Users & Groups").click();
  });

  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  // ── 1. User cards render ──────────────────────────────────────────
  test("user cards render", async ({ page }) => {
    const cards = page.locator('[data-testid^="user-card-"]');
    await expect(cards.first()).toBeVisible({ timeout: 5000 });

    const count = await cards.count();
    expect(count).toBeGreaterThan(0);

    // Verify the testuser card specifically (from fixture)
    const testUserCard = page.locator('[data-testid="user-card-testuser"]');
    await expect(testUserCard).toBeVisible();

    // Verify card shows user details (use locator("strong") to avoid
    // matching /home/testuser in the detail line)
    await expect(testUserCard.locator("strong")).toContainText("testuser");
    await expect(testUserCard.getByText("UID 1000")).toBeVisible();
  });

  // ── 2. The delivery switch POSTs the section value ──────────────
  test("local user delivery switch — POSTs to /api/local-user-delivery", async ({
    page,
  }) => {
    await mockImageDelivery(page);

    const provisioning = page.getByRole("radio", { name: /^Provisioning/ });
    const image = page.getByRole("radio", { name: /^Image/ });
    await expect(provisioning).toBeChecked();
    await expect(image).not.toBeChecked();
    const warning = page.getByText(
      "Local users in the image are not recommended for production.",
    );
    await expect(warning).toHaveCount(0);

    const [request] = await Promise.all([
      page.waitForRequest(
        (req) =>
          req.url().includes("/api/local-user-delivery") &&
          req.method() === "POST",
      ),
      image.click(),
    ]);
    expect(request.postDataJSON()).toEqual({ delivery: "image" });

    // The refetched view has the switch at Image.
    await expect(image).toBeChecked();
    await expect(warning).toBeVisible();
  });

  // ── 2b. The switch and its warnings pass axe ────────────────────
  test("local user delivery switch has no axe violations under Image", async ({
    page,
  }) => {
    await mockImageDelivery(page);
    await page.getByRole("radio", { name: /^Image/ }).click();
    await expect(
      page.getByText(
        "Local users in the image are not recommended for production.",
      ),
    ).toBeVisible();
    // Let the alert's entry transition finish: mid-fade text reads as low
    // contrast.
    await page.waitForTimeout(500);
    const results = await new AxeBuilder({ page })
      .include('[role="radiogroup"]')
      .analyze();
    expect(results.violations).toEqual([]);
  });

  // ── 3. A user card has no per-user include or strategy ───────────
  test("expanded user card has no include or containerfile strategy", async ({
    page,
  }) => {
    const card = page.locator('[data-testid="user-card-testuser"]');
    await expect(card).toBeVisible();
    await expect(card.locator('input[type="checkbox"]')).toHaveCount(0);

    await card
      .locator('button[aria-label="Expand testuser details"]')
      .click();

    await expect(card.getByText("Password options")).toBeVisible();
    await expect(card.getByText("Containerfile strategy")).toHaveCount(0);
    await expect(card.locator('input[name="strategy-testuser"]')).toHaveCount(0);
  });

  // ── 4. Preview artifacts shows tabs ──────────────────────────────
  test("preview artifacts — Kickstart and Blueprint tabs", async ({
    page,
  }) => {
    // Click "Preview Artifacts" button
    const previewBtn = page.getByRole("button", {
      name: "Preview Artifacts",
    });
    await expect(previewBtn).toBeVisible();
    await previewBtn.click();

    // Modal opens (PF6 Modal)
    const modal = page.locator(".pf-v6-c-modal-box");
    await expect(modal).toBeVisible({ timeout: 5000 });

    // Verify modal title
    await expect(modal.getByText("User Artifact Preview")).toBeVisible();

    // Verify tab buttons (use getByRole to avoid matching <pre> content)
    const kickstartTab = modal.getByRole("button", { name: "Kickstart" });
    const blueprintTab = modal.getByRole("button", {
      name: "Blueprint TOML",
    });
    await expect(kickstartTab).toBeVisible();
    await expect(blueprintTab).toBeVisible();

    // Kickstart is the default active tab — content from fixture
    await expect(modal.locator("pre")).toContainText("Kickstart user configuration");

    // Switch to Blueprint tab
    await blueprintTab.click();
    await expect(modal.locator("pre")).toContainText("Blueprint user configuration");
  });

  // ── 5. Redacted preview shows sensitive banner ───────────────────
  test("redacted preview — sensitive banner visible", async ({ page }) => {
    // Re-apply mocks with redacted preview override
    const redactedPath = path.join(
      FIXTURES_DIR,
      "single-host",
      "user-preview-redacted.json",
    );
    await applyMockApi(page, "single-host", {
      "/api/user-preview": redactedPath,
    });
    await page.goto("/");
    await expect(page.locator(".inspectah-statsbar")).toBeVisible();

    // Navigate back to Users & Groups
    await sidebarLink(page.locator(".inspectah-layout__sidebar"), "Users & Groups").click();

    // Open preview
    const previewBtn = page.getByRole("button", {
      name: "Preview Artifacts",
    });
    await expect(previewBtn).toBeVisible();
    await previewBtn.click();

    // Modal opens
    const modal = page.locator(".pf-v6-c-modal-box");
    await expect(modal).toBeVisible({ timeout: 5000 });

    // Sensitive banner (PF6 Alert) should show redaction notice
    const alert = modal.locator(".pf-v6-c-alert");
    await expect(alert).toBeVisible({ timeout: 5000 });
    await expect(alert).toContainText("Sensitive values are redacted");
  });

  // ── 6. Password mismatch shows error ─────────────────────────────
  test("password mismatch — client-side validation error", async ({
    page,
  }) => {
    const card = page.locator('[data-testid="user-card-testuser"]');
    await expect(card).toBeVisible();

    // Expand the card
    const expandBtn = card.locator(
      'button[aria-label="Expand testuser details"]',
    );
    await expandBtn.click();

    // Expand the password options
    await card.getByText("Password options").click();

    // Select "Set new password" radio
    const newPwRadio = card.locator(
      'input[name="password-testuser"][value="new"]',
    );
    await newPwRadio.click();

    // Fill in mismatched passwords
    const pwInput = card.locator("#new-pw-testuser");
    const confirmInput = card.locator("#confirm-pw-testuser");
    await expect(pwInput).toBeVisible();
    await expect(confirmInput).toBeVisible();

    await pwInput.fill("password123");
    await confirmInput.fill("different456");

    // Click "Set password" button
    const setBtn = card.getByRole("button", { name: "Set password" });
    await setBtn.click();

    // Error message should appear
    // The field's helper text, not the screen-reader copy that repeats it.
    await expect(
      card.locator(".pf-v6-c-helper-text__item-text", {
        hasText: "Passwords do not match.",
      }),
    ).toBeVisible();
  });
});

// A fleet's Users & Groups holds only the accounts whose ids differ, and is
// listed only when there is one (convergence spec § 9.2 "Accounts",
// § 9.3), against the recorded `machine-state` fleet, where `appsvc` is
// 1001 on two hosts and 2001 on the third, and the `aggregate-3` fleet,
// which has none.
test.describe("Users & Groups, fleet", () => {
  test.afterEach(async ({ page }) => {
    await clearMocks(page);
  });

  async function open(page: Page, view?: string) {
    await applyMockApi(
      page,
      "aggregate-3",
      view === undefined ? {} : { "/api/aggregate/view": path.join(FIXTURES_DIR, view) },
    );
    await page.goto("/");
    await expect(page.getByTestId("aggregate-app").locator(".inspectah-statsbar")).toBeVisible({
      timeout: 10_000,
    });
    const sidebar = page.getByTestId("aggregate-sidebar");
    await expect(sidebar.getByText("System Configuration")).toBeVisible();
    return sidebar;
  }

  test("lists the accounts whose ids differ, with their hosts", async ({ page }) => {
    const sidebar = await open(page, "aggregate/machine-state-aggregate-view.json");
    await sidebar.getByRole("link", { name: /^Users & Groups/ }).click();
    const accounts = page.getByTestId("fleet-accounts");
    await expect(
      accounts.getByRole("heading", { level: 3, name: "System accounts with differing ids" }),
    ).toBeVisible();
    const account = accounts.getByTestId("fleet-account");
    await expect(account).toHaveCount(1);
    await expect(account.getByTestId("fleet-account-sentence")).toContainText(
      "The user appsvc has different ids on different hosts.",
    );
    await expect(account.getByTestId("fleet-account-id")).toContainText("2001");
    await expect(account.getByTestId("fleet-account-id")).toContainText("ms-c.example.com");
    const results = await new AxeBuilder({ page })
      .include('[data-testid="fleet-accounts"]')
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
      .analyze();
    expect(results.violations.map((v) => `${v.id} (${v.impact})`)).toEqual([]);
  });

  test("is not listed when no account's ids differ", async ({ page }) => {
    const sidebar = await open(page);
    await expect(sidebar.getByRole("link", { name: /^Users & Groups/ })).toHaveCount(0);
  });
});
