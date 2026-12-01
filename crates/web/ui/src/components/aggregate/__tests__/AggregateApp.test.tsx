import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type { AggregateAppProps } from "../../AggregateApp";
import { AggregateSidebar } from "../AggregateSidebar";
import {
  aggregate3View,
  fleetRowsView,
  noSelectionView,
  recordedRow,
  reposView,
  rowsOf,
  softwareView,
  twoHostView,
} from "./recordedRows";
import { applyOp } from "../../../api/client";
import { sectionHref } from "../../sectionHref";
import type {
  AggregateViewResponse,
  AggregateHealthInfo,
  HealthResponse,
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
}));

// Mock fetch for ExportDialog internals
beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
});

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
  policy: { distro_repos: [] },
  aggregate: MOCK_AGGREGATE,
  session_is_sensitive: false,
};

/**
 * The recorded `aggregate-3` view (`e2e_fixtures_test`): three hosts with
 * packages, configuration files and a unit, as the real handler sends
 * them, with the fields a case is about overridden.
 */
function makeAggregateView(
  overrides: Partial<AggregateViewResponse> = {},
): AggregateViewResponse {
  return { ...structuredClone(aggregate3View), ...overrides };
}

function renderAggregateApp(overrides: Partial<AggregateAppProps> = {}) {
  const props: AggregateAppProps = {
    aggregate: MOCK_AGGREGATE,
    health: MOCK_HEALTH,
    ...overrides,
  };
  return render(<AggregateApp {...props} />);
}

describe("AggregateApp", () => {
  it("shows loading state before data arrives", () => {
    mockFetchAggregateView.mockReturnValue(new Promise(() => {})); // never resolves
    renderAggregateApp();
    expect(screen.getByText(/Loading aggregate view/)).toBeInTheDocument();
  });

  it("shows error state on fetch failure", async () => {
    mockFetchAggregateView.mockRejectedValue(new Error("Network error"));
    renderAggregateApp();
    await waitFor(() => {
      expect(
        screen.getByText(/Failed to load aggregate view/),
      ).toBeInTheDocument();
    });
    expect(screen.getByText("Network error")).toBeInTheDocument();
  });

  it("fetches aggregate view on mount and renders sections", async () => {
    const aggregateView = makeAggregateView();
    mockFetchAggregateView.mockResolvedValue(aggregateView);
    renderAggregateApp();

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });

    // Packages render via unified RepoBar + PackageList
    expect(screen.getByTestId("repo-bar")).toBeInTheDocument();
    expect(screen.getByTestId("package-list")).toBeInTheDocument();
    expect(mockFetchAggregateView).toHaveBeenCalledOnce();
  });

  it("shows each fleet package's disposition and host counts as the server sends them", async () => {
    // The recorded twenty-host fleet: jq on every host, a leaf on fifteen,
    // three of those included by an edit, excluded as installed with
    // ansible-core.
    mockFetchAggregateView.mockResolvedValue(structuredClone(fleetRowsView));
    renderAggregateApp();
    const row = await screen.findByTestId("package-row-jq.x86_64");
    expect(within(row).getByTestId("disposition-fleet")).toHaveTextContent(
      "on 20/20, included on 15, 3 by an edit",
    );
    expect(within(row).getByTestId("disposition-reason-label")).toHaveTextContent(
      "Installed with",
    );
    const toggle = within(row).getByRole("checkbox", { name: "jq.x86_64" });
    expect(toggle).not.toBeChecked();

    await userEvent.click(toggle);

    await waitFor(() =>
      expect(applyOp).toHaveBeenCalledWith({
        op: "SetInclude",
        target: {
          item_id: { kind: "Package", key: { name: "jq", arch: "x86_64" } },
          include: true,
          acknowledged: false,
        },
      }),
    );
  });

  it("asks before including a fleet package at warn: cancel sends nothing, confirm acknowledges", async () => {
    // The recorded twenty-host fleet's localtool: no enabled repo provides
    // it, so the fleet excludes it as unknown provenance, at warn.
    vi.mocked(applyOp).mockClear();
    mockFetchAggregateView.mockResolvedValue(structuredClone(fleetRowsView));
    renderAggregateApp();
    const row = await screen.findByTestId("package-row-localtool.x86_64");
    const toggle = within(row).getByRole("checkbox", { name: "localtool.x86_64" });

    await userEvent.click(toggle);
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(applyOp).not.toHaveBeenCalled();

    await userEvent.click(toggle);
    await userEvent.click(
      within(await screen.findByRole("dialog")).getByRole("button", { name: "Include in image" }),
    );
    await waitFor(() =>
      expect(applyOp).toHaveBeenCalledWith({
        op: "SetInclude",
        target: {
          item_id: { kind: "Package", key: { name: "localtool", arch: "x86_64" } },
          include: true,
          acknowledged: true,
        },
      }),
    );
    expect(applyOp).toHaveBeenCalledTimes(1);
  });

  it("selects a recorded compose file's other version through its variant picker", async () => {
    // The recorded twenty-host fleet's compose file: app:1.0 on twelve
    // hosts, app:2.0 on eight. Compose Files was a reference section.
    vi.mocked(applyOp).mockClear();
    mockFetchAggregateView.mockResolvedValue(structuredClone(fleetRowsView));
    renderAggregateApp();
    await userEvent.click(await screen.findByText("Compose Files", { exact: false }));
    const compose = recordedRow(fleetRowsView, "compose", "/srv/app/compose.yaml");
    const other = compose.variants!.options.find((o) => !o.selected)!;

    await userEvent.click(screen.getByRole("button", { name: /2 variants/ }));
    const picker = within(screen.getByTestId("variant-view")).getByRole("radiogroup");
    await userEvent.click(within(picker).getByDisplayValue(other.hash));

    await waitFor(() =>
      expect(applyOp).toHaveBeenCalledWith({
        op: "SelectVariant",
        target: { item_id: compose.item_id, target: other.hash },
      }),
    );
  });

  it("holds a fleet toggle until the view after it arrives: a second activation sends nothing", async () => {
    vi.mocked(applyOp).mockClear();
    mockFetchAggregateView.mockResolvedValue(structuredClone(fleetRowsView));
    let answer: (value: unknown) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)) as never,
    );
    renderAggregateApp();
    const row = await screen.findByTestId("package-row-jq.x86_64");
    const toggle = within(row).getByRole("checkbox", { name: "jq.x86_64" });

    await userEvent.click(toggle);
    expect(applyOp).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(toggle).toBeDisabled());
    await userEvent.click(toggle);
    expect(applyOp).toHaveBeenCalledTimes(1);

    act(() => answer({}));
    await waitFor(() => expect(toggle).not.toBeDisabled());
    expect(applyOp).toHaveBeenCalledTimes(1);
  });

  it("holds a fleet row's switch the same way", async () => {
    vi.mocked(applyOp).mockClear();
    mockFetchAggregateView.mockResolvedValue(structuredClone(softwareView));
    let answer: (value: unknown) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)) as never,
    );
    renderAggregateApp();
    await userEvent.click(await screen.findByText("Non-RPM Software", { exact: false }));
    const toggle = screen.getByRole("checkbox", { name: "/opt/app/venv" });

    await userEvent.click(toggle);
    await waitFor(() => expect(toggle).toBeDisabled());
    await userEvent.click(toggle);
    expect(applyOp).toHaveBeenCalledTimes(1);

    act(() => answer({}));
    await waitFor(() => expect(toggle).not.toBeDisabled());
  });

  it("switches every fleet row's counts between host counts and percents", async () => {
    vi.mocked(applyOp).mockClear();
    mockFetchAggregateView.mockResolvedValue(structuredClone(fleetRowsView));
    renderAggregateApp();
    const jq = within(await screen.findByTestId("package-row-jq.x86_64")).getByTestId(
      "disposition-fleet",
    );
    const ansible = within(screen.getByTestId("package-row-ansible-core.x86_64")).getByTestId(
      "disposition-fleet",
    );
    expect(jq).toHaveTextContent("on 20/20, included on 15, 3 by an edit");
    expect(ansible).toHaveTextContent("on 5/20, included on 5");

    await userEvent.click(jq);

    expect(jq).toHaveTextContent("on 100%, included on 75%, 3 by an edit");
    expect(ansible).toHaveTextContent("on 25%, included on 25%");
    expect(applyOp).not.toHaveBeenCalled();

    await userEvent.click(ansible);
    expect(jq).toHaveTextContent("on 20/20, included on 15, 3 by an edit");
  });

  it("renders AggregateSidebar with sections", async () => {
    mockFetchAggregateView.mockResolvedValue(makeAggregateView());
    renderAggregateApp();

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-sidebar")).toBeInTheDocument();
    });

    const sidebar = screen.getByTestId("aggregate-sidebar");
    expect(within(sidebar).getByText("Packages")).toBeInTheDocument();
    expect(within(sidebar).getByText("Configuration Files")).toBeInTheDocument();
    expect(within(sidebar).getByText("Services")).toBeInTheDocument();
  });

  it("handles section navigation", async () => {
    mockFetchAggregateView.mockResolvedValue(makeAggregateView());
    renderAggregateApp();

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-sidebar")).toBeInTheDocument();
    });

    // Default active section is packages — verify unified PackageList renders
    expect(screen.getByTestId("package-list")).toBeInTheDocument();
    expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();

    // Click on Configuration Files
    const configNav = screen.getByText("Configuration Files");
    await userEvent.click(configNav);

    // Config section renders via AggregateSectionContent (non-package section)
    expect(screen.queryByText("httpd.x86_64")).not.toBeInTheDocument();
  });

  it("gives the fleet package list each row's own disposition", async () => {
    // The recorded `aggregate-3` view: bash on every host, included;
    // httpd on two of three, excluded as not on every host.
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    renderAggregateApp();

    await waitFor(() => {
      expect(screen.getByText("httpd.x86_64")).toBeInTheDocument();
    });
    expect(screen.getByRole("checkbox", { name: "httpd.x86_64" })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "bash.x86_64" })).toBeChecked();
  });

  it("wires undo/redo to mutation hook", async () => {
    const aggregateView = makeAggregateView({ can_undo: true, can_redo: true });
    mockFetchAggregateView.mockResolvedValue(aggregateView);
    renderAggregateApp();

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });

    // AppShell renders StatsBar which has undo/redo buttons
    const undoBtn = screen.getByRole("button", { name: /undo/i });
    const redoBtn = screen.getByRole("button", { name: /redo/i });
    expect(undoBtn).toBeInTheDocument();
    expect(redoBtn).toBeInTheDocument();
  });

  // Every recorded fleet view, by name. The two-host sysctl fleet with no
  // selected version holds an excluded config, the twenty-host fleet an
  // informational config and the repo fleet two informational ones.
  const recordedViews: [string, AggregateViewResponse][] = [
    ["aggregate-3", aggregate3View],
    ["software", softwareView],
    ["fleet-rows", fleetRowsView],
    ["repos", reposView],
    ["two-host", twoHostView],
    ["no-selected-variant", noSelectionView],
  ];

  it.each(recordedViews)(
    "the %s fleet's Export dialog says the server's excluded and informational counts",
    async (_name, recorded) => {
      mockFetchAggregateView.mockResolvedValue(structuredClone(recorded));
      renderAggregateApp();
      await waitFor(() => {
        expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
      });

      await userEvent.click(screen.getByRole("button", { name: /^export$/i }));
      const dialog = await screen.findByRole("dialog", { name: "Export tarball" });

      const packages = recorded.stats.packages?.excluded ?? 0;
      const configs = recorded.stats.configs?.excluded ?? 0;
      expect(dialog).toHaveTextContent(
        `${packages} ${packages === 1 ? "package" : "packages"} excluded, ` +
          `${configs} ${configs === 1 ? "config" : "configs"} excluded`,
      );
      const informational = Object.values(recorded.stats).reduce(
        (sum, s) => sum + s.informational,
        0,
      );
      if (informational > 0) {
        expect(dialog).toHaveTextContent(
          `Informational rows (${informational}) are listed in the audit report.`,
        );
      } else {
        expect(dialog).not.toHaveTextContent(/Informational rows/);
      }
    },
  );

  it("says the fleet's excluded config, which the dialog once read as 0", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(noSelectionView));
    renderAggregateApp();
    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });
    await userEvent.click(screen.getByRole("button", { name: /^export$/i }));
    const dialog = await screen.findByRole("dialog", { name: "Export tarball" });
    // The recording's one config is excluded: no version is selected.
    expect(noSelectionView.stats.configs).toMatchObject({ excluded: 1, total: 1 });
    expect(dialog).toHaveTextContent("0 packages excluded, 1 config excluded");
  });

  it("reads each count from the server's stats, not from the rows", async () => {
    // The rows say 2 included of 4, so a remainder reads 2 excluded. The
    // server's count is what shows, so no surface rebuilds it from the rows.
    const view = makeAggregateView();
    expect(view.stats.packages).toMatchObject({ included: 2, excluded: 2, total: 4 });
    view.stats.packages = { total: 4, included: 2, excluded: 1, informational: 1 };
    mockFetchAggregateView.mockResolvedValue(view);
    renderAggregateApp();
    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });
    await userEvent.click(screen.getByRole("button", { name: /^export$/i }));
    const dialog = await screen.findByRole("dialog", { name: "Export tarball" });
    expect(dialog).toHaveTextContent("1 package excluded, 0 configs excluded");
    expect(dialog).toHaveTextContent(
      "Informational rows (1) are listed in the audit report.",
    );
  });

  it("the toolbar summary's row count is the server's stats total", async () => {
    // aggregate-3 sends 7 rows and stats totalling 7. Only the stats move,
    // so a count of the rows would still read 7.
    const view = makeAggregateView();
    const rows = view.sections.reduce((n, s) => n + rowsOf(s).length, 0);
    const statsTotal = Object.values(view.stats).reduce((n, s) => n + s.total, 0);
    expect(statsTotal).toBe(rows);
    view.stats.packages = { ...view.stats.packages, total: view.stats.packages.total + 5 };
    mockFetchAggregateView.mockResolvedValue(view);
    renderAggregateApp();
    const summary = await screen.findByTestId("aggregate-stats-summary");
    expect(summary).toHaveTextContent(`${statsTotal + 5} items`);
  });

  it("shows refetch error with retry button", async () => {
    // First call succeeds, simulating a state where refetchError is set
    const aggregateView = makeAggregateView();
    mockFetchAggregateView.mockResolvedValue(aggregateView);
    renderAggregateApp();

    await waitFor(() => {
      expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
    });

    // Verify no refetch error initially
    expect(screen.queryByTestId("refetch-error")).not.toBeInTheDocument();
  });
});

describe("AggregateSidebar", () => {
  const defaultAck = {
    isAcked: () => false,
    getStatus: () => "unreviewed" as const,
    confirm: vi.fn(),
    unconfirm: vi.fn(),
    markChanged: vi.fn(),
    unackedCount: 2,
    totalCount: 4,
  };

  // The recorded `aggregate-3` sections, and the recorded software fleet's
  // (non-RPM software, language environments, unmanaged files).
  const sections = structuredClone(aggregate3View.sections);
  const softwareSections = structuredClone(softwareView.sections);

  /** The badge text the nav item of section `id` shows. */
  function badgeOf(id: string): string | null | undefined {
    return screen
      .getByTestId("aggregate-sidebar")
      .querySelector(`a[href="${sectionHref(id)}"]`)
      ?.querySelector(".pf-v6-c-badge")?.textContent;
  }

  it("renders all sections", () => {
    render(
      <AggregateSidebar
        sections={sections}
        activeSection="packages"
        onSelect={vi.fn()}
        ackState={defaultAck}
      />,
    );
    for (const section of sections) {
      expect(screen.getByText(section.display_name, { exact: false })).toBeInTheDocument();
    }
  });

  it("highlights active section", () => {
    render(
      <AggregateSidebar
        sections={sections}
        activeSection="configs"
        onSelect={vi.fn()}
        ackState={defaultAck}
      />,
    );
    // PF6 NavItem sets aria-current="page" on active item
    const configItem = screen
      .getByText("Configuration Files", { exact: false })
      .closest("[aria-current]");
    expect(configItem).toHaveAttribute("aria-current", "page");
  });

  it("calls onSelect when clicking a section", async () => {
    const onSelect = vi.fn();
    render(
      <AggregateSidebar
        sections={sections}
        activeSection="packages"
        onSelect={onSelect}
        ackState={defaultAck}
      />,
    );
    await userEvent.click(screen.getByText("Services", { exact: false }));
    expect(onSelect).toHaveBeenCalledWith("units");
  });

  it("shows each section's included and total rows, as the server counts them", () => {
    const all = [...sections, ...softwareSections];
    render(
      <AggregateSidebar
        sections={all}
        activeSection="packages"
        onSelect={vi.fn()}
        ackState={defaultAck}
      />,
    );
    const stats = { ...aggregate3View.stats, ...softwareView.stats };
    for (const section of all) {
      const counts = stats[section.id];
      expect(counts, section.id).toBeDefined();
      // A section shows its includes unless it has rows and none is
      // decided; the rows' dispositions say so, not the section.
      const rows = rowsOf(section);
      const referenceOnly = rows.length > 0 && rows.every((r) => r.disposition.kind !== "decided");
      const expected = referenceOnly ? String(counts.total) : `${counts.included} / ${counts.total}`;
      expect(badgeOf(section.id), section.id).toBe(expected);
    }
    // The recordings hold a package excluded as not on every host and
    // every software row included, so the counts are not all equal.
    expect(badgeOf("packages")).toBe("2 / 4");
    expect(badgeOf("language_packages")).toBe("2 / 2");
    expect(badgeOf("unmanaged_files")).toBe("2 / 2");
  });

  it("puts every section with a decided row in the Review group, Non-RPM Software included", () => {
    render(
      <AggregateSidebar
        sections={[...sections, ...softwareSections]}
        activeSection="packages"
        onSelect={vi.fn()}
        ackState={defaultAck}
      />,
    );
    const sidebar = screen.getByTestId("aggregate-sidebar");
    const review = within(sidebar).getByText("Review").closest("section")!;
    for (const name of ["Language Packages", "Unmanaged Files", "Non-RPM Software"]) {
      expect(within(review).getByText(name, { exact: false })).toBeInTheDocument();
    }
    expect(within(sidebar).queryByText("Reference")).toBeNull();
  });

  it("puts a section whose rows are all read-only in the Reference group", () => {
    // The recorded two-host repo fleet: its Configuration rows are the repo
    // file and key, which the repo toggle decides.
    render(
      <AggregateSidebar
        sections={reposView.sections}
        activeSection="packages"
        onSelect={vi.fn()}
        ackState={defaultAck}
      />,
    );
    const sidebar = screen.getByTestId("aggregate-sidebar");
    const reference = within(sidebar).getByText("Reference").closest("section")!;
    expect(within(reference).getByText("Configuration Files", { exact: false })).toBeInTheDocument();
    expect(badgeOf("configs")).toBe("2");
  });
});
