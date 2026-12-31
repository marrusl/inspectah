import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  AggregateHealthInfo,
  HealthResponse,
} from "../../../api/types";
import { aggregate3View } from "./recordedRows";
import { applyOp } from "../../../api/client";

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
  vi.mocked(applyOp).mockClear();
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

/**
 * The recorded `aggregate-3` view (`e2e_fixtures_test`): two divergent rows,
 * `vim-enhanced` (on one host of three) and `/etc/chrony.conf` (two
 * versions), and `httpd.service`, on two hosts of three.
 */
function divergentView(): AggregateViewResponse {
  return structuredClone(aggregate3View);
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
    mockFetchAggregateView.mockResolvedValue(divergentView());

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    // Both divergent rows are unconfirmed initially
    expect(await screen.findByTestId("divergent-progress")).toHaveTextContent(
      "Versions differ, or on few hosts: 2 (2 unconfirmed)",
    );
  });

  it("hides divergent progress when no divergent items exist", async () => {
    // The recorded aggregate-3 fleet without its two divergent rows.
    const view = divergentView();
    for (const { zones } of view.sections) {
      if (zones) zones.divergent = { count: 0, items: [] };
    }
    mockFetchAggregateView.mockResolvedValue(view);

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });

    expect(screen.queryByTestId("divergent-progress")).not.toBeInTheDocument();
  });

  it("marks divergent item as confirmed on SetInclude toggle", async () => {
    // Every refetch answers with the same recording.
    mockFetchAggregateView.mockResolvedValue(divergentView());

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    expect(await screen.findByTestId("divergent-progress")).toHaveTextContent(
      "Versions differ, or on few hosts: 2 (2 unconfirmed)",
    );

    await userEvent.click(await sidebarLink("Configuration Files"));
    const toggle = await screen.findByRole("checkbox", { name: /\/etc\/chrony\.conf/ });
    await userEvent.click(toggle);
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));

    // After toggling, the unconfirmed count drops by 1
    await waitFor(() => {
      expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
        "Versions differ, or on few hosts: 2 (1 unconfirmed)",
      );
    });
  });

  it("does not add non-divergent items to confirmed set", async () => {
    mockFetchAggregateView.mockResolvedValue(divergentView());

    render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);

    expect(await screen.findByTestId("divergent-progress")).toHaveTextContent(
      "Versions differ, or on few hosts: 2 (2 unconfirmed)",
    );

    // httpd.service is on two hosts of three, not divergent.
    await userEvent.click(await sidebarLink("Systemd units"));
    const toggle = await screen.findByRole("checkbox", { name: /httpd\.service/ });
    await userEvent.click(toggle);
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));

    // The divergent count is unchanged by a non-divergent toggle
    expect(screen.getByTestId("divergent-progress")).toHaveTextContent(
      "Versions differ, or on few hosts: 2 (2 unconfirmed)",
    );
  });
});
