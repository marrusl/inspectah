/**
 * Which rows of the fleet view are read-only: the rows' own fields decide,
 * not the section they are listed in (convergence spec § 9.3 item 2). A
 * row another section decides opens nothing and has no switch; a decided
 * row has its switch wherever it is listed.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  AggregateHealthInfo,
  HealthResponse,
} from "../../../api/types";
import { reposView, softwareView } from "./recordedRows";

// ---------------------------------------------------------------------------
// Module mocks
// ---------------------------------------------------------------------------

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn().mockResolvedValue({}),
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn().mockResolvedValue({}),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

// ---------------------------------------------------------------------------
// localStorage stub
// ---------------------------------------------------------------------------

function createStorageStub(): Storage {
  let store: Record<string, string> = {};
  return {
    getItem: (key: string) => store[key] ?? null,
    setItem: (key: string, value: string) => {
      store[key] = value;
    },
    removeItem: (key: string) => {
      delete store[key];
    },
    clear: () => {
      store = {};
    },
    get length() {
      return Object.keys(store).length;
    },
    key: (index: number) => Object.keys(store)[index] ?? null,
  };
}

if (typeof globalThis.localStorage === "undefined") {
  Object.defineProperty(globalThis, "localStorage", {
    value: createStorageStub(),
    writable: true,
  });
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const MOCK_AGGREGATE: AggregateHealthInfo = {
  host_count: 3,
  hostnames: ["host1", "host2", "host3"],
  zones_active: false,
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
  localStorage.clear();
});

async function openSection(view: AggregateViewResponse, name: string) {
  mockFetchAggregateView.mockResolvedValue(structuredClone(view));
  const user = userEvent.setup();
  render(<AggregateApp aggregate={MOCK_AGGREGATE} health={MOCK_HEALTH} />);
  await waitFor(() => {
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
  });
  await user.click(screen.getByText(name, { exact: false }));
  return user;
}

describe("read-only rows in the fleet view", () => {
  it("a row the repo toggle decides opens nothing and has no switch", async () => {
    const user = await openSection(reposView, "Configuration Files");
    const row = screen
      .getAllByTestId("aggregate-item-row")
      .find((r) => r.textContent?.includes("/etc/yum.repos.d/custom.repo"));
    expect(row).toBeDefined();
    expect(row).toHaveAttribute("data-shadowed-by", "repositories");

    await user.click(row!);

    expect(screen.queryByTestId("variant-view")).not.toBeInTheDocument();
    expect(screen.queryByTestId("item-detail-pane")).not.toBeInTheDocument();
    expect(within(row!).queryByRole("checkbox")).toBeNull();
  });

  it("a decided row in a section the old flag called non-decision has its switch and opens", async () => {
    const user = await openSection(softwareView, "Non-RPM Software");
    await user.click(screen.getByRole("button", { name: /^Same on every host/ }));
    const row = screen
      .getAllByTestId("aggregate-item-row")
      .find((r) => r.textContent?.includes("venv"));
    expect(row).toBeDefined();
    expect(within(row!).getByRole("checkbox", { name: "/opt/app/venv" })).toBeChecked();

    await user.click(row!);

    expect(screen.getByTestId("item-detail-pane")).toBeInTheDocument();
  });
});
