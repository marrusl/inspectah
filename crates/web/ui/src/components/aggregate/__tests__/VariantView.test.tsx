import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { VariantView } from "../VariantView";
import type { AggregateItem, ItemId } from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../../hooks/useAggregateDiff";
import {
  aggregate3View,
  kernelArgumentsView,
  noSelectionView,
  recordedRow,
  variantKindsView,
  repoFileDiff,
} from "./recordedRows";

/**
 * The recorded variant-kinds `/etc/app/tier.conf` row: three versions,
 * on `var-a` and `var-b` (selected), on `var-c`, and on `var-d`.
 */
const TIER = recordedRow(variantKindsView, "config", "/etc/app/tier.conf");
const configItemId: ItemId = TIER.item_id;
const [SELECTED, SECOND] = TIER.variants!.options.map((o) => o.hash);

function makeItem(): AggregateItem {
  return structuredClone(TIER);
}

function makeAck(
  overrides?: Partial<UseVariantAckResult>,
): UseVariantAckResult {
  return {
    isAcked: () => false,
    getStatus: () => "unreviewed" as const,
    confirm: vi.fn(),
    unconfirm: vi.fn(),
    markChanged: vi.fn(),
    unackedCount: 0,
    totalCount: 0,
    ...overrides,
  };
}

function makeDiffHook(
  overrides?: Partial<UseAggregateDiffResult>,
): UseAggregateDiffResult {
  return {
    fetchDiff: vi.fn(),
    diff: null,
    isLoading: false,
    error: null,
    clearDiff: vi.fn(),
    ...overrides,
  };
}

describe("VariantView", () => {
  it("renders radio options for each variant", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    const radios = screen.getAllByRole("radio");
    expect(radios).toHaveLength(3);
  });

  it("pre-selects current variant", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    const radios = screen.getAllByRole("radio");
    // The first option (var-a and var-b) is selected
    expect(radios[0]).toBeChecked();
    expect(radios[1]).not.toBeChecked();
    expect(radios[2]).not.toBeChecked();
  });

  it("calls onSelectVariant when different variant selected", async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();

    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={onSelect}
        diffHook={makeDiffHook()}
      />,
    );

    const radios = screen.getAllByRole("radio");
    await user.click(radios[1]);

    expect(onSelect).toHaveBeenCalledWith(configItemId, SECOND);
  });

  it("shows 'Mark as reviewed' button when unreviewed", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    expect(
      screen.getByRole("button", { name: /mark as reviewed/i }),
    ).toBeInTheDocument();
  });

  it("calls ack.confirm when 'Mark as reviewed' clicked", async () => {
    const user = userEvent.setup();
    const confirm = vi.fn();

    render(
      <VariantView
        item={makeItem()}
        ack={makeAck({ confirm })}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    await user.click(screen.getByRole("button", { name: /mark as reviewed/i }));
    expect(confirm).toHaveBeenCalledWith(configItemId);
  });

  it("shows 'Reviewed' indicator when item is acked", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck({ isAcked: () => true })}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    expect(
      screen.getByTestId("variant-reviewed-indicator"),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /mark as reviewed/i }),
    ).not.toBeInTheDocument();
  });

  it("calls ack.unconfirm when 'Reviewed' indicator clicked", async () => {
    const user = userEvent.setup();
    const unconfirm = vi.fn();

    render(
      <VariantView
        item={makeItem()}
        ack={makeAck({ isAcked: () => true, unconfirm })}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    await user.click(screen.getByTestId("variant-reviewed-indicator"));
    expect(unconfirm).toHaveBeenCalledWith(configItemId);
  });

  it("does NOT auto-confirm when variant changed — user must explicitly review", async () => {
    const user = userEvent.setup();
    const markChanged = vi.fn();
    const confirm = vi.fn();

    render(
      <VariantView
        item={makeItem()}
        ack={makeAck({ markChanged, confirm })}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    const radios = screen.getAllByRole("radio");
    await user.click(radios[1]);

    expect(markChanged).not.toHaveBeenCalled();
    expect(confirm).not.toHaveBeenCalled();
  });

  it("diffs a recorded row's other version against its selected one", async () => {
    const user = userEvent.setup();
    const fetchDiff = vi.fn();
    const item = recordedRow(aggregate3View, "config", "/etc/chrony.conf");
    const selected = item.variants!.selected;
    const other = item.variants!.options.find((o) => o.hash !== selected)!.hash;
    expect(selected).not.toBe("");

    render(
      <VariantView
        item={item}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook({ fetchDiff })}
      />,
    );

    await user.click(screen.getByRole("button", { name: /diff vs selected/i }));
    expect(fetchDiff).toHaveBeenCalledWith(item.item_id, selected, other);
  });

  it("offers no comparison on a recorded group with no selected variant", () => {
    const fetchDiff = vi.fn();
    const item = recordedRow(noSelectionView, "config", "/etc/sysctl.d/90-x.conf");
    expect(item.variants!.selected).toBe("");
    expect(item.variants!.options.every((o) => !o.selected)).toBe(true);

    render(
      <VariantView
        item={item}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook({ fetchDiff })}
      />,
    );

    // Each version is still listed and choosable; none is drawn selected,
    // and there is nothing to diff against.
    const radios = screen.getAllByRole("radio");
    expect(radios).toHaveLength(item.variants!.options.length);
    for (const radio of radios) expect(radio).not.toBeChecked();
    expect(screen.queryByTestId("variant-selected-indicator")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /diff vs selected/i })).not.toBeInTheDocument();
    expect(fetchDiff).not.toHaveBeenCalled();
  });

  it("shows 'Diff vs selected' link on non-selected variants", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    const diffLinks = screen.getAllByRole("button", {
      name: /diff vs selected/i,
    });
    // Two non-selected variants should each have a link
    expect(diffLinks).toHaveLength(2);
  });

  it("does not show 'Diff vs selected' on the selected variant", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    // Selected variant shows "Selected" indicator, not diff link
    expect(
      screen.getByTestId("variant-selected-indicator"),
    ).toBeInTheDocument();
    // Total diff links = number of non-selected variants (2)
    const diffLinks = screen.getAllByRole("button", {
      name: /diff vs selected/i,
    });
    expect(diffLinks).toHaveLength(2);
  });

  it("does not show a global Compare button", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    expect(
      screen.queryByRole("button", { name: /^compare$/i }),
    ).not.toBeInTheDocument();
  });

  it("shows host count for each variant option", () => {
    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    // Two options have 1 host each (var-c, var-d)
    const singleHostLabels = screen.getAllByText("1 host:");
    expect(singleHostLabels).toHaveLength(2);
    expect(screen.getByText("2 hosts:")).toBeInTheDocument();
  });

  it("calls diffHook.fetchDiff with correct args when 'Diff vs selected' clicked", async () => {
    const user = userEvent.setup();
    const fetchDiff = vi.fn();

    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook({ fetchDiff })}
      />,
    );

    const diffLinks = screen.getAllByRole("button", {
      name: /diff vs selected/i,
    });
    // Click the first diff link (the var-c version)
    await user.click(diffLinks[0]);

    // It diffs the selected version against the var-c one
    expect(fetchDiff).toHaveBeenCalledWith(configItemId, SELECTED, SECOND);
  });

  it("shows DiffDrawer with operand header when 'Diff vs selected' clicked", async () => {
    const user = userEvent.setup();

    render(
      <VariantView
        item={makeItem()}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook({ diff: repoFileDiff })}
      />,
    );

    // DiffDrawer not shown initially
    expect(screen.queryByTestId("diff-drawer")).not.toBeInTheDocument();

    const diffLinks = screen.getAllByRole("button", {
      name: /diff vs selected/i,
    });
    await user.click(diffLinks[0]);

    // DiffDrawer now visible with descriptive header
    expect(screen.getByTestId("diff-drawer")).toBeInTheDocument();
    const title = screen.getByTestId("diff-drawer-title");
    expect(title.textContent).toBe(
      `Diff: - ${SELECTED.substring(0, 8)} (var-a.example.com, var-b.example.com) [selected] + ${SECOND.substring(0, 8)} (var-c.example.com)`,
    );
  });

  it("returns null for a recorded row without variants", () => {
    const noVariantsItem = recordedRow(aggregate3View, "config", "/etc/sysconfig/network");
    expect(noVariantsItem.variants).toBeUndefined();

    const { container } = render(
      <VariantView
        item={noVariantsItem}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );

    expect(container.firstChild).toBeNull();
  });

  // The language-environment and unmanaged-file comparisons are tested
  // on recorded rows in VariantKinds.test.tsx (spec § 9.4).
});

describe("a fleet kernel argument row's options (kernel argument rows spec § 7, Fleet)", () => {
  const kernelRow = (name: string) => recordedRow(kernelArgumentsView, "system_tuning", name);

  function renderKernelRow(item: AggregateItem) {
    const onSelect = vi.fn();
    render(
      <VariantView item={item} ack={makeAck()} onSelectVariant={onSelect} diffHook={makeDiffHook()} />,
    );
    return onSelect;
  }

  it("names its radio group by the argument and offers each value written as the argument, with no diff", async () => {
    const item = kernelRow("printk.time");
    const onSelect = renderKernelRow(item);
    const group = screen.getByRole("radiogroup", { name: "printk.time value" });
    const options = within(group).getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent("printk.time= 1 host");
    expect(options[1]).toHaveTextContent("printk.time 1 host");
    expect(screen.queryByRole("button", { name: /diff vs selected/i })).toBeNull();
    const bare = item.variants!.options.find((o) => o.value === "printk.time")!;
    await userEvent.click(within(group).getByRole("radio", { name: /^printk\.time 1 host/ }));
    expect(onSelect).toHaveBeenCalledWith(item.item_id, bare.hash);
  });

  it("shows the typed label in place of a typed value's host count", () => {
    renderKernelRow(kernelRow("hugepages"));
    const options = screen.getAllByTestId("variant-option");
    const typed = options[2];
    expect(typed).toHaveTextContent("hugepages=16 hugepages=1500");
    expect(typed).toHaveTextContent("Typed in refine");
    expect(typed).not.toHaveTextContent(/0 hosts/);
    expect(options[0]).toHaveTextContent("hugepages=4 hugepages=1500 1 host");
    expect(options[0]).not.toHaveTextContent("Typed in refine");
  });

  it("disables a value no spelling can write, its label named by aria-describedby", () => {
    renderKernelRow(kernelRow("opt"));
    const unwritable = screen.getByRole("radio", { name: /opt=a"b/ });
    expect(unwritable).toBeDisabled();
    expect(unwritable).toHaveAccessibleDescription(
      expect.stringContaining("Cannot be written"),
    );
    const good = screen.getByRole("radio", { name: /opt=good/ });
    expect(good).not.toBeDisabled();
    expect(good).not.toHaveAttribute("aria-describedby");
    // The row is off: the choice applies once it is included.
    expect(screen.getByTestId("variant-image-default")).toBeInTheDocument();
  });
});

describe("a fleet kernel argument option wraps its value and discloses its hosts (kernel argument rows spec § 7, Fleet)", () => {
  function renderItem(item: AggregateItem) {
    render(
      <VariantView item={item} ack={makeAck()} onSelectVariant={vi.fn()} diffHook={makeDiffHook()} />,
    );
  }

  it("shows the value whole, never cut with an ellipsis", () => {
    renderItem(recordedRow(kernelArgumentsView, "system_tuning", "hugepages"));
    const option = screen.getAllByTestId("variant-option")[0];
    const value = within(option).getByText("hugepages=4 hugepages=1500");
    expect(value).toHaveClass("variant-view__option-value--wrap");
    expect(option.querySelector(".variant-view__option-hostnames")).toBeNull();
  });

  it("puts the host names behind a disclosure that opens and closes the full list", async () => {
    // Forty hosts holding the value: only the host list is changed.
    const item = recordedRow(kernelArgumentsView, "system_tuning", "nosmt");
    const hosts = Array.from({ length: 40 }, (_, i) => `host-${String(i + 1).padStart(2, "0")}`);
    item.variants!.options[0] = { ...item.variants!.options[0], hosts, host_count: 40 };
    renderItem(item);
    const option = screen.getByTestId("variant-option");
    expect(option).toHaveTextContent("40 hosts");
    expect(within(option).queryByText(/host-01/)).toBeNull();
    // The disclosure is not part of the radio's name.
    expect(within(option).getByRole("radio", { name: "nosmt 40 hosts Selected" })).toBeChecked();

    const disclosure = within(option).getByRole("button", { name: "Show 40 hosts" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(disclosure);
    expect(disclosure).toHaveAttribute("aria-expanded", "true");
    expect(within(option).getByText(hosts.join(", "))).toBeInTheDocument();
    expect(within(option).getByRole("radio")).toBeChecked();

    await userEvent.click(disclosure);
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(within(option).queryByText(/host-01/)).toBeNull();
  });

  it("offers no disclosure on a typed value, which no host holds", () => {
    renderItem(recordedRow(kernelArgumentsView, "system_tuning", "hugepages"));
    const typed = screen.getAllByTestId("variant-option")[2];
    expect(typed).toHaveTextContent("Typed in refine");
    expect(within(typed).queryByRole("button", { name: /^Show/ })).toBeNull();
  });

  it("keeps the one-line host list on every other kind", () => {
    renderItem(makeItem());
    const option = screen.getAllByTestId("variant-option")[0];
    expect(option.querySelector(".variant-view__option-hostnames")).not.toBeNull();
    expect(within(option).queryByRole("button", { name: /^Show/ })).toBeNull();
  });
});
