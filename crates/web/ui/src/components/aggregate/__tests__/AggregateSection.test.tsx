import { describe, it, expect, vi, afterEach } from "vitest";
import { render, screen, act, fireEvent, within } from "@testing-library/react";
import { AggregateSectionContent, sectionRows } from "../AggregateSection";
import { AggregateItemRow } from "../AggregateItemRow";
import type { AggregateItem, AggregateSection, AggregateViewResponse } from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";
import {
  aggregate3View,
  kernelArgumentsView,
  recordedRow,
  reposView,
  softwareView,
  twoHostView,
  variantKindsView,
} from "./recordedRows";

const defaultAck: UseVariantAckResult = {
  isAcked: () => false,
  getStatus: () => "unreviewed" as const,
  confirm: vi.fn(),
  unconfirm: vi.fn(),
  markChanged: vi.fn(),
  unackedCount: 0,
  totalCount: 0,
};

/** A recorded section, deep-copied so a test may change it. */
function recordedSection(view: AggregateViewResponse, id: string): AggregateSection {
  const section = view.sections.find((s) => s.id === id);
  if (!section) throw new Error(`no ${id} section in the recording`);
  return structuredClone(section);
}

function renderSection(section: AggregateSection | undefined, filterText = "") {
  return render(
    <AggregateSectionContent
      section={section}
      filterText={filterText}
      onToggle={vi.fn()}
      ack={defaultAck}
    />,
  );
}

describe("AggregateSectionContent", () => {
  it("renders zone groups when zones are present", () => {
    // The recorded aggregate-3 packages: on 3/3, 2/3 and 1/3.
    renderSection(recordedSection(aggregate3View, "packages"));

    expect(screen.getByTestId("zone-consensus")).toBeInTheDocument();
    expect(screen.getByTestId("zone-near_consensus")).toBeInTheDocument();
    expect(screen.getByTestId("zone-divergent")).toBeInTheDocument();
  });

  it("renders flat items when zones are null", () => {
    // The recorded two-host repo fleet sends its rows flat.
    renderSection(recordedSection(reposView, "config"));

    expect(screen.queryByTestId("zone-consensus")).not.toBeInTheDocument();
    expect(screen.getByText("/etc/yum.repos.d/custom.repo")).toBeInTheDocument();
    expect(screen.getByText("/etc/pki/rpm-gpg/RPM-GPG-KEY-custom")).toBeInTheDocument();
  });

  it("filters items by filterText", () => {
    renderSection(recordedSection(aggregate3View, "packages"), "http");

    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    expect(screen.queryByText("vim-enhanced.x86_64")).not.toBeInTheDocument();
  });

  it("suppresses zone headers when only one zone has items", () => {
    // The hosts hold two versions of every recorded variant-kinds file.
    renderSection(recordedSection(variantKindsView, "unmanaged_files"));

    expect(screen.queryByTestId("zone-consensus")).not.toBeInTheDocument();
    expect(screen.queryByTestId("zone-near_consensus")).not.toBeInTheDocument();
    expect(screen.queryByTestId("zone-divergent")).not.toBeInTheDocument();
    expect(screen.getByText("/opt/tool/bin")).toBeVisible();
  });

  it("renders AggregateItemRow for each item", () => {
    renderSection(recordedSection(reposView, "config"));
    expect(screen.getAllByTestId("aggregate-item-row")).toHaveLength(2);
  });

  it("draws the rows whose hosts differ first and open, and only the last group closed", () => {
    // The recorded variant-kinds environment in two versions, and two
    // programs every host has, one of them moved to the middle group.
    const section = recordedSection(variantKindsView, "non_rpm_software");
    const [program, other] = section.zones!.consensus.items;
    section.zones!.near_consensus = { count: 1, items: [program] };
    section.zones!.consensus = { count: 1, items: [other] };
    renderSection(section);

    const toggles = screen
      .getAllByRole("button", { expanded: undefined })
      .filter((b) => b.closest(".pf-v6-c-expandable-section__toggle"));
    expect(toggles.map((t) => [t.textContent, t.getAttribute("aria-expanded")])).toEqual([
      ["Versions differ, or on few hosts 1", "true"],
      ["On at least half the hosts 1 (1 with a note)", "true"],
      ["Same on every host 1 (1 with a note)", "false"],
    ]);
    expect(screen.getByText("/opt/app/venv")).toBeVisible();
    expect(screen.getByText("/opt/b/tool")).not.toBeVisible();
  });

  it("counts a group's rows with a note in its name, and says what each could not compare", () => {
    renderSection(recordedSection(variantKindsView, "non_rpm_software"));
    fireEvent.click(
      screen.getByRole("button", { name: "Same on every host 2 (2 with a note)" }),
    );
    const program = screen.getByRole("row", { name: /\/opt\/a\/tool/ });
    const note = within(program).getByText("Not fully compared between hosts.");
    expect(note).toBeVisible();
    expect(program).toHaveAccessibleDescription("Not fully compared between hosts.");
  });

  it("says redacted values may differ on a file whose value was replaced", () => {
    renderSection(recordedSection(variantKindsView, "config"));
    fireEvent.click(
      screen.getByRole("button", { name: "Same on every host 1 (1 with a note)" }),
    );
    const file = screen.getByRole("row", { name: /\/etc\/app\/db\.conf/ });
    expect(within(file).getByText("Redacted values may differ between hosts.")).toBeVisible();
    expect(file).toHaveAccessibleDescription("Redacted values may differ between hosts.");
    // Hosts known to differ need no note.
    const differs = screen.getByRole("row", { name: /\/etc\/app\/tier\.conf/ });
    expect(differs).not.toHaveAccessibleDescription();
  });

  it("describes a row with both notes by both", () => {
    const section = recordedSection(variantKindsView, "config");
    const [file] = section.zones!.consensus.items;
    file.withheld = { text: "Not in the export." } as AggregateItem["withheld"];
    render(<AggregateItemRow item={file} onToggle={vi.fn()} ack={defaultAck} />);
    expect(screen.getByRole("row")).toHaveAccessibleDescription(
      "Not in the export. Redacted values may differ between hosts.",
    );
  });

  it("starts each section with its groups as they open by default", () => {
    // The recorded aggregate-3 sections, both with a first and a last group.
    const packages = recordedSection(aggregate3View, "packages");
    const config = recordedSection(aggregate3View, "config");
    const view = (section: AggregateSection) => (
      <AggregateSectionContent
        section={section}
        filterText=""
        onToggle={vi.fn()}
        ack={defaultAck}
      />
    );
    const first = () => screen.getByRole("button", { name: /^Versions differ/ });
    const last = () => screen.getByRole("button", { name: /^Same on every host/ });

    const { rerender } = render(view(packages));
    fireEvent.click(first());
    fireEvent.click(last());
    expect(first()).toHaveAttribute("aria-expanded", "false");
    expect(last()).toHaveAttribute("aria-expanded", "true");

    for (const section of [config, packages]) {
      rerender(view(section));
      expect(first()).toHaveAttribute("aria-expanded", "true");
      expect(last()).toHaveAttribute("aria-expanded", "false");
    }
  });

  it("keeps the server's order inside a group: rows with a version to choose first", () => {
    renderSection(recordedSection(variantKindsView, "units"));
    expect(
      screen.getAllByTestId("aggregate-item-row").map((r) => JSON.parse(r.dataset.itemId!).kind),
    ).toEqual(["DefaultTarget", "Unit"]);
  });

  it("lists a section's rows in the order the groups draw them", () => {
    // Search and reveal read this list. The packages are in all three groups.
    const section = recordedSection(aggregate3View, "packages");
    renderSection(section);
    expect(sectionRows(section).map((r) => JSON.stringify(r.item_id))).toEqual(
      screen.getAllByTestId("aggregate-item-row").map((r) => r.getAttribute("data-item-id")),
    );
  });

  it("renders nothing when section is undefined", () => {
    const { container } = renderSection(undefined);
    expect(container.firstChild).toBeNull();
  });

  it("filters items within zone groups", () => {
    // The recorded aggregate-3 configuration files: network on every host
    // (consensus), chrony in two versions (divergent).
    renderSection(recordedSection(aggregate3View, "config"), "chrony");

    expect(screen.getByText("/etc/chrony.conf")).toBeInTheDocument();
    expect(screen.queryByText("/etc/sysconfig/network")).not.toBeInTheDocument();
  });

  it("section filter matches language package names from section_metadata", () => {
    renderSection(recordedSection(softwareView, "language_packages"), "flask");

    // flask is in the pip environment's package list, not the npm one's
    expect(screen.getByText("pip:/opt/app/venv")).toBeInTheDocument();
    expect(screen.queryByText("npm:/opt/web")).not.toBeInTheDocument();
  });

  it("section filter matches unmanaged file type from section_metadata", () => {
    renderSection(recordedSection(softwareView, "unmanaged_files"), "elf");

    expect(screen.getByText("/opt/app/server")).toBeInTheDocument();
    expect(screen.queryByText("/opt/splunk/var/data.db")).not.toBeInTheDocument();
  });

  describe("revealing a navigation target", () => {
    function renderTarget(view: AggregateViewResponse, sectionId: string, key: string) {
      const section = recordedSection(view, sectionId);
      const target = recordedRow(view, sectionId, key);
      const onForceExpandVariant = vi.fn();
      render(
        <AggregateSectionContent
          section={section}
          filterText=""
          onToggle={vi.fn()}
          ack={defaultAck}
          onForceExpandVariant={onForceExpandVariant}
          pendingNavTarget={{ sectionId, itemId: target.item_id }}
        />,
      );
      return { target, onForceExpandVariant };
    }

    it("opens a decided row's detail, whatever section it is listed in", () => {
      // Non-RPM Software was a reference section; its recorded rows are decided.
      const { target, onForceExpandVariant } = renderTarget(softwareView, "non_rpm_software", "/opt/app/venv");
      expect(onForceExpandVariant).toHaveBeenCalledWith(target.item_id);
    });

    it("opens nothing on a row another section decides", () => {
      const { onForceExpandVariant } = renderTarget(
        reposView,
        "config",
        "/etc/yum.repos.d/custom.repo",
      );
      expect(onForceExpandVariant).not.toHaveBeenCalled();
    });
  });

  describe("pending reveal frame", () => {
    afterEach(() => {
      vi.restoreAllMocks();
    });

    /** Hold animation frames so the reveal runs only when the test says. */
    function holdAnimationFrames() {
      const held = new Map<number, FrameRequestCallback>();
      let nextId = 1;
      vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
        const id = nextId++;
        held.set(id, cb);
        return id;
      });
      vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
        held.delete(id);
      });
      return held;
    }

    function renderWithTarget(onNavTargetConsumed: () => void) {
      // The recorded two-host fleet's sysctl file, in a flat section.
      const section = recordedSection(twoHostView, "config");
      const target = recordedRow(twoHostView, "config", "/etc/sysctl.d/90-x.conf");
      const result = render(
        <AggregateSectionContent
          section={section}
          filterText=""
          onToggle={vi.fn()}
          ack={defaultAck}
          pendingNavTarget={{ sectionId: section.id, itemId: target.item_id }}
          onNavTargetConsumed={onNavTargetConsumed}
        />,
      );
      const row = document.querySelector(
        `[data-item-id='${JSON.stringify(target.item_id)}']`,
      );
      return { ...result, row };
    }

    it("reveals the target and consumes it exactly once while mounted", () => {
      const held = holdAnimationFrames();
      const scroll = vi.spyOn(Element.prototype, "scrollIntoView");
      const onNavTargetConsumed = vi.fn();

      const { row } = renderWithTarget(onNavTargetConsumed);
      expect(held.size).toBeGreaterThan(0);

      act(() => {
        for (const cb of held.values()) cb(0);
      });

      expect(row).not.toBeNull();
      expect(scroll).toHaveBeenCalledTimes(1);
      expect(scroll.mock.contexts[0]).toBe(row);
      expect(row).toHaveClass("inspectah-highlight");
      expect(onNavTargetConsumed).toHaveBeenCalledTimes(1);
    });

    it("does not run the reveal after the section unmounts", () => {
      // Hold animation frames so the reveal is still pending at unmount, the
      // way a slow test runner leaves it when a test ends straight after a
      // navigate.
      const held = holdAnimationFrames();
      const onNavTargetConsumed = vi.fn();

      const { unmount } = renderWithTarget(onNavTargetConsumed);
      expect(held.size).toBeGreaterThan(0);

      unmount();
      for (const cb of held.values()) cb(0);

      expect(onNavTargetConsumed).not.toHaveBeenCalled();
    });
  });

  it("keeps two same-name Non-RPM binaries apart: two rows, distinct keys, independent toggles", () => {
    // The recorded variant-kinds fleet: binaries named `tool` at /opt/a
    // and /opt/b, two items to the merge and two ids.
    const section = recordedSection(variantKindsView, "non_rpm_software");
    const onToggle = vi.fn();
    const keyWarning = vi.spyOn(console, "error").mockImplementation(() => {});
    render(
      <AggregateSectionContent
        section={section}
        filterText=""
        onToggle={onToggle}
        ack={defaultAck}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /^Same on every host/ }));
    const rowFor = (path: string) =>
      screen.getAllByTestId("aggregate-item-row").find((r) => within(r).queryByText(path))!;
    const a = rowFor("/opt/a/tool");
    const b = rowFor("/opt/b/tool");
    expect(a).toBeDefined();
    expect(b).toBeDefined();
    expect(a).not.toBe(b);
    expect(
      keyWarning.mock.calls.some((c) => String(c[0]).includes("same key")),
    ).toBe(false);
    keyWarning.mockRestore();

    fireEvent.click(within(b).getByRole("checkbox"));
    expect(onToggle).toHaveBeenCalledTimes(1);
    expect(onToggle.mock.calls[0][0]).toEqual({
      kind: "NonRpm",
      key: { by: "path", ecosystem: "other", path: "/opt/b/tool" },
    });
    expect(within(a).getByRole("checkbox")).toBeChecked();
  });
});

describe("a fleet kernel argument row opens its chooser (kernel argument rows spec § 7, Fleet)", () => {
  const diffHook = {
    fetchDiff: vi.fn(),
    diff: null,
    isLoading: false,
    error: null,
    clearDiff: vi.fn(),
  };

  function renderExpanded(section: AggregateSection, name: string) {
    // The recorded id, as the row hands it to the parent on expanding.
    const expanded = [
      ...(section.items ?? []),
      ...(section.zones
        ? [
            ...section.zones.consensus.items,
            ...section.zones.near_consensus.items,
            ...section.zones.divergent.items,
          ]
        : []),
    ].find((r) => r.item_id.kind === "KernelArgument" && r.item_id.key.name === name)!.item_id;
    render(
      <AggregateSectionContent
        section={section}
        filterText=""
        onToggle={vi.fn()}
        ack={defaultAck}
        expandedItemId={expanded}
        onSelectVariant={vi.fn()}
        diffHook={diffHook}
      />,
    );
  }

  it("opens the variant view on a row with one value, in the flat layout", () => {
    const section = recordedSection(kernelArgumentsView, "system_tuning");
    expect(section.zones).toBeUndefined();
    renderExpanded(section, "nosmt");
    const group = screen.getByRole("radiogroup", { name: "nosmt value" });
    expect(within(group).getAllByRole("radio")).toHaveLength(1);
    expect(screen.queryByTestId("item-detail-pane")).toBeNull();
  });

  it("opens the variant view on a row with one value, in the zone layout", () => {
    const section = recordedSection(variantKindsView, "system_tuning");
    expect(section.zones).toBeDefined();
    // Every host holding one value: only the recorded first option.
    const row = [
      ...section.zones!.consensus.items,
      ...section.zones!.near_consensus.items,
      ...section.zones!.divergent.items,
    ].find((r) => r.item_id.kind === "KernelArgument")!;
    row.variants = { ...row.variants!, count: 1, options: [row.variants!.options[0]] };
    renderExpanded(section, "hugepages");
    const group = screen.getByRole("radiogroup", { name: "hugepages value" });
    expect(within(group).getAllByRole("radio")).toHaveLength(1);
    expect(screen.queryByTestId("item-detail-pane")).toBeNull();
  });
});
