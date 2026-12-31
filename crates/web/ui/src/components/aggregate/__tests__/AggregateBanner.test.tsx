import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateBanner } from "../AggregateBanner";
import type { AggregateViewResponse, ItemId } from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";
import { makeAck } from "./ackStub";
import { bannerView, tmpfilesOwnerView, variantKindsView } from "./recordedRows";

const isTier = (id: ItemId) => id.kind === "Config" && id.key.path === "/etc/app/tier.conf";

function renderBanner(
  view: AggregateViewResponse,
  activeSection: string,
  isReviewed: UseVariantAckResult["isReviewed"] = () => false,
  withoutPicker = view.summary.variants_without_picker,
) {
  const items = view.summary.actionable_variant_items;
  const onNavigate = vi.fn();
  const { container } = render(
    <AggregateBanner
      summary={{ ...view.summary, variants_without_picker: withoutPicker }}
      ackState={makeAck({
        isReviewed,
        reviewedCount: items.filter((i) => isReviewed(i.item_id)).length,
        totalCount: items.length,
      })}
      onNavigate={onNavigate}
      activeSection={activeSection}
      sectionNames={new Map(view.sections.map((s) => [s.id, s.display_name]))}
    />,
  );
  return { container, onNavigate };
}

describe("AggregateBanner", () => {
  it("does not render when no item has versions to review", () => {
    expect(tmpfilesOwnerView.summary.actionable_variant_items).toEqual([]);
    const { container } = renderBanner(tmpfilesOwnerView, "config");
    expect(container.firstChild).toBeNull();
  });

  it("links the section's items, and the others behind a disclosure", async () => {
    renderBanner(variantKindsView, "config");
    const banner = screen.getByRole("region", { name: "Versions to review" });
    expect(banner).toHaveAttribute("data-severity", "danger");
    expect(banner).toHaveTextContent("0 of 11 items with versions reviewed");
    expect(within(banner).getByRole("button", { name: "Navigate to /etc/app/tier.conf" })).toBeVisible();
    expect(within(banner).getByText("3 versions")).toBeVisible();
    expect(
      within(banner).queryByRole("button", { name: "Navigate to default.target" }),
    ).toBeNull();

    await userEvent.click(
      within(banner).getByRole("button", { name: "Not reviewed in other sections: 9" }),
    );
    expect(within(banner).getAllByRole("button", { name: /^Navigate to/ })).toHaveLength(11);
  });

  it("navigates to an item of another section, whatever its kind", async () => {
    const { onNavigate } = renderBanner(variantKindsView, "selinux");
    await userEvent.click(screen.getByRole("button", { name: "Not reviewed in other sections: 11" }));
    for (const { item_id, section_id } of variantKindsView.summary.actionable_variant_items) {
      const item = screen
        .getAllByRole("listitem")
        .find((li) => {
          const name =
            "key" in item_id && "path" in item_id.key
              ? item_id.key.path
              : { DefaultTarget: "default.target", TunedSelection: "tuned", KernelArgument: "hugepages" }[
                  item_id.kind as "DefaultTarget"
                ];
          return li.textContent!.toLowerCase().includes(name!);
        })!;
      await userEvent.click(within(item).getByRole("button"));
      expect(onNavigate).toHaveBeenLastCalledWith(section_id, item_id);
    }
  });

  it("drops a reviewed item's link", () => {
    renderBanner(variantKindsView, "config", isTier);
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveAttribute("data-severity", "warning");
    expect(banner).toHaveTextContent("1 of 11 items with versions reviewed");
    expect(screen.queryByRole("button", { name: "Navigate to /etc/app/tier.conf" })).toBeNull();
  });

  it("says so when every item is reviewed", () => {
    renderBanner(variantKindsView, "packages", () => true);
    const banner = screen.getByTestId("aggregate-banner");
    expect(banner).toHaveAttribute("data-severity", "success");
    expect(banner).toHaveTextContent("All 11 items with versions are reviewed.");
    expect(within(banner).queryAllByRole("button")).toEqual([]);
  });

  it("says how many items have versions and no picker, here and elsewhere", () => {
    // The banner fleet's drop-in has two versions and the units section
    // decides it, so it offers no picker and is not one to review.
    expect(bannerView.summary.variants_without_picker).toEqual({ config: 1 });
    const { container } = renderBanner(bannerView, "config");
    expect(container).toHaveTextContent("1 more item in this section has versions, read-only here.");
    expect(container).not.toHaveTextContent(/other section|another section/);
  });

  it("says how many such items are in other sections", () => {
    const { container } = renderBanner(bannerView, "config", undefined, { units: 3 });
    expect(container).toHaveTextContent("3 items in other sections have versions, read-only there.");
  });
});
