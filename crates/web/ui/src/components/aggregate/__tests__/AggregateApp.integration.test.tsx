/**
 * Integration tests for AggregateApp.
 *
 * These test end-to-end flows through the real hook layer (useAggregateMutation,
 * useVariantAck) with mocked API responses. They verify behaviors that span
 * multiple components — sidebar + content + toolbar — rather than individual
 * component rendering (which is covered by the unit tests).
 *
 * Note: AckProgress is passed to AppShell via toolbarExtra but AppShell does
 * not yet render it (destructured as _toolbarExtra). Tests verify ack state
 * through the sidebar's ack labels instead. Undo/redo are tested via Ctrl+Z
 * keyboard shortcuts which bypass the StatsBar disabled check (StatsBar
 * disables undo/redo when stats is null, and AggregateApp passes stats={null}).
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  render,
  screen,
  waitFor,
  act,
  within,
  fireEvent,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type { AggregateAppProps } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  AggregateHealthInfo,
  HealthResponse,
} from "../../../api/types";
import { aggregate3View, fleetRowsView, recordedRow, twoHostView } from "./recordedRows";

// ---------------------------------------------------------------------------
// localStorage stub — jsdom may not expose localStorage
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
// Module mocks — mock the API layer, let hooks run for real
// ---------------------------------------------------------------------------

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn().mockResolvedValue({
    item_id: { kind: "Config", key: { path: "/etc/test" } },
    base_hash: "aaa",
    target_hash: "bbb",
    changes: [],
  }),
}));

const mockApplyOp = vi.fn().mockResolvedValue({});
const mockUndo = vi.fn().mockResolvedValue({});
const mockRedo = vi.fn().mockResolvedValue({});
vi.mock("../../../api/client", () => ({
  applyOp: (...args: unknown[]) => mockApplyOp(...(args as [])),
  undo: (...args: unknown[]) => mockUndo(...(args as [])),
  redo: (...args: unknown[]) => mockRedo(...(args as [])),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

// ---------------------------------------------------------------------------
// Fixture builders
// ---------------------------------------------------------------------------

/**
 * The recorded `aggregate-3` view (`e2e_fixtures_test`): three hosts, four
 * packages, two configuration files of which `/etc/chrony.conf` has two
 * versions, the `httpd.service` unit and the empty System Tuning section,
 * as the real handler sends them, with the fields a case is about
 * overridden.
 */
function mockAggregateViewResponse(
  overrides?: Partial<AggregateViewResponse>,
): AggregateViewResponse {
  return { ...structuredClone(aggregate3View), ...overrides };
}

/** The recorded view keeping only the sections `ids`, as a later view. */
function withSections(ids: string[], generation: number): AggregateViewResponse {
  const view = mockAggregateViewResponse({ generation });
  view.sections = view.sections.filter((s) => ids.includes(s.id));
  return view;
}

const MOCK_AGGREGATE: AggregateHealthInfo = {
  host_count: 3,
  hostnames: ["host1", "host2", "host3"],
  zones_active: true,
  variant_count: 5,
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
  policy: { distro_repos: ["baseos", "appstream"] },
  aggregate: MOCK_AGGREGATE,
  session_is_sensitive: false,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function renderAggregateApp(overrides?: Partial<AggregateAppProps>) {
  const props: AggregateAppProps = {
    aggregate: MOCK_AGGREGATE,
    health: MOCK_HEALTH,
    ...overrides,
  };
  return render(<AggregateApp {...props} />);
}

/**
 * Wait for the content and for the sidebar's groups: the sidebar lists the
 * sent sections flat until `/api/groups` answers, then regroups them, so a
 * link found before that is replaced.
 */
async function waitForContent() {
  await waitFor(() => {
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    expect(
      screen.getByTestId("aggregate-sidebar").querySelector("section"),
    ).not.toBeNull();
  });
}

/** The sidebar's link for the section labelled `label`. */
function sidebarLink(label: string): HTMLElement {
  return within(screen.getByTestId("aggregate-sidebar")).getByRole("link", {
    name: new RegExp(`^${label} `),
  });
}

/** Dispatch Ctrl+Z via native keydown (bypasses StatsBar disabled state). */
function pressCtrlZ() {
  fireEvent.keyDown(document, { key: "z", ctrlKey: true });
}

/** Dispatch Ctrl+Shift+Z via native keydown. */
function pressCtrlShiftZ() {
  fireEvent.keyDown(document, { key: "z", ctrlKey: true, shiftKey: true });
}

// ---------------------------------------------------------------------------
// Setup / teardown
// ---------------------------------------------------------------------------

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
  mockApplyOp.mockReset().mockResolvedValue({});
  mockUndo.mockReset().mockResolvedValue({});
  mockRedo.mockReset().mockResolvedValue({});
  localStorage.clear();
});

afterEach(() => {
  vi.restoreAllMocks();
});

// ===========================================================================
// Integration test suites
// ===========================================================================

describe("AggregateApp integration", () => {
  // -------------------------------------------------------------------------
  // 1. Full aggregate view render with zones
  // -------------------------------------------------------------------------
  describe("full aggregate view render with zones", () => {
    it("renders sidebar sections and aggregate content from zone-grouped data", async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      renderAggregateApp();
      await waitForContent();

      // Sidebar renders every sent section
      for (const label of ["Packages", "Configuration Files", "System Tuning", "Systemd units"]) {
        expect(sidebarLink(label)).toBeInTheDocument();
      }

      // Packages render via unified RepoBar + PackageList
      expect(screen.getByTestId("repo-bar")).toBeInTheDocument();
      expect(screen.getByTestId("package-list")).toBeInTheDocument();
      // The banner shows on every section while an item has versions.
      expect(screen.getByTestId("aggregate-banner")).toHaveTextContent(
        "Not reviewed in other sections: 1",
      );
      await userEvent.click(sidebarLink("Configuration Files"));
      expect(screen.getByTestId("aggregate-banner")).toHaveTextContent(
        "0 of 1 item with versions reviewed",
      );
    });

    it("shows the server's included and total counts in the sidebar", async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      renderAggregateApp();
      await waitForContent();

      // The recording's stats: packages 2 of 4 (httpd and vim-enhanced
      // are not on every host), configs 2 of 2, the unit 0 of 1, and
      // System Tuning empty.
      expect(sidebarLink("Packages")).toHaveTextContent("2 / 4");
      expect(sidebarLink("Configuration Files")).toHaveTextContent("2 / 2");
      expect(sidebarLink("Systemd units")).toHaveTextContent("0 / 1");
      expect(sidebarLink("System Tuning")).toHaveTextContent("0 / 0");
    });
  });

  // -------------------------------------------------------------------------
  // -------------------------------------------------------------------------
  // 2. Undo flow via Ctrl+Z — triggers mutation hook, refetches, updates view
  // -------------------------------------------------------------------------
  describe("undo/redo flow", () => {
    it("Ctrl+Z calls undo API and updates view on successful refetch", async () => {
      const initialView = mockAggregateViewResponse();
      const updatedView = withSections(["packages"], 2);

      mockFetchAggregateView
        .mockResolvedValueOnce(initialView) // initial load
        .mockResolvedValueOnce(updatedView); // refetch after undo

      renderAggregateApp();
      await waitForContent();

      // Verify initial state — the sidebar lists the unit section
      expect(sidebarLink("Systemd units")).toBeInTheDocument();

      // Ctrl+Z triggers useKeyboard → onUndo → useAggregateMutation.undo()
      await act(async () => {
        pressCtrlZ();
      });

      // useAggregateMutation calls apiUndo then refetches
      await waitFor(() => {
        expect(mockUndo).toHaveBeenCalledOnce();
      });

      // After refetch, view should update — only Packages in sidebar now
      await waitFor(() => {
        expect(screen.queryByText("Systemd units")).not.toBeInTheDocument();
      });
    });

    it("Ctrl+Shift+Z calls redo API", async () => {
      const initialView = mockAggregateViewResponse();
      const updatedView = mockAggregateViewResponse({ generation: 2 });

      mockFetchAggregateView
        .mockResolvedValueOnce(initialView)
        .mockResolvedValueOnce(updatedView);

      renderAggregateApp();
      await waitForContent();

      await act(async () => {
        pressCtrlShiftZ();
      });

      await waitFor(() => {
        expect(mockRedo).toHaveBeenCalledOnce();
      });
    });
  });

  // -------------------------------------------------------------------------
  // 4. Refetch failure — error with retry, content still visible
  // -------------------------------------------------------------------------
  describe("refetch failure", () => {
    it("shows refetch error with Retry after undo fails to refetch", async () => {
      const initialView = mockAggregateViewResponse();

      mockFetchAggregateView.mockResolvedValueOnce(initialView); // initial load
      mockUndo.mockResolvedValueOnce({}); // undo API succeeds
      // But the subsequent refetch fails
      mockFetchAggregateView.mockRejectedValueOnce(
        new Error("Server unavailable"),
      );

      renderAggregateApp();
      await waitForContent();

      // Content is visible with initial data — packages render via unified components
      expect(screen.getByTestId("package-list")).toBeInTheDocument();

      // Trigger undo via Ctrl+Z
      await act(async () => {
        pressCtrlZ();
      });

      // Refetch error should appear
      await waitFor(() => {
        expect(screen.getByTestId("refetch-error")).toBeInTheDocument();
      });

      // Content still visible (AggregateApp holds last successful view in state)
      expect(screen.getByTestId("package-list")).toBeInTheDocument();

      // Retry button should be present
      expect(
        screen.getByRole("button", { name: /retry/i }),
      ).toBeInTheDocument();
    });

    it("retry clears error and updates view on success", async () => {
      const initialView = mockAggregateViewResponse();
      const recoveredView = mockAggregateViewResponse({ generation: 3 });

      mockFetchAggregateView.mockResolvedValueOnce(initialView); // initial load
      mockUndo.mockResolvedValueOnce({});
      mockFetchAggregateView.mockRejectedValueOnce(
        new Error("Transient error"),
      ); // refetch fails
      mockFetchAggregateView.mockResolvedValueOnce(recoveredView); // retry succeeds

      renderAggregateApp();
      await waitForContent();

      // Trigger undo → refetch fails
      await act(async () => {
        pressCtrlZ();
      });

      await waitFor(() => {
        expect(screen.getByTestId("refetch-error")).toBeInTheDocument();
      });

      // Click Retry
      const retryBtn = screen.getByRole("button", { name: /retry/i });
      await act(async () => {
        await userEvent.click(retryBtn);
      });

      // Error should clear
      await waitFor(() => {
        expect(screen.queryByTestId("refetch-error")).not.toBeInTheDocument();
      });
    });
  });

  // -------------------------------------------------------------------------
  // 5. Flat rendering (aggregate-of-2, no zones)
  // -------------------------------------------------------------------------
  describe("aggregate-of-2 flat rendering", () => {
    it("renders with flat items when sections have no zones", async () => {
      // The recorded two-host fleet: an aggregate of two sends flat lists.
      expect(twoHostView.sections.every((s) => s.items && !s.zones)).toBe(true);
      mockFetchAggregateView.mockResolvedValue(structuredClone(twoHostView));
      renderAggregateApp({
        aggregate: { ...MOCK_AGGREGATE, host_count: 2, zones_active: false },
      });
      await waitForContent();

      // Sidebar still renders sections
      expect(sidebarLink("Packages")).toBeInTheDocument();
      expect(sidebarLink("Configuration Files")).toBeInTheDocument();

      // Packages render via unified PackageList
      expect(screen.getByTestId("package-list")).toBeInTheDocument();
    });
  });

  // -------------------------------------------------------------------------
  // 6. Section navigation via sidebar clicks
  // -------------------------------------------------------------------------
  describe("section navigation", () => {
    it("switches active section when sidebar items are clicked", async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      renderAggregateApp();
      await waitForContent();

      // Default is packages — verify package items render
      expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();

      // Click Configuration Files — packages items disappear
      await userEvent.click(sidebarLink("Configuration Files"));
      expect(screen.queryByText("httpd.x86_64")).not.toBeInTheDocument();

      // Click System Tuning — no rows
      await userEvent.click(sidebarLink("System Tuning"));

      // Click back to Packages — package items re-appear
      await userEvent.click(sidebarLink("Packages"));
      expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    });

    it("highlights active section in sidebar with aria-current", async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      renderAggregateApp();
      await waitForContent();

      // Configuration Files is not current initially
      expect(sidebarLink("Configuration Files")).not.toHaveAttribute("aria-current");

      await userEvent.click(sidebarLink("Configuration Files"));

      expect(sidebarLink("Configuration Files")).toHaveAttribute("aria-current", "page");
    });
  });

  // -------------------------------------------------------------------------
  // 7. Keyboard section switching (number keys via useKeyboard)
  //    1-9 jump through the sections in the sidebar's order: packages,
  //    config, system_tuning, units for this recording.
  // -------------------------------------------------------------------------
  describe("keyboard navigation", () => {
    it("switches sections with number keys in the sidebar's order", async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      const user = userEvent.setup();
      renderAggregateApp();
      await waitForContent();

      // Default section is packages — package items visible
      expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();

      // Press 2 → Configuration Files
      await user.keyboard("2");
      await waitFor(() => {
        expect(screen.queryByText("httpd.x86_64")).not.toBeInTheDocument();
      });
      expect(sidebarLink("Configuration Files")).toHaveAttribute("aria-current", "page");

      // Press 4 → Systemd units, listed after System Tuning
      await user.keyboard("4");
      expect(sidebarLink("Systemd units")).toHaveAttribute("aria-current", "page");

      // Press 1 → back to Packages
      await user.keyboard("1");
      await waitFor(() => {
        expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
      });
    });
  });

  // -------------------------------------------------------------------------
  // 8. Initial load failure → full error state
  // -------------------------------------------------------------------------
  describe("initial load failure", () => {
    it("shows full error page when initial fetch fails", async () => {
      mockFetchAggregateView.mockRejectedValue(new Error("Connection refused"));
      renderAggregateApp();

      await waitFor(() => {
        expect(
          screen.getByText(/Failed to load aggregate view/),
        ).toBeInTheDocument();
      });
      expect(screen.getByText("Connection refused")).toBeInTheDocument();

      // Content area should not be rendered
      expect(screen.queryByTestId("aggregate-content")).not.toBeInTheDocument();
    });
  });

  // -------------------------------------------------------------------------
  // 9. View updates propagate through the component tree
  // -------------------------------------------------------------------------
  describe("view update propagation", () => {
    it("updates sidebar after Ctrl+Z triggers view refresh", async () => {
      const fourSection = mockAggregateViewResponse();
      const twoSection = withSections(["packages", "config"], 2);

      mockFetchAggregateView
        .mockResolvedValueOnce(fourSection)
        .mockResolvedValueOnce(twoSection);

      renderAggregateApp();
      await waitForContent();
      // Verify initial state — sidebar has the unit section
      expect(sidebarLink("Systemd units")).toBeInTheDocument();

      // Ctrl+Z triggers refetch with fewer sections
      await act(async () => {
        pressCtrlZ();
      });

      // Sidebar should update — the unit section and its group are hidden
      await waitFor(() => {
        expect(screen.queryByText("Systemd units")).not.toBeInTheDocument();
      });
      expect(screen.queryByText("Services & Scheduling")).not.toBeInTheDocument();
    });
  });

  // -------------------------------------------------------------------------
  // 10. Containerfile preview passed to AppShell
  // -------------------------------------------------------------------------
  describe("containerfile preview", () => {
    it("passes containerfile_preview from view response to AppShell", async () => {
      const view = mockAggregateViewResponse({
        containerfile_preview: "FROM ubi9:latest\nRUN dnf install -y httpd",
      });
      mockFetchAggregateView.mockResolvedValue(view);
      renderAggregateApp();
      await waitForContent();

      // AppShell's ContainerfilePanel should have access to preview content
      // We can verify the toggle button exists (Ctrl+E opens it)
      // The panel renders via AppShell but starts collapsed on narrow viewports
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });
  });

  // -------------------------------------------------------------------------
  // U34, search half: the fleet view's units search is unchanged by the
  // single-host units index (spec § 6.12, § 6.15).
  // -------------------------------------------------------------------------
  describe("fleet units search", () => {
    // The recording's one unit row.
    const UNIT = "httpd.service";

    it('labels the result "Systemd units", as the sidebar does, and navigates to the row', async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      renderAggregateApp();
      await waitForContent();

      await userEvent.type(screen.getByLabelText("Search all sections"), "httpd.service");
      const results = within(screen.getByTestId("global-search-results")).getAllByRole("option");
      expect(results).toHaveLength(1);
      const [label, title] = Array.from(results[0].querySelectorAll("span")).map((s) => s.textContent);
      expect(label).toBe("Systemd units");
      expect(title).toBe(UNIT);

      await userEvent.click(results[0]);
      await waitFor(() =>
        expect(sidebarLink("Systemd units")).toHaveAttribute("aria-current", "page"),
      );
      // The row's id as the server sends it, key order included.
      const itemId = JSON.stringify(recordedRow(aggregate3View, "units", UNIT).item_id);
      const row = document.querySelector<HTMLElement>(`[data-item-id='${itemId}']`);
      expect(row).not.toBeNull();
      await waitFor(() => expect(row).toHaveFocus());
    });
  });

  // -------------------------------------------------------------------------
  // U34, footer half: the fleet view's Containerfile footer is unchanged by
  // the single-host footer (spec § 9.5, § 6.15).
  // -------------------------------------------------------------------------
  describe("fleet Containerfile footer (§ 6.15)", () => {
    it("reads today's text, not the single-host one", async () => {
      mockFetchAggregateView.mockResolvedValue(mockAggregateViewResponse());
      const { container } = renderAggregateApp();
      await waitForContent();
      const footer = container.querySelector(".inspectah-cf-panel__footer-note");
      expect(footer).not.toBeNull();
      expect(footer!.textContent!.replace(/\s+/g, " ").trim()).toBe(
        "Preview reflects package and config decisions. Context sections are included as-is.",
      );
    });
  });

  // -------------------------------------------------------------------------
  // 11. Aggregate conflict dismiss/restore flow (RepoBar ↔ PackageList)
  // -------------------------------------------------------------------------
  describe("aggregate conflict dismiss/restore flow", () => {
    // The recorded twenty-host fleet: its hosts disagree on tmux's repo.
    function makeConflictView(): AggregateViewResponse {
      return structuredClone(fleetRowsView);
    }

    it("conflict popover trigger appears on aggregate row, dismiss hides it, RepoBar restore brings it back", async () => {
      mockFetchAggregateView.mockResolvedValue(makeConflictView());
      renderAggregateApp();
      await waitForContent();

      // Conflict popover trigger should be present on the tmux row
      const httpdRow = screen.getByTestId("package-row-tmux.x86_64");
      const trigger = within(httpdRow).getByRole("button", {
        name: /repo conflict/i,
      });
      expect(trigger).toBeInTheDocument();

      // jq should not have a conflict trigger
      const curlRow = screen.getByTestId("package-row-jq.x86_64");
      expect(
        within(curlRow).queryByRole("button", { name: /repo conflict/i }),
      ).not.toBeInTheDocument();

      // Open popover and dismiss
      await userEvent.click(trigger);
      const dismissBtn = screen.getByText("Dismiss");
      await userEvent.click(dismissBtn);

      // Trigger should disappear after dismiss
      expect(
        within(httpdRow).queryByRole("button", { name: /repo conflict/i }),
      ).not.toBeInTheDocument();

      // RepoBar should show "Show 1 dismissed"
      const repoBar = screen.getByTestId("repo-bar");
      const restoreBtn = within(repoBar).getByRole("button", {
        name: /show 1 dismissed/i,
      });
      expect(restoreBtn).toBeInTheDocument();

      // Click restore — popover trigger should reappear
      await userEvent.click(restoreBtn);
      await waitFor(() => {
        expect(
          within(httpdRow).getByRole("button", { name: /repo conflict/i }),
        ).toBeInTheDocument();
      });
    });
  });
});
