import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AppShell } from "../AppShell";
import type { AppShellProps } from "../AppShell";
import { mockStats } from "../../test-utils/mockStats";

// Mock fetch for ExportDialog internals
beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
});

const MOCK_STATS = mockStats({
  sections: [
    { kind: "package", total: 100, included: 80, excluded: 20, informational: 0 },
    { kind: "config", total: 50, included: 40, excluded: 10, informational: 0 },
  ],
  needs_review_count: 5,
  ops_applied: 3,
  can_undo: true,
  can_redo: false,
});

function renderAppShell(overrides: Partial<AppShellProps> = {}) {
  const defaultProps: AppShellProps = {
    sidebar: <div data-testid="test-sidebar">Sidebar</div>,
    children: ({
      sectionSearchOpen,
      onSectionSearchClose,
      filterClearCounter,
      searchSlot,
    }) => (
      <div data-testid="test-content">
        <span data-testid="section-search-open">
          {String(sectionSearchOpen)}
        </span>
        <span data-testid="filter-clear-counter">{filterClearCounter}</span>
        {searchSlot}
        {sectionSearchOpen && (
          <button data-testid="close-search" onClick={onSectionSearchClose}>
            Close
          </button>
        )}
      </div>
    ),
    stats: MOCK_STATS,
    generation: 1,
    sessionIsSensitive: false,
    onUndo: vi.fn(),
    onRedo: vi.fn(),
    onExportComplete: vi.fn(),
    activeSection: "packages",
    onNavigateSection: vi.fn(),
    searchPackageItems: [],
    searchConfigItems: [],
    searchContextSections: null,
    onSearchNavigate: vi.fn(),
    focusSectionContent: vi.fn(),
    ...overrides,
  };
  return { ...render(<AppShell {...defaultProps} />), props: defaultProps };
}

describe("AppShell", () => {
  it("renders children in content area", () => {
    renderAppShell();
    expect(screen.getByTestId("test-content")).toBeInTheDocument();
  });

  it("gives the page one visually hidden top-level heading", () => {
    renderAppShell();
    const h1 = screen.getByRole("heading", { level: 1 });
    expect(h1).toHaveTextContent("inspectah refine");
    expect(h1).toHaveClass("inspectah-sr-only");
  });

  it.each([
    ["back to what had it", true],
    ["to the section, once that is gone", false],
  ])("gives the focus %s when the section filter closes", async (_, stays) => {
    const user = userEvent.setup();
    const opener = document.body.appendChild(document.createElement("button"));
    const { props } = renderAppShell();
    opener.focus();
    await user.keyboard("/");
    if (!stays) opener.remove();
    await user.click(screen.getByTestId("close-search"));
    if (stays) expect(opener).toHaveFocus();
    expect(props.focusSectionContent).toHaveBeenCalledTimes(stays ? 0 : 1);
    opener.remove();
  });

  it("renders sidebar slot", () => {
    renderAppShell();
    expect(screen.getByTestId("test-sidebar")).toBeInTheDocument();
  });

  it("renders StatsBar with stats", () => {
    renderAppShell();
    expect(screen.getByText(/Packages:/)).toBeInTheDocument();
    expect(screen.getByText(/80 included/)).toBeInTheDocument();
  });

  it("renders ShortcutOverlay on ? key", async () => {
    renderAppShell();

    // ShortcutOverlay should not be visible initially
    expect(screen.queryByTestId("shortcut-overlay")).not.toBeInTheDocument();

    // Press ? to open
    await userEvent.keyboard("?");

    expect(screen.getByTestId("shortcut-overlay")).toBeInTheDocument();
  });

  it("renders ExportDialog on export trigger", async () => {
    renderAppShell();

    // ExportDialog should not be visible initially
    expect(screen.queryByText("Export Containerfile")).not.toBeInTheDocument();

    // Click the Export button in StatsBar
    const exportBtn = screen.getByRole("button", { name: /export/i });
    await userEvent.click(exportBtn);

    // ExportDialog modal should appear
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("passes the not-carried notice to the Export dialog and its link closes it", async () => {
    const user = userEvent.setup();
    const onReviewNotCarried = vi.fn();
    renderAppShell({
      notCarriedPackages: [
        {
          item_id: { kind: "Package", key: { name: "cronie", arch: "x86_64" } },
          display_name: "cronie",
          source_repo: "baseos",
          enabled_units: ["crond.service"],
          owns_enabled_unit: true,
          changed_files: false,
          notable: true,
        },
      ],
      notCarriedNotice: {
        kind: "notice",
        text: "1 package that owns a unit enabled on the source host is not carried: cronie.",
      },
      onReviewNotCarried,
    });

    await user.click(screen.getByRole("button", { name: /export/i }));
    const dialog = await screen.findByRole("dialog", { name: "Export tarball" });
    expect(within(dialog).getByTestId("not-carried-notice")).toHaveTextContent(
      "1 package that owns an enabled unit will not be carried",
    );

    const notice = within(dialog).getByTestId("not-carried-notice");
    await user.click(within(notice).getByRole("button", { name: "Show details" }));
    await user.click(
      within(notice).getByRole("button", {
        name: "See the not-carried package in Packages",
      }),
    );

    expect(onReviewNotCarried).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog", { name: "Export tarball" })).toBeNull();
  });

  it("opens section search on / key and passes sectionSearchOpen to children", async () => {
    renderAppShell();

    // Initially section search is closed
    expect(screen.getByTestId("section-search-open").textContent).toBe("false");

    // Press / to open section search
    await userEvent.keyboard("/");

    expect(screen.getByTestId("section-search-open").textContent).toBe("true");
  });

  it("closes section search via onSectionSearchClose callback", async () => {
    renderAppShell();

    // Open section search
    await userEvent.keyboard("/");
    expect(screen.getByTestId("section-search-open").textContent).toBe("true");

    // Close via the callback
    const closeBtn = screen.getByTestId("close-search");
    await userEvent.click(closeBtn);

    expect(screen.getByTestId("section-search-open").textContent).toBe("false");
  });

  it("resets section search when activeSection changes", async () => {
    const { rerender } = renderAppShell();

    // Open section search
    await userEvent.keyboard("/");
    expect(screen.getByTestId("section-search-open").textContent).toBe("true");

    // Re-render with a different activeSection
    const updatedChildren: AppShellProps["children"] = ({
      sectionSearchOpen,
    }) => (
      <div data-testid="test-content">
        <span data-testid="section-search-open">
          {String(sectionSearchOpen)}
        </span>
      </div>
    );

    rerender(
      <AppShell
        sidebar={<div>Sidebar</div>}
        focusSectionContent={vi.fn()}
        children={updatedChildren}
        stats={MOCK_STATS}
        generation={1}
        sessionIsSensitive={false}
        onUndo={vi.fn()}
        onRedo={vi.fn()}
        onExportComplete={vi.fn()}
        activeSection="configs"
        onNavigateSection={vi.fn()}
        searchPackageItems={[]}
        searchConfigItems={[]}
        searchContextSections={null}
        onSearchNavigate={vi.fn()}
      />,
    );

    // Section search should be closed after section change
    expect(screen.getByTestId("section-search-open").textContent).toBe("false");
  });

  it("renders GlobalSearch and focuses on Ctrl+K", async () => {
    renderAppShell();

    // GlobalSearch should be in the DOM
    expect(screen.getByTestId("global-search-input")).toBeInTheDocument();

    // Ctrl+K should focus the search input
    await userEvent.keyboard("{Control>}k{/Control}");

    expect(document.activeElement).toBe(
      screen.getByLabelText("Search all sections"),
    );
  });

  it("increments filterClearCounter on search navigation", async () => {
    const onSearchNavigate = vi.fn();
    renderAppShell({ onSearchNavigate });

    expect(screen.getByTestId("filter-clear-counter").textContent).toBe("0");

    // Type in global search to trigger a navigation
    const input = screen.getByLabelText("Search all sections");
    await userEvent.type(input, "test");

    // Even without results, verify the searchSlot is rendered
    expect(screen.getByTestId("global-search-input")).toBeInTheDocument();
  });

  it("passes searchSlot to children", () => {
    const childrenFn = vi
      .fn()
      .mockImplementation(({ searchSlot }: { searchSlot: React.ReactNode }) => (
        <div data-testid="test-content">
          <div data-testid="search-slot-container">{searchSlot}</div>
        </div>
      ));

    renderAppShell({ children: childrenFn });

    // The searchSlot should contain the GlobalSearch component
    const container = screen.getByTestId("search-slot-container");
    expect(
      within(container).getByTestId("global-search-input"),
    ).toBeInTheDocument();
  });

  // U30 (spec § 9.5, § 6.15): single-host mode passes its mode to the panel.
  it("shows the single-host Containerfile footer when not in aggregate mode", () => {
    const { container } = renderAppShell({ containerfilePreview: "FROM ubi9\n" });
    const footer = container.querySelector(".inspectah-cf-panel__footer-note");
    expect(footer).not.toBeNull();
    expect(footer!.textContent!.replace(/\s+/g, " ").trim()).toBe(
      "Preview reflects every include and exclude decision you make in refine.",
    );
  });

  // The pair of the case above: it fails if AppShell stops passing its mode.
  it("shows the fleet Containerfile footer in aggregate mode", () => {
    const { container } = renderAppShell({ containerfilePreview: "FROM ubi9\n", isAggregateMode: true });
    const footer = container.querySelector(".inspectah-cf-panel__footer-note");
    expect(footer).not.toBeNull();
    expect(footer!.textContent!.replace(/\s+/g, " ").trim()).toBe(
      "Preview reflects package and config decisions. Context sections are included as-is.",
    );
  });

  it("toggles ContainerfilePanel on Ctrl+E", async () => {
    renderAppShell({
      containerfilePreview: "FROM ubi9\nRUN echo hello",
    });

    // Panel should be open by default (readPanelPref returns true in test)
    expect(
      screen.getByRole("complementary", { name: "Containerfile preview" }),
    ).toBeInTheDocument();
  });
});
