/**
 * A locked units row names its lock reason in the catalog's words, never
 * by its wire key (spec § 9.3, § 6.6 item 13; convergence spec § 3.5). U28.
 */
import { decidedRow, lockedRow } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import { ServiceSectionWithGuard as ServiceSection } from "../../test-utils/withPendingGuard";
import type { DropInDecisionDto, ServiceDecisionDto, TriageTag } from "../../api/types";
import type { UnitFields } from "../unitOutcome";
import { loadUnitFields } from "../../__tests__/fixtures/systemd-units/load";
import { recordedView } from "../../__tests__/fixtures/recorded";
import { catalogSentence } from "../../catalog/catalog";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
});
afterEach(() => {
  vi.restoreAllMocks();
});

/** The planted row's lock reason, as sent, and its catalog label. */
const REASON = "incompatible_service";
const LABEL = "Incompatible service";

const TRIAGE: TriageTag = {
  triage: { mode: "single_host", site: null },
  primary_reason: "service_non_default_state",
  annotations: [],
};

function makeUnit(overrides: Partial<ServiceDecisionDto> = {}): ServiceDecisionDto {
  return {
    unit: "held.service",
    kind: "service",
    fragment: "vendor",
    triage: TRIAGE,
    ...lockedRow(),
    current_state: "enabled",
    required_config: [],
    data_paths: [],
    ...overrides,
  };
}

function makeDropin(overrides: Partial<DropInDecisionDto> = {}): DropInDecisionDto {
  return {
    unit: "httpd.service",
    path: "/etc/systemd/system/httpd.service.d/held.conf",
    triage: TRIAGE,
    ...lockedRow(),
    kind: "service",
    config_paths: [overrides.path ?? "/etc/systemd/system/httpd.service.d/held.conf"],
    ...overrides,
  };
}

const EMPTY: UnitFields = {
  unit_states: [],
  unit_dropins: [],
  default_target: undefined,
  mount_findings: [],
  manual_links: [],
  undetermined_installs: [],
};

function renderUnits(fields: UnitFields) {
  return render(
    <ServiceSection
      services={fields.unit_states}
      dropins={fields.unit_dropins}
      mountFindings={fields.mount_findings}
      manualLinks={fields.manual_links}
      undeterminedInstalls={fields.undetermined_installs}
      defaultTarget={fields.default_target}
      onViewUpdate={vi.fn()}
      onMutationError={vi.fn()}
    />,
  );
}

describe("U28: a locked row's label (§ 9.3)", () => {
  it("names the incompatible-service lock in words on packagekit.service, and never prints the key", () => {
    const planted = loadUnitFields("planted");
    const packagekit = planted.unit_states.find((r) => r.unit === "packagekit.service");
    // Presence first: the planted row is locked with the reason.
    expect(packagekit?.disposition).toEqual({ kind: "locked", reason: { kind: REASON } });

    const { container } = renderUnits(planted);
    expect(screen.getByTestId("locked-badge-service-packagekit.service")).toHaveTextContent(
      new RegExp(`^${LABEL}$`),
    );
    const checkbox = within(screen.getByTestId("service-item-packagekit.service")).getByRole("checkbox");
    expect(checkbox).toHaveAccessibleName(`packagekit.service (locked: ${LABEL})`);
    expect(container.innerHTML).not.toContain(REASON);
  });

  it("renders the recorded row-families units: the lock in words and the full shadow's sentence", () => {
    // The units fields as the real router sends them (`row-families`,
    // recorded by `system_tuning_fixtures_test.rs`).
    const view = recordedView("row-families");
    const shadow = view.unit_dropins.find((d) => d.shadow_type === "full_shadow")!;
    expect(shadow.advisories).toEqual([{ key: "full_shadow" }]);
    renderUnits({
      unit_states: view.unit_states,
      unit_dropins: view.unit_dropins,
      default_target: view.default_target ?? undefined,
      mount_findings: view.mount_findings,
      manual_links: view.manual_links,
      undetermined_installs: view.undetermined_installs,
    });
    expect(screen.getByTestId("locked-badge-service-kdump.service")).toHaveTextContent(
      new RegExp(`^${LABEL}$`),
    );
    expect(screen.queryByTestId("locked-badge-service-httpd.service")).toBeNull();
    expect(screen.getByTestId(`shadow-rationale-dropin-${shadow.path}`)).toHaveTextContent(
      catalogSentence({ key: "full_shadow" }),
    );
  });

  it("shows a locked drop-in's reason in words", () => {
    const dropin = makeDropin(lockedRow());
    renderUnits({ ...EMPTY, unit_dropins: [dropin] });
    expect(screen.getByTestId(`locked-badge-dropin-${dropin.path}`)).toHaveTextContent(
      new RegExp(`^${LABEL}$`),
    );
    expect(within(screen.getByTestId(`dropin-item-${dropin.path}`)).getByRole("checkbox")).toHaveAccessibleName(
      `${dropin.path} (locked: ${LABEL})`,
    );
  });

  it("shows LOCKED on a drop-in locked only through its parent", () => {
    const parent = makeUnit({ unit: "httpd.service" });
    const dropin = makeDropin(decidedRow(true));
    renderUnits({ ...EMPTY, unit_states: [parent], unit_dropins: [dropin] });
    expect(screen.getByTestId(`locked-badge-dropin-${dropin.path}`)).toHaveTextContent(/^LOCKED$/);
  });
});

/**
 * Dimmed rows keep a full-strength focus outline (WCAG 1.4.11; rows are
 * keyboard stops, § 6.13): the row element carries no opacity, and the
 * dimming sits on its toggle and name cells only, so the outline and the
 * status badges stay at full strength.
 */
describe("a dimmed row keeps its outline and badges at full strength", () => {
  const DIMMED = "inspectah-unit-dimmed";

  function expectDimmedCells(row: HTMLElement) {
    expect(row.style.opacity).toBe("");
    expect(row).not.toHaveClass(DIMMED);
    const main = row.querySelector(":scope > .inspectah-decision-row__main")!;
    expect(main.querySelector(":scope > .inspectah-decision-row__toggle")).toHaveClass(DIMMED);
    expect(main.querySelector(":scope > .inspectah-decision-row__name")).toHaveClass(DIMMED);
    for (const badge of Array.from(main.querySelectorAll(":scope > .inspectah-decision-row__badge"))) {
      expect(badge).not.toHaveClass(DIMMED);
    }
    expect(row.querySelectorAll(`.${DIMMED}`)).toHaveLength(2);
  }

  it("dims a locked unit row's toggle and name cells, not the row", () => {
    const planted = loadUnitFields("planted");
    renderUnits(planted);
    expectDimmedCells(screen.getByTestId("service-item-packagekit.service"));
  });

  it("dims the toggle and name cells of a drop-in under an excluded parent, not the row", () => {
    const parent = makeUnit({ unit: "httpd.service", ...decidedRow(false) });
    const dropin = makeDropin(decidedRow(true));
    renderUnits({ ...EMPTY, unit_states: [parent], unit_dropins: [dropin] });
    const row = screen.getByTestId(`dropin-item-${dropin.path}`);
    expect(within(row).getByText("Unit excluded")).toBeInTheDocument();
    expectDimmedCells(row);
  });

  it("dims a locked drop-in and a locked default target the same way", () => {
    const dropin = makeDropin();
    renderUnits({
      ...EMPTY,
      unit_dropins: [dropin],
      default_target: { target: "graphical.target", ...lockedRow(), declined: null },
    });
    expectDimmedCells(screen.getByTestId(`dropin-item-${dropin.path}`));
    expectDimmedCells(screen.getByTestId("default-target"));
  });

  it("dims nothing on a row that is neither locked nor under an excluded parent", () => {
    const parent = makeUnit({ unit: "httpd.service", ...decidedRow(true) });
    const dropin = makeDropin(decidedRow(true));
    renderUnits({ ...EMPTY, unit_states: [parent], unit_dropins: [dropin] });
    for (const id of ["service-item-httpd.service", `dropin-item-${dropin.path}`]) {
      const row = screen.getByTestId(id);
      expect(row.style.opacity).toBe("");
      expect(row.querySelectorAll(".inspectah-unit-dimmed")).toHaveLength(0);
    }
  });
});
