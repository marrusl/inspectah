/**
 * A declined generated unit is shown on the rows that asked for it (spec
 * § 11.1, T21 refine half): the flatpak provisioning service on the
 * flatpak list. The text is the server's, shown as given.
 */
import { decidedRow, recordedFlatpak } from "../../test-utils/recordedRows";
import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { MainContent } from "../MainContent";
import type {
  DeclinedGeneratedView,
  FlatpakDecisionDto,
  ViewResponse,
} from "../../api/types";
import { emptyView } from "../../test-utils/emptyView";

vi.mock("../../api/client", () => ({
  ungroupGroup: vi.fn(),
  applyOp: vi.fn(),
}));

/** The text the server sends for a name collision, as the plan writes it. */
function collisionText(unit: string): string {
  return (
    `${unit} (inspectah generates this unit, and a unit collected from the ` +
    `host, ${unit}, has the name of one of its files, so the generated ` +
    "files are not written and the unit is not enabled here; to carry the " +
    "generated unit, exclude the collected unit and its file)"
  );
}

const FLATPAK_DECLINE: DeclinedGeneratedView = {
  row: { row: "flatpak" },
  unit: "flatpak-provision.service",
  declined: {
    renders: "fixme",
    reason: "GeneratedNameCollision",
    text: collisionText("flatpak-provision.service"),
  },
};

const FLATPAK: FlatpakDecisionDto = {
  ...recordedFlatpak(),
  app_id: "org.gimp.GIMP",
  remote: "flathub",
  branch: "stable",
  triage: {
    triage: { mode: "single_host", site: null },
    primary_reason: "flatpak_provisioned_on_first_boot",
    annotations: [],
  },
  ...decidedRow(true),
};

function renderSection(
  activeSection: string,
  viewData: ViewResponse,
) {
  return render(
    <MainContent
      activeSection={activeSection}
      loading={false}
      viewData={viewData}
      sections={[]}
      onViewUpdate={vi.fn()}
      onMutationError={vi.fn()}
      sectionSearchOpen={false}
      onSectionSearchClose={vi.fn()}
    />,
  );
}

describe("declined flatpak provisioning service", () => {
  it("shows the server's text on the flatpak list", () => {
    renderSection(
      "containers",
      emptyView({ flatpaks: [FLATPAK], declined_generated: [FLATPAK_DECLINE] }),
    );
    const note = screen.getByTestId("declined-generated-flatpak");
    expect(note).toHaveTextContent(collisionText("flatpak-provision.service"));
    expect(note).toHaveClass("inspectah-unit-declined--fixme");
    expect(screen.getByTestId("flatpak-item-org.gimp.GIMP")).toHaveAttribute(
      "aria-describedby",
      note.id,
    );
  });

  it("shows no note when the service is not declined", () => {
    renderSection("containers", emptyView({ flatpaks: [FLATPAK] }));
    expect(
      screen.getByTestId("flatpak-item-org.gimp.GIMP"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("declined-generated-flatpak")).toBeNull();
    expect(
      screen.getByTestId("flatpak-item-org.gimp.GIMP"),
    ).not.toHaveAttribute("aria-describedby");
  });
});
