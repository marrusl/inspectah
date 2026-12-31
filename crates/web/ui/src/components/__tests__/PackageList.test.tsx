import { act, render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, it, expect, vi } from "vitest";
import { PackageList } from "../PackageList";
import type { RepoGroupInfo, GroupInfo, RpmUploadRowState, ViewResponse } from "../../api/types";
import { rpmUploadKey } from "../../hooks/useRpmUpload";
import type { PackageListPackage } from "../PackageList";
import { singleHostPackages } from "../singleHostPackages";
import singleHostView from "../../../e2e/fixtures/single-host/view.json";
import afterExcludeView from "../../../e2e/fixtures/sequences/exclude-undo-redo/01-after-exclude.json";
import { aggregate3View, fleetRowsView } from "../aggregate/__tests__/recordedRows";
import { fleetPackages } from "../aggregate/fleetPackages";

// --- Test data factories ---

/**
 * A recorded single-host package row, converted as the single-host app
 * converts it (`singleHostPackages`): the e2e `single-host` preset's `bash`
 * as scanned (included), or its `httpd` after the operator excluded it.
 * A case overrides only the name and repo it sorts, groups or tiers by.
 */
function makePkg(name: string, source_repo: string, include = true): PackageListPackage {
  const view = (include ? singleHostView : afterExcludeView) as unknown as ViewResponse;
  const recorded = view.packages.find((p) => p.entry.name === (include ? "bash" : "httpd"));
  if (!recorded) throw new Error("the single-host recording lost its package");
  const [row] = singleHostPackages([structuredClone(recorded)]);
  return { ...row, name, identity: { name, arch: RECORDED_ARCH }, source_repo };
}

/** The arch `makePkg` gives every package's identity. */
const RECORDED_ARCH = "x86_64";

/** Upload row state for the `makePkg` package `name`, keyed as App keys it. */
function rpmStates(name: string, state: RpmUploadRowState): Record<string, RpmUploadRowState> {
  return { [rpmUploadKey({ name, arch: RECORDED_ARCH })]: state };
}

/**
 * A recorded fleet's package list, converted as the fleet app converts it
 * (`fleetPackages`), and its repo groups: the `aggregate-3` fleet (bash and
 * openssl on 3/3, httpd on 2/3, vim-enhanced on 1/3) or the twenty-host
 * fleet-rows fleet (tmux, whose hosts disagree on its repo, beside jq and
 * localtool on 20/20).
 */
function recordedFleet(view = aggregate3View) {
  return { packages: fleetPackages(view), repoGroups: view.repo_groups };
}

const distroRepo: RepoGroupInfo = {
  section_id: "baseos",
  provenance: "verified",
  is_distro: true,
  tier: "distro",
  package_count: 10,
  listed_count: 10,
  listed_included: 0,
  dependency_count: 0,
  control: "none",
  kept: true,
  carriage_count: 0,
  carriage_included: 0,
  owns: [],
};

const officialRepo: RepoGroupInfo = {
  section_id: "crb",
  provenance: "verified",
  is_distro: false,
  tier: "official_optional",
  package_count: 3,
  listed_count: 3,
  listed_included: 0,
  dependency_count: 0,
  control: "full",
  kept: true,
  carriage_count: 0,
  carriage_included: 0,
  owns: [],
};

const thirdPartyRepo: RepoGroupInfo = {
  section_id: "epel",
  provenance: "incomplete",
  is_distro: false,
  tier: "third_party",
  package_count: 2,
  listed_count: 2,
  listed_included: 0,
  dependency_count: 0,
  control: "full",
  kept: true,
  carriage_count: 0,
  carriage_included: 0,
  owns: [],
};

const allRepos = [distroRepo, officialRepo, thirdPartyRepo];

describe("PackageList", () => {
  // --- Basic rendering ---

  it("renders package name and repo text for each package", () => {
    const pkgs = [makePkg("bash", "baseos"), makePkg("nginx", "epel")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(screen.getByText("bash")).toBeInTheDocument();
    expect(screen.getByText("nginx")).toBeInTheDocument();
    expect(screen.getByText("baseos")).toBeInTheDocument();
    expect(screen.getByText("epel")).toBeInTheDocument();
  });

  // --- Single-machine layout ---

  it("single-machine: renders repo in a separate right column", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const row = screen.getByTestId("package-row-curl");
    const rightCol = within(row).getByTestId("right-column");
    expect(within(rightCol).getByText("baseos")).toBeInTheDocument();
  });

  // --- Aggregate layout ---

  it("aggregate: renders repo inline with name and the host counts beside the switch only", () => {
    const { packages, repoGroups } = recordedFleet();
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const row = screen.getByTestId("package-row-httpd.x86_64");
    const leftCol = within(row).getByTestId("left-column");
    expect(within(leftCol).getByTestId("disposition-fleet")).toHaveTextContent(
      "on 2/3, included on 2",
    );
    // Repo should appear inline (left side), not in the right column
    expect(
      within(leftCol).getByText("rhel-9-for-x86_64-appstream-rpms"),
    ).toBeInTheDocument();
    // The fleet list has no right column, so no second, empty copy of the
    // counts' place; the Prevalence sort control sits beside Packages, over
    // the counts, and still sorts by them.
    expect(within(row).queryByTestId("right-column")).toBeNull();
    const header = screen.getByRole("grid", { name: "Sort controls" });
    expect(header).toHaveClass("inspectah-sort-header--grouped");
    const hostCounts = () =>
      screen
        .getAllByTestId(/^package-row-/)
        .map((r) => within(r).getByTestId("disposition-fleet").textContent ?? "")
        .map((t) => Number(/on (\d+)\//.exec(t)?.[1]));
    // Rarest first by default; the control reverses it.
    expect(hostCounts()).toEqual([...hostCounts()].sort((a, b) => a - b));
    fireEvent.click(within(header).getByRole("button", { name: /Sort by Prevalence/ }));
    expect(hostCounts()).toEqual([...hostCounts()].sort((a, b) => b - a));
  });

  it("single-machine: the sort controls stay at either end, over their columns", () => {
    render(
      <PackageList
        mode="single"
        packages={[makePkg("curl", "baseos")]}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(screen.getByRole("grid", { name: "Sort controls" })).not.toHaveClass(
      "inspectah-sort-header--grouped",
    );
  });

  // --- Sort: alphabetical by package name ---

  it("sorts by package name ascending (single-machine default)", () => {
    const pkgs = [
      makePkg("zsh", "baseos"),
      makePkg("bash", "baseos"),
      makePkg("curl", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const rows = screen.getAllByTestId(/^package-row-/);
    expect(rows[0]).toHaveAttribute("data-testid", "package-row-bash");
    expect(rows[1]).toHaveAttribute("data-testid", "package-row-curl");
    expect(rows[2]).toHaveAttribute("data-testid", "package-row-zsh");
  });

  // --- Sort: repo tier-first (single-machine right column sort) ---

  it("sorts by repo tier-first in both directions (single-machine)", async () => {
    // One package per tier. Neither the package names nor the repo ids
    // sort into tier order, in either direction, so a comparator that
    // skipped the tier step and fell back to repo id or name would fail.
    //   tier order:      distro, official_optional, third_party, none
    //   names, A-Z:      ant (official), curl (distro), custom-agent (none), htop (third)
    //   repo ids, A-Z:   "" (none), codeready (official), epel (third), rhel (distro)
    const tierRepos: RepoGroupInfo[] = [
      { ...distroRepo, section_id: "rhel-9-for-x86_64-baseos-rpms" },
      { ...officialRepo, section_id: "codeready-builder-for-rhel-9-x86_64-rpms" },
      { ...thirdPartyRepo, section_id: "epel" },
      { ...thirdPartyRepo, section_id: "", tier: "none", provenance: "unknown", control: "none" },
    ];
    const pkgs = [
      makePkg("htop", "epel"),
      makePkg("custom-agent", ""),
      makePkg("curl", "rhel-9-for-x86_64-baseos-rpms"),
      makePkg("ant", "codeready-builder-for-rhel-9-x86_64-rpms"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={tierRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const shown = () =>
      screen
        .getAllByTestId(/^package-row-/)
        .map((row) => row.getAttribute("data-testid")!.replace("package-row-", ""));
    const repoHeader = () => screen.getByRole("columnheader", { name: /repo/i });
    const packagesHeader = () => screen.getByRole("columnheader", { name: /packages/i });

    await userEvent.click(screen.getByRole("button", { name: /^Sort by Repo/ }));
    expect(repoHeader()).toHaveAttribute("aria-sort", "ascending");
    expect(packagesHeader()).toHaveAttribute("aria-sort", "none");
    expect(shown()).toEqual(["curl", "ant", "htop", "custom-agent"]);

    await userEvent.click(screen.getByRole("button", { name: /^Sort by Repo/ }));
    expect(repoHeader()).toHaveAttribute("aria-sort", "descending");
    expect(shown()).toEqual(["custom-agent", "htop", "ant", "curl"]);
  });

  // --- Sort: the recorded unnamed repo (tier "none") sorts after every named tier ---

  describe("Repo sort with the recorded unnamed repo", () => {
    const view = singleHostView as unknown as ViewResponse;
    const recorded = singleHostPackages(structuredClone(view.packages));
    // The recording: bash and openssl from baseos, httpd from appstream
    // (both distro), and custom-agent from the repo the scan could not name.
    const ascending = ["httpd", "bash", "openssl", "custom-agent"];
    const descending = ["custom-agent", "bash", "openssl", "httpd"];

    function shown(): string[] {
      return screen
        .getAllByTestId(/^package-row-/)
        .map((row) => row.getAttribute("data-testid")!.replace("package-row-", "").split(".")[0]);
    }

    function renderRecorded(packages: PackageListPackage[]) {
      render(
        <PackageList
          mode="single"
          packages={packages}
          repoGroups={view.repo_groups}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
        />,
      );
    }

    it.each([
      ["as recorded", recorded],
      ["reversed", [...recorded].reverse()],
    ])("ascending puts it last (%s)", async (_order, packages) => {
      renderRecorded(packages);
      await userEvent.click(screen.getByRole("button", { name: /^Sort by Repo/ }));
      expect(shown()).toEqual(ascending);
    });

    it.each([
      ["as recorded", recorded],
      ["reversed", [...recorded].reverse()],
    ])("descending puts it first (%s)", async (_order, packages) => {
      renderRecorded(packages);
      await userEvent.click(screen.getByRole("button", { name: /^Sort by Repo/ }));
      await userEvent.click(screen.getByRole("button", { name: /^Sort by Repo/ }));
      expect(shown()).toEqual(descending);
    });
  });

  // --- Sort: prevalence ascending (aggregate default) ---

  it("sorts by prevalence ascending — rarest first (aggregate default)", () => {
    const { packages, repoGroups } = recordedFleet();
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const rows = screen.getAllByTestId(/^package-row-/);
    // rarest first: vim-enhanced (1/3), httpd (2/3), then the two on 3/3
    expect(rows[0]).toHaveAttribute("data-testid", "package-row-vim-enhanced.x86_64");
    expect(rows[1]).toHaveAttribute("data-testid", "package-row-httpd.x86_64");
    expect(rows.slice(2).map((r) => r.getAttribute("data-testid")).sort()).toEqual([
      "package-row-bash.x86_64",
      "package-row-openssl.x86_64",
    ]);
  });

  // --- Checkbox toggle ---

  it("checkbox toggle calls onToggle with package name", () => {
    const onToggle = vi.fn();
    const pkgs = [makePkg("bash", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={onToggle}
        onRepoToggle={vi.fn()}
      />,
    );
    const checkbox = screen.getByRole("checkbox", { name: /bash/i });
    fireEvent.click(checkbox);
    expect(onToggle).toHaveBeenCalledWith("bash", false, false, pkgs[0].identity);
  });

  // --- ExcludedZone: packages from disabled repos ---

  it("shows excluded packages in ExcludedZone when a repo is disabled", () => {
    const disabledEpel: RepoGroupInfo = { ...thirdPartyRepo, kept: false };
    const pkgs = [
      makePkg("bash", "baseos"),
      makePkg("nginx", "epel", false),
      makePkg("jq", "epel", true),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={[distroRepo, officialRepo, disabledEpel]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const excluded = screen.getByTestId("excluded-zone");
    expect(within(excluded).getByText("nginx")).toBeInTheDocument();
    expect(within(excluded).getByText("jq")).toBeInTheDocument();
    // Pin both polarities of the include pass-through at component level.
    expect(
      within(excluded).getByRole("checkbox", { name: "nginx" }),
    ).not.toBeChecked();
    expect(
      within(excluded).getByRole("checkbox", { name: "jq" }),
    ).toBeChecked();
  });

  it("re-includes an excluded repo's member by clicking its ExcludedZone checkbox", () => {
    const onToggle = vi.fn();
    const disabledEpel: RepoGroupInfo = { ...thirdPartyRepo, kept: false };
    const pkgs = [makePkg("nginx", "epel", false)];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={[distroRepo, officialRepo, disabledEpel]}
        onToggle={onToggle}
        onRepoToggle={vi.fn()}
      />,
    );
    const excluded = screen.getByTestId("excluded-zone");
    const checkbox = within(excluded).getByRole("checkbox", { name: "nginx" });
    expect(checkbox).not.toBeChecked();
    fireEvent.click(checkbox);
    expect(onToggle).toHaveBeenCalledWith("nginx", true, false, pkgs[0].identity);
  });

  it("passes the upload gate through to ExcludedZone", () => {
    const onUploadClick = vi.fn();
    const disabledEpel: RepoGroupInfo = { ...thirdPartyRepo, kept: false };
    render(
      <PackageList
        mode="single"
        packages={[makePkg("nginx", "epel", false)]}
        repoGroups={[distroRepo, officialRepo, disabledEpel]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        rpmRowStates={rpmStates("nginx", "needs_upload")}
        onUploadClick={onUploadClick}
      />,
    );
    const excluded = screen.getByTestId("excluded-zone");
    expect(within(excluded).queryByRole("checkbox")).not.toBeInTheDocument();
    const uploadBtn = within(excluded).getByLabelText("Upload RPM for nginx");
    expect(uploadBtn).toBeInTheDocument();
    fireEvent.click(uploadBtn);
    expect(onUploadClick).toHaveBeenCalledWith(
      { name: "nginx", arch: RECORDED_ARCH },
      expect.any(HTMLElement),
    );
  });

  // --- Repo text styling ---

  it("renders distro repo text in muted color", () => {
    const pkgs = [makePkg("bash", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const row = screen.getByTestId("package-row-bash");
    const repoText = within(row).getByTestId("repo-text");
    expect(repoText).toHaveStyle({
      color: "var(--pf-t--global--text--color--subtle)",
    });
  });

  it.each(["single", "aggregate"] as const)(
    "names the @commandline repo as the repo bar does, in %s mode",
    (mode) => {
      const pkgs = [makePkg("vendor-agent", "@commandline")];
      render(
        <PackageList
          mode={mode}
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
        />,
      );
      const row = screen.getByTestId("package-row-vendor-agent");
      expect(within(row).getByTestId("repo-text")).toHaveTextContent(
        "Local / Manual installs",
      );
      expect(within(row).queryByText("@commandline")).toBeNull();
    },
  );

  it("renders official-optional repo with green text and dotted underline", () => {
    const pkgs = [makePkg("devel", "crb")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const row = screen.getByTestId("package-row-devel");
    const repoText = within(row).getByTestId("repo-text");
    expect(repoText).toHaveStyle({
      color: "var(--pf-t--global--color--status--success--default)",
      textDecorationStyle: "dotted",
    });
  });

  it("renders third-party repo text with an amber solid underline, the text itself at full contrast", () => {
    const pkgs = [makePkg("nginx", "epel")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const row = screen.getByTestId("package-row-nginx");
    const repoText = within(row).getByTestId("repo-text");
    expect(repoText).toHaveStyle({
      color: "var(--pf-t--global--text--color--regular)",
      textDecorationColor: "var(--pf-t--global--color--status--warning--default)",
      textDecorationStyle: "solid",
    });
  });

  // --- SortHeader labels per mode ---

  it("single-machine: SortHeader shows Packages / Repo", () => {
    render(
      <PackageList
        mode="single"
        packages={[]}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("columnheader", { name: /packages/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("columnheader", { name: /repo/i }),
    ).toBeInTheDocument();
  });

  it("aggregate: SortHeader shows Packages / Prevalence", () => {
    render(
      <PackageList
        mode="aggregate"
        packages={[]}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("columnheader", { name: /packages/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("columnheader", { name: /prevalence/i }),
    ).toBeInTheDocument();
  });

  // --- Dismissed-state wiring ---

  it("reports dismissed count to parent via onDismissedCountChange", () => {
    const onDismissedCountChange = vi.fn();
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onDismissedCountChange={onDismissedCountChange}
      />,
    );
    // Initially 0 dismissed
    expect(onDismissedCountChange).toHaveBeenCalledWith(0);
  });

  it("onRestoreDismissed clears all dismissed and resets count", () => {
    const onDismissedCountChange = vi.fn();
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    const { rerender } = render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onDismissedCountChange={onDismissedCountChange}
        onRestoreDismissed={false}
      />,
    );
    // Trigger restore by passing true
    rerender(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onDismissedCountChange={onDismissedCountChange}
        onRestoreDismissed={true}
      />,
    );
    // After restore, dismissed count should be 0
    expect(onDismissedCountChange).toHaveBeenLastCalledWith(0);
  });

  // --- Aggregate conflict-first sorting ---

  it("aggregate: packages with undismissed repo_conflict sort before others in same prevalence group", () => {
    // jq, localtool and tmux are all on 20/20; only tmux's hosts disagree
    // on its repo.
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const onEvery = screen
      .getAllByTestId(/^package-row-/)
      .map((r) => r.getAttribute("data-testid"))
      .filter((id) => id !== "package-row-ansible-core.x86_64");
    expect(onEvery[0]).toBe("package-row-tmux.x86_64");
    expect(onEvery.slice(1).sort()).toEqual([
      "package-row-jq.x86_64",
      "package-row-localtool.x86_64",
    ]);
  });

  // --- Sort toggle direction ---

  it("clicking the active sort column toggles direction", () => {
    const pkgs = [makePkg("zsh", "baseos"), makePkg("bash", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Default: left column, asc → bash first
    let rows = screen.getAllByTestId(/^package-row-/);
    expect(rows[0]).toHaveAttribute("data-testid", "package-row-bash");

    // Click left column button → toggle to desc → zsh first
    const pkgHeader = screen.getByRole("columnheader", { name: /packages/i });
    const pkgBtn = within(pkgHeader).getByRole("button");
    fireEvent.click(pkgBtn);
    rows = screen.getAllByTestId(/^package-row-/);
    expect(rows[0]).toHaveAttribute("data-testid", "package-row-zsh");
  });

  // --- hasEverToggled tracking ---

  it("ExcludedZone is hidden when no repo has ever been toggled", () => {
    const pkgs = [makePkg("bash", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(screen.queryByTestId("excluded-zone")).not.toBeInTheDocument();
  });

  it("excluded zone stays visible with 'No packages from excluded repos' after repo re-enabled (latched)", () => {
    const disabledEpel: RepoGroupInfo = { ...thirdPartyRepo, kept: false };
    const pkgs = [makePkg("bash", "baseos"), makePkg("nginx", "epel")];
    // Render with repo disabled — excluded zone appears
    const { rerender } = render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={[distroRepo, officialRepo, disabledEpel]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(screen.getByTestId("excluded-zone")).toBeInTheDocument();

    // Re-enable the repo — excluded zone should still be visible (latched)
    rerender(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Zone stays visible, showing "No packages from excluded repos" message
    expect(
      screen.getByText("No packages from excluded repos"),
    ).toBeInTheDocument();
  });

  // --- Aggregate conflict popover in rows ---

  it("aggregate: renders RepoConflictPopover trigger for packages with repo_conflict", () => {
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // tmux's hosts disagree on its repo: popover trigger should be present
    const tmuxRow = screen.getByTestId("package-row-tmux.x86_64");
    expect(
      within(tmuxRow).getByRole("button", { name: /repo conflict/i }),
    ).toBeInTheDocument();
    // jq has no conflict: no popover trigger
    const jqRow = screen.getByTestId("package-row-jq.x86_64");
    expect(
      within(jqRow).queryByRole("button", { name: /repo conflict/i }),
    ).not.toBeInTheDocument();
  });

  it("aggregate: dismissing a conflict hides popover trigger and reports count", () => {
    const onDismissedCountChange = vi.fn();
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onDismissedCountChange={onDismissedCountChange}
      />,
    );
    // Click popover trigger to open
    const trigger = screen.getByRole("button", { name: /repo conflict/i });
    fireEvent.click(trigger);
    // Click dismiss button inside popover
    const dismissBtn = screen.getByText("Dismiss");
    fireEvent.click(dismissBtn);
    // Popover trigger should disappear (dismissed)
    expect(
      screen.queryByRole("button", { name: /repo conflict/i }),
    ).not.toBeInTheDocument();
    // Dismissed count reported as 1
    expect(onDismissedCountChange).toHaveBeenCalledWith(1);
  });

  it("aggregate: onRestoreDismissed clears dismissals and re-shows popover trigger", () => {
    const onDismissedCountChange = vi.fn();
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    const { rerender } = render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onDismissedCountChange={onDismissedCountChange}
        onRestoreDismissed={false}
      />,
    );
    // Dismiss the conflict
    fireEvent.click(screen.getByRole("button", { name: /repo conflict/i }));
    fireEvent.click(screen.getByText("Dismiss"));
    expect(
      screen.queryByRole("button", { name: /repo conflict/i }),
    ).not.toBeInTheDocument();

    // Restore dismissed via prop toggle
    rerender(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onDismissedCountChange={onDismissedCountChange}
        onRestoreDismissed={true}
      />,
    );
    // Popover trigger reappears
    expect(
      screen.getByRole("button", { name: /repo conflict/i }),
    ).toBeInTheDocument();
    // Count reset to 0
    expect(onDismissedCountChange).toHaveBeenCalledWith(0);
  });

  // --- Focus handoff after dismiss ---

  it("aggregate: focus moves to package checkbox after conflict dismiss", async () => {
    const { packages, repoGroups } = recordedFleet(fleetRowsView);
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Open popover
    const trigger = screen.getByRole("button", { name: /repo conflict/i });
    fireEvent.click(trigger);
    // Click dismiss
    const dismissBtn = screen.getByText("Dismiss");
    fireEvent.click(dismissBtn);

    // Wait for rAF focus handoff
    await new Promise((r) => requestAnimationFrame(r));

    // Focus should land on the package checkbox
    const checkbox = screen.getByRole("checkbox", { name: "tmux.x86_64" });
    expect(document.activeElement).toBe(checkbox);
  });

  // --- Package groups zone ---

  const coreGroup: GroupInfo = {
    name: "core",
    member_count: 8,
    added_count: 0,
    locked_count: 2,
    optional_spillover_count: 0,
    effective_member_count: 6,
    effective_included: 6,
    render_state: "renderable",
    degradation_reason: null,
    members: [
      { name: "bash", locked: true, overlap_groups: [], in_base_image: false },
      {
        name: "coreutils",
        locked: true,
        overlap_groups: [],
        in_base_image: false,
      },
      {
        name: "filesystem",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
      {
        name: "glibc",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
      { name: "grep", locked: false, overlap_groups: [], in_base_image: false },
      { name: "sed", locked: false, overlap_groups: [], in_base_image: false },
      {
        name: "systemd",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
      {
        name: "util-linux",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
    ],
  };

  const editorsGroup: GroupInfo = {
    name: "editors",
    member_count: 3,
    added_count: 0,
    locked_count: 0,
    optional_spillover_count: 2,
    effective_member_count: 3,
    effective_included: 3,
    render_state: "renderable",
    degradation_reason: null,
    members: [
      { name: "nano", locked: false, overlap_groups: [], in_base_image: false },
      {
        name: "vim-minimal",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
      { name: "vi", locked: false, overlap_groups: [], in_base_image: false },
    ],
  };

  const excludedGroup: GroupInfo = {
    name: "development",
    member_count: 5,
    added_count: 0,
    locked_count: 0,
    optional_spillover_count: 0,
    effective_member_count: 5,
    effective_included: 0,
    render_state: "excluded",
    degradation_reason: null,
    members: [],
  };

  const degradedGroup: GroupInfo = {
    name: "multimedia",
    member_count: 2,
    added_count: 0,
    locked_count: 0,
    optional_spillover_count: 0,
    effective_member_count: 0,
    effective_included: 0,
    render_state: "degraded",
    degradation_reason: "insufficient_members",
    members: [
      {
        name: "ffmpeg",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
      { name: "vlc", locked: false, overlap_groups: [], in_base_image: false },
    ],
  };

  const ungroupedGroup: GroupInfo = {
    name: "leftovers",
    member_count: 1,
    added_count: 0,
    locked_count: 0,
    optional_spillover_count: 0,
    effective_member_count: 0,
    effective_included: 0,
    render_state: "ungrouped",
    degradation_reason: null,
    members: [
      {
        name: "orphan-pkg",
        locked: false,
        overlap_groups: [],
        in_base_image: false,
      },
    ],
  };

  it("renders groups zone above individual packages zone", () => {
    const pkgs = [makePkg("curl", "baseos"), makePkg("wget", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, editorsGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const list = screen.getByTestId("package-list");
    const groupsZone = within(list).getByTestId("groups-zone");
    const individualZone = within(list).getByTestId("individual-packages-zone");
    const divider = within(list).getByTestId("zone-divider");

    // Groups zone exists and contains group rows
    expect(
      within(groupsZone).getByTestId("group-row-core"),
    ).toBeInTheDocument();
    expect(
      within(groupsZone).getByTestId("group-row-editors"),
    ).toBeInTheDocument();

    // Divider is present
    expect(divider).toHaveTextContent("Individual Packages");

    // Individual packages zone contains package rows
    expect(
      within(individualZone).getByTestId("package-row-curl"),
    ).toBeInTheDocument();
    expect(
      within(individualZone).getByTestId("package-row-wget"),
    ).toBeInTheDocument();

    // DOM order: groups-zone before zone-divider before individual-packages-zone
    const allNodes = Array.from(list.children);
    const groupsIdx = allNodes.indexOf(groupsZone);
    const dividerIdx = allNodes.indexOf(divider);
    const individualIdx = allNodes.indexOf(individualZone);
    expect(groupsIdx).toBeLessThan(dividerIdx);
    expect(dividerIdx).toBeLessThan(individualIdx);
  });

  it("summary bar shows correct counts", () => {
    const pkgs = [
      makePkg("curl", "baseos"),
      makePkg("wget", "baseos"),
      makePkg("jq", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, editorsGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    // 2 groups, 11 total group packages, 3 other packages, 2 optional from groups
    expect(summary).toHaveTextContent("2 groups");
    expect(summary).toHaveTextContent("11 packages");
    expect(summary).toHaveTextContent("3 other packages");
    expect(summary).toHaveTextContent("2 optional from groups");
  });

  it("summary bar shows singular forms correctly", () => {
    const singleGroup: GroupInfo = {
      ...coreGroup,
      member_count: 1,
      members: [
        {
          name: "bash",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[singleGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("1 group");
    expect(summary).toHaveTextContent("1 package");
    expect(summary).toHaveTextContent("1 other package");
  });

  it("summary bar counts optional members of non-renderable groups", () => {
    const degradedWithOptional: GroupInfo = {
      ...editorsGroup,
      name: "degraded-editors",
      render_state: "degraded",
      degradation_reason: "member_excluded",
      optional_spillover_count: 1,
    };
    const excludedWithOptional: GroupInfo = {
      ...editorsGroup,
      name: "excluded-editors",
      render_state: "excluded",
      optional_spillover_count: 3,
    };
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[editorsGroup, degradedWithOptional, excludedWithOptional]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("6 optional from groups");
  });

  it("summary bar hides optional count when zero", () => {
    const noSpillover: GroupInfo = {
      ...coreGroup,
      optional_spillover_count: 0,
    };
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[noSpillover]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).not.toHaveTextContent("optional from groups");
  });

  it("shows excluded groups in groups zone (not filtered out)", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, excludedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const groupsZone = screen.getByTestId("groups-zone");
    expect(
      within(groupsZone).getByTestId("group-row-core"),
    ).toBeInTheDocument();
    expect(
      within(groupsZone).getByTestId("group-row-development"),
    ).toBeInTheDocument();
  });

  it("shows groups zone when only excluded groups exist", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[excludedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(screen.getByTestId("groups-zone")).toBeInTheDocument();
    expect(screen.getByTestId("zone-divider")).toBeInTheDocument();
    expect(screen.getByTestId("package-list-summary")).toBeInTheDocument();
  });

  it("hides groups zone when packageGroups is undefined", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(screen.queryByTestId("groups-zone")).not.toBeInTheDocument();
    expect(screen.queryByTestId("zone-divider")).not.toBeInTheDocument();
    // Summary is now always shown (even without groups)
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("1 package");
  });

  // Group-level toggle switch was removed in favor of ungroup action.
  // Groups are managed via the ungroup button or per-member toggles.

  it("GroupRow onUngroup is wired correctly", () => {
    const onGroupUngroup = vi.fn();
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
        onGroupUngroup={onGroupUngroup}
      />,
    );
    const ungroupBtn = screen.getByRole("button", { name: /ungroup core/i });
    fireEvent.click(ungroupBtn);
    expect(onGroupUngroup).toHaveBeenCalledWith("core");
  });

  // --- Provenance badges ---

  it("shows provenance badge for optional_spillover packages", () => {
    const pkgs = [
      makePkg("curl", "baseos"),
      makePkg("wget", "baseos"),
      makePkg("optional-pkg", "baseos"),
    ];
    const packageProvenances = {
      "optional-pkg.x86_64": {
        kind: "optional_spillover" as const,
        group_name: "web-tools",
      },
    };
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageProvenances={packageProvenances}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );

    // curl and wget should not have badges
    const curlRow = screen.getByTestId("package-row-curl");
    expect(within(curlRow).queryByTestId("provenance-badge")).toBeNull();

    const wgetRow = screen.getByTestId("package-row-wget");
    expect(within(wgetRow).queryByTestId("provenance-badge")).toBeNull();

    // optional-pkg should have the badge
    const optionalRow = screen.getByTestId("package-row-optional-pkg");
    const badge = within(optionalRow).getByTestId("provenance-badge");
    expect(badge).toHaveTextContent('optional from "web-tools"');
  });

  it("shows provenance badge for ungrouped_member packages", () => {
    const pkgs = [makePkg("ungrouped-pkg", "baseos")];
    const packageProvenances = {
      "ungrouped-pkg.x86_64": {
        kind: "ungrouped_member" as const,
        group_name: "dev-libs",
      },
    };
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageProvenances={packageProvenances}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );

    const badge = screen.getByTestId("provenance-badge");
    expect(badge).toHaveTextContent('ungrouped from "dev-libs"');
  });

  it("shows provenance badge for degraded_member packages", () => {
    const pkgs = [makePkg("degraded-pkg", "baseos")];
    const packageProvenances = {
      "degraded-pkg.x86_64": {
        kind: "degraded_member" as const,
        group_name: "core-utils",
      },
    };
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageProvenances={packageProvenances}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );

    const badge = screen.getByTestId("provenance-badge");
    expect(badge).toHaveTextContent(
      'from "core-utils" (rendered individually)',
    );
  });

  // --- Search auto-expand groups ---

  it("searching for member package auto-expands the group", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, editorsGroup]}
        searchQuery="bash"
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // "bash" is a member of coreGroup — group should be auto-expanded
    const coreRow = screen.getByTestId("group-row-core");
    // Member should be visible (group expanded)
    expect(
      within(coreRow).getByTestId("group-member-bash"),
    ).toBeInTheDocument();
    // The member should have data-search-match
    expect(within(coreRow).getByTestId("group-member-bash")).toHaveAttribute(
      "data-search-match",
      "true",
    );
    // editors group has no match for "bash" — it's filtered out entirely
    expect(screen.queryByTestId("group-row-editors")).not.toBeInTheDocument();
  });

  it("searching for group name highlights the group row", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, editorsGroup]}
        searchQuery="core"
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const coreRow = screen.getByTestId("group-row-core");
    expect(coreRow).toHaveAttribute("data-search-match", "true");
    // editors group has no match for "core" — it's filtered out
    expect(screen.queryByTestId("group-row-editors")).not.toBeInTheDocument();
  });

  it("clearing search re-collapses auto-expanded groups", () => {
    const pkgs = [makePkg("curl", "baseos")];
    const { rerender } = render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        searchQuery="bash"
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Group is auto-expanded — member visible
    expect(screen.getByTestId("group-member-bash")).toBeInTheDocument();

    // Clear search
    rerender(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        searchQuery=""
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Group should re-collapse — member hidden
    expect(screen.queryByTestId("group-member-bash")).not.toBeInTheDocument();
  });

  it("manually expanded groups stay open after search clear", () => {
    const pkgs = [makePkg("curl", "baseos")];
    const { rerender } = render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        searchQuery=""
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Manually expand the group by clicking the chevron
    const expandBtn = screen.getByRole("button", { name: /expand/i });
    fireEvent.click(expandBtn);
    expect(screen.getByTestId("group-member-bash")).toBeInTheDocument();

    // Now search for something (auto-expand is irrelevant since user already expanded)
    rerender(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        searchQuery="xyz-no-match"
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );

    // Clear search — user-expanded group should remain open
    rerender(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        searchQuery=""
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Group stays open because user expanded it manually
    expect(screen.getByTestId("group-member-bash")).toBeInTheDocument();
  });

  it("search filters individual packages to only matching ones", () => {
    const pkgs = [
      makePkg("curl", "baseos"),
      makePkg("wget", "baseos"),
      makePkg("bash-completion", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        searchQuery="curl"
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // Only curl should appear in individual zone
    const individualZone = screen.getByTestId("individual-packages-zone");
    expect(
      within(individualZone).getByTestId("package-row-curl"),
    ).toBeInTheDocument();
    expect(
      within(individualZone).queryByTestId("package-row-wget"),
    ).not.toBeInTheDocument();
    expect(
      within(individualZone).queryByTestId("package-row-bash-completion"),
    ).not.toBeInTheDocument();
  });

  it("search hides non-matching groups from the groups zone", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, editorsGroup]}
        searchQuery="nano"
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    // "nano" is a member of editors — editors should be visible
    const groupsZone = screen.getByTestId("groups-zone");
    expect(
      within(groupsZone).getByTestId("group-row-editors"),
    ).toBeInTheDocument();
    // core has no match for "nano" — should be hidden
    expect(
      within(groupsZone).queryByTestId("group-row-core"),
    ).not.toBeInTheDocument();
  });

  // --- Renderable member suppression from individual zone ---

  it("renderable group members do not appear in the individual packages zone", () => {
    // bash and coreutils are members of the renderable coreGroup
    const pkgs = [
      makePkg("bash", "baseos"),
      makePkg("coreutils", "baseos"),
      makePkg("curl", "baseos"),
      makePkg("wget", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const individualZone = screen.getByTestId("individual-packages-zone");
    // bash and coreutils are suppressed — they belong to the renderable group
    expect(
      within(individualZone).queryByTestId("package-row-bash"),
    ).not.toBeInTheDocument();
    expect(
      within(individualZone).queryByTestId("package-row-coreutils"),
    ).not.toBeInTheDocument();
    // curl and wget are not group members — they appear individually
    expect(
      within(individualZone).getByTestId("package-row-curl"),
    ).toBeInTheDocument();
    expect(
      within(individualZone).getByTestId("package-row-wget"),
    ).toBeInTheDocument();
  });

  it("individual package count in summary reflects member suppression", () => {
    // 4 packages total, 2 are renderable group members → 2 other
    const pkgs = [
      makePkg("bash", "baseos"),
      makePkg("coreutils", "baseos"),
      makePkg("curl", "baseos"),
      makePkg("wget", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("2 other packages");
  });

  // --- Canonical name.arch suppression (real MainContent data shape) ---

  it("suppression works with canonical name.arch package identifiers", () => {
    // Real MainContent produces "name.arch" via toPackageListPackages.
    // GroupMemberInfo carries bare names.  Suppression must bridge the gap.
    const pkgs = [
      makePkg("bash.x86_64", "baseos"),
      makePkg("coreutils.x86_64", "baseos"),
      makePkg("curl.x86_64", "baseos"),
      makePkg("wget.noarch", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const individualZone = screen.getByTestId("individual-packages-zone");
    // bash and coreutils are group members — suppressed even with .arch suffix
    expect(
      within(individualZone).queryByTestId("package-row-bash.x86_64"),
    ).not.toBeInTheDocument();
    expect(
      within(individualZone).queryByTestId("package-row-coreutils.x86_64"),
    ).not.toBeInTheDocument();
    // curl and wget are not group members — present
    expect(
      within(individualZone).getByTestId("package-row-curl.x86_64"),
    ).toBeInTheDocument();
    expect(
      within(individualZone).getByTestId("package-row-wget.noarch"),
    ).toBeInTheDocument();
  });

  it("suppression handles all common RPM architectures", () => {
    const archGroup: GroupInfo = {
      name: "multi-arch",
      member_count: 3,
      added_count: 0,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 3,
      effective_included: 3,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "libfoo",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "libbar",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "libbaz",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    const pkgs = [
      makePkg("libfoo.aarch64", "baseos"),
      makePkg("libbar.s390x", "baseos"),
      makePkg("libbaz.ppc64le", "baseos"),
      makePkg("libqux.x86_64", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[archGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const individualZone = screen.getByTestId("individual-packages-zone");
    expect(
      within(individualZone).queryByTestId("package-row-libfoo.aarch64"),
    ).not.toBeInTheDocument();
    expect(
      within(individualZone).queryByTestId("package-row-libbar.s390x"),
    ).not.toBeInTheDocument();
    expect(
      within(individualZone).queryByTestId("package-row-libbaz.ppc64le"),
    ).not.toBeInTheDocument();
    // libqux is not a member — present
    expect(
      within(individualZone).getByTestId("package-row-libqux.x86_64"),
    ).toBeInTheDocument();
  });

  it("packages with dots in the name that are not arch suffixes are not falsely suppressed", () => {
    // A package named "python3.11" should NOT be suppressed unless a group
    // member is literally "python3.11" or the full name is "python3.11.x86_64"
    // and "python3" is a member.
    const pyGroup: GroupInfo = {
      name: "python-core",
      member_count: 1,
      added_count: 0,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 1,
      effective_included: 1,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "python3",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    const pkgs = [
      makePkg("python3.11", "baseos"), // dot-separated version, not an arch
      makePkg("python3.x86_64", "baseos"), // actual arch suffix
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[pyGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const individualZone = screen.getByTestId("individual-packages-zone");
    // "python3.11" has "11" as suffix — not an arch, so not stripped → not suppressed
    expect(
      within(individualZone).getByTestId("package-row-python3.11"),
    ).toBeInTheDocument();
    // "python3.x86_64" strips to "python3" which IS a member → suppressed
    expect(
      within(individualZone).queryByTestId("package-row-python3.x86_64"),
    ).not.toBeInTheDocument();
  });

  // --- Excluded groups visible with toggle off ---

  it("excluded groups render alongside renderable groups", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, excludedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const groupsZone = screen.getByTestId("groups-zone");
    // Both renderable and excluded groups appear
    expect(
      within(groupsZone).getByTestId("group-row-core"),
    ).toBeInTheDocument();
    expect(
      within(groupsZone).getByTestId("group-row-development"),
    ).toBeInTheDocument();
  });

  // --- Degraded groups visible but dimmed ---

  it("degraded groups render with degraded styling", () => {
    const pkgs = [
      makePkg("curl", "baseos"),
      makePkg("ffmpeg", "baseos"),
      makePkg("vlc", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, degradedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const groupsZone = screen.getByTestId("groups-zone");
    const mmRow = within(groupsZone).getByTestId("group-row-multimedia");
    expect(mmRow).toBeInTheDocument();
    // Degraded group has the degraded CSS class
    expect(mmRow).toHaveClass("inspectah-group-row--degraded");
    // Degraded group shows "rendered individually" subtitle
    expect(
      within(mmRow).getByText("rendered individually"),
    ).toBeInTheDocument();
  });

  // --- Ungrouped groups NOT in groups zone ---

  it("ungrouped groups do not appear in the groups zone", () => {
    const pkgs = [makePkg("curl", "baseos"), makePkg("orphan-pkg", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, ungroupedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const groupsZone = screen.getByTestId("groups-zone");
    expect(
      within(groupsZone).getByTestId("group-row-core"),
    ).toBeInTheDocument();
    expect(
      within(groupsZone).queryByTestId("group-row-leftovers"),
    ).not.toBeInTheDocument();
  });

  // --- Summary counts with mixed group states ---

  it("summary counts only renderable group packages, includes all visible groups", () => {
    const pkgs = [makePkg("curl", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[coreGroup, excludedGroup, degradedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    // 3 visible groups (core=renderable, development=excluded, multimedia=degraded)
    expect(summary).toHaveTextContent("3 groups");
    // Only renderable group (core=8) + degraded (2) = 10 in parenthetical, plus 1 other package
    expect(summary).toHaveTextContent("10 packages");
    expect(summary).toHaveTextContent("1 other package");
  });

  // --- Task 3: Summary label changes for group dependency visibility ---

  it("shows 'other packages' instead of 'individual packages' when groups exist", () => {
    const groupWithMembers: GroupInfo = {
      name: "core",
      member_count: 3,
      added_count: 3,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 3,
      effective_included: 3,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "bash",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "grep",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "sed",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    const pkgs = [makePkg("curl", "baseos"), makePkg("wget", "baseos")];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        packageGroups={[groupWithMembers]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("other packages");
    expect(summary).not.toHaveTextContent("individual packages");
  });

  it("shows 'N packages' with no qualifier when no groups exist", () => {
    const pkgs = [
      makePkg("bash", "baseos"),
      makePkg("curl", "baseos"),
      makePkg("wget", "baseos"),
    ];
    render(
      <PackageList
        mode="single"
        packages={pkgs}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("3 packages");
    expect(summary).not.toHaveTextContent("other");
    expect(summary).not.toHaveTextContent("individual");
  });

  it("shows 'N new, M from base' in group parenthetical", () => {
    const mixedGroup: GroupInfo = {
      name: "core",
      member_count: 5,
      added_count: 3,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 3,
      effective_included: 3,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "bash",
          locked: false,
          overlap_groups: [],
          in_base_image: true,
        },
        {
          name: "grep",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "sed",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "systemd",
          locked: false,
          overlap_groups: [],
          in_base_image: true,
        },
        {
          name: "util-linux",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    render(
      <PackageList
        mode="single"
        packages={[]}
        repoGroups={allRepos}
        packageGroups={[mixedGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("1 group (3 new, 2 from base)");
  });

  it("deduplicates overlapping group members in summary counts", () => {
    const group1: GroupInfo = {
      name: "core",
      member_count: 3,
      added_count: 3,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 3,
      effective_included: 3,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "bash",
          locked: false,
          overlap_groups: ["editors"],
          in_base_image: false,
        },
        {
          name: "grep",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "sed",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    const group2: GroupInfo = {
      name: "editors",
      member_count: 2,
      added_count: 2,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 2,
      effective_included: 2,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "bash",
          locked: false,
          overlap_groups: ["core"],
          in_base_image: false,
        },
        {
          name: "vim",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    render(
      <PackageList
        mode="single"
        packages={[]}
        repoGroups={allRepos}
        packageGroups={[group1, group2]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    // 4 unique packages total (bash, grep, sed, vim), not 5
    expect(summary).toHaveTextContent("2 groups (4 packages)");
  });

  it("shows 'all from base' when all group members are from base image", () => {
    const baseOnlyGroup: GroupInfo = {
      name: "base-tools",
      member_count: 3,
      added_count: 0,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 0,
      effective_included: 0,
      render_state: "inert",
      degradation_reason: null,
      members: [
        {
          name: "bash",
          locked: false,
          overlap_groups: [],
          in_base_image: true,
        },
        {
          name: "systemd",
          locked: false,
          overlap_groups: [],
          in_base_image: true,
        },
        {
          name: "util-linux",
          locked: false,
          overlap_groups: [],
          in_base_image: true,
        },
      ],
    };
    render(
      <PackageList
        mode="single"
        packages={[]}
        repoGroups={allRepos}
        packageGroups={[baseOnlyGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("1 group (all from base)");
  });

  it("shows package count with no 'from base' suffix when no base packages", () => {
    const newOnlyGroup: GroupInfo = {
      name: "new-tools",
      member_count: 2,
      added_count: 2,
      locked_count: 0,
      optional_spillover_count: 0,
      effective_member_count: 2,
      effective_included: 2,
      render_state: "renderable",
      degradation_reason: null,
      members: [
        {
          name: "kubectl",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
        {
          name: "helm",
          locked: false,
          overlap_groups: [],
          in_base_image: false,
        },
      ],
    };
    render(
      <PackageList
        mode="single"
        packages={[]}
        repoGroups={allRepos}
        packageGroups={[newOnlyGroup]}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    const summary = screen.getByTestId("package-list-summary");
    expect(summary).toHaveTextContent("1 group (2 packages)");
    expect(summary).not.toHaveTextContent("from base");
  });

  // --- RPM upload row states (full 5-state contract) ---

  describe("RPM upload rows", () => {
    it("renders upload icon instead of checkbox for needs_upload packages", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      expect(within(row).queryByRole("checkbox")).not.toBeInTheDocument();
      expect(
        within(row).getByLabelText("Upload RPM for custom-agent"),
      ).toBeInTheDocument();
    });

    it("shows orange 'RPM needed' label for needs_upload state", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
        />,
      );
      expect(screen.getByText("RPM needed")).toBeInTheDocument();
    });

    it("shows 'none' as repo text for needs_upload state", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      expect(within(row).getByText("none")).toBeInTheDocument();
    });

    it("shows checkbox and green label after upload (uploaded_excluded)", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "uploaded_excluded")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      expect(within(row).getByRole("checkbox")).toBeInTheDocument();
      expect(screen.getByText("RPM provided")).toBeInTheDocument();
    });

    it("shows 'uploaded' as repo text for uploaded state", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "uploaded_excluded")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      expect(within(row).getByText("uploaded")).toBeInTheDocument();
    });

    // A cached row is a package no carried repo can install, whose RPM the
    // host's dnf cache held at scan time. It may still name a repo (here a
    // disabled one, which the repo column shows), so its label says where
    // the RPM comes from, beside "RPM needed" and "RPM provided", and not
    // that the package has no repo.
    it.each(["cached_excluded", "cached_included"] as const)(
      "labels the %s state by the RPM's source, the host cache",
      (state) => {
        const pkgs = [makePkg("custom-tool", "disabled-repo", false)];
        render(
          <PackageList
            mode="single"
            packages={pkgs}
            repoGroups={allRepos}
            onToggle={vi.fn()}
            onRepoToggle={vi.fn()}
            rpmRowStates={rpmStates("custom-tool", state)}
          />,
        );
        const row = screen.getByTestId("package-row-custom-tool");
        expect(within(row).getByText("RPM from host cache")).toBeInTheDocument();
        expect(within(row).queryByText("No repo")).toBeNull();
        expect(within(row).getByTestId("repo-text")).toHaveTextContent("disabled-repo");
        expect(within(row).getByRole("checkbox")).toBeInTheDocument();
      },
    );

    it("names a cached @commandline package's repo as the repo bar does", () => {
      const pkgs = [makePkg("custom-tool", "@commandline", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-tool", "cached_excluded")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-tool");
      expect(within(row).getByTestId("repo-text")).toHaveTextContent(
        "Local / Manual installs",
      );
    });

    it("mutes row opacity for needs_upload state", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      expect(row.className).toContain("--blocked");
    });

    it("row has aria-live region for state transition announcements", () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "uploaded_excluded")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      const liveRegion = within(row).getByRole("status");
      expect(liveRegion).toHaveAttribute("aria-live", "polite");
    });

    // --- Upload success: focus returns to new checkbox ---

    it("focuses checkbox after upload success replaces upload trigger", async () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      const { rerender } = render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
        />,
      );
      // Simulate upload success — row transitions to uploaded_excluded
      rerender(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "uploaded_excluded")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      const checkbox = within(row).getByRole("checkbox");
      // Wait for rAF focus handoff
      await new Promise((r) => requestAnimationFrame(r));
      expect(document.activeElement).toBe(checkbox);
    });

    it("announces upload success via aria-live", async () => {
      const pkgs = [makePkg("custom-agent", "none", false)];
      const { rerender } = render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
        />,
      );
      rerender(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "uploaded_excluded")}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      const liveRegion = within(row).getByRole("status");
      expect(liveRegion.textContent).toMatch(/RPM provided for custom-agent/);
    });

    // --- Upload removal: focus and announcement ---

    it("announces RPM removal and returns to blocked state", async () => {
      const onRemoveUpload = vi.fn();
      const pkgs = [makePkg("custom-agent", "none", false)];
      const { rerender } = render(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "uploaded_excluded")}
          onRemoveRpmUpload={onRemoveUpload}
        />,
      );
      const user = userEvent.setup();
      // Click the remove button on the "RPM provided" label
      const removeBtn = screen.getByLabelText(
        "Remove uploaded RPM for custom-agent",
      );
      await user.click(removeBtn);
      expect(onRemoveUpload).toHaveBeenCalledWith({ name: "custom-agent", arch: RECORDED_ARCH });

      // Simulate state reverting to needs_upload
      rerender(
        <PackageList
          mode="single"
          packages={pkgs}
          repoGroups={allRepos}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
          rpmRowStates={rpmStates("custom-agent", "needs_upload")}
          onRemoveRpmUpload={onRemoveUpload}
        />,
      );
      const row = screen.getByTestId("package-row-custom-agent");
      const liveRegion = within(row).getByRole("status");
      expect(liveRegion.textContent).toMatch(
        /RPM removed for custom-agent.*upload required/,
      );
      // Checkbox should be hidden again, upload icon back
      expect(within(row).queryByRole("checkbox")).not.toBeInTheDocument();
      expect(
        within(row).getByLabelText("Upload RPM for custom-agent"),
      ).toBeInTheDocument();
    });
  });

  describe("version mismatch info", () => {
    it("shows version mismatch when uploaded_version differs from installed", () => {
      const pkg = {
        ...makePkg("nginx.x86_64", "baseos"),
        uploaded_version: "1.25.0-1.el9",
        installed_version: "1.24.0-1.el9",
      };
      render(
        <PackageList
          mode="single"
          packages={[pkg]}
          repoGroups={[distroRepo]}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
        />,
      );
      const info = screen.getByTestId("version-mismatch-info");
      expect(info).toBeInTheDocument();
      expect(info.textContent).toContain("Uploaded: 1.25.0-1.el9");
      expect(info.textContent).toContain("installed: 1.24.0-1.el9");
    });

    it("does not show version mismatch when uploaded_version is absent", () => {
      const pkg = makePkg("nginx.x86_64", "baseos");
      render(
        <PackageList
          mode="single"
          packages={[pkg]}
          repoGroups={[distroRepo]}
          onToggle={vi.fn()}
          onRepoToggle={vi.fn()}
        />,
      );
      expect(
        screen.queryByTestId("version-mismatch-info"),
      ).not.toBeInTheDocument();
    });
  });
});

describe("the package lists' structure and focus", () => {
  const tabStops = () =>
    screen.getAllByTestId(/^package-row-/).filter((r) => r.tabIndex === 0).map((r) => r.dataset.testid);

  function renderFleet(view = aggregate3View, onToggle = vi.fn()) {
    const { packages, repoGroups } = recordedFleet(view);
    render(
      <PackageList
        mode="aggregate"
        packages={packages}
        repoGroups={repoGroups}
        onToggle={onToggle}
        onRepoToggle={vi.fn()}
      />,
    );
    return onToggle;
  }

  it("a fleet's packages have one row in the Tab order, with its controls", async () => {
    const user = userEvent.setup();
    renderFleet();
    const rows = within(screen.getByRole("list", { name: "Packages" })).getAllByRole("listitem");
    expect(tabStops()).toEqual([rows[0].dataset.testid]);
    act(() => rows[0].focus());
    await user.keyboard("j");
    expect(rows[1]).toHaveFocus();
    expect(tabStops()).toEqual([rows[1].dataset.testid]);
    await user.tab();
    expect(within(rows[1]).getByRole("checkbox")).toHaveFocus();
    await user.tab();
    expect(within(rows[1]).getByTestId("disposition-fleet")).toHaveFocus();
    await user.tab();
    expect(screen.getByTestId("package-list")).not.toContainElement(
      document.activeElement as HTMLElement,
    );
  });

  it("a fleet's package row is named by the package and its state", () => {
    renderFleet();
    expect(screen.getByRole("listitem", { name: "bash.x86_64, included" })).toBeInTheDocument();
    expect(
      screen.getByRole("listitem", { name: "vim-enhanced.x86_64, excluded" }),
    ).toBeInTheDocument();
  });

  it("a cancelled confirmation asked for from a fleet row gives that row the focus", async () => {
    const user = userEvent.setup();
    const onToggle = renderFleet(fleetRowsView);
    const row = screen.getByTestId("package-row-localtool.x86_64");
    act(() => row.focus());
    await user.keyboard(" ");
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(row).toHaveFocus());
    expect(onToggle).not.toHaveBeenCalled();
  });

  it("a single host keeps every switch in the Tab order and no row", () => {
    render(
      <PackageList
        mode="single"
        packages={[makePkg("bash", "baseos"), makePkg("curl", "baseos")]}
        repoGroups={allRepos}
        onToggle={vi.fn()}
        onRepoToggle={vi.fn()}
      />,
    );
    expect(tabStops()).toEqual([]);
    expect(screen.getAllByRole("checkbox").map((c) => c.tabIndex)).toEqual([0, 0]);
  });
});
