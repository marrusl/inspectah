/**
 * One case per row of the convergence spec's § 9.2 kind table that the
 * variant view and the detail pane render, each from a recorded body
 * (§ 9.4): the `aggregate-3` chrony file, the twenty-host fleet's compose
 * file, and the variant-kinds fleet (`e2e_fixtures_test`), where `var-d`
 * differs from the other three hosts in every kind.
 *
 * Not here: the carriable machine-state row (`machine_state_varies`),
 * whose fleet row the server sends without variants, and the locked
 * machine-identity row; both are the machine-state rows' own task.
 */
import { describe, it, expect, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { VariantView } from "../VariantView";
import { ItemDetailPane } from "../ItemDetailPane";
import { DiffDrawer } from "../DiffDrawer";
import { RepoFileVersions } from "../RepoFileVersions";
import { FcontextRuleList, KernelArgumentList } from "../FleetLists";
import type { AggregateItem } from "../../../api/types";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../../hooks/useAggregateDiff";
import {
  aggregate3View,
  fleetRowsView,
  recordedRow,
  repoFileDiff,
  rowsOf,
  variantKindsView,
} from "./recordedRows";

const ODD = "var-d.example.com";
const THREE = ["var-a.example.com", "var-b.example.com", "var-c.example.com"];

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

function renderVariantView(item: AggregateItem, sectionId: string, diffHook = makeDiffHook()) {
  const onSelect = vi.fn();
  render(
    <VariantView
      item={item}
      ack={makeAck()}
      onSelectVariant={onSelect}
      diffHook={diffHook}
      sectionId={sectionId}
    />,
  );
  return { onSelect, diffHook };
}

describe("§ 9.2 kinds with a picker", () => {
  it("Config: each version shows its own host count and hosts, and diffs against the selected", async () => {
    const item = recordedRow(aggregate3View, "configs", "/etc/chrony.conf");
    const { diffHook } = renderVariantView(item, "configs");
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

  it("Compose: the recorded versions are offered with their counts, and a choice selects one", async () => {
    const item = recordedRow(fleetRowsView, "compose", "/srv/app/compose.yaml");
    const { onSelect } = renderVariantView(item, "compose");
    const options = screen.getAllByTestId("variant-option");
    expect(options[0]).toHaveTextContent("12 hosts");
    expect(options[1]).toHaveTextContent("8 hosts");
    const other = item.variants!.options.find((o) => !o.selected)!;
    await userEvent.click(screen.getByDisplayValue(other.hash));
    expect(onSelect).toHaveBeenCalledWith(item.item_id, other.hash);
    // The diff endpoint accepts config and repo files only, so a compose
    // file's versions offer no diff the server would refuse.
    expect(screen.queryByRole("button", { name: /diff vs selected/i })).toBeNull();
  });

  it("Language environment: the package comparison shows each version's packages", () => {
    const item = kindRow("language_packages", "LanguageEnv");
    renderVariantView(item, "language_packages");
    const comparison = screen.getByTestId("variant-package-comparison");
    const flask = within(comparison).getByText("flask").closest("tr")!;
    expect(flask).toHaveTextContent("2.3.3");
    expect(flask).toHaveTextContent("3.0.0");
    expect(within(comparison).getByText("requests").closest("tr")).toHaveTextContent("common");
  });

  it("Unmanaged file with two offered builds: a picker over them, the link listed apart with its host", () => {
    const item = recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/bin");
    renderVariantView(item, "unmanaged_files");
    expect(screen.getAllByRole("radio")).toHaveLength(2);
    const unshipped = screen.getByTestId("variant-unshipped");
    const entries = within(unshipped).getAllByTestId("variant-unshipped-entry");
    expect(entries).toHaveLength(1);
    expect(entries[0]).toHaveTextContent("Symlink");
    expect(entries[0]).toHaveTextContent(`1 host: ${ODD}`);
    expect(entries[0]).not.toHaveTextContent("kept");
    // The metadata comparison still lists the offered builds only.
    expect(
      within(screen.getByTestId("variant-metadata-comparison")).getAllByRole("row"),
    ).toHaveLength(3);
  });

  it("Unmanaged file with one offered build: no picker, the link listed with its host", () => {
    const item = recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/helper");
    expect(item.variants).toBeUndefined();
    render(<ItemDetailPane item={item} sectionId="unmanaged_files" />);
    expect(screen.queryByRole("radio")).toBeNull();
    const entry = within(screen.getByTestId("variant-unshipped")).getByTestId(
      "variant-unshipped-entry",
    );
    expect(entry).toHaveTextContent("Symlink");
    expect(entry).toHaveTextContent("1 host: var-a.example.com");
  });

  it("Unmanaged file with no offered entry: every entry with its hosts, the one the path keeps marked", () => {
    const item = recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/current");
    expect(item.variants).toBeUndefined();
    render(<ItemDetailPane item={item} sectionId="unmanaged_files" />);
    const entries = within(screen.getByTestId("variant-unshipped")).getAllByTestId(
      "variant-unshipped-entry",
    );
    expect(entries).toHaveLength(2);
    expect(entries[0]).toHaveTextContent(`Symlink (kept) on 3 hosts: ${THREE.join(", ")}`);
    expect(entries[1]).toHaveTextContent(`Symlink on 1 host: ${ODD}`);
  });

  it("Repo file: its versions open from the file, with their counts, and diff by the RepoFile id", async () => {
    const [file] = variantKindsView.repo_files;
    const diffHook = makeDiffHook();
    const onSelect = vi.fn();
    render(
      <RepoFileVersions
        file={file}
        ack={makeAck()}
        onSelectVariant={onSelect}
        diffHook={diffHook}
        pending={false}
      />,
    );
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
    expect(diffHook.fetchDiff).toHaveBeenCalledWith(
      { kind: "RepoFile", key: { path: "/etc/yum.repos.d/vendor.repo" } },
      file.variants.selected,
      other.hash,
    );
    await userEvent.click(screen.getByDisplayValue(other.hash));
    expect(onSelect).toHaveBeenCalledWith(file.item_id, other.hash);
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
});

describe("§ 9.2 kinds with a payload and no picker", () => {
  it("Unit state: the kept state with its hosts, and the hosts of another state", () => {
    const item = kindRow("units", "Unit");
    render(<ItemDetailPane item={item} sectionId="units" />);
    const detail = screen.getByTestId("detail-unit-state");
    expect(detail).toHaveTextContent(`enabled on 3 hosts: ${THREE.join(", ")}`);
    expect(detail).toHaveTextContent(`Another state on 1 host: ${ODD}`);
    expect(screen.queryByRole("radio")).toBeNull();
  });

  it("SELinux port label: the kept payload's hosts and the other payload's", () => {
    const item = kindRow("selinux", "SelinuxPort");
    render(<ItemDetailPane item={item} sectionId="selinux" />);
    const detail = screen.getByTestId("detail-payloads");
    expect(detail).toHaveTextContent(`Kept version on 3 hosts: ${THREE.join(", ")}`);
    expect(detail).toHaveTextContent(`1 other version on 1 host: ${ODD}`);
  });

  it("Tuned profile: each value with its hosts, the kept one marked, and no chooser", () => {
    const item = kindRow("system_tuning", "TunedSelection");
    render(<ItemDetailPane item={item} sectionId="system_tuning" />);
    const rows = within(screen.getByTestId("detail-values")).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("throughput-performance");
    expect(rows[0]).toHaveTextContent("kept");
    expect(rows[0]).toHaveTextContent(`3 hosts: ${THREE.join(", ")}`);
    expect(rows[1]).toHaveTextContent("virtual-guest");
    expect(rows[1]).not.toHaveTextContent("kept");
    expect(rows[1]).toHaveTextContent(`1 host: ${ODD}`);
    expect(screen.queryByRole("radio")).toBeNull();
  });

  it("Default target: each value with its hosts, the kept one marked", () => {
    const item = kindRow("units", "DefaultTarget");
    render(<ItemDetailPane item={item} sectionId="units" />);
    const rows = within(screen.getByTestId("detail-values")).getAllByRole("row").slice(1);
    expect(rows[0]).toHaveTextContent("multi-user.target");
    expect(rows[0]).toHaveTextContent("kept");
    expect(rows[1]).toHaveTextContent("graphical.target");
    expect(rows[1]).toHaveTextContent(`1 host: ${ODD}`);
  });

  it("SELinux file-context rule: its values with their hosts, its reason and advisory, no switch", () => {
    render(<FcontextRuleList rows={variantKindsView.fcontext_rules} />);
    const rule = screen.getByTestId("fcontext-rule");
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
    expect(values[0]).toHaveTextContent("system_u:object_r:httpd_sys_content_t:s0");
    expect(values[0]).toHaveTextContent(`3 hosts: ${THREE.join(", ")}`);
    expect(values[1]).toHaveTextContent("system_u:object_r:httpd_sys_rw_content_t:s0");
    expect(values[1]).toHaveTextContent(`1 host: ${ODD}`);
  });

  it("Kernel argument: each value with its hosts, the winner marked, carried, with its advisory", () => {
    render(<KernelArgumentList args={variantKindsView.kernel_arguments} />);
    const row = screen.getByTestId("kernel-argument-hugepages");
    expect(row).toHaveTextContent("Carried");
    const values = within(row).getAllByTestId("kernel-argument-value");
    expect(values[0]).toHaveTextContent("hugepages=1024");
    expect(values[0]).toHaveTextContent("kept");
    expect(values[0]).toHaveTextContent(`3 hosts: ${THREE.join(", ")}`);
    expect(values[1]).toHaveTextContent("hugepages=2048");
    expect(values[1]).toHaveTextContent(`1 host: ${ODD}`);
    expect(within(row).getByTestId("fleet-advisory")).toHaveAttribute(
      "data-key",
      "payload_differs",
    );
  });
});

describe("the variant view's selection", () => {
  it("disables every option while a selection is in flight", () => {
    const item = recordedRow(aggregate3View, "configs", "/etc/chrony.conf");
    const onSelect = vi.fn();
    render(
      <VariantView
        item={item}
        ack={makeAck()}
        onSelectVariant={onSelect}
        diffHook={makeDiffHook()}
        pending
      />,
    );
    for (const radio of screen.getAllByRole("radio")) expect(radio).toBeDisabled();
  });

  it("says that nothing ships when no version is selected", () => {
    const item = recordedRow(variantKindsView, "unmanaged_files", "/opt/tool/bin");
    // A fleet path can hold no selected version (the recorded
    // no-selected-variant fleet is a config); here the unmanaged path's.
    item.variants = {
      ...item.variants!,
      selected: "",
      options: item.variants!.options.map((o) => ({ ...o, selected: false })),
    };
    renderVariantView(item, "unmanaged_files");
    expect(screen.getByTestId("variant-selection-status")).toHaveTextContent(
      "No version is selected, so nothing at this path ships.",
    );
  });

  it("names a selected version the options do not list", () => {
    const item = recordedRow(aggregate3View, "configs", "/etc/chrony.conf");
    // No fleet the merge builds sends this: the server takes `selected`
    // from its own options. The view still says what ships if one did.
    item.variants = { ...item.variants!, selected: "0123456789abcdef" };
    renderVariantView(item, "configs");
    expect(screen.getByTestId("variant-selection-status")).toHaveTextContent(
      "The selected version 01234567 is not among the versions listed.",
    );
  });
});
