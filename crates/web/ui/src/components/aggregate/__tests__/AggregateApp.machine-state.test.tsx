/**
 * The fleet's machine-state rows and accounts in the aggregate view
 * (convergence spec § 9.1, § 9.2 "Machine-state rows" and "Accounts",
 * § 9.3; decision 53), from the recorded `machine-state` fleet
 * (`e2e_fixtures_test::aggregate_machine_state_preset`): three hosts,
 * `initiatorname.iscsi` captured on `ms-a`, unread on `ms-b` and absent
 * from `ms-c`; `/etc/hostname` locked with each host's value;
 * `syspurpose.json` whose hosts differ; and the user `appsvc`, whose ids
 * differ.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import { applyOp } from "../../../api/client";
import type {
  AggregateHealthInfo,
  AggregateViewResponse,
  HealthResponse,
  MachineStateRowDto,
  RefinementOp,
  ViewResponse,
} from "../../../api/types";
import {
  aggregate3View,
  machineStateIncludedView,
  machineStateView,
  syspurposeIncludedView,
} from "./recordedRows";
import { MachineStateGroup } from "../../MachineStateGroup";
import opAnswerJson from "../../../../e2e/fixtures/post-responses/op/machine-state-include.json";

/** The router's recorded answer to the acknowledged include. */
const OP_ANSWER = opAnswerJson as unknown as ViewResponse;
import { FleetAccounts } from "../FleetAccounts";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) => mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn(),
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn(),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

const ISCSI = "/etc/iscsi/initiatorname.iscsi";
const HOSTNAME = "/etc/hostname";
const SYSPURPOSE = "/etc/rhsm/syspurpose/syspurpose.json";
const [A, B, C] = ["ms-a.example.com", "ms-b.example.com", "ms-c.example.com"];

const AGGREGATE: AggregateHealthInfo = {
  host_count: 3,
  hostnames: [A, B, C],
  zones_active: true,
  variant_count: 1,
  label: "machine-state",
  merged_at: "2026-01-01T00:00:00Z",
};

const HEALTH: HealthResponse = {
  status: "ok",
  host: {
    hostname: A,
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

function rowOf(view: AggregateViewResponse, path: string): MachineStateRowDto {
  const row = view.machine_state.find((r) => r.path === path);
  if (!row) throw new Error(`no ${path} row in the recording`);
  return structuredClone(row);
}

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  mockFetchAggregateView.mockReset();
  vi.mocked(applyOp).mockReset();
  vi.mocked(applyOp).mockResolvedValue(OP_ANSWER);
});

/** Renders the app on `view` at Configuration Files; its machine state is collapsed. */
async function renderConfigFiles(view: AggregateViewResponse) {
  mockFetchAggregateView.mockResolvedValue(structuredClone(view));
  render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
  const sidebar = await screen.findByTestId("aggregate-sidebar");
  await within(sidebar).findByText("System Configuration");
  await userEvent.click(within(sidebar).getByRole("link", { name: /^Configuration Files/ }));
  return screen.findByTestId("machine-state-group");
}

/** `renderConfigFiles`, with the machine state opened. */
async function openMachineState(view: AggregateViewResponse) {
  const group = await renderConfigFiles(view);
  await userEvent.click(within(group).getByRole("button", { name: /^Machine state/ }));
  return group;
}

function rowElement(path: string): HTMLElement {
  return screen.getByTestId(`machine-state-row-${path}`);
}

function sentOps(): RefinementOp[] {
  return vi.mocked(applyOp).mock.calls.map(([op]) => op as RefinementOp);
}

it("says that a host's default certificate was left out with the rows collapsed", async () => {
  const group = await renderConfigFiles({
    ...machineStateView,
    default_certificate_left_out: true,
  });
  expect(within(group).getByRole("button", { name: /^Machine state/ })).toHaveAttribute(
    "aria-expanded",
    "false",
  );
  const note = screen.getByTestId("default-certificate-note");
  expect(note).toBeVisible();
  expect(note).toHaveTextContent("/etc/pki/tls/certs/localhost.crt is not carried.");
});

describe("the confirmation of a fleet row that names the machine", () => {
  it("names the hosts sharing the value, the unread copy apart, and the host without the file", async () => {
    const row = rowOf(machineStateView, ISCSI);
    // As sent: presence includes the unread host.
    expect(row.hosts).toEqual([A, B]);
    expect(row.unread_hosts).toEqual([B]);
    expect(row.absent_hosts).toEqual([C]);
    render(
      <MachineStateGroup rows={[row]} stepCount={0} onSetInclude={vi.fn()} />,
    );
    await userEvent.click(screen.getByRole("button", { name: /^Machine state/ }));
    await userEvent.click(screen.getByRole("checkbox", { name: `Include ${ISCSI}` }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByTestId("confirm-shared-hosts")).toHaveTextContent(
      `1 host holds this value, and every machine built from the image will hold it too: ${A}`,
    );
    // The unread host is never described as sharing the value.
    expect(within(dialog).getByTestId("confirm-shared-hosts-names")).toHaveTextContent(
      new RegExp(`^${A}$`),
    );
    expect(within(dialog).getByTestId("confirm-unread-hosts")).toHaveTextContent(
      `1 host holds the file, but its copy could not be read, so whether it holds this value is not known: ${B}`,
    );
    expect(within(dialog).getByTestId("confirm-absent-hosts")).toHaveTextContent(
      `1 host never held the file, and a machine built from the image in its place gets this value: ${C}`,
    );
  });

  it("names no hosts on a configuration member, which does not name the machine", async () => {
    const row = rowOf(machineStateView, SYSPURPOSE);
    expect(row.names_machine).toBe(false);
    expect(row.override).toBe("warn");
    render(<MachineStateGroup rows={[row]} stepCount={0} onSetInclude={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: /^Machine state/ }));
    await userEvent.click(screen.getByRole("checkbox", { name: `Include ${SYSPURPOSE}` }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).queryByTestId("confirm-shared-hosts")).toBeNull();
    expect(within(dialog).queryByTestId("confirm-absent-hosts")).toBeNull();
  });

  it("shows the row's fleet counts", async () => {
    render(
      <MachineStateGroup
        rows={[rowOf(machineStateView, ISCSI)]}
        stepCount={0}
        onSetInclude={vi.fn()}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: /^Machine state/ }));
    expect(screen.getByTestId("disposition-fleet")).toHaveTextContent("on 2/3, included on 0");
  });
});

describe("a locked machine-identity row", () => {
  it("shows each host's value read-only behind a disclosure, with no switch", async () => {
    const row = rowOf(machineStateView, HOSTNAME);
    expect(row.item_id).toBeUndefined();
    render(<MachineStateGroup rows={[row]} stepCount={0} onSetInclude={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: /^Machine state/ }));
    const li = rowElement(HOSTNAME);
    expect(within(li).queryByRole("checkbox")).toBeNull();
    expect(within(li).getByTestId("disposition-lock")).toBeInTheDocument();
    expect(within(li).queryByRole("radio")).toBeNull();
    expect(within(li).queryAllByTestId("machine-state-value")).toHaveLength(0);

    const toggle = within(li).getByRole("button", { name: "Each host's value (3)" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const values = within(li).getAllByTestId("machine-state-value");
    expect(values.map((tr) => tr.textContent)).toEqual(
      row.values!.map((v) => `${v.hosts.join(", ")}${v.content}`),
    );
    expect(values).toHaveLength(3);
    // Every control in the table is gone: nothing to choose.
    expect(within(li).queryAllByRole("button", { name: /select|choose/i })).toHaveLength(0);
  });

  it("is the only row that carries values", () => {
    const withValues = machineStateView.machine_state.filter((r) => r.values !== undefined);
    expect(withValues.map((r) => r.path)).toEqual([HOSTNAME]);
  });
});

describe("the fleet machine-state include (carried item 1)", () => {
  it("sends nothing when the confirmation is cancelled", async () => {
    await openMachineState(machineStateView);
    await userEvent.click(
      within(rowElement(ISCSI)).getByRole("checkbox", { name: `Include ${ISCSI}` }),
    );
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(applyOp).not.toHaveBeenCalled();
  });

  it("sends the include with the acknowledgement once confirmed", async () => {
    await openMachineState(machineStateView);
    mockFetchAggregateView.mockResolvedValue(structuredClone(machineStateIncludedView));
    await userEvent.click(
      within(rowElement(ISCSI)).getByRole("checkbox", { name: `Include ${ISCSI}` }),
    );
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Include in image" }));
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));
    expect(sentOps()[0]).toEqual({
      op: "SetInclude",
      target: { item_id: { kind: "Config", key: { path: ISCSI } }, include: true, acknowledged: true },
    });
    await waitFor(() =>
      expect(
        within(rowElement(ISCSI)).getByRole("checkbox", { name: `Include ${ISCSI}` }),
      ).toBeChecked(),
    );
  });

  it("holds the row while the request is in flight: a second activation sends nothing", async () => {
    let settle: (value: ViewResponse) => void = () => {};
    vi.mocked(applyOp).mockImplementation(
      () => new Promise((resolve) => (settle = resolve)),
    );
    await openMachineState(machineStateIncludedView);
    const toggle = () =>
      within(rowElement(ISCSI)).getByRole("checkbox", { name: `Include ${ISCSI}` });
    // An exclusion needs no confirmation.
    await userEvent.click(toggle());
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));
    expect(toggle()).toBeDisabled();
    await userEvent.click(toggle());
    expect(applyOp).toHaveBeenCalledTimes(1);
    mockFetchAggregateView.mockResolvedValue(structuredClone(machineStateView));
    settle(OP_ANSWER);
    await waitFor(() => expect(toggle()).not.toBeDisabled());
    expect(sentOps()[0]).toEqual({
      op: "SetInclude",
      target: { item_id: { kind: "Config", key: { path: ISCSI } }, include: false, acknowledged: false },
    });
  });
});

describe("a version chosen on a warn row (carried item 2)", () => {
  async function chooseOtherVersion(view: AggregateViewResponse) {
    await openMachineState(view);
    const li = rowElement(SYSPURPOSE);
    await userEvent.click(within(li).getByRole("button", { name: "2 versions of syspurpose.json" }));
    const radios = within(li).getAllByRole("radio");
    const other = radios.find((r) => !(r as HTMLInputElement).checked)!;
    await userEvent.click(other);
    const row = rowOf(view, SYSPURPOSE);
    return row.variants!.options.find((o) => !o.selected)!.hash;
  }

  it("on an included row, waits on the confirmation: cancel sends nothing", async () => {
    await chooseOtherVersion(syspurposeIncludedView);
    const dialog = await screen.findByRole("dialog");
    // A configuration file (`names_machine: false`): the dialog says what
    // the choice changes and who holds that version, not that an identity
    // is shared.
    const row = rowOf(syspurposeIncludedView, SYSPURPOSE);
    expect(row.names_machine).toBe(false);
    const chosen = row.variants!.options.find((o) => !o.selected)!;
    expect(within(dialog).getByRole("heading")).toHaveTextContent(
      "Change the version in the image?",
    );
    expect(within(dialog).getByTestId("confirm-version-change")).toHaveTextContent(
      "This file is in the image. Choosing this version changes the copy that every machine built from the image gets, whichever version its host held.",
    );
    expect(within(dialog).getByTestId("confirm-version-hosts")).toHaveTextContent(
      `Held by 1 host. ${chosen.hosts.join(", ")}`,
    );
    expect(chosen.hosts).toEqual([C]);
    expect(dialog).not.toHaveTextContent(/identity/i);
    expect(within(dialog).queryByTestId("confirm-shared-hosts")).toBeNull();
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(applyOp).not.toHaveBeenCalled();
  });

  it("on an included row, sends the selection with the acknowledgement once confirmed", async () => {
    const hash = await chooseOtherVersion(syspurposeIncludedView);
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Use this version in image" }),
    );
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));
    expect(sentOps()[0]).toEqual({
      op: "SelectVariant",
      target: { item_id: { kind: "Config", key: { path: SYSPURPOSE } }, target: hash, acknowledged: true },
    });
  });

  it("on an excluded row, ships nothing, so it is sent at once without the acknowledgement", async () => {
    const hash = await chooseOtherVersion(machineStateView);
    expect(screen.queryByRole("dialog")).toBeNull();
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));
    expect(sentOps()[0]).toEqual({
      op: "SelectVariant",
      target: { item_id: { kind: "Config", key: { path: SYSPURPOSE } }, target: hash, acknowledged: false },
    });
  });
});

describe("System accounts with differing ids", () => {
  it("lists each account with its catalog sentence and its other ids with their hosts", () => {
    render(<FleetAccounts accounts={machineStateView.users_groups} />);
    const account = screen.getByTestId("fleet-account");
    expect(within(account).getByTestId("fleet-account-sentence")).toHaveTextContent(
      /^The user appsvc has different ids on different hosts\. Where the image creates it, it gets id 1001/,
    );
    expect(within(account).getByTestId("fleet-account-sentence")).toHaveTextContent(
      `Hosts also hold it at 2001 (${C}). Directories recorded as its: /var/lib/appsvc.`,
    );
    expect(within(account).getAllByTestId("fleet-account-id").map((r) => r.textContent)).toEqual([
      `2001${C}`,
    ]);
  });

  it("is shown in Users & Groups only when the fleet has one", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(machineStateView));
    const { unmount } = render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
    let sidebar = await screen.findByTestId("aggregate-sidebar");
    await within(sidebar).findByText("System Configuration");
    const link = within(sidebar).getByRole("link", { name: /^Users & Groups/ });
    // A reference listing: no row count badge, which would read "0 / 0".
    expect(link).toHaveAccessibleName("Users & Groups");
    expect(link.querySelector(".pf-v6-c-badge")).toBeNull();
    await userEvent.click(link);
    // Under the section's own h2 heading, the account list is an h3.
    expect(
      await screen.findByRole("heading", {
        level: 3,
        name: "System accounts with differing ids",
      }),
    ).toBeInTheDocument();
    unmount();

    expect(aggregate3View.users_groups).toEqual([]);
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
    sidebar = await screen.findByTestId("aggregate-sidebar");
    await within(sidebar).findByText("System Configuration");
    expect(within(sidebar).queryByRole("link", { name: /^Users & Groups/ })).toBeNull();
    expect(screen.queryByTestId("fleet-accounts")).toBeNull();
  });

  it("renders nothing with no account", () => {
    const { container } = render(<FleetAccounts accounts={[]} />);
    expect(container).toBeEmptyDOMElement();
  });
});
