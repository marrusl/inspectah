/**
 * The variant view inside the fleet app (convergence spec § 9.2, § 9.3),
 * on recorded views: a selection is held until the view after it
 * arrives, the repo-file picker sits in its repo's detail, and the
 * read-only kernel-argument and file-context lists show with their
 * sections.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import { applyOp } from "../../../api/client";
import type {
  AggregateHealthInfo,
  AggregateViewResponse,
  HealthResponse,
} from "../../../api/types";
import { aggregate3View, recordedRow, rowsOf, variantKindsView } from "./recordedRows";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) => mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn(),
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn().mockResolvedValue({}),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
  vi.mocked(applyOp).mockClear();
});

const AGGREGATE: AggregateHealthInfo = {
  host_count: 4,
  hostnames: [],
  zones_active: false,
  variant_count: 0,
  label: "fleet",
  merged_at: "2026-11-11T00:00:00+00:00",
};

const HEALTH: HealthResponse = {
  status: "ok",
  host: {
    hostname: "var-a.example.com",
    os_name: "RHEL",
    os_version: "9.4",
    os_id: "rhel",
    system_type: "physical",
    schema_version: 1,
  },
  completeness: "full",
  policy: { distro_repos: [] },
  aggregate: AGGREGATE,
  session_is_sensitive: false,
};

function renderApp(view: AggregateViewResponse) {
  mockFetchAggregateView.mockResolvedValue(structuredClone(view));
  return render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
}

describe("the fleet variant view", () => {
  it("holds a selection until the view after it arrives: a second choice sends nothing", async () => {
    let answer: (value: unknown) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)) as never,
    );
    renderApp(aggregate3View);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByText("Configuration Files", { exact: false }));
    const chrony = recordedRow(aggregate3View, "config", "/etc/chrony.conf");
    const other = chrony.variants!.options.find((o) => !o.selected)!;

    await userEvent.click(screen.getByRole("button", { name: /2 variants/ }));
    const view = screen.getByTestId("variant-view");
    await userEvent.click(within(view).getByDisplayValue(other.hash));
    expect(applyOp).toHaveBeenCalledTimes(1);
    expect(applyOp).toHaveBeenCalledWith({
      op: "SelectVariant",
      target: { item_id: chrony.item_id, target: other.hash, acknowledged: false },
    });
    await waitFor(() =>
      expect(within(view).getByDisplayValue(other.hash)).toBeDisabled(),
    );
    // The stale selection still draws the old version checked; choosing
    // the other one again would send a second op.
    await userEvent.click(within(view).getByDisplayValue(other.hash));
    expect(applyOp).toHaveBeenCalledTimes(1);

    act(() => answer({}));
    await waitFor(() =>
      expect(within(screen.getByTestId("variant-view")).getByDisplayValue(other.hash)).not.toBeDisabled(),
    );
    expect(applyOp).toHaveBeenCalledTimes(1);
  });

  it("offers a repo file's versions in its repo's detail and selects one by its RepoFile id", async () => {
    renderApp(variantKindsView);
    const repo = await screen.findByTestId("repo-bar-row-vendor");
    const file = variantKindsView.repo_files.find(
      (f) => f.item_id.key.path === "/etc/yum.repos.d/vendor.repo",
    )!;
    const other = file.variants.options.find((o) => !o.selected)!;

    await userEvent.click(within(repo).getByRole("button", { name: "2 versions of vendor.repo" }));
    await userEvent.click(within(repo).getByDisplayValue(other.hash));

    await waitFor(() =>
      expect(applyOp).toHaveBeenCalledWith({
        op: "SelectVariant",
        target: {
          item_id: { kind: "RepoFile", key: { path: "/etc/yum.repos.d/vendor.repo" } },
          target: other.hash,
          acknowledged: false,
        },
      }),
    );
  });

  it("offers a repo file no repo owns under Repositories on its own", async () => {
    renderApp(variantKindsView);
    const block = await screen.findByTestId("repo-bar-unowned-files");
    expect(within(block).getByText("/etc/yum.repos.d/redhat.repo")).toBeInTheDocument();
    await userEvent.click(within(block).getByRole("button", { name: "2 versions of redhat.repo" }));
    expect(within(block).getAllByRole("radio")).toHaveLength(2);
  });

  it("offers a carriable machine-state file's versions in its machine-state row", async () => {
    renderApp(variantKindsView);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByText("Configuration Files", { exact: false }));
    const group = screen.getByTestId("machine-state-group");
    await userEvent.click(within(group).getByRole("button", { expanded: false }));
    const row = within(group).getByTestId(
      "machine-state-row-/etc/rhsm/syspurpose/syspurpose.json",
    );
    await userEvent.click(within(row).getByRole("button", { name: "2 versions of syspurpose.json" }));
    const options = within(row).getAllByTestId("variant-option");
    expect(options).toHaveLength(2);
    expect(options[1]).toHaveTextContent("1 host: var-d.example.com");
  });

  it("lists the kernel arguments with System Tuning and the file-context rules with SELinux", async () => {
    renderApp(variantKindsView);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByText("System Tuning", { exact: false }));
    expect(screen.getByTestId("kernel-argument-hugepages")).toHaveTextContent("hugepages=2048");
    expect(screen.queryByTestId("fleet-fcontext-rules")).toBeNull();

    await userEvent.click(within(sidebar).getByRole("link", { name: /^Security & Access Control / }));
    expect(screen.getAllByTestId("fcontext-rule")[0]).toHaveTextContent("/srv/www(/.*)?");
    expect(screen.queryByTestId("fleet-kernel-arguments")).toBeNull();
  });

  it("selects a tuned profile by value while the row is off, held until the view arrives", async () => {
    let answer: (value: unknown) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)) as never,
    );
    renderApp(variantKindsView);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByText("System Tuning", { exact: false }));
    const tuned = rowsOf(
      variantKindsView.sections.find((section) => section.id === "system_tuning")!,
    ).find((r) => r.item_id.kind === "TunedSelection")!;
    const other = tuned.variants!.options.find((o) => !o.selected)!;
    expect(other.value).toBe("virtual-guest");

    // The fleet's hugepages row holds two values too: open the tuned row's.
    const tunedRow = screen
      .getAllByTestId("aggregate-item-row")
      .find((r) => r.dataset.itemId === JSON.stringify(tuned.item_id))!;
    await userEvent.click(within(tunedRow).getByRole("button", { name: /2 variants/ }));
    const group = screen.getByRole("radiogroup", { name: "Tuned profile" });
    expect(screen.getByTestId("variant-image-default")).toHaveTextContent(
      "This row is off, so the image keeps its own default.",
    );
    await userEvent.click(within(group).getByRole("radio", { name: /virtual-guest/ }));
    expect(applyOp).toHaveBeenCalledWith({
      op: "SelectVariant",
      target: { item_id: { kind: "TunedSelection" }, target: other.hash, acknowledged: false },
    });
    await waitFor(() =>
      expect(within(group).getByRole("radio", { name: /virtual-guest/ })).toBeDisabled(),
    );
    await userEvent.click(within(group).getByRole("radio", { name: /virtual-guest/ }));
    expect(applyOp).toHaveBeenCalledTimes(1);
    act(() => answer({}));
    await waitFor(() =>
      expect(
        within(screen.getByRole("radiogroup", { name: "Tuned profile" })).getByRole("radio", {
          name: /virtual-guest/,
        }),
      ).not.toBeDisabled(),
    );
  });

  it("includes a file-context rule the hosts set differently only from its confirmation", async () => {
    let answer: (value: unknown) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)) as never,
    );
    renderApp(variantKindsView);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByRole("link", { name: /^Security & Access Control / }));
    const row = variantKindsView.fcontext_rules[0];
    if (row.kind !== "rule") throw new Error("the first row is a rule");
    const rule = screen.getAllByTestId("fcontext-rule")[0];
    const toggle = within(rule).getByRole("checkbox", { name: "/srv/www(/.*)?" });

    await userEvent.click(toggle);
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByTestId("confirm-fcontext-ships")).toHaveTextContent(
      "Hosts set this file-context rule differently.",
    );
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(applyOp).not.toHaveBeenCalled();

    await userEvent.click(toggle);
    await userEvent.click(
      within(await screen.findByRole("dialog")).getByRole("button", { name: "Include in image" }),
    );
    expect(applyOp).toHaveBeenCalledWith({
      op: "SetInclude",
      target: { item_id: row.item_id, include: true, acknowledged: true },
    });
    await waitFor(() => expect(toggle).toBeDisabled());
    act(() => answer({}));
    await waitFor(() =>
      expect(
        within(screen.getAllByTestId("fcontext-rule")[0]).getByRole("checkbox"),
      ).not.toBeDisabled(),
    );
    expect(applyOp).toHaveBeenCalledTimes(1);
  });
});
