import { decidedRow, lockedRow, recordedDropIn, recordedUnit } from "../../test-utils/recordedRows";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { getDefaultNormalizer, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
// Rendered with a real pending guard, as its owner supplies one in the app.
import { ServiceSectionWithGuard as ServiceSection } from "../../test-utils/withPendingGuard";
import { catalogSentence } from "../../catalog/catalog";
import type {
  DeclinedView,
  DropInDecisionDto,
  FindingNoteView,
  MountFindingDto,
  ServiceDecisionDto,
  TriageTag,
} from "../../api/types";

// Every unit kind and the reasons the server gives for it (spec § 11.1).
// The reason texts are the server's: the list shows them as given.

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
    unit: "httpd.service",
    path: "/etc/systemd/system/httpd.service.d/override.conf",
    triage: TRIAGE,
    ...decidedRow(true),
    config_paths: [overrides.path ?? "/etc/systemd/system/httpd.service.d/override.conf"],
    ...overrides,
  };
}

// What the server sends for an enabled srv.mount whose unit file is staged
// and not renamed (`mount_note`).
const MOUNT_NOTE: FindingNoteView = {
  reason: { kind: "mount_needs_rename", link: "/srv", pair: false, enabled: true },
  commands: [],
};

function makeFinding(overrides: Partial<MountFindingDto> = {}): MountFindingDto {
  return {
    unit: "srv.mount",
    kind: "mount",
    state: "enabled",
    mount_point: "/srv",
    fragment: "local",
    unit_file_path: "/etc/systemd/system/srv.mount",
    note: MOUNT_NOTE,
    ...overrides,
  };
}

const KDUMP_FILE = "/etc/systemd/system/kdump.service";
const DECLINED: DeclinedView = {
  renders: "omitted",
  reason: { kind: "mask_blocked_by_file", path: KDUMP_FILE, exclude: "under_configuration_files" },
  commands: [],
};
const DECLINED_TEXT =
  `Not masked in the image: the export carries ${KDUMP_FILE}, and a mask cannot ` +
  "replace a file. Exclude that file under Configuration Files.";

const baseProps = {
  services: [] as ServiceDecisionDto[],
  dropins: [] as DropInDecisionDto[],
  mountFindings: [] as MountFindingDto[],
  manualLinks: [],
  undeterminedInstalls: [],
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

describe("ServiceSection: every unit kind", () => {
  it("shows a kind chip, as served, only on a row in Other units", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({ unit: "cockpit.socket", kind: "socket" }),
          makeUnit({ unit: "httpd.service", kind: "service" }),
          makeUnit({ unit: "zram0.swap", kind: "swap" }),
        ]}
      />,
    );
    expect(screen.queryByTestId("service-kind-cockpit.socket")).toBeNull();
    expect(screen.queryByTestId("service-kind-httpd.service")).toBeNull();
    expect(screen.getByTestId("service-kind-zram0.swap")).toHaveTextContent(/^swap$/);
  });

  it("renders a declined row's text with its renders class, tied to the row", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "kdump.service",
            current_state: "masked",
            declined: DECLINED,
          }),
          makeUnit({
            unit: "ostree-remount.service",
            current_state: "masked",
            declined: {
              renders: "fixme",
              reason: { kind: "unit_needed_by_image", action: "mask" },
              commands: [],
            },
          }),
          // Control: a row the export writes has no declined text.
          makeUnit({ unit: "httpd.service" }),
        ]}
      />,
    );
    const omitted = screen.getByTestId("declined-service-kdump.service");
    expect(omitted).toHaveTextContent(DECLINED_TEXT, { normalizeWhitespace: false });
    expect(omitted.textContent).toBe(DECLINED_TEXT);
    expect(omitted).toHaveClass("inspectah-unit-declined--omitted");
    const fixme = screen.getByTestId("declined-service-ostree-remount.service");
    expect(fixme).toHaveClass("inspectah-unit-declined--fixme");
    expect(
      describedBy(screen.getByRole("checkbox", { name: "Toggle kdump.service" })),
    ).toContain(DECLINED_TEXT);

    expect(screen.queryByTestId("declined-service-httpd.service")).not.toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Toggle httpd.service" }),
    ).not.toHaveAttribute("aria-describedby");
  });

  it("shows declined on a row with no advisory", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "kdump.service",
            declined: DECLINED,
          }),
        ]}
      />,
    );
    expect(screen.getByTestId("declined-service-kdump.service").textContent).toBe(
      DECLINED_TEXT,
    );
    expect(
      within(screen.getByTestId("service-item-kdump.service")).queryByTestId("disposition-advisories"),
    ).toBeNull();
  });

  it("shows only declined when a row carries both declined and an advisory", () => {
    const advisory = { key: "target_needs_unit", action: "mask" };
    const sentence = catalogSentence(advisory);
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "kdump.service",
            advisories: [advisory],
            declined: DECLINED,
          }),
        ]}
      />,
    );
    expect(
      within(screen.getByTestId("service-item-kdump.service")).queryByTestId("disposition-advisories"),
    ).toBeNull();
    expect(screen.queryByText(sentence)).toBeNull();
    expect(screen.getByTestId("declined-service-kdump.service").textContent).toBe(
      DECLINED_TEXT,
    );
    expect(
      describedBy(screen.getByRole("checkbox", { name: "Toggle kdump.service" })),
    ).toEqual([DECLINED_TEXT]);
  });

  it("shows each command in code style on its own line, in the element the box names", () => {
    const sentence =
      "Not enabled in the image: that would also enable cups.socket, which the source host has " +
      "off. Add these lines, then check each unit with systemctl is-enabled:";
    const commands = [
      "RUN systemctl enable -- cups.service",
      "RUN systemctl disable -- cups.socket",
    ];
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "cups.service",
            declined: {
              renders: "advisory",
              reason: { kind: "also_enables", members: ["cups.socket"] },
              commands,
            },
          }),
        ]}
      />,
    );
    const note = screen.getByTestId("declined-service-cups.service");
    expect(note.textContent).toBe(sentence + commands.join(""));
    const codes = [...note.querySelectorAll("code")];
    expect(codes.map((c) => c.textContent)).toEqual(commands);
    for (const code of codes) expect(getComputedStyle(code.parentElement!).display).toBe("block");
    const box = screen.getByRole("checkbox", { name: "Toggle cups.service" });
    expect(box.getAttribute("aria-describedby")).toBe(note.id);
    expect(box).toHaveAccessibleDescription([sentence, ...commands].join(" "));
    // The commands are text: the row has no control but its box.
    expect(within(note).queryByRole("button")).toBeNull();
    expect(note.querySelector("[tabindex]")).toBeNull();
  });

  it("names the units the command also switches, between the sentence and the commands", () => {
    const sentence =
      "Not enabled in the image: its package, cups, is not there. The install line needs a " +
      "repository that provides it, enabled in the image. Add:";
    const warning =
      "Note: the enable command also enables cups.socket, which the source host may have set up " +
      "differently. Compare each unit's state and its links under /etc/systemd/system with the source host.";
    const commands = ["RUN dnf install -y cups", "RUN systemctl enable -- cups.service"];
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "cups.service",
            declined: {
              renders: "omitted",
              reason: {
                kind: "unit_package_not_in_image",
                action: "enable",
                package: "cups",
                install_line: true,
              },
              warning: { kind: "also_switched", switch: "enable", members: ["cups.socket"] },
              commands,
            },
          }),
        ]}
      />,
    );
    const note = screen.getByTestId("declined-service-cups.service");
    expect(note.textContent).toBe(sentence + warning + commands.join(""));
    const box = screen.getByRole("checkbox", { name: "Toggle cups.service" });
    expect(box.getAttribute("aria-describedby")).toBe(note.id);
    expect(box).toHaveAccessibleDescription([sentence, warning, ...commands].join(" "));
  });

  it("keeps a runtime updater row (excluded, with a reason, no declined) toggleable", async () => {
    mockFetch.mockResolvedValueOnce({ ok: true, json: () => Promise.resolve({}) });
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "dnf-automatic.timer",
            kind: "timer",
            ...decidedRow(false),
            disposition: {
              kind: "decided",
              include: false,
              reason: { kind: "runtime_updater" },
              edited: false,
            },
          }),
        ]}
      />,
    );
    const box = screen.getByRole("checkbox", { name: "Toggle dnf-automatic.timer" });
    expect(box).not.toBeChecked();
    expect(box).toBeEnabled();
    // A default's reason is not an advisory: the control shows it as the
    // reason, and lists no advisory.
    const row = screen.getByTestId("service-item-dnf-automatic.timer");
    expect(within(row).getByTestId("disposition-reason")).toHaveTextContent(
      catalogSentence({ kind: "runtime_updater" }),
    );
    expect(within(row).queryByTestId("disposition-advisories")).toBeNull();
    expect(
      screen.queryByTestId("declined-service-dnf-automatic.timer"),
    ).not.toBeInTheDocument();
    await userEvent.click(box);
    expect(mockFetch).toHaveBeenCalledTimes(1);
    const body = JSON.parse(mockFetch.mock.calls[0][1].body);
    expect(body.target.item_id).toEqual({
      kind: "Unit",
      key: { unit: "dnf-automatic.timer" },
    });
    expect(body.target.include).toBe(true);
  });

  it("renders a drop-in's withheld text, tied to its toggle", () => {
    const text = "a zero-length file at a unit path is a mask; the export carries a mask only as a systemctl mask command";
    render(
      <ServiceSection
        {...baseProps}
        services={[makeUnit()]}
        dropins={[
          makeDropin({ withheld: { outcome: "withheld", why: "ZeroLengthUnitFile", text } }),
          // Control: a drop-in the export writes.
          makeDropin({ path: "/etc/systemd/system/httpd.service.d/b.conf" }),
        ]}
      />,
    );
    const path = "/etc/systemd/system/httpd.service.d/override.conf";
    expect(screen.getByTestId(`withheld-dropin-${path}`).textContent).toBe(text);
    expect(describedBy(screen.getByRole("checkbox", { name: `Toggle ${path}` }))).toEqual([
      text,
    ]);
    expect(
      screen.queryByTestId("withheld-dropin-/etc/systemd/system/httpd.service.d/b.conf"),
    ).not.toBeInTheDocument();
  });
});

describe("ServiceSection: what an instance needs", () => {
  const INSTANCE = "dirsrv@example.service";
  const CONFIG = ["/etc/dirsrv/slapd-example", "/etc/sysconfig/dirsrv-example"];
  const DATA = ["/var/lib/dirsrv/slapd-example"];
  /** The data advisory the server sends for a carried instance with data
   * (`unit_plan::instance_advisories`), and its catalog sentence. */
  const DATA_ADVISORY = { key: "instance_data_under_var", paths: DATA };
  const ADVISORY = catalogSentence(DATA_ADVISORY);

  it("shows an instance's data advisory once, then its template, configuration paths and data paths, tied to its toggle", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: INSTANCE,
            instance_of: "dirsrv@.service",
            required_config: CONFIG,
            data_paths: DATA,
            advisories: [DATA_ADVISORY],
          }),
        ]}
      />,
    );
    const template = screen.getByTestId(`instance-of-${INSTANCE}`);
    expect(template.textContent).toBe("Instance of dirsrv@.service");
    expect(within(template).getByText("dirsrv@.service").tagName).toBe("CODE");

    const config = screen.getByTestId(`required-config-${INSTANCE}`);
    expect(within(config).getByText("Needs configuration:")).toBeInTheDocument();
    expect(
      within(config)
        .getAllByTestId("required-config-path")
        .map((el) => el.textContent),
    ).toEqual(CONFIG);

    const data = screen.getByTestId(`data-paths-${INSTANCE}`);
    expect(within(data).getByText("Keeps data in:")).toBeInTheDocument();
    expect(
      within(data)
        .getAllByTestId("data-path")
        .map((el) => el.textContent),
    ).toEqual(DATA);

    const notes = describedBy(
      screen.getByRole("checkbox", { name: `Toggle ${INSTANCE}` }),
    );
    expect(screen.getAllByText(ADVISORY)).toHaveLength(1);
    // The control's notes come first: the advisory list, with its sentence.
    expect(notes[0]).toContain(ADVISORY);
    expect(notes.slice(1)).toEqual([
      "Instance of dirsrv@.service",
      `Needs configuration: ${CONFIG.join(" ")}`,
      `Keeps data in: ${DATA[0]}`,
    ]);
  });

  it("shows an instance's template alone when it names no paths", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[makeUnit({ unit: "getty@tty2.service", instance_of: "getty@.service" })]}
      />,
    );
    expect(screen.getByTestId("instance-of-getty@tty2.service").textContent).toBe(
      "Instance of getty@.service",
    );
    expect(screen.queryByTestId("required-config-getty@tty2.service")).not.toBeInTheDocument();
    expect(screen.queryByTestId("data-paths-getty@tty2.service")).not.toBeInTheDocument();
  });

  it("shows none of them on a plain unit row", () => {
    render(<ServiceSection {...baseProps} services={[makeUnit()]} />);
    expect(screen.queryByTestId("instance-of-httpd.service")).not.toBeInTheDocument();
    expect(screen.queryByTestId("required-config-httpd.service")).not.toBeInTheDocument();
    expect(screen.queryByTestId("data-paths-httpd.service")).not.toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Toggle httpd.service" }),
    ).not.toHaveAttribute("aria-describedby");
  });
});

// `aria-describedby` is a list of ids separated by whitespace, so an id
// built from a path holding a space or a tab names ids that do not exist.
describe("ServiceSection: a drop-in's notes at a path with whitespace", () => {
  /** Matches a test id holding a tab or a newline as written. */
  const EXACT = { normalizer: getDefaultNormalizer({ trim: false, collapseWhitespace: false }) };
  const text = "a zero-length file at a unit path is a mask; the export carries a mask only as a systemctl mask command";

  it.each([
    ["a space", "/etc/systemd/system/httpd.service.d/my override.conf"],
    ["a tab", "/etc/systemd/system/httpd.service.d/a\tb.conf"],
    ["a newline", "/etc/systemd/system/httpd.service.d/a\nb.conf"],
  ])("ties the withheld text to the toggle when the path holds %s", (_label, path) => {
    render(
      <ServiceSection
        {...baseProps}
        services={[makeUnit()]}
        dropins={[makeDropin({ path, withheld: { outcome: "refused", rule: "Traversal", text } })]}
      />,
    );
    const row = screen.getByTestId(`dropin-item-${path}`, EXACT);
    expect(describedBy(within(row).getByRole("checkbox"))).toEqual([text]);
  });

  it("ties the shadow rationale and the withheld text to the toggle", () => {
    const path = "/etc/systemd/system/my app.service";
    render(
      <ServiceSection
        {...baseProps}
        dropins={[
          makeDropin({
            path,
            shadow_type: "full_shadow",
            advisories: [{ key: "full_shadow" }],
            withheld: { outcome: "withheld", why: "Conflict", text },
          }),
        ]}
      />,
    );
    const row = screen.getByTestId(`dropin-item-${path}`);
    expect(describedBy(within(row).getByRole("checkbox"))).toEqual([
      catalogSentence({ key: "full_shadow" }),
      text,
    ]);
  });

  it("ties a locked drop-in row to its reason", () => {
    const path = "/etc/systemd/system/httpd.service.d/my override.conf";
    render(
      <ServiceSection
        {...baseProps}
        dropins={[makeDropin({ path, ...lockedRow() })]}
      />,
    );
    expect(describedBy(screen.getByTestId(`dropin-item-${path}`))).toEqual([
      "Incompatible service",
    ]);
  });
});

describe("ServiceSection: mount findings", () => {
  it("renders findings as rows with no toggle, their note as text", () => {
    render(
      <ServiceSection
        {...baseProps}
        services={[makeUnit()]}
        mountFindings={[makeFinding()]}
      />,
    );
    const row = screen.getByTestId("mount-finding-srv.mount");
    // Presence first: the unit row has a toggle, the finding row none.
    expect(
      within(screen.getByTestId("service-item-httpd.service")).getByRole("checkbox"),
    ).toBeInTheDocument();
    expect(within(row).queryByRole("checkbox")).not.toBeInTheDocument();
    expect(row).toHaveAttribute("tabindex", "-1");
    expect(within(row).getByTestId("mount-finding-kind-srv.mount")).toHaveTextContent(
      /^mount$/,
    );
    const text =
      "This unit cannot mount in the image: /srv is a link in the bootc base images, and systemd " +
      "will not mount through a link. Rename the unit and its Where= to the real path, then enable it.";
    expect(within(row).getByTestId("mount-finding-note").textContent).toBe(text);
    expect(describedBy(row)).toEqual([text]);
  });

  it("shows a finding's sentence, warnings and commands in the element its row names", () => {
    const commands = ["RUN mkdir -p -- /opt/data", "RUN systemctl enable -- opt-data.mount"];
    render(
      <ServiceSection
        {...baseProps}
        mountFindings={[
          makeFinding({
            unit: "opt-data.mount",
            mount_point: "/opt/data",
            note: {
              reason: { kind: "mount_over_image", mount_point: "/opt/data", lacks_nofail: false },
              warnings: [
                { kind: "mount_merged_from_hosts" },
                { kind: "also_switched", switch: "enable", members: ["data.automount"] },
              ],
              commands,
            },
          }),
        ]}
      />,
    );
    const row = screen.getByTestId("mount-finding-opt-data.mount");
    const note = within(row).getByTestId("mount-finding-note");
    expect([...note.querySelectorAll("code")].map((c) => c.textContent)).toEqual(commands);
    const [described] = describedBy(row);
    expect(described).toBe(note.textContent);
    const parts = [
      "/opt/data must already exist",
      "this describes one host's copy of the unit",
      "also enables data.automount",
      ...commands,
    ];
    const at = parts.map((text) => described.indexOf(text));
    expect(at[0]).toBeGreaterThan(0);
    expect([...at].sort((a, b) => a - b)).toEqual(at);
  });

  it("labels a finding Not carried, and not one the image enables under a new name", () => {
    const enabled = makeFinding({
      unit: "srv-app.mount",
      note: {
        reason: { kind: "mount_enabled_renamed", unit: "var-srv-app.mount", link: "/srv", step: "nothing" },
        commands: [],
      },
    });
    render(<ServiceSection {...baseProps} mountFindings={[makeFinding(), enabled]} />);
    expect(within(screen.getByTestId("mount-finding-srv.mount")).getByText("Not carried")).toBeInTheDocument();
    const row = screen.getByTestId("mount-finding-srv-app.mount");
    expect(within(row).queryByText("Not carried")).not.toBeInTheDocument();
    expect(describedBy(row)).toEqual([
      "Enabled in the image as var-srv-app.mount, because /srv is a link there. Nothing is needed.",
    ]);
  });

  it("does not toggle a finding from the keyboard", async () => {
    render(<ServiceSection {...baseProps} mountFindings={[makeFinding()]} />);
    const row = screen.getByTestId("mount-finding-srv.mount");
    row.focus();
    await userEvent.keyboard(" x");
    expect(mockFetch).not.toHaveBeenCalled();
  });

  it("links a finding to the config row that holds its unit file", async () => {
    const onNavigateToConfig = vi.fn();
    render(
      <ServiceSection
        {...baseProps}
        mountFindings={[makeFinding()]}
        onNavigateToConfig={onNavigateToConfig}
      />,
    );
    await userEvent.click(
      screen.getByRole("link", { name: "/etc/systemd/system/srv.mount" }),
    );
    expect(onNavigateToConfig).toHaveBeenCalledWith("/etc/systemd/system/srv.mount");
  });

  it("renders nothing for a null state, mount point or unit file", () => {
    render(
      <ServiceSection
        {...baseProps}
        mountFindings={[
          makeFinding({
            unit: "ghost.swap",
            kind: "swap",
            state: null,
            mount_point: null,
            fragment: "absent",
            unit_file_path: null,
            note: { reason: { kind: "mount_off", copied: false }, commands: [] },
          }),
        ]}
      />,
    );
    const row = screen.getByTestId("mount-finding-ghost.swap");
    expect(within(row).queryByTestId("mount-finding-state-ghost.swap")).not.toBeInTheDocument();
    expect(within(row).queryByTestId("mount-finding-where-ghost.swap")).not.toBeInTheDocument();
    expect(within(row).queryByRole("link")).not.toBeInTheDocument();
    expect(describedBy(row)).toEqual([
      "Not in the export, and not enabled on the source host. Nothing is needed.",
    ]);
    // Control: the section is not shown as empty.
    expect(screen.queryByText(/no service state changes/i)).not.toBeInTheDocument();
  });
});

describe("ServiceSection: server text is text", () => {
  it("shows markup characters in reasons and advisories literally", () => {
    const hostile = "pkg <b>bold</b> & co";
    // A declined row shows no attention note (spec § 6.6 item 4), so the
    // attention text sits on a second, undeclined row.
    const hostileAdvisory = { key: "instance_config_unchecked", path: "unit <b>x</b> & y" };
    const hostileAttention = catalogSentence(hostileAdvisory);
    render(
      <ServiceSection
        {...baseProps}
        services={[
          makeUnit({
            unit: "kdump.service",
            declined: {
              renders: "omitted",
              reason: { kind: "unit_package_excluded", action: "enable", package: hostile },
              commands: [hostile],
            },
          }),
          makeUnit({ unit: "getty@tty3.service", advisories: [hostileAdvisory] }),
        ]}
        dropins={[
          makeDropin({
            unit: "kdump.service",
            withheld: { outcome: "refused", rule: "Traversal", text: hostile },
          }),
        ]}
        mountFindings={[
          makeFinding({
            note: {
              reason: { kind: "mount_point_managed", mount_point: hostile, in_export: false },
              commands: [hostile],
            },
          }),
        ]}
      />,
    );
    const section = screen.getByTestId("service-section");
    expect(section.querySelector("b")).toBeNull();
    expect(
      within(screen.getByTestId("service-item-getty@tty3.service")).getByTestId(
        "disposition-advisory",
      ).textContent,
    ).toContain(hostileAttention);
    const declined = screen.getByTestId("declined-service-kdump.service");
    expect(declined.textContent).toContain(`its package, ${hostile},`);
    expect(declined.querySelector("code")!.textContent).toBe(hostile);
    expect(
      screen.getByTestId("withheld-dropin-/etc/systemd/system/httpd.service.d/override.conf")
        .textContent,
    ).toBe(hostile);
    expect(screen.getByTestId("mount-finding-note").textContent).toBe(
      `The image manages ${hostile} itself. Nothing is needed.${hostile}`,
    );
  });
});
