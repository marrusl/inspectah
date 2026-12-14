/**
 * One case per row of the convergence spec's § 9.2 kind table that the
 * variant view, the detail pane and the version disclosures render, each
 * from a recorded body (§ 9.4): the `aggregate-3` chrony file, the
 * twenty-host fleet's compose file, the recorded no-selected-variant
 * fleet, and the variant-kinds fleet (`e2e_fixtures_test`), where `var-d`
 * differs from the other three hosts in every kind.
 *
 * Not here: the locked machine-identity row, whose read-only values are
 * the machine-state rows' own task.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { VariantView } from "../VariantView";
import { ItemDetailPane } from "../ItemDetailPane";
import { DiffDrawer } from "../DiffDrawer";
import { RepoFileVersions } from "../RepoFileVersions";
import { UnownedRepoFiles } from "../UnownedRepoFiles";
import { VersionsDisclosure } from "../VersionsDisclosure";
import { FcontextRuleList, KernelArgumentList } from "../FleetLists";
import { fetchAggregateDiff } from "../../../api/aggregate-client";
import type { AggregateDiffResponse, AggregateItem } from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../../hooks/useAggregateDiff";
import aggregateDiffJson from "../../../../e2e/fixtures/post-responses/aggregate-diff/success.json";
import {
  aggregate3View,
  fleetRowsView,
  noSelectionView,
  recordedRow,
  repoFileDiff,
  rowsOf,
  unitStatesView,
  variantKindsView,
} from "./recordedRows";

vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: vi.fn(),
  fetchAggregateDiff: vi.fn(),
}));

/** The recorded chrony diff, a second body to tell two drawers apart. */
const chronyDiff = aggregateDiffJson as unknown as AggregateDiffResponse;

const ODD = "var-d.example.com";
const THREE = ["var-a.example.com", "var-b.example.com", "var-c.example.com"];

beforeEach(() => {
  vi.mocked(fetchAggregateDiff).mockReset();
});

function makeAck(): UseVariantAckResult {
  return {
    isAcked: () => false,
    getStatus: () => "unreviewed" as const,
    confirm: vi.fn(),
    unconfirm: vi.fn(),
    markChanged: vi.fn(),
    unackedCount: 0,
    totalCount: 0,
  };
}

function makeDiffHook(overrides: Partial<UseAggregateDiffResult> = {}): UseAggregateDiffResult {
  return {
    fetchDiff: vi.fn(),
    diff: null,
    isLoading: false,
    error: null,
    clearDiff: vi.fn(),
    ...overrides,
  };
}

/** The variant-kinds row of `sectionId` whose item kind is `kind`. */
function kindRow(sectionId: string, kind: string): AggregateItem {
  const section = variantKindsView.sections.find((s) => s.id === sectionId);
  if (!section) throw new Error(`no ${sectionId} section in the recording`);
  const rows = rowsOf(section).filter((r) => r.item_id.kind === kind);
  if (rows.length !== 1) throw new Error(`${rows.length} ${kind} rows in ${sectionId}`);
  return structuredClone(rows[0]);
}

/** The variant-kinds repo file at `name`.repo. */
function repoFile(name: string) {
  const file = variantKindsView.repo_files.find(
    (f) => f.item_id.key.path === `/etc/yum.repos.d/${name}.repo`,
  );
  if (!file) throw new Error(`no ${name}.repo in the recording`);
  return file;
}

function renderVariantView(item: AggregateItem, diffHook = makeDiffHook()) {
  const onSelect = vi.fn();
  render(
    <VariantView item={item} ack={makeAck()} onSelectVariant={onSelect} diffHook={diffHook} />,
  );
  return { onSelect, diffHook };
}

describe("§ 9.2 kinds with a picker", () => {
  it("Config: each version shows its own host count and hosts, and diffs against the selected", async () => {
    const item = recordedRow(aggregate3View, "config", "/etc/chrony.conf");
    const { diffHook } = renderVariantView(item);
    const options = screen.getAllByTestId("variant-option");
    expect(options).toHaveLength(item.variants!.options.length);
    item.variants!.options.forEach((option, i) => {
      const count = option.host_count === 1 ? "1 host" : `${option.host_count} hosts`;
      expect(options[i]).toHaveTextContent(count);
      expect(options[i]).toHaveTextContent(option.hosts.join(", "));
    });

    const other = item.variants!.options.find((o) => !o.selected)!;
    await userEvent.click(screen.getByRole("button", { name: /diff vs selected/i }));
    expect(diffHook.fetchDiff).toHaveBeenCalledWith(
      item.item_id,
      item.variants!.selected,
      other.hash,
    );
  });

  it("Compose: the recorded versions are offered with their counts, a choice selects one, no diff", async () => {
    const item = recordedRow(fleetRowsView, "containers", "/srv/app/compose.yaml");
    const { onSelect } = renderVariantView(item);
    const options = screen.getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent("12 hosts");
    expect(options[1]).toHaveTextContent("8 hosts");
    const other = item.variants!.options.find((o) => !o.selected)!;
    await userEvent.click(screen.getByDisplayValue(other.hash));
    expect(onSelect).toHaveBeenCalledWith(item.item_id, other.hash);
    // The diff endpoint accepts config and repo files only.
    expect(screen.queryByRole("button", { name: /diff vs selected/i })).toBeNull();
  });

  it("Language environment: the package comparison shows each version's packages", () => {
    renderVariantView(kindRow("language_packages", "LanguageEnv"));
    const comparison = screen.getByTestId("variant-package-comparison");
    const flask = within(comparison).getByText("flask").closest("tr")!;
    expect(flask).toHaveTextContent("2.3.3");
    expect(flask).toHaveTextContent("3.0.0");
    expect(within(comparison).getByText("requests").closest("tr")).toHaveTextContent("common");
  });

  // RubyGems installs versions side by side, so one host's environment can
  // list `rake` twice. The comparison shows every version a host holds, and
  // two hosts holding the same set are the same.
  it("Language environment: a package held at two versions shows both", () => {
    const item = kindRow("language_packages", "LanguageEnv");
    const payload = item.variant_payload;
    if (payload?.kind !== "language_env") throw new Error("not a language env payload");
    const [first, second] = payload.variant_packages;
    const rake = (detected_version: string) => ({ name: "rake", detected_version, pinned: false });
    first.packages = [rake("13.1.0"), rake("12.3.3")];
    second.packages = [rake("12.3.3"), rake("13.1.0")];
    payload.variant_packages = [first, second];
    renderVariantView(item);
    const comparison = screen.getByTestId("variant-package-comparison");
    const row = within(comparison).getByText("rake").closest("tr")!;
    const cells = within(row).getAllByRole("cell");
    expect(cells[1]).toHaveTextContent("12.3.3, 13.1.0");
    expect(cells[2]).toHaveTextContent("12.3.3, 13.1.0");
    expect(row).toHaveTextContent("common");
  });

  it("Unmanaged file with two offered builds: a picker over them, the link listed apart by its target", () => {
    renderVariantView(recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/bin"));
    expect(screen.getAllByRole("radio")).toHaveLength(2);
    const entries = within(screen.getByTestId("variant-unshipped")).getAllByTestId(
      "variant-unshipped-entry",
    );
    expect(entries).toHaveLength(1);
    expect(entries[0]).toHaveTextContent(
      `Symlink A link to /usr/local/bin/tool. Held by 1 host. ${ODD}`,
    );
    expect(within(entries[0]).queryByText("Kept")).toBeNull();
    expect(
      within(screen.getByTestId("variant-metadata-comparison")).getAllByRole("row"),
    ).toHaveLength(3);
  });

  it("Unmanaged file with one offered build: no picker, the link listed with its host", () => {
    const item = recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/helper");
    expect(item.variants).toBeUndefined();
    render(<ItemDetailPane item={item} sectionId="unmanaged_files" />);
    expect(screen.queryByRole("radio")).toBeNull();
    expect(
      within(screen.getByTestId("variant-unshipped")).getByTestId("variant-unshipped-entry"),
    ).toHaveTextContent("A link to /usr/local/bin/tool. Held by 1 host. var-a.example.com");
  });

  it("Unmanaged file with no offered entry: each link by its target, the kept one marked", () => {
    const item = recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/current");
    expect(item.variants).toBeUndefined();
    render(<ItemDetailPane item={item} sectionId="unmanaged_files" />);
    const entries = within(screen.getByTestId("variant-unshipped")).getAllByTestId(
      "variant-unshipped-entry",
    );
    expect(entries).toHaveLength(2);
    expect(entries[0]).toHaveTextContent(
      `Symlink Kept A link to /opt/tool/releases/1. Held by 3 hosts. ${THREE.join(", ")}`,
    );
    expect(entries[1]).toHaveTextContent(
      `Symlink A link to /opt/tool/releases/2. Held by 1 host. ${ODD}`,
    );
  });

  it("Repo file: its versions open from the file, with their counts, and diff by the RepoFile id", async () => {
    vi.mocked(fetchAggregateDiff).mockResolvedValue(repoFileDiff);
    const file = repoFile("vendor");
    const onSelect = vi.fn();
    render(<RepoFileVersions file={file} ack={makeAck()} onSelectVariant={onSelect} pending={false} />);
    const disclosure = screen.getByRole("button", { name: "2 versions of vendor.repo" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("radio")).toBeNull();

    await userEvent.click(disclosure);
    expect(disclosure).toHaveAttribute("aria-expanded", "true");
    const options = screen.getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent(`3 hosts: ${THREE.join(", ")}`);
    expect(options[1]).toHaveTextContent(`1 host: ${ODD}`);

    const other = file.variants.options.find((o) => !o.selected)!;
    await userEvent.click(screen.getByRole("button", { name: /diff vs selected/i }));
    expect(fetchAggregateDiff).toHaveBeenCalledWith({
      item_id: { kind: "RepoFile", key: { path: "/etc/yum.repos.d/vendor.repo" } },
      base: file.variants.selected,
      target: other.hash,
    });
    await screen.findByTestId("diff-drawer");
    await userEvent.click(screen.getByDisplayValue(other.hash));
    expect(onSelect).toHaveBeenCalledWith(file.item_id, other.hash);
  });

  it("Repo file no repo owns: offered under Repositories on its own", () => {
    const owned = new Set(variantKindsView.repo_groups.flatMap((g) => g.owns));
    const unowned = variantKindsView.repo_files.filter((f) => !owned.has(f.item_id.key.path));
    expect(unowned.map((f) => f.item_id.key.path)).toEqual(["/etc/yum.repos.d/redhat.repo"]);
    render(
      <UnownedRepoFiles
        files={unowned}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        pendingKeys={new Set()}
      />,
    );
    const block = screen.getByRole("region", { name: "Repo files no repo switch owns" });
    expect(within(block).getByRole("button", { name: "2 versions of redhat.repo" })).toBeVisible();
  });

  it("Repo files: two open pickers keep their own comparison, names and drawers", async () => {
    vi.mocked(fetchAggregateDiff).mockImplementation(async (req) =>
      JSON.stringify(req.item_id).includes("vendor") ? repoFileDiff : chronyDiff,
    );
    render(
      <>
        <RepoFileVersions file={repoFile("vendor")} ack={makeAck()} onSelectVariant={vi.fn()} pending={false} />
        <RepoFileVersions file={repoFile("extra")} ack={makeAck()} onSelectVariant={vi.fn()} pending={false} />
        <RepoFileVersions file={repoFile("vendor")} ack={makeAck()} onSelectVariant={vi.fn()} pending={false} />
      </>,
    );
    for (const button of screen.getAllByRole("button", { name: /versions of/ })) {
      await userEvent.click(button);
    }
    const groups = screen.getAllByRole("radiogroup");
    const names = groups.map((g) => within(g).getAllByRole("radio")[0].getAttribute("name"));
    expect(new Set(names).size).toBe(3);

    const diffLinks = screen.getAllByRole("button", { name: /diff vs selected/i });
    await userEvent.click(diffLinks[0]);
    await userEvent.click(diffLinks[1]);
    const drawers = await screen.findAllByTestId("diff-drawer");
    expect(drawers).toHaveLength(2);
    await waitFor(() => expect(drawers[0]).toHaveTextContent("mirror2"));
    expect(drawers[1]).toHaveTextContent("pool 2.rhel.pool.ntp.org");

    await userEvent.click(within(drawers[1]).getByRole("button", { name: "Close" }));
    expect(screen.getAllByTestId("diff-drawer")).toHaveLength(1);
    expect(screen.getByTestId("diff-drawer")).toHaveTextContent("mirror2");
  });

  it("Repo file: the diff drawer names the selected version as the - side and the other as +", () => {
    render(
      <DiffDrawer
        diff={repoFileDiff}
        isLoading={false}
        error={null}
        onRetry={vi.fn()}
        onClose={vi.fn()}
        baseLabel="3f2a (var-a) [selected]"
        targetLabel="9b10 (var-d)"
      />,
    );
    expect(screen.getByTestId("diff-drawer-title")).toHaveTextContent(
      "Diff: - 3f2a (var-a) [selected] + 9b10 (var-d)",
    );
    const lines = screen.getAllByText(/mirror[12]\.example\.invalid/);
    expect(lines.map((l) => l.closest(".diff-drawer__line")!.className)).toEqual([
      "diff-drawer__line diff-drawer__line--delete",
      "diff-drawer__line diff-drawer__line--insert",
    ]);
  });

  it("Carriable machine state whose hosts differ: its versions with their hosts, diffed by its Config id", async () => {
    vi.mocked(fetchAggregateDiff).mockResolvedValue(chronyDiff);
    const row = variantKindsView.machine_state.find(
      (r) => r.path === "/etc/rhsm/syspurpose/syspurpose.json",
    )!;
    expect(row.disposition).toMatchObject({ reason: { kind: "machine_state_varies" } });
    render(
      <VersionsDisclosure
        itemId={row.item_id!}
        variants={row.variants!}
        path={row.path}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        pending={false}
        testId="versions"
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "2 versions of syspurpose.json" }));
    const options = screen.getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent(`3 hosts: ${THREE.join(", ")}`);
    expect(options[1]).toHaveTextContent(`1 host: ${ODD}`);
    await userEvent.click(screen.getByRole("button", { name: /diff vs selected/i }));
    expect(fetchAggregateDiff).toHaveBeenCalledWith(
      expect.objectContaining({ item_id: row.item_id }),
    );
  });
});

describe("§ 9.2 kinds with a payload and no picker", () => {
  it("Unit state: the kept state with its hosts, and the other state with its own hosts", () => {
    render(<ItemDetailPane item={kindRow("units", "Unit")} sectionId="units" />);
    const detail = screen.getByTestId("detail-unit-state");
    expect(detail).toHaveTextContent(
      `Enabled on 3 hosts, the state the fleet keeps. ${THREE.join(", ")}`,
    );
    expect(within(detail).getAllByTestId("variant-detail-other").map((e) => e.textContent)).toEqual([
      `Disabled on 1 host, a state the fleet does not keep. ${ODD}`,
    ]);
  });

  it("Unit state held three ways: each losing state with its own count and host", () => {
    const item = recordedRow(unitStatesView, "units", "chronyd.service");
    render(<ItemDetailPane item={item} sectionId="units" />);
    const detail = screen.getByTestId("detail-unit-state");
    expect(detail).toHaveTextContent(
      "Enabled on 1 host, the state the fleet keeps. us-a.example.com",
    );
    expect(within(detail).getAllByTestId("variant-detail-other").map((e) => e.textContent)).toEqual([
      "Disabled on 1 host, a state the fleet does not keep. us-b.example.com",
      "Masked on 1 host, a state the fleet does not keep. us-c.example.com",
    ]);
    expect(detail).not.toHaveTextContent("Another state");
  });

  it("SELinux port label with three labels: each losing label keeps its own host count", () => {
    const item = recordedRow(variantKindsView, "selinux", "tcp:8443");
    render(<ItemDetailPane item={item} sectionId="selinux" />);
    const detail = screen.getByTestId("detail-payloads");
    expect(detail).toHaveTextContent("Kept Held by 2 hosts. var-a.example.com, var-b.example.com");
    expect(within(detail).getAllByTestId("variant-detail-other").map((e) => e.textContent)).toEqual([
      "Another version is held by 1 host.",
      "Another version is held by 1 host.",
    ]);
    expect(within(detail).getByTestId("variant-detail-other-hosts")).toHaveTextContent(
      `var-c.example.com, ${ODD}`,
    );
  });

  it("Tuned profile: each value with its hosts, the kept one marked, and no chooser", () => {
    render(<ItemDetailPane item={kindRow("system_tuning", "TunedSelection")} sectionId="system_tuning" />);
    const rows = within(screen.getByTestId("detail-values")).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(2);
    const cells = (row: HTMLElement) => within(row).getAllByRole("cell").map((c) => c.textContent);
    expect(cells(rows[0])).toEqual([
      "throughput-performance Kept",
      `Held by 3 hosts. ${THREE.join(", ")}`,
    ]);
    expect(cells(rows[1])).toEqual(["virtual-guest ", `Held by 1 host. ${ODD}`]);
    expect(screen.queryByRole("radio")).toBeNull();
  });

  it("Default target: each value with its hosts, the kept one marked", () => {
    render(<ItemDetailPane item={kindRow("units", "DefaultTarget")} sectionId="units" />);
    const rows = within(screen.getByTestId("detail-values")).getAllByRole("row").slice(1);
    expect(rows[0]).toHaveTextContent("multi-user.target Kept");
    expect(rows[1]).toHaveTextContent("graphical.target");
    expect(rows[1]).toHaveTextContent(`Held by 1 host. ${ODD}`);
  });

  it("SELinux file-context rule: its values with their hosts, its reason and advisory, no switch", () => {
    render(<FcontextRuleList rows={variantKindsView.fcontext_rules} />);
    const rule = screen.getAllByTestId("fcontext-rule")[0];
    expect(rule).toHaveTextContent("/srv/www(/.*)?");
    expect(within(rule).queryByRole("checkbox")).toBeNull();
    expect(within(rule).getByTestId("disposition-state")).toHaveTextContent("Excluded");
    expect(within(rule).getByTestId("disposition-reason-label")).toHaveTextContent(
      "Value differs across hosts",
    );
    expect(within(rule).getByTestId("disposition-advisory")).toHaveAttribute(
      "data-key",
      "payload_differs",
    );
    expect(within(rule).getByTestId("disposition-fleet")).toHaveTextContent("on 4/4");
    const values = within(rule).getAllByTestId("fcontext-value");
    expect(values[0]).toHaveTextContent(
      `system_u:object_r:httpd_sys_content_t:s0 Kept Held by 3 hosts. ${THREE.join(", ")}`,
    );
    expect(values[1]).toHaveTextContent(`system_u:object_r:httpd_sys_rw_content_t:s0 Held by 1 host. ${ODD}`);
  });

  it("Unparsed file-context line: as written, read-only, with its hosts", () => {
    render(<FcontextRuleList rows={variantKindsView.fcontext_rules} onToggle={vi.fn()} />);
    const line = screen.getByTestId("fcontext-unparsed");
    expect(line).toHaveTextContent(
      "/srv/legacy -z bogus_t Not parsed Held by 3 hosts. var-b.example.com, var-c.example.com, var-d.example.com",
    );
    expect(within(line).queryByRole("checkbox")).toBeNull();
  });

  it("Kernel argument: each value with its hosts, the winner marked, carried, with its advisory", () => {
    render(<KernelArgumentList args={variantKindsView.kernel_arguments} />);
    const row = screen.getByTestId("kernel-argument-hugepages");
    expect(row).toHaveTextContent("Carried");
    const values = within(row).getAllByTestId("kernel-argument-value");
    expect(values[0]).toHaveTextContent(`hugepages=1024 Kept Held by 3 hosts. ${THREE.join(", ")}`);
    expect(values[1]).toHaveTextContent(`hugepages=2048 Held by 1 host. ${ODD}`);
    expect(within(row).getByTestId("fleet-advisory")).toHaveAttribute("data-key", "payload_differs");
  });
});

describe("the variant view's selection", () => {
  it("disables every option while a selection is in flight", () => {
    render(
      <VariantView
        item={recordedRow(aggregate3View, "config", "/etc/chrony.conf")}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
        pending
      />,
    );
    for (const radio of screen.getAllByRole("radio")) expect(radio).toBeDisabled();
  });

  it("says, from the catalog, that nothing ships when no version is selected", () => {
    const item = recordedRow(noSelectionView, "config", "/etc/sysctl.d/90-x.conf");
    expect(item.variants!.selected).toBe("");
    renderVariantView(item);
    expect(screen.getByTestId("variant-selection-status")).toHaveTextContent(
      "No version is selected, so nothing at this path ships.",
    );
  });

  it("names a selected version the options do not list", () => {
    const item = recordedRow(aggregate3View, "config", "/etc/chrony.conf");
    // No fleet the merge builds sends this: the server takes `selected`
    // from its own options. The view still says what ships if one did.
    item.variants = { ...item.variants!, selected: "0123456789abcdef" };
    renderVariantView(item);
    expect(screen.getByTestId("variant-selection-status")).toHaveTextContent(
      "The selected version 01234567 is not among the versions listed.",
    );
  });
});

describe("the value rows' choice and the file-context switch (spec § 9.3)", () => {
  it("names the default target's radio group and shows values, with no diff", () => {
    render(
      <VariantView
        item={kindRow("units", "DefaultTarget")}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );
    const group = screen.getByRole("radiogroup", { name: "Default target value" });
    const options = within(group).getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent(`multi-user.target 3 hosts: ${THREE.join(", ")}`);
    expect(options[1]).toHaveTextContent(`graphical.target 1 host: ${ODD}`);
    expect(screen.queryByRole("button", { name: "Diff vs selected" })).toBeNull();
    // Included: no image-default line.
    expect(screen.queryByTestId("variant-image-default")).toBeNull();
  });

  it("names the tuned profile's radio group and, with the switch off, says the image default is used and stays operable", async () => {
    const item = kindRow("system_tuning", "TunedSelection");
    expect(item.disposition).toMatchObject({ kind: "decided", include: false });
    const onSelect = vi.fn();
    render(
      <VariantView item={item} ack={makeAck()} onSelectVariant={onSelect} diffHook={makeDiffHook()} />,
    );
    const group = screen.getByRole("radiogroup", { name: "Tuned profile" });
    expect(screen.getByTestId("variant-image-default")).toHaveTextContent(
      "This row is off, so the image keeps its own default. The value chosen here applies once the row is included.",
    );
    const other = within(group).getByRole("radio", { name: /virtual-guest/ });
    expect(other).not.toBeDisabled();
    await userEvent.click(other);
    const hash = item.variants!.options.find((o) => o.value === "virtual-guest")!.hash;
    expect(onSelect).toHaveBeenCalledWith({ kind: "TunedSelection" }, hash);
  });

  it("offers a kernel argument's values in its chooser, named by the argument, with no diff", async () => {
    const item = kindRow("system_tuning", "KernelArgument");
    const onSelect = vi.fn();
    render(
      <VariantView item={item} ack={makeAck()} onSelectVariant={onSelect} diffHook={makeDiffHook()} />,
    );
    const group = screen.getByRole("radiogroup", { name: "hugepages value" });
    const options = within(group).getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent("hugepages=1024 3 hosts");
    expect(options[1]).toHaveTextContent("hugepages=2048 1 host");
    await userEvent.click(within(options[1]).getByRole("button", { name: "Show 1 host" }));
    expect(options[1]).toHaveTextContent(ODD);
    expect(screen.queryByRole("button", { name: "Diff vs selected" })).toBeNull();
    expect(screen.queryByTestId("variant-image-default")).toBeNull();
    await userEvent.click(within(group).getByRole("radio", { name: /hugepages=2048/ }));
    const hash = item.variants!.options.find((o) => o.value === "hugepages=2048")!.hash;
    expect(onSelect).toHaveBeenCalledWith(item.item_id, hash);
  });

  it("keeps the generic name on a content row's radio group", () => {
    render(
      <VariantView
        item={recordedRow(aggregate3View, "config", "/etc/chrony.conf")}
        ack={makeAck()}
        onSelectVariant={vi.fn()}
        diffHook={makeDiffHook()}
      />,
    );
    expect(screen.getByRole("radiogroup", { name: "Variant options" })).toBeInTheDocument();
  });

  it("opens the file-context confirmation naming each value's hosts; cancel sends nothing, confirm acknowledges", async () => {
    const onToggle = vi.fn();
    render(<FcontextRuleList rows={variantKindsView.fcontext_rules} onToggle={onToggle} />);
    const row = variantKindsView.fcontext_rules[0];
    if (row.kind !== "rule") throw new Error("the first row is a rule");
    const toggle = within(screen.getAllByTestId("fcontext-rule")[0]).getByRole("checkbox", {
      name: "/srv/www(/.*)?",
    });

    await userEvent.click(toggle);
    const dialog = await screen.findByRole("dialog", {
      name: "Include a rule the hosts set differently?",
    });
    const values = within(within(dialog).getByTestId("confirm-fcontext-values")).getAllByRole(
      "listitem",
    );
    expect(values.map((v) => v.textContent)).toEqual([
      `system_u:object_r:httpd_sys_content_t:s0 Kept Held by 3 hosts. ${THREE.join(", ")}`,
      `system_u:object_r:httpd_sys_rw_content_t:s0 Held by 1 host. ${ODD}`,
    ]);
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onToggle).not.toHaveBeenCalled();

    await userEvent.click(toggle);
    await userEvent.click(
      within(await screen.findByRole("dialog")).getByRole("button", { name: "Include in image" }),
    );
    expect(onToggle).toHaveBeenCalledTimes(1);
    expect(onToggle).toHaveBeenCalledWith(row.item_id, true, true);
  });

  it("switches a plain file-context rule with no confirmation, and holds a pending one", async () => {
    const onToggle = vi.fn();
    const row = variantKindsView.fcontext_rules[1];
    if (row.kind !== "rule") throw new Error("the second row is a rule");
    const { rerender } = render(
      <FcontextRuleList rows={variantKindsView.fcontext_rules} onToggle={onToggle} />,
    );
    const toggle = within(screen.getAllByTestId("fcontext-rule")[1]).getByRole("checkbox", {
      name: "/srv/home",
    });
    await userEvent.click(toggle);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(onToggle).toHaveBeenCalledWith(row.item_id, false, false);

    rerender(
      <FcontextRuleList
        rows={variantKindsView.fcontext_rules}
        onToggle={onToggle}
        pendingKeys={new Set([JSON.stringify(row.item_id)])}
      />,
    );
    expect(
      within(screen.getAllByTestId("fcontext-rule")[1]).getByRole("checkbox"),
    ).toBeDisabled();
  });
});
