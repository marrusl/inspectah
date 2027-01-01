/**
 * A declined generated unit is shown on the rows that asked for it (spec
 * § 11.1, T21 refine half): the flatpak provisioning service on the
 * flatpak list.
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

const FLATPAK_TEXT =
  "Flatpak applications are not installed on first boot: the scan found a unit named " +
  "flatpak-provision.service, and the export does not replace it. Exclude that unit and its " +
  "file to use the generated one.";

const FLATPAK_DECLINE: DeclinedGeneratedView = {
  row: { row: "flatpak" },
  unit: "flatpak-provision.service",
  declined: {
    renders: "fixme",
    reason: { kind: "flatpak_unit_name_taken", unit: "flatpak-provision.service", has_row: true },
    commands: [],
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
  it("shows the reason on the flatpak list", () => {
    renderSection(
      "containers",
      emptyView({ flatpaks: [FLATPAK], declined_generated: [FLATPAK_DECLINE] }),
    );
    const note = screen.getByTestId("declined-generated-flatpak");
    expect(note).toHaveTextContent(FLATPAK_TEXT);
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
