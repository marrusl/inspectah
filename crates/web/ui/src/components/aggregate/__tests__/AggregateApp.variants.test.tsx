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
import { ApiError } from "../../../api/types";
import type {
  AggregateHealthInfo,
  AggregateViewResponse,
  HealthResponse,
} from "../../../api/types";
import {
  aggregate3View,
  kernelArgumentsView,
  recordedRow,
  rowsOf,
  variantKindsView,
} from "./recordedRows";
import editedViewJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-edited.aggregate-view.json";
import editedAnswerJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-edited.op.json";
import optTypedExcludedViewJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-opt-typed-excluded.aggregate-view.json";
import optTypedViewJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-opt-typed.aggregate-view.json";
import namesDifferJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-names-differ.refusal.json";
import discardRefusedJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-discard.refusal.json";
import includeRefusedJson from "../../../__tests__/fixtures/system-tuning/kernel-arguments-aggregate-include.refusal.json";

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

    await userEvent.click(screen.getByRole("button", { name: /2 versions/ }));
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

  it("shows the kernel arguments as System Tuning rows and the file-context rules with SELinux", async () => {
    renderApp(variantKindsView);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByText("System Tuning", { exact: false }));
    const hugepages = recordedRow(variantKindsView, "system_tuning", "hugepages");
    const row = screen
      .getAllByTestId("aggregate-item-row")
      .find((r) => r.dataset.itemId === JSON.stringify(hugepages.item_id));
    expect(row).toHaveTextContent("hugepages=1024");
    expect(screen.queryByTestId("fleet-fcontext-rules")).toBeNull();

    await userEvent.click(within(sidebar).getByRole("link", { name: /^Security & Access Control / }));
    expect(screen.getAllByTestId("fcontext-rule")[0]).toHaveTextContent("/srv/www(/.*)?");
    expect(
      screen
        .queryAllByTestId("aggregate-item-row")
        .filter((r) => JSON.parse(r.dataset.itemId ?? "{}").kind === "KernelArgument"),
    ).toHaveLength(0);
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
    await userEvent.click(within(tunedRow).getByRole("button", { name: /2 versions/ }));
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

/** A refusal recorded through the router, as the client raises it. */
function recordedRefusal(recorded: { _status: number; error: string }): ApiError {
  const { _status: status, ...body } = recorded;
  return new ApiError(status, body);
}

describe("the fleet kernel argument editor (kernel argument rows spec § 7, Fleet)", () => {
  const editedView = editedViewJson as unknown as AggregateViewResponse;
  const optTypedView = optTypedViewJson as unknown as AggregateViewResponse;

  async function openSystemTuning(view: AggregateViewResponse) {
    renderApp(view);
    const sidebar = await screen.findByTestId("aggregate-sidebar");
    await userEvent.click(within(sidebar).getByText("System Tuning", { exact: false }));
  }

  /** Expand the fleet row of the kernel argument `name`. */
  async function expandRow(name: string) {
    const row = screen
      .getAllByTestId("aggregate-item-row")
      .find((r) => {
        const id = JSON.parse(r.dataset.itemId ?? "{}");
        return id.kind === "KernelArgument" && id.key.name === name;
      })!;
    // The row's own line, which a pointer meets; the row holds its detail too.
    await userEvent.click(row.firstElementChild!);
  }

  /** The fleet row of the kernel argument `name`. */
  function rowFor(name: string): HTMLElement {
    return screen.getAllByTestId("aggregate-item-row").find((r) => {
      const id = JSON.parse(r.dataset.itemId ?? "{}");
      return id.kind === "KernelArgument" && id.key.name === name;
    })!;
  }

  /** The editor below the options of the open variant view. */
  function expectEditorBelowOptions(name: string) {
    const view = screen.getByTestId("variant-view");
    const options = within(view).getByRole("radiogroup", { name: `${name} value` });
    const edit = within(view).getByRole("button", { name: `Edit ${name} value` });
    expect(options.compareDocumentPosition(edit) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  }

  it("offers the editor below the options of a row with one value, in the flat layout", async () => {
    await openSystemTuning(kernelArgumentsView);
    await expandRow("nosmt");
    expectEditorBelowOptions("nosmt");
  });

  it("offers the editor below the options of a row with one value, in the zone layout", async () => {
    // Every host holding one value: only the recorded first option.
    const view = structuredClone(variantKindsView);
    const section = view.sections.find((s) => s.id === "system_tuning")!;
    expect(section.zones).toBeDefined();
    const row = rowsOf(section).find((r) => r.item_id.kind === "KernelArgument")!;
    row.variants = { ...row.variants!, count: 1, options: [row.variants!.options[0]] };
    await openSystemTuning(view);
    await expandRow("hugepages");
    expectEditorBelowOptions("hugepages");
  });

  it("sends a typed value as an edit and closes the editor once the view after it arrives", async () => {
    vi.mocked(applyOp).mockResolvedValueOnce(editedAnswerJson as never);
    await openSystemTuning(kernelArgumentsView);
    mockFetchAggregateView.mockResolvedValue(structuredClone(editedView));
    await expandRow("hugepages");
    const hugepages = recordedRow(kernelArgumentsView, "system_tuning", "hugepages");

    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    expect(field).toHaveValue("hugepages=16 hugepages=1500");
    await userEvent.clear(field);
    await userEvent.type(field, "hugepages=32 hugepages=1500{Enter}");

    expect(applyOp).toHaveBeenCalledWith({
      op: "EditVariant",
      target: {
        item_id: hugepages.item_id,
        content: "hugepages=32 hugepages=1500",
        based_on: null,
      },
    });
    const edit = await screen.findByRole("button", { name: "Edit hugepages value" });
    await waitFor(() => expect(edit).toHaveFocus());
    const typed = within(screen.getByRole("radiogroup", { name: "hugepages value" })).getByRole(
      "radio",
      { name: /hugepages=32 hugepages=1500/ },
    );
    expect(typed).toBeChecked();
  });

  it("shows a refused edit in the row's editor, with the draft kept, not as a page error", async () => {
    vi.mocked(applyOp).mockRejectedValueOnce(recordedRefusal(namesDifferJson));
    await openSystemTuning(kernelArgumentsView);
    await expandRow("hugepages");
    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    await userEvent.clear(field);
    await userEvent.type(field, "nosmt{Enter}");

    await waitFor(() => expect(field).toHaveAttribute("aria-invalid", "true"));
    expect(field).toHaveValue("nosmt");
    expect(field).toHaveAccessibleDescription(
      expect.stringContaining(
        "Type only hugepages, once or more, as a kernel command line writes it.",
      ),
    );
    await waitFor(() => expect(field).toHaveFocus());
    // The page is still the fleet view, not an error screen.
    expect(screen.getByTestId("aggregate-sidebar")).toBeInTheDocument();
  });

  it("ends a refused edit and its draft once another value is chosen, mounted and after reopening", async () => {
    const hugepages = recordedRow(kernelArgumentsView, "system_tuning", "hugepages");
    const other = hugepages.variants!.options.find((o) => o.value === "hugepages=4 hugepages=1500")!;
    // The view after choosing `hugepages=4 hugepages=1500`.
    const chosen = structuredClone(kernelArgumentsView);
    const chosenRow = rowsOf(chosen.sections.find((s) => s.id === "system_tuning")!).find(
      (r) => r.item_id.kind === "KernelArgument" && r.item_id.key.name === "hugepages",
    )!;
    chosenRow.variants!.selected = other.hash;
    for (const o of chosenRow.variants!.options) o.selected = o.hash === other.hash;

    vi.mocked(applyOp).mockRejectedValueOnce(recordedRefusal(namesDifferJson));
    await openSystemTuning(kernelArgumentsView);
    await expandRow("hugepages");
    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    await userEvent.clear(field);
    await userEvent.type(field, "nosmt{Enter}");
    await waitFor(() => expect(field).toHaveAttribute("aria-invalid", "true"));

    mockFetchAggregateView.mockResolvedValue(structuredClone(chosen));
    const values = screen.getByRole("radiogroup", { name: "hugepages value" });
    await userEvent.click(within(values).getByRole("radio", { name: /^hugepages=4 hugepages=1500/ }));
    expect(applyOp).toHaveBeenLastCalledWith({
      op: "SelectVariant",
      target: { item_id: hugepages.item_id, target: other.hash, acknowledged: false },
    });
    await waitFor(() =>
      expect(within(values).getByRole("radio", { name: /^hugepages=4 hugepages=1500/ })).toBeChecked(),
    );
    // The open editor follows the new selection, with no refusal.
    await waitFor(() => expect(field).toHaveValue("hugepages=4 hugepages=1500"));
    expect(field).not.toHaveAttribute("aria-invalid", "true");
    expect(
      screen.queryByText("Type only hugepages, once or more, as a kernel command line writes it."),
    ).toBeNull();

    // Collapsed and reopened, the row's editor does not bring the refused
    // draft back.
    await expandRow("hugepages");
    expect(screen.queryByTestId("variant-view")).toBeNull();
    await expandRow("hugepages");
    expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const reopened = screen.getByRole("textbox", { name: "New hugepages value" });
    expect(reopened).toHaveValue("hugepages=4 hugepages=1500");
    expect(reopened).not.toHaveAttribute("aria-invalid", "true");
  });

  it("shows a refused discard in the row's editor, the typed value still selected and in the field", async () => {
    vi.mocked(applyOp).mockRejectedValueOnce(recordedRefusal(discardRefusedJson));
    await openSystemTuning(optTypedView);
    await expandRow("opt");
    const opt = recordedRow(optTypedView, "system_tuning", "opt");
    await userEvent.click(screen.getByRole("button", { name: "Edit opt value" }));
    const field = screen.getByRole("textbox", { name: "New opt value" });
    expect(field).toHaveValue("opt=fine");
    await userEvent.click(screen.getByRole("button", { name: "Discard typed opt value" }));

    expect(applyOp).toHaveBeenCalledWith({
      op: "DiscardVariant",
      target: { item_id: opt.item_id, variant: opt.variants!.selected },
    });
    await waitFor(() => expect(field).toHaveAttribute("aria-invalid", "true"));
    expect(field).toHaveValue("opt=fine");
    expect(field).toHaveAccessibleDescription(
      expect.stringContaining(
        'Discarding would return opt to opt=a"b, which cannot be written while the argument is included. Exclude it first, then discard.',
      ),
    );
    expect(within(screen.getByRole("radiogroup", { name: "opt value" })).getByRole("radio", {
      name: /opt=fine/,
    })).toBeChecked();
  });

  it("keeps the draft of an edit an earlier failure dropped from the queue, for the editor that mounts again", async () => {
    // nosmt's toggle is held in flight, then fails: the hugepages edit
    // queued behind it is never sent.
    let failToggle: (err: Error) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () =>
        new Promise((_resolve, reject) => {
          failToggle = reject;
        }),
    );
    await openSystemTuning(kernelArgumentsView);
    const sidebar = screen.getByTestId("aggregate-sidebar");
    await userEvent.click(within(rowFor("nosmt")).getByRole("checkbox"));
    expect(applyOp).toHaveBeenCalledTimes(1);
    await expandRow("hugepages");
    await userEvent.click(screen.getByRole("button", { name: "Edit hugepages value" }));
    const field = screen.getByRole("textbox", { name: "New hugepages value" });
    await userEvent.clear(field);
    await userEvent.type(field, "hugepages=32 hugepages=1500{Enter}");
    expect(applyOp).toHaveBeenCalledTimes(1);

    // The editor unmounts with the section, then the toggle fails.
    await userEvent.click(within(sidebar).getByText("Configuration Files", { exact: false }));
    expect(screen.queryByRole("textbox", { name: "New hugepages value" })).toBeNull();
    await act(async () => failToggle(new Error("server error")));

    await userEvent.click(within(sidebar).getByText("System Tuning", { exact: false }));
    await expandRow("hugepages");
    const kept = await screen.findByRole("textbox", { name: "New hugepages value" });
    expect(kept).toHaveValue("hugepages=32 hugepages=1500");
    // Nothing refused this draft, so the field shows no refusal.
    expect(kept).not.toHaveAttribute("aria-invalid", "true");
    expect(applyOp).toHaveBeenCalledTimes(1);
  });

  // An edit or a discard queued behind nosmt's held toggle, and the draft
  // its editor holds when it is sent.
  const queuedBehindToggle = [
    {
      kind: "edit",
      view: kernelArgumentsView,
      name: "hugepages",
      draft: "hugepages=32 hugepages=1500",
      send: async () => {
        const field = screen.getByRole("textbox", { name: "New hugepages value" });
        await userEvent.clear(field);
        await userEvent.type(field, "hugepages=32 hugepages=1500{Enter}");
      },
    },
    {
      kind: "discard",
      view: optTypedViewJson as unknown as AggregateViewResponse,
      name: "opt",
      draft: "opt=fine",
      send: async () => {
        await userEvent.click(screen.getByRole("button", { name: "Discard typed opt value" }));
      },
    },
  ];

  /** Holds nosmt's toggle in flight; the returned function fails it. */
  async function holdNosmtToggle(view: AggregateViewResponse): Promise<() => Promise<void>> {
    let failToggle: (err: Error) => void = () => {};
    vi.mocked(applyOp).mockImplementationOnce(
      () =>
        new Promise((_resolve, reject) => {
          failToggle = reject;
        }),
    );
    await openSystemTuning(view);
    await userEvent.click(within(rowFor("nosmt")).getByRole("checkbox"));
    expect(applyOp).toHaveBeenCalledTimes(1);
    return () => act(async () => failToggle(new Error("server error")));
  }

  it.each(queuedBehindToggle.map((c) => [c.kind, c] as const))(
    "keeps a dropped %s's draft open in an editor reopened before the earlier failure",
    async (_kind, { view, name, draft, send }) => {
      const failToggle = await holdNosmtToggle(view);
      await expandRow(name);
      await userEvent.click(screen.getByRole("button", { name: `Edit ${name} value` }));
      await send();
      expect(applyOp).toHaveBeenCalledTimes(1);

      // Collapsed and reopened while still queued, the editor adopts the
      // request; then the toggle fails and the request is dropped unsent.
      await expandRow(name);
      expect(screen.queryByTestId("variant-view")).toBeNull();
      await expandRow(name);
      const adopted = screen.getByRole("textbox", { name: `New ${name} value` });
      expect(adopted).toHaveValue(draft);
      expect(adopted).toBeDisabled();
      await failToggle();

      await waitFor(() =>
        expect(screen.getByRole("textbox", { name: `New ${name} value` })).not.toBeDisabled(),
      );
      const kept = screen.getByRole("textbox", { name: `New ${name} value` });
      expect(kept).toHaveValue(draft);
      // Nothing refused this draft, so the field shows no refusal.
      expect(kept).not.toHaveAttribute("aria-invalid", "true");
      expect(screen.queryByRole("button", { name: `Edit ${name} value` })).toBeNull();
      expect(applyOp).toHaveBeenCalledTimes(1);
    },
  );

  it.each(queuedBehindToggle.map((c) => [c.kind, c] as const))(
    "keeps a dropped %s's draft open in the editor that sent it",
    async (_kind, { view, name, draft, send }) => {
      const failToggle = await holdNosmtToggle(view);
      await expandRow(name);
      await userEvent.click(screen.getByRole("button", { name: `Edit ${name} value` }));
      await send();
      const field = screen.getByRole("textbox", { name: `New ${name} value` });
      await failToggle();

      await waitFor(() => expect(field).not.toBeDisabled());
      expect(field).toHaveValue(draft);
      expect(field).not.toHaveAttribute("aria-invalid", "true");
      await waitFor(() => expect(field).toHaveFocus());
      expect(applyOp).toHaveBeenCalledTimes(1);
    },
  );

  it("keeps any other refusal of a kernel argument row out of its editor", async () => {
    // The view shows `opt=fine` typed on the excluded row, but is stale:
    // the server refuses including `opt`, whose selection it still holds
    // as a value no spelling can write.
    vi.mocked(applyOp).mockRejectedValueOnce(recordedRefusal(includeRefusedJson));
    await openSystemTuning(optTypedExcludedViewJson as unknown as AggregateViewResponse);
    await expandRow("opt");
    await userEvent.click(screen.getByRole("button", { name: "Edit opt value" }));
    const optRow = screen
      .getAllByTestId("aggregate-item-row")
      .find((r) => JSON.parse(r.dataset.itemId ?? "{}").key?.name === "opt")!;
    const toggle = within(optRow).getByRole("checkbox");
    expect(toggle).not.toBeChecked();
    await userEvent.click(toggle);
    await waitFor(() =>
      expect(applyOp).toHaveBeenCalledWith(
        expect.objectContaining({
          op: "SetInclude",
          target: expect.objectContaining({ include: true }),
        }),
      ),
    );
    await waitFor(() => expect(within(optRow).getByRole("checkbox")).not.toBeDisabled());
    const field = screen.getByRole("textbox", { name: "New opt value" });
    expect(field).not.toHaveAttribute("aria-invalid", "true");
    // The refusal is the include's, not the draft's: it is shown on the
    // page, and only there.
    const refusal = screen.getByText(/This value holds a double quote that is never closed/);
    expect(screen.getByTestId("op-failure")).toContainElement(refusal);
  });
});
