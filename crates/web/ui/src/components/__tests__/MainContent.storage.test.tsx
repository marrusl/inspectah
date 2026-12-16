/**
 * The two Storage sections (storage mounts spec § 3 to § 5), rendered from
 * the sections the real router sends for the recorded `mounts` and
 * `row-families` sessions.
 */
import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { MainContent } from "../MainContent";
import type { ReferenceSection } from "../../api/types";
import { emptyView } from "../../test-utils/emptyView";
import { recordedSections } from "../../__tests__/fixtures/recorded";
import { STORAGE_INTRO } from "../../catalog/sectionText";

vi.mock("../../api/client", () => ({
  ungroupGroup: vi.fn(),
  applyOp: vi.fn(),
}));

function renderSection(activeSection: string, sections: ReferenceSection[]) {
  render(
    <MainContent
      activeSection={activeSection}
      loading={false}
      viewData={emptyView()}
      sections={sections}
      onViewUpdate={vi.fn()}
      onMutationError={vi.fn()}
      sectionSearchOpen={false}
      onSectionSearchClose={vi.fn()}
    />,
  );
}

describe("MainContent Storage sections", () => {
  it("shows Mount points with its intro line and a focusable heading", () => {
    renderSection("storage", recordedSections("mounts"));
    const heading = screen.getByRole("heading", { level: 2, name: "Mount points" });
    expect(heading).toHaveAttribute("tabindex", "-1");
    const intro = screen.getByText(STORAGE_INTRO);
    // The intro sits between the heading and the first group.
    const firstGroup = screen.getByRole("heading", { level: 3, name: "fstab entries" });
    expect(
      heading.compareDocumentPosition(intro) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      intro.compareDocumentPosition(firstGroup) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("shows no intro line when Mount points has no rows", () => {
    renderSection("storage", [
      { id: "storage", display_name: "Storage", items: [], empty_reason: "zero_drift" },
    ]);
    expect(screen.getByRole("heading", { level: 2, name: "Mount points" })).toBeInTheDocument();
    expect(screen.queryByText(STORAGE_INTRO)).not.toBeInTheDocument();
    expect(screen.getByText("No mounts recorded")).toBeInTheDocument();
  });

  it("shows /var directories with a focusable heading and no intro", () => {
    renderSection("var_directories", recordedSections("row-families"));
    const heading = screen.getByRole("heading", { level: 2, name: "/var directories" });
    expect(heading).toHaveAttribute("tabindex", "-1");
    expect(screen.queryByText(STORAGE_INTRO)).not.toBeInTheDocument();
    expect(screen.getByTestId("context-item-/var/lib/appone")).toBeInTheDocument();
  });

  it("gives /var directories its own empty state", () => {
    renderSection("var_directories", recordedSections("mounts"));
    expect(screen.getByText("No /var directories recorded")).toBeInTheDocument();
    expect(screen.getByText("No /var directory records in this snapshot.")).toBeInTheDocument();
  });

  it("leaves other context headings out of the tab order", () => {
    renderSection("network", [{ id: "network", display_name: "Network", items: [] }]);
    expect(screen.getByRole("heading", { level: 2, name: "Network" })).not.toHaveAttribute(
      "tabindex",
    );
  });
});
