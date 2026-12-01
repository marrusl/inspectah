import { describe, it, expect, vi, afterEach } from "vitest";
import { render, screen, act } from "@testing-library/react";
import { AggregateSectionContent } from "../AggregateSection";
import type {
  AggregateSection,
  AggregateItem,
  ItemId,
} from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";

const defaultAck: UseVariantAckResult = {
  isAcked: () => false,
  getStatus: () => "unreviewed" as const,
  confirm: vi.fn(),
  unconfirm: vi.fn(),
  markChanged: vi.fn(),
  unackedCount: 0,
  totalCount: 0,
};

function makeItem(
  overrides: Partial<AggregateItem> & { item_id: ItemId },
): AggregateItem {
  return {
    disposition: { kind: "decided" as const, include: true, edited: false },
    level: "plain" as const,
    advisories: [],
    triage: { bucket: "baseline" as const, reason: "context_item" },
    prevalence: { count: 2, total: 3, included_on: 0, edited_on: 0, no_decision: 0, reasons: [] },
    source_repo: "",
    ...overrides,
  };
}

const pkgItem = (
  name: string,
  overrides: Partial<AggregateItem> = {},
): AggregateItem => {
  const [n, a] = name.includes(".") ? name.split(".") : [name, "x86_64"];
  return makeItem({
    item_id: { kind: "Package", key: { name: n, arch: a } },
    ...overrides,
  });
};

const cfgItem = (
  path: string,
  overrides: Partial<AggregateItem> = {},
): AggregateItem =>
  makeItem({
    item_id: { kind: "Config", key: { path } },
    ...overrides,
  });

describe("AggregateSectionContent", () => {
  it("renders zone groups when zones are present", () => {
    const section: AggregateSection = {
      id: "packages",
      display_name: "Packages",
      is_decision_section: true,
      zones: {
        consensus: { items: [pkgItem("httpd.x86_64")], count: 1 },
        near_consensus: { items: [pkgItem("nginx.x86_64")], count: 1 },
        divergent: { items: [pkgItem("curl.x86_64")], count: 1 },
      },
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText=""
        isDecisionSection={true}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    expect(screen.getByTestId("zone-consensus")).toBeInTheDocument();
    expect(screen.getByTestId("zone-near_consensus")).toBeInTheDocument();
    expect(screen.getByTestId("zone-divergent")).toBeInTheDocument();
  });

  it("renders flat items when zones are null", () => {
    const section: AggregateSection = {
      id: "packages",
      display_name: "Packages",
      is_decision_section: true,
      items: [pkgItem("httpd.x86_64"), pkgItem("nginx.x86_64")],
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText=""
        isDecisionSection={true}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    expect(screen.queryByTestId("zone-consensus")).not.toBeInTheDocument();
    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    expect(screen.getByText("nginx.x86_64")).toBeInTheDocument();
  });

  it("filters items by filterText", () => {
    const section: AggregateSection = {
      id: "packages",
      display_name: "Packages",
      is_decision_section: true,
      items: [
        pkgItem("httpd.x86_64"),
        pkgItem("nginx.x86_64"),
        pkgItem("curl.x86_64"),
      ],
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText="http"
        isDecisionSection={true}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    expect(screen.queryByText("nginx.x86_64")).not.toBeInTheDocument();
    expect(screen.queryByText("curl.x86_64")).not.toBeInTheDocument();
  });

  it("suppresses zone headers when only one zone has items", () => {
    const section: AggregateSection = {
      id: "configs",
      display_name: "Config Files",
      is_decision_section: true,
      zones: {
        consensus: { items: [cfgItem("/etc/httpd/conf/httpd.conf")], count: 1 },
        near_consensus: { items: [], count: 0 },
        divergent: { items: [], count: 0 },
      },
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText=""
        isDecisionSection={true}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    // Zone headers should be suppressed when only one zone has items
    expect(screen.queryByTestId("zone-consensus")).not.toBeInTheDocument();
    expect(screen.queryByTestId("zone-near_consensus")).not.toBeInTheDocument();
    expect(screen.queryByTestId("zone-divergent")).not.toBeInTheDocument();
    // But the item itself should render
    expect(screen.getByText("/etc/httpd/conf/httpd.conf")).toBeInTheDocument();
  });

  it("renders AggregateItemRow for each item", () => {
    const section: AggregateSection = {
      id: "packages",
      display_name: "Packages",
      is_decision_section: true,
      items: [pkgItem("httpd.x86_64"), pkgItem("nginx.x86_64")],
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText=""
        isDecisionSection={true}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    // Each item should have a data-item-id attribute
    const rows = screen.getAllByTestId("aggregate-item-row");
    expect(rows).toHaveLength(2);
  });

  it("renders nothing when section is undefined", () => {
    const { container } = render(
      <AggregateSectionContent
        section={undefined}
        filterText=""
        isDecisionSection={false}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    expect(container.firstChild).toBeNull();
  });

  it("filters items within zone groups", () => {
    const section: AggregateSection = {
      id: "configs",
      display_name: "Config Files",
      is_decision_section: true,
      zones: {
        consensus: {
          items: [
            cfgItem("/etc/httpd/conf/httpd.conf"),
            cfgItem("/etc/sysctl.conf"),
          ],
          count: 2,
        },
        near_consensus: { items: [cfgItem("/etc/nginx/nginx.conf")], count: 1 },
        divergent: { items: [], count: 0 },
      },
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText="httpd"
        isDecisionSection={true}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    expect(screen.getByText("/etc/httpd/conf/httpd.conf")).toBeInTheDocument();
    expect(screen.queryByText("/etc/sysctl.conf")).not.toBeInTheDocument();
    expect(screen.queryByText("/etc/nginx/nginx.conf")).not.toBeInTheDocument();
  });

  it("section filter matches language package names from section_metadata", () => {
    const langItem = makeItem({
      item_id: { kind: "LanguageEnv", key: { ecosystem: "pip", path: "/opt/app/venv" } },
      section_metadata: {
        kind: "language_env" as const,
        ecosystem: "pip",
        confidence: "high",
        package_count: 2,
        manifest_basis: "requirements.txt",
        packages: [
          { name: "flask", detected_version: "2.3.3", pinned: false },
          { name: "requests", detected_version: "2.31.0", pinned: false },
        ],
      },
    });
    const otherItem = makeItem({
      item_id: { kind: "LanguageEnv", key: { ecosystem: "npm", path: "/opt/other" } },
      section_metadata: {
        kind: "language_env" as const,
        ecosystem: "npm",
        confidence: "high",
        package_count: 1,
        manifest_basis: "package-lock.json",
        packages: [{ name: "express", detected_version: "4.18.0", pinned: false }],
      },
    });

    const section: AggregateSection = {
      id: "language_packages",
      display_name: "Language Packages",
      is_decision_section: false,
      items: [langItem, otherItem],
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText="flask"
        isDecisionSection={false}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    // flask matches first item's package list
    expect(screen.getByText("pip:/opt/app/venv")).toBeInTheDocument();
    expect(screen.queryByText("npm:/opt/other")).not.toBeInTheDocument();
  });

  it("section filter matches unmanaged file type from section_metadata", () => {
    const elfItem = makeItem({
      item_id: { kind: "UnmanagedFile", key: { path: "/opt/app/server" } },
      section_metadata: {
        kind: "unmanaged_file" as const,
        file_type: "elf_binary",
        size: 1048576,
        under_var: false,
        provenance: {
          last_modified: 1700000000,
          uid: 1000, gid: 1000,
          permissions: "rwxr-xr-x",
          writable_mount: false,
          mutability: false,
          service_working_dir: false,
        },
      },
    });
    const jarItem = makeItem({
      item_id: { kind: "UnmanagedFile", key: { path: "/opt/app/lib.jar" } },
      section_metadata: {
        kind: "unmanaged_file" as const,
        file_type: "jar",
        size: 2048,
        under_var: false,
        provenance: {
          last_modified: 1700000000,
          uid: 1000, gid: 1000,
          permissions: "rw-r--r--",
          writable_mount: false,
          mutability: false,
          service_working_dir: false,
        },
      },
    });

    const section: AggregateSection = {
      id: "unmanaged_files",
      display_name: "Unmanaged Files",
      is_decision_section: false,
      items: [elfItem, jarItem],
    };

    render(
      <AggregateSectionContent
        section={section}
        filterText="elf"
        isDecisionSection={false}
        onToggle={vi.fn()}
        ack={defaultAck}
      />,
    );

    expect(screen.getByText("/opt/app/server")).toBeInTheDocument();
    expect(screen.queryByText("/opt/app/lib.jar")).not.toBeInTheDocument();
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
      const target = cfgItem("/etc/httpd/conf/httpd.conf");
      const section: AggregateSection = {
        id: "config_files",
        display_name: "Config Files",
        is_decision_section: true,
        items: [target],
      };
      const result = render(
        <AggregateSectionContent
          section={section}
          filterText=""
          isDecisionSection={true}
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
});
