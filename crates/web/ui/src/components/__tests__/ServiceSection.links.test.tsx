import { decidedRow, lockedRow, recordedDefaultTarget, recordedDropIn, recordedUnit } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
// Rendered with a real pending guard, as its owner supplies one in the app.
import { ServiceSectionWithGuard as ServiceSection } from "../../test-utils/withPendingGuard";
import type {
  DefaultTargetView,
  DropInDecisionDto,
  FindingNoteView,
  ManualLinkView,
  MountFindingDto,
  ServiceDecisionDto,
  TriageTag,
  UndeterminedInstallView,
} from "../../api/types";
import { emptyView } from "../../test-utils/emptyView";

// Hand-made links, `UndeterminedInstall` records, `Also=` members and the
// default target in the units list (spec § 11.1). Each row's
// note is the catalog's sentence for the server's reason, then its commands.

const mockFetch = vi.fn();
beforeEach(() => {
  mockFetch.mockReset();
  vi.stubGlobal("fetch", mockFetch);
});
afterEach(() => {
  vi.restoreAllMocks();
});

const TRIAGE: TriageTag = {
  triage: { mode: "single_host", site: null },
  primary_reason: "service_non_default_state",
  annotations: [],
};

function makeUnit(overrides: Partial<ServiceDecisionDto> = {}): ServiceDecisionDto {
  return {
    ...recordedUnit(),
    unit: "httpd.service",
    triage: TRIAGE,
    ...decidedRow(true),
    ...overrides,
  };
}

function makeDropin(overrides: Partial<DropInDecisionDto> = {}): DropInDecisionDto {
  return {
    ...recordedDropIn(),
    unit: "app.service",
    path: "/etc/systemd/system/app.service.d/10-install.conf",
    triage: TRIAGE,
    ...decidedRow(true),
    config_paths: [overrides.path ?? "/etc/systemd/system/app.service.d/10-install.conf"],
    ...overrides,
  };
}

const STATIC_NOTE: FindingNoteView = {
  reason: { kind: "link_not_in_image", cause: "static_unit" },
  commands: ["RUN systemctl add-wants -- multi-user.target backup.service"],
};
const STATIC_TEXT =
  "This link is not in the image: the unit has no install settings that would make it. To add it:" +
  STATIC_NOTE.commands[0];

const ALSO_NOTE: FindingNoteView = {
  reason: { kind: "paired_only_by_package", parent: "app.service" },
  commands: ["systemctl is-enabled -- helper.service"],
};
const ALSO_TEXT =
  "This unit may be enabled in the image: the package pairs it with app.service, and this host's " +
  "own files do not. Compare its links under /etc/systemd/system and its state on the host and in " +
  "the image. To see its state:" +
  ALSO_NOTE.commands[0];

const ADD = "/etc/systemd/system/app.service.d/20-add.conf";
const RESET = "/etc/systemd/system/app.service.d/10-reset.conf";

function leftOutNote(path: string): FindingNoteView {
  return { reason: { kind: "link_file_not_in_export", path, include: "on_this_page" }, commands: [] };
}
function leftOutText(path: string): string {
  return `The image may have different links here than the source host: ${path} is not in the export. Include that file.`;
}

function makeLink(overrides: Partial<ManualLinkView> = {}): ManualLinkView {
  return {
    relation: "wants",
    parent: "multi-user.target",
    unit: "backup.service",
    cause: "static_unit",
    note: STATIC_NOTE,
    ...overrides,
  };
}

const NEED_DROP_IN = "/etc/systemd/system/need.service.d/10-reset.conf";
const UNDETERMINED_NOTE: FindingNoteView = {
  reason: { kind: "install_settings_unknown", trouble: "upheld_by" },
  warnings: [{ kind: "also_not_listed" }],
  commands: ["RUN systemctl enable -- need.service"],
};
const UNDETERMINED_TEXT =
  "The image may have different links for this unit: its install settings use UpheldBy=, which " +
  "inspectah does not carry. If the source host has it enabled, add this line. Then compare its " +
  "state and its links under /etc/systemd/system on the host and in the image:" +
  "Note: the enable command also enables any units its Also= setting names, and inspectah could " +
  "not list them. Read the unit's files first." +
  UNDETERMINED_NOTE.commands[0];

function makeUndetermined(
  overrides: Partial<UndeterminedInstallView> = {},
): UndeterminedInstallView {
  return {
    unit: "need.service",
    reason: "upheld_by",
    install_files: [NEED_DROP_IN],
    note: UNDETERMINED_NOTE,
    ...overrides,
  };
}

function makeTarget(overrides: Partial<DefaultTargetView> = {}): DefaultTargetView {
  return {
    ...recordedDefaultTarget(),
    target: "graphical.target",
    ...decidedRow(true),
    declined: null,
    ...overrides,
  };
}

const baseProps = {
  services: [] as ServiceDecisionDto[],
  dropins: [] as DropInDecisionDto[],
  mountFindings: [] as MountFindingDto[],
  manualLinks: [] as ManualLinkView[],
  undeterminedInstalls: [] as UndeterminedInstallView[],
  defaultTarget: undefined as DefaultTargetView | undefined,
  onViewUpdate: vi.fn(),
  onMutationError: vi.fn(),
};

/** The ids an element's `aria-describedby` names, each resolved to text. */
function describedBy(el: HTMLElement): string[] {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => {
    const target = document.getElementById(id);
    expect(target, `aria-describedby names a missing id ${id}`).not.toBeNull();
    return target!.textContent ?? "";
  });
}

function linkRow(link: ManualLinkView): HTMLElement {
  const identity = JSON.stringify([link.relation, link.parent, link.unit]);
  return screen.getByTestId(`manual-link-${identity}`);
}

describe("ServiceSection: hand-made links", () => {
  it("renders a link as a row with its note and no toggle", () => {
    const link = makeLink();
    render(
      <ServiceSection {...baseProps} services={[makeUnit()]} manualLinks={[link]} />,
    );
    const row = linkRow(link);
    // Presence first: the unit row has a toggle, the link row none.
    expect(
      within(screen.getByTestId("service-item-httpd.service")).getByRole("checkbox"),
    ).toBeInTheDocument();
    expect(within(row).queryByRole("checkbox")).not.toBeInTheDocument();
    expect(row).toHaveAttribute("tabindex", "-1");
    expect(row).toHaveAttribute("data-cause", "static_unit");
    expect(within(row).getByTestId("manual-link-relation")).toHaveTextContent(/^wanted by$/);
    expect(within(row).getByTestId("manual-link-parent")).toHaveTextContent(
      /^multi-user\.target$/,
    );
    expect(within(row).getByTestId("manual-link-note").textContent).toBe(STATIC_TEXT);
    expect(describedBy(row)).toEqual([STATIC_TEXT]);
    expect(within(row).queryByTestId("manual-link-not-applied")).not.toBeInTheDocument();
  });

  it("renders the also relation and the two install-difference causes", () => {
    const also = makeLink({
      relation: "also",
      parent: "app.service",
      unit: "helper.service",
      cause: "vendor_install_only",
      note: ALSO_NOTE,
    });
    const hostOnly = makeLink({
      parent: "graphical.target",
      unit: "app.service",
      cause: "host_install_only",
    });
    const vendorOnly = makeLink({
      unit: "app.service",
      cause: "vendor_install_only",
    });
    render(<ServiceSection {...baseProps} manualLinks={[also, hostOnly, vendorOnly]} />);

    const alsoRow = linkRow(also);
    expect(alsoRow).toHaveAttribute("data-cause", "vendor_install_only");
    expect(within(alsoRow).getByTestId("manual-link-relation")).toHaveTextContent(
      /^switched together with$/,
    );
    expect(within(alsoRow).getByTestId("manual-link-parent")).toHaveTextContent(
      /^app\.service$/,
    );
    expect(within(alsoRow).getByTestId("manual-link-note").textContent).toBe(ALSO_TEXT);
    expect(linkRow(hostOnly)).toHaveAttribute("data-cause", "host_install_only");
    expect(linkRow(vendorOnly)).toHaveAttribute("data-cause", "vendor_install_only");
    for (const row of [alsoRow, linkRow(hostOnly), linkRow(vendorOnly)]) {
      expect(within(row).queryByRole("checkbox")).not.toBeInTheDocument();
    }
    // Control: the section is not shown as empty.
    expect(screen.queryByText(/no service state changes/i)).not.toBeInTheDocument();
  });

  it("reads the undetermined cause, which is served as an object", () => {
    const link = makeLink({
      unit: "need.service",
      cause: { undetermined: { reason: "upheld_by" } },
    });
    render(<ServiceSection {...baseProps} manualLinks={[link]} />);
    const row = linkRow(link);
    expect(row).toHaveAttribute("data-cause", "undetermined");
    expect(within(row).getByTestId("manual-link-note").textContent).toBe(STATIC_TEXT);
  });

  it("names a left-out file in the note, and lists the paths only when there are several", () => {
    const one = makeLink({
      parent: "graphical.target",
      unit: "app.service",
      cause: "host_install_only",
      note: leftOutNote(ADD),
      not_applied: [ADD],
    });
    const two = { ...one, parent: "basic.target", note: leftOutNote(RESET), not_applied: [RESET, ADD] };
    render(<ServiceSection {...baseProps} manualLinks={[one, two]} />);
    expect(describedBy(linkRow(one))).toEqual([leftOutText(ADD)]);
    expect(within(linkRow(one)).queryByTestId("manual-link-not-applied")).not.toBeInTheDocument();
    const listed = within(linkRow(two)).getAllByTestId("not-applied-path");
    expect(listed.map((p) => p.textContent)).toEqual([RESET, ADD]);
    const described = describedBy(linkRow(two));
    expect(described[0]).toBe(leftOutText(RESET));
    expect(described[1]).toContain(ADD);
  });

  it.each<[string, Partial<ManualLinkView>]>([
    [
      "an exported file replaces the link in the image",
      {
        relation: "alias",
        parent: "compat.service",
        note: { reason: { kind: "link_replaced_by_file" }, commands: [] },
      },
    ],
    ["an install file is left out of the export", { note: leftOutNote(ADD), not_applied: [ADD] }],
  ])("labels a vendor-only link by its cause, not by what the image has, when %s", (_case, overrides) => {
    const link = makeLink({ unit: "app.service", cause: "vendor_install_only", ...overrides });
    render(<ServiceSection {...baseProps} manualLinks={[link]} />);
    const row = linkRow(link);
    expect(within(row).getByText("Only the vendor unit names it")).toBeInTheDocument();
    expect(within(row).queryByText(/extra link/i)).toBeNull();
  });

  it("gives two links a test id each when their names hold dashes", () => {
    // Joined with "-", both triples read wants-a.service-b.service-c.service.
    const first = makeLink({ parent: "a.service", unit: "b.service-c.service" });
    const second = makeLink({ parent: "a.service-b.service", unit: "c.service" });
    render(<ServiceSection {...baseProps} manualLinks={[first, second]} />);
    const rows = screen
      .getByTestId("service-section")
      .querySelectorAll(".inspectah-manual-link");
    expect(rows).toHaveLength(2);
    const ids = [...rows].map((r) => r.getAttribute("data-testid"));
    expect(new Set(ids).size).toBe(2);
    expect(linkRow(first)).not.toBe(linkRow(second));
  });

  it("does not toggle a link from the keyboard", async () => {
    const link = makeLink();
    render(<ServiceSection {...baseProps} manualLinks={[link]} />);
    linkRow(link).focus();
    await userEvent.keyboard(" x");
    expect(mockFetch).not.toHaveBeenCalled();
  });
});

describe("ServiceSection: undetermined installs", () => {
  it("renders the record with its files and note, and no toggle", () => {
    render(
      <ServiceSection
        {...baseProps}
        undeterminedInstalls={[makeUndetermined()]}
      />,
    );
    const row = screen.getByTestId("undetermined-install-need.service");
    expect(within(row).queryByRole("checkbox")).not.toBeInTheDocument();
    // The only row shown holds the section's one tab stop (§ 6.13).
    expect(row).toHaveAttribute("tabindex", "0");
    expect(row).toHaveAttribute("data-reason", "upheld_by");
    expect(within(row).getByTestId("undetermined-install-reason")).toHaveTextContent(
      /^install settings in$/,
    );
    expect(
      within(row)
        .getAllByTestId("install-file")
        .map((f) => f.textContent),
    ).toEqual([NEED_DROP_IN]);
    expect(within(row).getByTestId("undetermined-install-note").textContent).toBe(UNDETERMINED_TEXT);
    expect(describedBy(row)).toEqual([UNDETERMINED_TEXT]);
    expect(
      within(row).queryByTestId("undetermined-install-not-applied"),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/no service state changes/i)).not.toBeInTheDocument();
  });

  it("renders no file list for a record with no install files", () => {
    render(
      <ServiceSection
        {...baseProps}
        undeterminedInstalls={[makeUndetermined({ install_files: [] })]}
      />,
    );
    const row = screen.getByTestId("undetermined-install-need.service");
    expect(within(row).queryByTestId("install-file")).not.toBeInTheDocument();
    expect(within(row).queryByTestId("undetermined-install-reason")).not.toBeInTheDocument();
    expect(within(row).getByTestId("undetermined-install-note").textContent).toBe(UNDETERMINED_TEXT);
  });

  it("names a record's left-out file in the note", () => {
    render(
      <ServiceSection
        {...baseProps}
        undeterminedInstalls={[
          makeUndetermined({ note: leftOutNote(NEED_DROP_IN), not_applied: [NEED_DROP_IN] }),
        ]}
      />,
    );
    const row = screen.getByTestId("undetermined-install-need.service");
    expect(describedBy(row)).toEqual([leftOutText(NEED_DROP_IN)]);
    expect(within(row).queryByTestId("undetermined-install-not-applied")).not.toBeInTheDocument();
  });
});

describe("ServiceSection: the default target", () => {
  it("renders the target with a toggle that sends DefaultTarget", async () => {
    const onViewUpdate = vi.fn();
    const next = emptyView({
      default_target: makeTarget({ ...decidedRow(false) }),
      containerfile_preview: "FROM base\n",
    });
    mockFetch.mockResolvedValueOnce({ ok: true, json: () => Promise.resolve(next) });
    render(
      <ServiceSection
        {...baseProps}
        defaultTarget={makeTarget()}
        onViewUpdate={onViewUpdate}
      />,
    );
    const row = screen.getByTestId("default-target");
    expect(within(row).getByTestId("default-target-name")).toHaveTextContent(
      /^graphical\.target$/,
    );
    const box = within(row).getByRole("checkbox", { name: "Toggle graphical.target" });
    expect(box).toBeChecked();
    expect(box).toBeEnabled();
    expect(within(row).queryByTestId("declined-default-target")).not.toBeInTheDocument();

    await userEvent.click(box);
    expect(mockFetch).toHaveBeenCalledTimes(1);
    const body = JSON.parse(mockFetch.mock.calls[0][1].body);
    expect(body.op).toBe("SetInclude");
    expect(body.target.item_id).toEqual({ kind: "DefaultTarget" });
    expect(body.target.include).toBe(false);
    // The view the server returns, with its new Containerfile, goes to the
    // owner, which shows it.
    await vi.waitFor(() => expect(onViewUpdate).toHaveBeenCalledWith(next));
  });

  it("toggles the target from the keyboard", async () => {
    mockFetch.mockResolvedValueOnce({ ok: true, json: () => Promise.resolve(emptyView()) });
    render(
      <ServiceSection {...baseProps} defaultTarget={makeTarget({ ...decidedRow(false) })} />,
    );
    screen.getByTestId("default-target").focus();
    await userEvent.keyboard(" ");
    expect(mockFetch).toHaveBeenCalledTimes(1);
    const body = JSON.parse(mockFetch.mock.calls[0][1].body);
    expect(body.target).toEqual({ item_id: { kind: "DefaultTarget" }, include: true });
  });

  it("shows the declined text, tied to the toggle", () => {
    const text =
      "Not set as the default target: its unit file, /etc/systemd/system/custom.target, is not in " +
      "the export. Include it under Configuration Files.";
    render(
      <ServiceSection
        {...baseProps}
        defaultTarget={makeTarget({
          target: "custom.target",
          declined: {
            renders: "omitted",
            reason: {
              kind: "unit_file_not_in_export",
              action: "set_default",
              path: "/etc/systemd/system/custom.target",
              include: "under_configuration_files",
            },
            commands: [],
          },
        })}
      />,
    );
    const note = screen.getByTestId("declined-default-target");
    expect(note.textContent).toBe(text);
    expect(note).toHaveClass("inspectah-unit-declined--omitted");
    expect(
      describedBy(screen.getByRole("checkbox", { name: "Toggle custom.target" })),
    ).toEqual([text]);
  });

  it("disables a locked target's toggle", async () => {
    render(<ServiceSection {...baseProps} defaultTarget={makeTarget({ ...lockedRow() })} />);
    const row = screen.getByTestId("default-target");
    expect(within(row).getByRole("checkbox")).toBeDisabled();
    row.focus();
    await userEvent.keyboard(" x");
    expect(mockFetch).not.toHaveBeenCalled();
  });

  it("renders no row when the view has no default target", () => {
    render(<ServiceSection {...baseProps} services={[makeUnit()]} />);
    expect(screen.getByTestId("service-item-httpd.service")).toBeInTheDocument();
    expect(screen.queryByTestId("default-target")).not.toBeInTheDocument();
  });
});

describe("ServiceSection: Also= members and install drop-ins", () => {
  it("lists a unit row's members with what their links say", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "bundle.service",
            also: [
              { unit: "a.service", links: "installed" },
              { unit: "c.service", links: "unlinked" },
              { unit: "d.service", links: "inert" },
              { unit: "e.service", links: "other" },
            ],
          }),
          // Control: a row with no members lists none.
          makeUnit(),
        ]}
      />,
    );
    const members = within(screen.getByTestId("service-item-bundle.service")).getAllByTestId(
      "also-member",
    );
    expect(
      members.map((m) => [
        within(m).getByTestId("also-member-unit").textContent,
        within(m).getByTestId("also-member-links").textContent,
      ]),
    ).toEqual([
      ["a.service", "enabled on the host"],
      ["c.service", "not enabled on the host"],
      ["d.service", "nothing to enable"],
      ["e.service", "check on the host"],
    ]);
    expect(
      within(screen.getByTestId("service-item-httpd.service")).queryByTestId("also-member"),
    ).not.toBeInTheDocument();
  });

  it("marks the drop-ins that are the unit's install drop-ins", () => {
    const install = "/etc/systemd/system/app.service.d/10-install.conf";
    const other = "/etc/systemd/system/app.service.d/20-nice.conf";
    render(
      <ServiceSection
        {...baseProps}
        services={[makeUnit({ unit: "app.service", install_drop_ins: [install] })]}
        dropins={[makeDropin({ path: install }), makeDropin({ path: other })]}
      />,
    );
    expect(
      within(screen.getByTestId(`dropin-item-${install}`)).getByTestId("install-dropin-badge"),
    ).toHaveTextContent(/^Changes what starts it$/);
    expect(
      within(screen.getByTestId(`dropin-item-${other}`)).queryByTestId("install-dropin-badge"),
    ).not.toBeInTheDocument();
  });
});

describe("ServiceSection: link and record text is text", () => {
  it("shows markup characters literally", () => {
    const hostile = "pkg <b>bold</b> & co";
    render(
      <ServiceSection
        {...baseProps}
        manualLinks={[makeLink({ note: leftOutNote(hostile), not_applied: [hostile] })]}
        undeterminedInstalls={[makeUndetermined({ note: { ...UNDETERMINED_NOTE, commands: [hostile] } })]}
        defaultTarget={makeTarget({
          declined: {
            renders: "omitted",
            reason: { kind: "unit_package_excluded", action: "set_default", package: hostile },
            commands: [],
          },
        })}
      />,
    );
    expect(screen.getByTestId("service-section").querySelector("b")).toBeNull();
    expect(screen.getByTestId("manual-link-note").textContent).toBe(leftOutText(hostile));
    expect(screen.getByTestId("undetermined-install-note").querySelector("code")!.textContent).toBe(hostile);
    expect(screen.getByTestId("declined-default-target").textContent).toContain(hostile);
  });
});
