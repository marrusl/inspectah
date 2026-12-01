import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateBanner } from "../AggregateBanner";
import type { AggregateSummary, ItemId } from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";
import { aggregate3View, bannerView, fleetRowsView, variantKindsView } from "./recordedRows";

const defaultAck: UseVariantAckResult = {
  isAcked: () => false,
  getStatus: () => "unreviewed" as const,
  confirm: vi.fn(),
  unconfirm: vi.fn(),
  markChanged: vi.fn(),
  unackedCount: 0,
  totalCount: 0,
};

/** The recorded summary of `view`, deep-copied so a case can change it. */
function summaryOf(view: { summary: AggregateSummary }): AggregateSummary {
  return structuredClone(view.summary);
}

/** Whether `id` is tier.conf, the first of the variant-kinds fleet's two config items. */
const isTier = (id: ItemId) => id.kind === "Config" && id.key.path === "/etc/app/tier.conf";

describe("AggregateBanner", () => {
  it("does not render when the fleet has no actionable variant items", () => {
    const { container } = render(
      <AggregateBanner
        summary={summaryOf(fleetRowsView)}
        ackState={defaultAck}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    expect(container.firstChild).toBeNull();
  });

  // Closes inspectah-aggregate-banner-says-all-reviewed-on-a-section-with-none
  // (spec § 9.3 item 1): the banner on a section with no variant items is
  // hidden, not a fleet-wide "All N variants reviewed".
  it("is hidden on a section with no variant items", () => {
    const summary = summaryOf(aggregate3View);
    expect(summary.actionable_variant_items.map((i) => i.section_id)).toEqual(["config"]);
    const { container } = render(
      <AggregateBanner
        summary={summary}
        ackState={{ ...defaultAck, unackedCount: 1, totalCount: 1 }}
        onNavigate={vi.fn()}
        activeSection="packages"
      />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("counts the active section's unreviewed items in its headline", () => {
    render(
      <AggregateBanner
        summary={summaryOf(variantKindsView)}
        ackState={{ ...defaultAck, unackedCount: 2, totalCount: 2 }}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveAttribute("data-severity", "danger");
    expect(banner).toHaveTextContent("2 config items have variants requiring review");
  });

  it("warns while some of the section's items are unreviewed", () => {
    render(
      <AggregateBanner
        summary={summaryOf(variantKindsView)}
        ackState={{
          ...defaultAck,
          isAcked: isTier,
          unackedCount: 1,
          totalCount: 2,
        }}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveAttribute("data-severity", "warning");
    expect(banner).toHaveTextContent("1 config item has variants requiring review");
  });

  it("says the section's own count once every item in it is reviewed", () => {
    render(
      <AggregateBanner
        summary={summaryOf(variantKindsView)}
        // The hook's fleet-wide total, which the headline must not print.
        ackState={{ ...defaultAck, isAcked: () => true, unackedCount: 0, totalCount: 5 }}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveAttribute("data-severity", "success");
    expect(banner).toHaveTextContent("All 2 variants reviewed");
  });

  it("lists each unreviewed item with its tag and variant count", () => {
    render(
      <AggregateBanner
        summary={summaryOf(variantKindsView)}
        ackState={{ ...defaultAck, unackedCount: 2, totalCount: 2 }}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    expect(screen.getAllByText("[Config]")).toHaveLength(2);
    expect(screen.getByText("/etc/app/tier.conf")).toBeInTheDocument();
    expect(screen.getByText(/3 variants/)).toBeInTheDocument();
    expect(screen.getByText(/2 variants/)).toBeInTheDocument();
  });

  it("navigates to an item by its registry section id", async () => {
    const onNavigate = vi.fn();
    render(
      <AggregateBanner
        summary={summaryOf(aggregate3View)}
        ackState={{ ...defaultAck, unackedCount: 1, totalCount: 1 }}
        onNavigate={onNavigate}
        activeSection="config"
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: /\/etc\/chrony\.conf/ }));
    expect(onNavigate).toHaveBeenCalledWith("config", {
      kind: "Config",
      key: { path: "/etc/chrony.conf" },
    });
  });

  it("says how many items in this section have versions and no picker", () => {
    // The banner fleet's drop-in has two versions and the units section
    // decides it, so it offers no picker and is not an actionable item. It
    // is listed in Configuration Files, the section on screen.
    const summary = summaryOf(bannerView);
    expect(summary.variants_without_picker).toEqual({ config: 1 });
    expect(summary.actionable_variant_items.map((i) => i.item_id)).toEqual([
      { key: { path: "/etc/app/z.conf" }, kind: "Config" },
    ]);
    render(
      <AggregateBanner
        summary={summary}
        ackState={{ ...defaultAck, unackedCount: 1, totalCount: 1 }}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveTextContent("1 more item in this section has versions, read-only here.");
    expect(banner).not.toHaveTextContent(/other section|another section/);
  });

  it("says how many such items are in other sections", () => {
    // No fleet can produce this today: a row with versions and no picker
    // is a configuration row another section decides, and every
    // actionable item is a configuration row, so both are in Configuration
    // Files. The count is set in another section to test that wording.
    const summary = summaryOf(variantKindsView);
    expect(summary.variants_without_picker).toEqual({});
    summary.variants_without_picker = { units: 3 };
    render(
      <AggregateBanner
        summary={summary}
        ackState={{ ...defaultAck, unackedCount: 2, totalCount: 2 }}
        onNavigate={vi.fn()}
        activeSection="config"
      />,
    );
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveTextContent("3 items in other sections have versions, read-only there.");
    expect(banner).not.toHaveTextContent(/this section has|this section have/);
  });
});
