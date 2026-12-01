import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  AggregateHealthInfo,
  HealthResponse,
  AggregateItem,
} from "../../../api/types";

// Mock aggregate-client
const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn(),
}));

// Mock client (used by useAggregateMutation)
vi.mock("../../../api/client", () => ({
  applyOp: vi.fn().mockResolvedValue({}),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
});

const MOCK_AGGREGATE: AggregateHealthInfo = {
  host_count: 3,
  hostnames: ["host1", "host2", "host3"],
  zones_active: true,
  variant_count: 0,
  label: "test-aggregate",
  merged_at: "2025-01-01T00:00:00Z",
};

const MOCK_HEALTH: HealthResponse = {
  status: "ok",
  host: {
    hostname: "host1",
    os_name: "RHEL",
    os_version: "9.4",
    os_id: "rhel",
    system_type: "physical",
    schema_version: 1,
  },
  completeness: "full",
  policy: { distro_repos: [] },
  aggregate: MOCK_AGGREGATE,
  session_is_sensitive: false,
};

/** A divergent config item for testing. */
function makeDivergentItem(path: string, include = true): AggregateItem {
  return {
    item_id: { kind: "Config", key: { path } },
    disposition: { kind: "decided", include, edited: false },
    level: "plain",
    advisories: [],
    triage: { bucket: "investigate" as const, reason: "context_item" },
    prevalence: { count: 1, total: 3, included_on: 0, edited_on: 0, no_decision: 0, reasons: [] },
    source_repo: "",
  };
}

function makeAggregateViewWithDivergent(
  divergentItems: AggregateItem[],
  extraServiceItems: AggregateItem[] = [],
): AggregateViewResponse {
  return {
    generation: 1,
    can_undo: false,
    can_redo: false,
    containerfile_preview: "FROM ubi9",
    session_is_sensitive: false,
    stats: {},
    fcontext_rules: [],
    kernel_arguments: [],
    repo_files: [],
    summary: {
      host_count: 3,
      actionable_variant_items: [],
      variant_count_without_picker: 0,
      leaf_authority_hosts: null,
      leaf_total_hosts: null,
    },
    sections: [
      {
        id: "packages",
        display_name: "Packages",
        items: [],
      },
      {
        id: "config",
        display_name: "Configuration Files",
        zones: {
          consensus: { items: [], count: 0 },
          near_consensus: { items: [], count: 0 },
          divergent: { items: divergentItems, count: divergentItems.length },
        },
      },
      {
        id: "units",
        display_name: "Systemd units",
        items: extraServiceItems,
      },
    ],
    repo_groups: [],
    repo_conflict_count: 0,
    machine_state: [],
    machine_state_steps: [],
    machine_state_notices: [],
    sysctl: { state: "aggregate" },
  };
}

/**
 * The sidebar's link labelled `label`, once `/api/groups` has answered: the
 * sidebar lists the sent sections flat until then and regroups them after,
 * replacing every link.
 */
async function sidebarLink(label: string): Promise<HTMLElement> {
  const sidebar = await screen.findByTestId("aggregate-sidebar");
  await waitFor(() => expect(sidebar.querySelector("section")).not.toBeNull());
  return within(sidebar).getByRole("link", { name: new RegExp(`^${label} `) });
}

describe("AggregateApp divergent review tracking", () => {
  it("shows divergent progress when divergent items exist", async () => {
    const view = makeAggregateViewWithDivergent([
      makeDivergentItem("/etc/foo.conf"),
      makeDivergentItem("/etc/bar.conf"),
      makeDivergentItem("/etc/baz.conf"),
    ]);
    mockFetchAggregateView.mockResolvedValue(view);

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    await waitFor(() => {
      expect(screen.getByTestId("divergent-progress")).toBeInTheDocument();
    });

    // All 3 divergent items should be unconfirmed initially
    expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
      "Divergent: 3 (3 unconfirmed)",
    );
  });

  it("hides divergent progress when no divergent items exist", async () => {
    const view = makeAggregateViewWithDivergent([]);
    mockFetchAggregateView.mockResolvedValue(view);

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });

    expect(screen.queryByTestId("divergent-progress")).not.toBeInTheDocument();
  });

  it("marks divergent item as confirmed on SetInclude toggle", async () => {
    const divergentItem = makeDivergentItem("/etc/foo.conf");
    const view = makeAggregateViewWithDivergent([
      divergentItem,
      makeDivergentItem("/etc/bar.conf"),
    ]);
    // First call: initial load. Second call: after mutation refetch.
    mockFetchAggregateView.mockResolvedValue(view);

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    await waitFor(() => {
      expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
        "Divergent: 2 (2 unconfirmed)",
      );
    });

    // Navigate to configs section to interact with the divergent item
    await userEvent.click(await sidebarLink("Configuration Files"));

    // Find the toggle for /etc/foo.conf — the AggregateItemRow renders a switch
    await waitFor(() => {
      expect(screen.getByText("/etc/foo.conf")).toBeInTheDocument();
    });

    // Click the toggle switch for this item
    const toggle = screen.getByRole("checkbox", { name: /\/etc\/foo\.conf/i });
    await userEvent.click(toggle);

    // After toggling, the unconfirmed count should drop by 1
    await waitFor(() => {
      expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
        "Divergent: 2 (1 unconfirmed)",
      );
    });
  });

  it("does not add non-divergent items to confirmed set", async () => {
    // Put a non-divergent service item in a flat section (no zones)
    const serviceItem: AggregateItem = {
      item_id: { kind: "Unit", key: { unit: "httpd.service" } },
      disposition: { kind: "decided" as const, include: true, edited: false },
      level: "plain" as const,
      advisories: [],
      triage: { bucket: "baseline" as const, reason: "context_item" },
      prevalence: { count: 3, total: 3, included_on: 0, edited_on: 0, no_decision: 0, reasons: [] },
      source_repo: "",
    };
    const view = makeAggregateViewWithDivergent(
      [makeDivergentItem("/etc/divergent.conf")],
      [serviceItem],
    );
    mockFetchAggregateView.mockResolvedValue(view);

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    await waitFor(() => {
      expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
        "Divergent: 1 (1 unconfirmed)",
      );
    });

    // Navigate to services section (flat items, always visible)
    await userEvent.click(await sidebarLink("Systemd units"));

    await waitFor(() => {
      expect(screen.getByText("httpd.service")).toBeInTheDocument();
    });

    // Toggle the service item (non-divergent)
    const toggle = screen.getByRole("checkbox", { name: /httpd\.service/i });
    await userEvent.click(toggle);

    // Divergent count should remain unchanged — non-divergent toggle doesn't affect it
    expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
      "Divergent: 1 (1 unconfirmed)",
    );
  });
});
