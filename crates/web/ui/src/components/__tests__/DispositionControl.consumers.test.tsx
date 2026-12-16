/**
 * Every single-host consumer of the shared disposition control
 * (convergence spec § 9.3 item 2) renders it, from rows recorded through
 * the real router: `row-families` and the `machine-state` sessions.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DecisionItem } from "../DecisionItem";
import { PackageList, type PackageListPackage } from "../PackageList";
import { MachineStateGroup } from "../MachineStateGroup";
import { ContextItem } from "../ContextItem";
import { ServiceSectionWithGuard as ServiceSection } from "../../test-utils/withPendingGuard";
import {
  recordedContextItem,
  recordedMachineStateRow,
  recordedPackage,
} from "../../test-utils/recordedRows";
import { recordedView } from "../../__tests__/fixtures/recorded";
import { catalogLabel, catalogSentence } from "../../catalog/catalog";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
});
afterEach(() => {
  vi.restoreAllMocks();
});

const LOCALTOOL = "localtool";

describe("DecisionItem renders the shared control", () => {
  it("shows a package's default reason from the catalog and asks before a warn include", async () => {
    const pkg = recordedPackage(LOCALTOOL);
    const onToggleInclude = vi.fn();
    const user = userEvent.setup();
    render(
      <DecisionItem
        item={{ type: "package", data: pkg }}
        triageTag={pkg.triage}
        rowIndex={1}
        isViewed={false}
        isPending={false}
        onToggleInclude={onToggleInclude}
        onMarkViewed={vi.fn()}
      />,
    );
    const id = `packages:${pkg.entry.name}.${pkg.entry.arch}`;
    const row = screen.getByTestId(`decision-item-${id}`);
    const control = within(row).getByTestId("disposition-control");
    expect(control).toHaveAttribute("data-level", "warn");
    expect(within(control).getByTestId("disposition-reason-label")).toHaveTextContent(
      catalogLabel("unknown_provenance", "reason"),
    );
    // The triage-derived exclusion label is gone: the reason is the row's.
    expect(within(row).queryByTestId(`exclude-reason-${id}`)).toBeNull();

    await user.click(within(row).getByRole("checkbox"));
    expect(onToggleInclude).not.toHaveBeenCalled();
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Include in image" }),
    );
    expect(onToggleInclude).toHaveBeenCalledWith({
      op: "SetInclude",
      target: {
        item_id: { kind: "Package", key: { name: pkg.entry.name, arch: pkg.entry.arch } },
        include: true,
        acknowledged: true,
      },
    });
  });
});

describe("PackageList renders the shared control on single-host rows", () => {
  function listPackage(name: "httpd" | "localtool"): PackageListPackage {
    const pkg = recordedPackage(name);
    return {
      name: `${pkg.entry.name}.${pkg.entry.arch}`,
      source_repo: pkg.entry.source_repo,
      disposition: pkg.entry.disposition,
      level: pkg.level,
      advisories: pkg.advisories,
    };
  }

  it("asks before including a warn package and sends the acknowledgement", async () => {
    const packages = [listPackage("httpd"), listPackage(LOCALTOOL)];
    const onToggle = vi.fn();
    const user = userEvent.setup();
    render(
      <PackageList
        mode="single"
        packages={packages}
        repoGroups={[]}
        onToggle={onToggle}
        onRepoToggle={vi.fn()}
      />,
    );
    const name = packages[1].name;
    const row = screen.getByTestId(`package-row-${name}`);
    expect(within(row).getByTestId("disposition-control")).toHaveAttribute("data-level", "warn");
    expect(within(row).getByTestId("disposition-reason")).toHaveTextContent(
      catalogSentence({ kind: "unknown_provenance" }),
    );
    await user.click(within(row).getByRole("checkbox", { name }));
    expect(onToggle).not.toHaveBeenCalled();
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Include in image" }),
    );
    expect(onToggle).toHaveBeenCalledWith(name, true, true);
  });

  it("excludes a plain package with no acknowledgement", async () => {
    const packages = [listPackage("httpd")];
    const onToggle = vi.fn();
    const user = userEvent.setup();
    render(
      <PackageList
        mode="single"
        packages={packages}
        repoGroups={[]}
        onToggle={onToggle}
        onRepoToggle={vi.fn()}
      />,
    );
    await user.click(screen.getByRole("checkbox", { name: packages[0].name }));
    expect(onToggle).toHaveBeenCalledWith(packages[0].name, false, false);
  });
});

describe("PackageList renders the shared control on an excluded repository's rows", () => {
  /**
   * The recorded `vendor` repository, switched off with its packages: the
   * fields a full exclude changes, and nothing else.
   */
  function excludedVendor() {
    const repo = recordedView("row-families").repo_groups.find((r) => r.section_id === "vendor");
    if (!repo) throw new Error("row-families has no vendor repo");
    return { ...repo, kept: false, control: "full" as const };
  }

  function renderExcluded(onToggle = vi.fn()) {
    const pkg = recordedPackage(LOCALTOOL);
    const listed: PackageListPackage = {
      name: `${pkg.entry.name}.${pkg.entry.arch}`,
      source_repo: pkg.entry.source_repo,
      disposition: pkg.entry.disposition,
      level: pkg.level,
      advisories: pkg.advisories,
    };
    const user = userEvent.setup();
    render(
      <PackageList
        mode="single"
        packages={[listed]}
        repoGroups={[excludedVendor()]}
        onToggle={onToggle}
        onRepoToggle={vi.fn()}
      />,
    );
    const zone = screen.getByTestId("excluded-zone");
    return { user, onToggle, zone, name: listed.name };
  }

  it("shows the row's reason and sends nothing when the warn confirmation is cancelled", async () => {
    const { user, onToggle, zone, name } = renderExcluded();
    const control = within(zone).getByTestId("disposition-control");
    expect(control).toHaveAttribute("data-level", "warn");
    expect(within(control).getByTestId("disposition-reason")).toHaveTextContent(
      catalogSentence({ kind: "unknown_provenance" }),
    );
    await user.click(within(zone).getByRole("checkbox", { name }));
    const dialog = screen.getByRole("dialog", { name: "Include a package with no repo source?" });
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onToggle).not.toHaveBeenCalled();
  });

  it("sends the acknowledgement from the warn confirmation", async () => {
    const { user, onToggle, zone, name } = renderExcluded();
    await user.click(within(zone).getByRole("checkbox", { name }));
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Include in image" }),
    );
    expect(onToggle).toHaveBeenCalledTimes(1);
    expect(onToggle).toHaveBeenCalledWith(name, true, true);
  });
});

describe("the unit rows render the shared control", () => {
  it("draws the recorded included unit's switch and the locked unit's lock", () => {
    const view = recordedView("row-families");
    render(
      <ServiceSection
        services={view.unit_states}
        dropins={view.unit_dropins}
        mountFindings={view.mount_findings}
        manualLinks={view.manual_links}
        undeterminedInstalls={view.undetermined_installs}
        defaultTarget={view.default_target ?? undefined}
        onViewUpdate={vi.fn()}
        onMutationError={vi.fn()}
      />,
    );
    const httpd = within(screen.getByTestId("service-item-httpd.service")).getByTestId(
      "disposition-control",
    );
    expect(within(httpd).getByRole("checkbox", { name: "Toggle httpd.service" })).toBeChecked();

    const kdump = within(screen.getByTestId("service-item-kdump.service")).getByTestId(
      "disposition-control",
    );
    expect(within(kdump).queryByRole("checkbox")).toBeNull();
    expect(within(kdump).getByTestId("disposition-lock")).toHaveTextContent(
      catalogLabel("incompatible_service", "reason"),
    );
    expect(within(kdump).getByTestId("disposition-reason")).toHaveTextContent(
      catalogSentence({ kind: "incompatible_service" }),
    );
  });
});

describe("MachineStateGroup renders the shared control", () => {
  const HOSTNAME = "/etc/hostname";
  const IQN = "/etc/iscsi/initiatorname.iscsi";
  const KEYTAB = "/etc/krb5.keytab";

  async function renderGroup(onSetInclude = vi.fn()) {
    const rows = recordedView("machine-state").machine_state;
    const user = userEvent.setup();
    render(<MachineStateGroup rows={rows} stepCount={0} onSetInclude={onSetInclude} />);
    await user.click(screen.getByRole("button", { name: /^Machine state/ }));
    return { user, onSetInclude };
  }

  it("takes each row's control from its disposition, override and advisories", async () => {
    await renderGroup();
    for (const path of [HOSTNAME, IQN]) {
      const recorded = recordedMachineStateRow(path);
      const control = within(screen.getByTestId(`machine-state-row-${path}`)).getByTestId(
        "disposition-control",
      );
      expect(control).toHaveAttribute("data-disposition", recorded.disposition?.kind);
      expect(control).toHaveAttribute("data-level", recorded.override);
      expect(within(control).getByRole("checkbox", { name: `Include ${path}` })).not.toBeChecked();
      expect(within(control).getByTestId("disposition-reason")).toHaveTextContent(
        catalogSentence(
          recorded.disposition?.kind === "decided" && recorded.disposition.reason
            ? recorded.disposition.reason
            : { kind: "missing" },
        ),
      );
    }
    // A withheld row has no disposition, so no control.
    expect(
      within(screen.getByTestId(`machine-state-row-${KEYTAB}`)).queryByTestId("disposition-control"),
    ).toBeNull();
  });

  it("asks before a warn include and acknowledges only from the dialog", async () => {
    const { user, onSetInclude } = await renderGroup();
    const iqn = screen.getByTestId(`machine-state-row-${IQN}`);
    await user.click(within(iqn).getByRole("checkbox", { name: `Include ${IQN}` }));
    expect(onSetInclude).not.toHaveBeenCalled();
    const dialog = screen.getByRole("dialog", {
      name: "Include this host's identity in the image?",
    });
    await user.click(within(dialog).getByRole("button", { name: "Include in image" }));
    expect(onSetInclude).toHaveBeenCalledWith(recordedMachineStateRow(IQN), true, true);
  });
});

describe("ContextItem renders its advisory in the shared control's list", () => {
  it("lists the recorded /var row's advisory under Advisories", () => {
    const row = recordedContextItem("var_directories", "/var/lib/appone");
    render(<ContextItem item={row} />);
    const wrapper = screen.getByTestId("context-item-advisory-/var/lib/appone");
    const list = within(wrapper).getByRole("list", { name: "Advisories" });
    expect(within(list).getByRole("listitem")).toHaveTextContent(catalogLabel("unbacked_var_dir"));
    expect(within(list).getByRole("listitem")).toHaveTextContent(row.advisory?.rationale ?? "missing");
  });
});
