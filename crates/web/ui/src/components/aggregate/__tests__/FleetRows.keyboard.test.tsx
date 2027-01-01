// The fleet rows as lists: their structure, the one row of each list in the
// Tab order, and the keys on a row. Rows are recorded ones (`recordedRows`),
// with more of a kind made by renaming where a list needs length.
import { useState } from "react";
import { describe, it, expect, vi } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateSectionContent } from "../AggregateSection";
import type { AggregateItem, AggregateSection, ItemId } from "../../../api/types";
import { useAggregateFocusRecovery } from "../../../hooks/useAggregateFocusRecovery";
import { makeAck } from "./ackStub";
import {
  fleetRowsView,
  kernelArgumentsView,
  recordedRow,
  reposView,
  variantKindsView,
} from "./recordedRows";

const DIFFERS = "Versions differ, or on few hosts";
const SAME = "Same on every host";

const file = (path: string, from = "/etc/app/db.conf"): AggregateItem => ({
  ...recordedRow(variantKindsView, "config", from),
  item_id: { kind: "Config", key: { path } },
});

/**
 * Configuration Files in groups: a, b, c open and x, y closed, with a third
 * group between them when `half` names rows.
 */
function grouped(
  open = ["/a", "/b", "/c"],
  closed = ["/x", "/y"],
  half: string[] = [],
): AggregateSection {
  const section = structuredClone(variantKindsView.sections.find((s) => s.id === "config")!);
  const zone = (paths: string[], from?: string) => ({
    count: paths.length,
    items: paths.map((p) => file(p, from)),
  });
  section.zones = {
    divergent: zone(open, "/etc/app/tier.conf"),
    near_consensus: zone(half),
    consensus: zone(closed),
  };
  return section;
}

/** System Tuning's kernel arguments, one list with no groups. */
const flat = () =>
  structuredClone(kernelArgumentsView.sections.find((s) => s.id === "system_tuning")!);

const noDiff = {
  fetchDiff: vi.fn(),
  diff: null,
  isLoading: false,
  error: null,
  clearDiff: vi.fn(),
};

interface HarnessProps {
  section: AggregateSection;
  filterText?: string;
  onToggle?: (id: ItemId, include: boolean, acknowledged: boolean) => void;
  pendingKeys?: ReadonlySet<string>;
  /** The view's generation: a new one is a refresh. */
  generation?: number;
}

const focusHeading = () => screen.getByRole("heading").focus();

/** The fleet page's section, with its heading and its focus recovery. */
function Harness({
  section,
  filterText = "",
  onToggle = () => {},
  pendingKeys,
  generation = 0,
}: HarnessProps) {
  const [expanded, setExpanded] = useState<ItemId | null>(null);
  useAggregateFocusRecovery(generation, focusHeading);
  return (
    <>
      <h2 tabIndex={-1}>{section.display_name}</h2>
      <button>before</button>
      <AggregateSectionContent
        section={section}
        filterText={filterText}
        onToggle={onToggle}
        pendingKeys={pendingKeys}
        ack={makeAck()}
        diffHook={noDiff}
        onSelectVariant={() => {}}
        expandedItemId={expanded}
        onExpandVariant={(id) =>
          setExpanded((prev) => (JSON.stringify(prev) === JSON.stringify(id) ? null : id))
        }
      />
      <button>after</button>
    </>
  );
}

const list = (name: string) => screen.getByRole("list", { name });
const row = (name: string) =>
  screen
    .getAllByTestId("aggregate-item-row")
    .find((el) => el.getAttribute("aria-label")!.startsWith(name))!;
const tabStops = (el: HTMLElement) =>
  within(el)
    .getAllByTestId("aggregate-item-row")
    .filter((r) => r.tabIndex === 0)
    .map((r) => r.getAttribute("aria-label"));
const focusRow = (name: string) => act(() => row(name).focus());

describe("the fleet rows' structure", () => {
  it("draws each group as a list named by the group, its rows list items", async () => {
    render(<Harness section={grouped()} />);
    expect(within(list(DIFFERS)).getAllByRole("listitem")).toHaveLength(3);
    await userEvent.click(screen.getByRole("button", { name: /^Same on every host/ }));
    expect(within(list(SAME)).getAllByRole("listitem")).toHaveLength(2);
    expect(screen.queryByRole("row")).toBeNull();
  });

  it("names a list with no groups by its section", () => {
    render(<Harness section={flat()} />);
    const rows = [...list("System Tuning").children];
    expect(rows).toHaveLength(5);
    expect(rows.every((r) => r.tagName === "LI")).toBe(true);
    expect(screen.queryByRole("row")).toBeNull();
  });

  it("draws no list when the filter leaves no row", () => {
    render(<Harness section={flat()} filterText="nothing like it" />);
    expect(screen.queryByRole("list")).toBeNull();
  });

  it("holds the open detail in its row, named by the disclosure button", async () => {
    render(<Harness section={grouped()} />);
    const open = within(row("/b")).getByRole("button", { name: "3 versions of /b" });
    expect(open).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(open);
    expect(open).toHaveAttribute("aria-expanded", "true");
    const detail = document.getElementById(open.getAttribute("aria-controls")!)!;
    expect(row("/b")).toContainElement(detail);
    expect(within(detail).getByTestId("variant-view")).toBeInTheDocument();
  });

  it("offers a disclosure on a row with a detail and no versions", async () => {
    render(<Harness section={grouped()} />);
    await userEvent.click(screen.getByRole("button", { name: /^Same on every host/ }));
    await userEvent.click(within(row("/x")).getByRole("button", { name: "Details of /x" }));
    expect(within(row("/x")).getByTestId("item-detail-pane")).toBeInTheDocument();
  });

  it("names a row by the item and its state, not its badges", () => {
    render(<Harness section={flat()} />);
    expect(row("nosmt")).toHaveAccessibleName("nosmt, included");
    expect(row("opt")).toHaveAccessibleName(/, excluded$/);
  });
});

for (const [kind, section, names] of [
  ["with groups", grouped, ["/a", "/b", "/c"]],
  [
    "without groups",
    flat,
    ["hugepagesz=1G", "hugepages=16", "nosmt", "printk.time", "opt="],
  ],
] as const) {
  describe(`the current row, in a section ${kind}`, () => {
    it("is the first row, and j, k, g, G and the arrows move it", async () => {
      const user = userEvent.setup();
      render(<Harness section={section()} />);
      const last = names.length - 1;
      const at = (i: number) => {
        expect(row(names[i])).toHaveFocus();
        const ul = row(names[i]).closest("ul")!;
        expect(tabStops(ul)).toEqual([row(names[i]).getAttribute("aria-label")]);
      };
      await user.click(screen.getByRole("button", { name: "before" }));
      if (kind === "with groups") await user.tab(); // the group's own button
      await user.tab();
      at(0);
      for (const [key, to] of [
        ["j", 1],
        ["{ArrowDown}", 2],
        ["k", 1],
        ["{ArrowUp}", 0],
        ["G", last],
        ["g", 0],
      ] as const) {
        await user.keyboard(key);
        at(to);
      }
    });

    it("has its controls in the Tab order, and no other row has", async () => {
      const user = userEvent.setup();
      render(<Harness section={section()} />);
      focusRow(names[1]);
      await user.keyboard("{Enter}");
      const current = row(names[1]);
      await user.tab();
      expect(within(current).getByTestId("disposition-switch")).toHaveFocus();
      await user.tab();
      expect(within(current).getByTestId("disposition-fleet")).toHaveFocus();
      await user.tab();
      expect(document.activeElement).toHaveAttribute("aria-expanded", "true");
      await user.tab();
      expect(within(current).getByTestId("variant-view")).toContainElement(
        document.activeElement as HTMLElement,
      );
      for (let i = 0; i < 20 && current.contains(document.activeElement); i++) await user.tab();
      expect(current).not.toContainElement(document.activeElement as HTMLElement);
      expect(document.activeElement!.closest("li")).toBeNull();

      // Moving on takes the open detail's controls out with the row's.
      focusRow(names[0]);
      await waitFor(() =>
        expect(
          [...current.querySelectorAll<HTMLElement>("button, input")].filter((c) => c.tabIndex >= 0),
        ).toEqual([]),
      );
      const parked = within(current).getByTestId("disposition-switch");
      expect(parked).toBeEnabled();
      expect(parked).toBeVisible();
      expect(within(current).getByRole("checkbox")).toBe(parked);
    });

    it("is the row whose control the mouse used", async () => {
      const onToggle = vi.fn();
      render(<Harness section={section()} onToggle={onToggle} />);
      await userEvent.click(within(row(names[2])).getByTestId("disposition-switch"));
      expect(onToggle).toHaveBeenCalledTimes(1);
      expect(row(names[2]).tabIndex).toBe(0);
      expect(row(names[0]).tabIndex).toBe(-1);
    });
  });
}

describe("the current row across changes", () => {
  const props = { onToggle: () => {} };

  it("stays through a refresh, and goes to the nearest row when its item is gone", async () => {
    const { rerender } = render(<Harness {...props} section={grouped()} />);
    focusRow("/b");
    const refresh = async (generation: number, open: string[] | undefined, lands: string) => {
      rerender(<Harness {...props} section={grouped(open)} generation={generation} />);
      expect(tabStops(list(DIFFERS))).toEqual([`${lands}, included`]);
      await waitFor(() => expect(row(lands)).toHaveFocus());
    };
    await refresh(1, undefined, "/b");
    await refresh(2, ["/a", "/c"], "/c");
    await refresh(3, ["/a"], "/a");
  });

  it("moves with its item to another group, and focus stays in the open one", async () => {
    const { rerender } = render(<Harness {...props} section={grouped()} />);
    focusRow("/b");
    rerender(
      <Harness {...props} section={grouped(["/a", "/c"], ["/x", "/b", "/y"])} generation={1} />,
    );
    await waitFor(() => expect(row("/c")).toHaveFocus());
    await userEvent.click(screen.getByRole("button", { name: /^Same on every host/ }));
    expect(tabStops(list(SAME))).toEqual(["/b, included"]);
    expect(tabStops(list(DIFFERS))).toEqual(["/c, included"]);
  });

  it("comes back when a filter that hid it is cleared", () => {
    const { rerender } = render(<Harness {...props} section={grouped()} />);
    focusRow("/c");
    // The filter is typed in a field, which has the focus and keeps it.
    const field = screen.getByRole("button", { name: "before" });
    act(() => field.focus());
    rerender(<Harness {...props} section={grouped()} filterText="/a" />);
    expect(tabStops(list(DIFFERS))).toEqual(["/a, included"]);
    expect(field).toHaveFocus();
    rerender(<Harness {...props} section={grouped()} />);
    expect(tabStops(list(DIFFERS))).toEqual(["/c, included"]);
    expect(field).toHaveFocus();
  });

  describe("with no row left to take the focus", () => {
    const headingTakesFocus = () =>
      waitFor(() => expect(screen.getByRole("heading")).toHaveFocus());

    it("gives it to the heading of an empty section", async () => {
      const { rerender } = render(<Harness {...props} section={grouped(["/a"], [])} />);
      focusRow("/a");
      rerender(<Harness {...props} section={grouped([], [])} generation={1} />);
      expect(screen.queryByTestId("aggregate-item-row")).toBeNull();
      await headingTakesFocus();
    });

    it("gives it to the heading when only closed groups are left", async () => {
      const { rerender } = render(<Harness {...props} section={grouped(["/a"], ["/x"], ["/n"])} />);
      await userEvent.click(screen.getByRole("button", { name: /^On at least half/ }));
      focusRow("/a");
      rerender(<Harness {...props} section={grouped([], ["/x", "/a"], ["/n"])} generation={1} />);
      expect(row("/a")).not.toBeVisible();
      await headingTakesFocus();
    });

    it("gives it to the heading when a filter hides the rows that are left", async () => {
      const { rerender } = render(<Harness {...props} section={grouped()} filterText="/a" />);
      focusRow("/a");
      rerender(
        <Harness {...props} section={grouped(["/b", "/c"])} filterText="/a" generation={1} />,
      );
      expect(screen.queryByTestId("aggregate-item-row")).toBeNull();
      await headingTakesFocus();
    });
  });

  it("keeps one for each list", async () => {
    render(<Harness {...props} section={grouped()} />);
    await userEvent.click(screen.getByRole("button", { name: /^Same on every host/ }));
    focusRow("/c");
    focusRow("/y");
    expect(tabStops(list(DIFFERS))).toEqual(["/c, included"]);
    expect(tabStops(list(SAME))).toEqual(["/y, included"]);
  });
});

describe("the keys on a row", () => {
  it("Space and x toggle; Enter opens and closes; Escape only closes", async () => {
    const user = userEvent.setup();
    const onToggle = vi.fn();
    render(<Harness section={grouped()} onToggle={onToggle} />);
    focusRow("/a");
    await user.keyboard(" ");
    await user.keyboard("x");
    const id = { kind: "Config", key: { path: "/a" } };
    expect(onToggle.mock.calls).toEqual([
      [id, false, false],
      [id, false, false],
    ]);
    expect(screen.queryByTestId("variant-view")).toBeNull();

    await user.keyboard("{Escape}");
    expect(screen.queryByTestId("variant-view")).toBeNull();
    await user.keyboard("{Enter}");
    expect(within(row("/a")).getByTestId("variant-view")).toBeInTheDocument();
    await user.keyboard("{Enter}");
    expect(screen.queryByTestId("variant-view")).toBeNull();
    await user.keyboard("{Enter}{Escape}");
    expect(screen.queryByTestId("variant-view")).toBeNull();
    expect(row("/a")).toHaveFocus();
    expect(onToggle).toHaveBeenCalledTimes(2);
  });

  it("are ignored in a control inside the row, and with Ctrl, Meta or Alt", async () => {
    const user = userEvent.setup();
    const onToggle = vi.fn();
    render(<Harness section={grouped()} onToggle={onToggle} />);
    const disclosure = within(row("/a")).getByRole("button", { name: "3 versions of /a" });
    act(() => disclosure.focus());
    await user.keyboard("xjG");
    expect(disclosure).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(screen.getByTestId("variant-view")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.getByTestId("variant-view")).toBeInTheDocument();

    focusRow("/a");
    await user.keyboard("{Control>}x{/Control}{Meta>}{Enter}{/Meta}{Alt>}j{/Alt}");
    expect(row("/a")).toHaveFocus();
    expect(screen.getByTestId("variant-view")).toBeInTheDocument();
    expect(onToggle).not.toHaveBeenCalled();
  });

  it("send nothing while the row's request is in flight", async () => {
    const onToggle = vi.fn();
    const id = JSON.stringify({ kind: "Config", key: { path: "/a" } });
    render(<Harness section={grouped()} onToggle={onToggle} pendingKeys={new Set([id])} />);
    focusRow("/a");
    await userEvent.keyboard(" x");
    expect(onToggle).not.toHaveBeenCalled();
  });

  it("wait on the switch's confirmation, and give the row its focus back", async () => {
    const user = userEvent.setup();
    const onToggle = vi.fn();
    const section = grouped();
    const warned = section.zones!.divergent.items[0];
    warned.level = "warn";
    warned.disposition = recordedRow(fleetRowsView, "packages", "localtool").disposition;
    render(<Harness section={section} onToggle={onToggle} />);
    focusRow("/a");
    await user.keyboard(" ");
    const dialog = screen.getByRole("dialog");
    expect(onToggle).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onToggle).not.toHaveBeenCalled();
    await waitFor(() => expect(row("/a")).toHaveFocus());

    await user.keyboard("x");
    await user.click(screen.getByRole("button", { name: "Include in image" }));
    expect(onToggle).toHaveBeenCalledWith(warned.item_id, true, true);
    expect(screen.queryByTestId("variant-view")).toBeNull();
  });

  it("do not toggle or open a row another section decides, which says who does", async () => {
    const onToggle = vi.fn();
    const section = structuredClone(reposView.sections.find((s) => s.id === "config")!);
    render(<Harness section={section} onToggle={onToggle} />);
    const repo = row("/etc/yum.repos.d/custom.repo");
    act(() => repo.focus());
    await userEvent.keyboard(" x{Enter}");
    expect(onToggle).not.toHaveBeenCalled();
    expect(screen.queryByTestId("item-detail-pane")).toBeNull();
    expect(repo.querySelector("[aria-expanded]")).toBeNull();
    expect(repo).toHaveAccessibleDescription("Decided under Repositories");
  });

  it("do not toggle a locked row, which is described by its reason", async () => {
    const onToggle = vi.fn();
    const section = grouped();
    const locked = section.zones!.divergent.items[0];
    locked.level = "locked";
    locked.disposition = {
      kind: "locked",
      include: false,
      reason: { kind: "base_image_provides" },
    } as unknown as AggregateItem["disposition"];
    render(<Harness section={section} onToggle={onToggle} />);
    focusRow("/a");
    await userEvent.keyboard(" x");
    expect(onToggle).not.toHaveBeenCalled();
    expect(row("/a")).toHaveAccessibleName("/a, locked");
    const reason = within(row("/a")).getByTestId("disposition-reason");
    expect(row("/a")).toHaveAccessibleDescription(reason.textContent!);
  });
});
