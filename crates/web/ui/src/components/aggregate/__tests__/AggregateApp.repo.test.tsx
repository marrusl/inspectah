/**
 * Covers § 8.12's phase 0 activation block for the aggregate mount, as the
 * repo ownership spec's § 5.5 amends it: the live RepoBar, mounted by
 * AggregateApp, reads the repo Switch from the decision (`kept`) and the
 * carriage, and posts the direction they derive through
 * `handleAggregateRepoToggle`.
 *
 * Every view is a server recording (convergence spec § 9.4):
 * `e2e_fixtures_test` drives the `vendor` repo fleet through the real
 * merge, the fleet pass and the router, and records the view after each
 * op, undo and redo (`e2e/fixtures/sequences/repo-disagree/`). The fake
 * here only serves the next recording after each call;
 * `useAggregateMutation` ignores applyOp/undo/redo's own resolved value
 * and always refetches through `fetchAggregateView`.
 */
import { beforeEach, describe, it, expect, vi } from "vitest";
import {
  render,
  screen,
  fireEvent,
  waitFor,
  act,
  within,
} from "@testing-library/react";
import { AggregateApp, REFRESHING_TEXT, REFRESH_FAILED_TEXT } from "../../AggregateApp";
import type { AggregateAppProps } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  HealthResponse,
  RefinementOp,
} from "../../../api/types";
import { ApiError } from "../../../api/types";
import healthJson from "../../../../e2e/fixtures/aggregate/health.json";
import opResponseJson from "../../../../e2e/fixtures/post-responses/op/success.json";
import fleetRowsJson from "../../../../e2e/fixtures/aggregate/fleet-rows-aggregate-view.json";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn(),
}));

const mockApplyOp = vi.fn();
const mockUndo = vi.fn();
const mockRedo = vi.fn();
vi.mock("../../../api/client", () => ({
  applyOp: (...args: unknown[]) => mockApplyOp(...(args as [RefinementOp])),
  undo: () => mockUndo(),
  redo: () => mockRedo(),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

// --- Recordings ---

const HEALTH = healthJson as unknown as HealthResponse;

const SEQUENCE = import.meta.glob<{ default: AggregateViewResponse }>(
  "../../../../e2e/fixtures/sequences/repo-disagree/*.json",
  { eager: true },
);

/** One recorded step of the `repo-disagree` fleet, deep-copied. */
function step(name: string): AggregateViewResponse {
  const entry = Object.entries(SEQUENCE).find(([path]) =>
    path.endsWith(`/repo-disagree/${name}.json`),
  );
  if (!entry) throw new Error(`no recorded step ${name}`);
  return structuredClone(entry[1].default);
}

/**
 * Serves `steps[0]` until the first op, undo or redo, then each next
 * recording in turn, as the server answered that sequence.
 */
function serveSequence(steps: string[]) {
  const views = steps.map(step);
  let current = 0;
  const advance = async () => {
    current = Math.min(current + 1, views.length - 1);
    return {};
  };
  mockFetchAggregateView.mockImplementation(() =>
    Promise.resolve(structuredClone(views[current])),
  );
  mockApplyOp.mockImplementation(advance);
  mockUndo.mockImplementation(advance);
  mockRedo.mockImplementation(advance);
}

function renderAggregateApp(overrides: Partial<AggregateAppProps> = {}) {
  const props: AggregateAppProps = {
    aggregate: HEALTH.aggregate!,
    health: HEALTH,
    ...overrides,
  };
  return render(<AggregateApp {...props} />);
}

async function waitForContent() {
  await waitFor(() => {
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
  });
}

/** Dispatch Ctrl+Z via native keydown (bypasses StatsBar disabled state;
 *  pattern from AggregateApp.integration.test.tsx). */
function pressCtrlZ() {
  fireEvent.keyDown(document, { key: "z", ctrlKey: true });
}
function pressCtrlShiftZ() {
  fireEvent.keyDown(document, { key: "z", ctrlKey: true, shiftKey: true });
}

const INCLUDE_VENDOR = {
  op: "SetInclude",
  target: {
    item_id: { kind: "Repo", key: { path: "vendor" } },
    include: true,
  },
};

describe("RepoBar's Switch in AggregateApp reads the decision and the files it carries", () => {
  beforeEach(() => {
    for (const mock of [mockFetchAggregateView, mockApplyOp, mockUndo, mockRedo]) {
      mock.mockReset();
    }
  });

  it("state (a): kept with both members excluded, then turned off, with undo/redo", async () => {
    const KEPT = "0 of 2 packages";
    const OFF = "2 packages, repo files 0 of 1 carried, excluded in refine";
    serveSequence([
      "00-enabled-all-excluded",
      "01-after-exclude",
      "02-after-undo",
      "03-after-redo",
    ]);
    renderAggregateApp();
    await waitForContent();

    // Kept, with no member included: the Switch is on.
    expect(screen.getByRole("switch")).toBeChecked();
    expect(screen.getByText(KEPT)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() => expect(mockApplyOp).toHaveBeenCalledOnce());
    expect(mockApplyOp.mock.calls[0][0]).toMatchObject({
      op: "SetInclude",
      target: { ...INCLUDE_VENDOR.target, include: false },
    });
    await waitFor(() => expect(screen.getByRole("switch")).not.toBeChecked());
    expect(screen.getByText(OFF)).toBeInTheDocument();

    // Ctrl+Z restores the pre-repo-op state.
    await act(async () => {
      pressCtrlZ();
    });
    await waitFor(() => expect(mockUndo).toHaveBeenCalledOnce());
    await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
    expect(screen.getByText(KEPT)).toBeInTheDocument();

    // Ctrl+Shift+Z re-applies it.
    await act(async () => {
      pressCtrlShiftZ();
    });
    await waitFor(() => expect(mockRedo).toHaveBeenCalledOnce());
    await waitFor(() => expect(screen.getByRole("switch")).not.toBeChecked());
    expect(screen.getByText(OFF)).toBeInTheDocument();
  });

  // PackageList's `disabledRepos` split (`PackageList.tsx`) routes an
  // excluded repo's members into ExcludedZone, which wires per-row
  // checkboxes through the same `onToggle` the normal zone uses, so each
  // member stays individually included while the repo stays excluded.
  it("state (b): excluded with both members individually included, then kept again", async () => {
    serveSequence(["10-disabled-all-included", "11-after-include"]);
    renderAggregateApp();
    await waitForContent();

    expect(screen.getByRole("switch")).not.toBeChecked();
    expect(
      screen.getByText(
        "2 of 2 packages, repo files 0 of 1 carried, excluded in refine",
      ),
    ).toBeInTheDocument();
    const zone = within(screen.getByTestId("excluded-zone"));
    for (const member of ["vendor-agent.x86_64", "vendor-tools.x86_64"]) {
      expect(zone.getByRole("checkbox", { name: member })).toBeChecked();
    }

    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() => expect(mockApplyOp).toHaveBeenCalledOnce());
    expect(mockApplyOp.mock.calls[0][0]).toMatchObject(INCLUDE_VENDOR);
    await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
    expect(screen.getByRole("switch")).toHaveAccessibleName("vendor: 2 packages");
  });

  // The excluded zone gives each member the shared control in a fleet too
  // (spec § 9.3): its fleet counts, a `warn` row's confirmation, which
  // alone acknowledges, and a locked row's lock with no switch.
  it("state (b): each excluded-repo member has the shared control with its fleet counts", async () => {
    const recorded = step("10-disabled-all-included");
    // The recorded members are plain rows. A `warn` and a locked member
    // under a repo are set by hand: no fleet produces either, since a
    // repo's members are never repo-less (the `warn` reason a package
    // takes) and a locked package's source is the installer, not a repo.
    const rows = recorded.sections.flatMap((s) => [
      ...(s.items ?? []),
      ...Object.values(s.zones ?? {}).flatMap((z) => z?.items ?? []),
    ]);
    const member = (name: string) => {
      const row = rows.find(
        (r) => r.item_id.kind === "Package" && r.item_id.key.name === name,
      );
      if (!row) throw new Error(`the recording holds ${name}`);
      return row;
    };
    const tools = member("vendor-tools");
    tools.disposition = {
      kind: "decided",
      include: false,
      reason: { kind: "unknown_provenance" },
      edited: false,
    };
    tools.level = "warn";
    const agent = member("vendor-agent");
    agent.disposition = {
      kind: "locked",
      reason: { kind: "installer_platform" },
    };
    mockFetchAggregateView.mockResolvedValue(recorded);
    mockApplyOp.mockResolvedValue({});
    renderAggregateApp();
    await waitForContent();

    const zone = within(screen.getByTestId("excluded-zone"));
    const controls = zone.getAllByTestId("disposition-control");
    expect(controls).toHaveLength(2);
    for (const control of controls) {
      expect(within(control).getByTestId("disposition-fleet")).toHaveTextContent(
        "3/3",
      );
    }
    expect(zone.queryByRole("checkbox", { name: "vendor-agent.x86_64" })).toBeNull();
    expect(zone.getByTestId("disposition-lock")).toBeInTheDocument();

    fireEvent.click(zone.getByRole("checkbox", { name: "vendor-tools.x86_64" }));
    const dialog = await screen.findByRole("dialog");
    expect(mockApplyOp).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Include in image" }));
    await waitFor(() =>
      expect(mockApplyOp).toHaveBeenCalledWith({
        op: "SetInclude",
        target: {
          item_id: { kind: "Package", key: { name: "vendor-tools", arch: "x86_64" } },
          include: true,
          acknowledged: true,
        },
      }),
    );
  });

  it("shows a refused repo op on the row and refetches the view", async () => {
    serveSequence(["00-enabled-all-excluded"]);
    renderAggregateApp();
    await waitForContent();

    mockApplyOp.mockRejectedValueOnce(
      new ApiError(422, {
        error:
          "nothing to change: repo 'vendor' is already excluded, with no effective member included and nothing more to drop",
      }),
    );
    const fetchesBefore = mockFetchAggregateView.mock.calls.length;
    fireEvent.click(screen.getByRole("switch"));
    const notice = await screen.findByTestId("repo-failure-vendor");
    expect(notice).toHaveTextContent(
      "Nothing to change: repo 'vendor' is already excluded, with no effective member included and nothing more to drop.",
    );
    expect(notice.className).toMatch(/info/);
    await waitFor(() =>
      expect(mockFetchAggregateView.mock.calls.length).toBeGreaterThan(
        fetchesBefore,
      ),
    );
    // The page stays up: a refused op is not a load failure.
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
  });

  // The recovery fetch can fail too. The view on screen is then known to
  // be stale, so the page says the refresh failed and offers Retry; the
  // load error renders only while no view has loaded, so it cannot.
  it("shows a failed recovery fetch with Retry, and keeps the no-op informational", async () => {
    serveSequence(["00-enabled-all-excluded"]);
    renderAggregateApp();
    await waitForContent();

    // The announcer is in the page before the failure, so the failure
    // that lands in it is announced.
    const region = screen.getByTestId("refetch-error-region");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toBeEmptyDOMElement();

    mockApplyOp.mockRejectedValueOnce(
      new ApiError(422, {
        error:
          "nothing to change: repo 'vendor' is already excluded, with no effective member included and nothing more to drop",
      }),
    );
    mockFetchAggregateView.mockRejectedValueOnce(new TypeError("Failed to fetch"));
    fireEvent.click(screen.getByRole("switch"));

    const notice = await screen.findByTestId("repo-failure-vendor");
    expect(notice.className).toMatch(/info/);
    const refetchError = await within(region).findByTestId("refetch-error");
    expect(refetchError).toHaveTextContent(REFRESH_FAILED_TEXT);
    expect(refetchError).toHaveTextContent("Failed to fetch");
    expect(screen.queryByTestId("op-failure")).toBeNull();
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();

    // While a Retry runs, the text says so and the button stays, busy, with
    // its focus. One that fails again changes the text back, so the same
    // announcer says it again.
    let failRetry!: (err: Error) => void;
    mockFetchAggregateView.mockReturnValueOnce(
      new Promise((_, reject) => (failRetry = reject)),
    );
    const retry = within(refetchError).getByRole("button", { name: "Retry" });
    retry.focus();
    fireEvent.click(retry);
    await waitFor(() => expect(refetchError).toHaveTextContent(REFRESHING_TEXT));
    expect(refetchError).not.toHaveTextContent(REFRESH_FAILED_TEXT);
    expect(retry).toHaveAttribute("aria-busy", "true");
    expect(retry).toHaveAttribute("aria-disabled", "true");
    expect(retry).toHaveFocus();
    // A second press while it runs sends nothing.
    const fetchesDuring = mockFetchAggregateView.mock.calls.length;
    fireEvent.click(retry);
    await act(async () => failRetry(new TypeError("Failed to fetch")));
    expect(mockFetchAggregateView.mock.calls.length).toBe(fetchesDuring);
    expect(refetchError).toHaveTextContent(REFRESH_FAILED_TEXT);
    expect(retry).toHaveAttribute("aria-busy", "false");
    expect(retry).toHaveFocus();
    expect(screen.getByTestId("refetch-error-region")).toBe(region);

    const fetchesBefore = mockFetchAggregateView.mock.calls.length;
    fireEvent.click(retry);
    await waitFor(() => expect(screen.queryByTestId("refetch-error")).toBeNull());
    expect(screen.getByTestId("aggregate-content")).toHaveFocus();
    expect(mockFetchAggregateView.mock.calls.length).toBe(fetchesBefore + 1);
    expect(screen.getByTestId("refetch-error-region")).toBe(region);
  });

  // A refused repo op's recovery fetch runs in the mutation queue, so a
  // later op waits for it and the newer view is the last to arrive.
  it("sends the next op only after a refused op's recovery fetch answers", async () => {
    // The repo kept with both members included, then excluded in refine: a
    // later generation.
    const kept = step("11-after-include");
    const excluded = step("10-disabled-all-included");
    excluded.generation = kept.generation + 1;
    expect(kept.generation).toBeLessThan(excluded.generation);
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(kept));
    renderAggregateApp();
    await waitForContent();
    expect(screen.getByRole("switch")).toBeChecked();
    const fetchesBefore = mockFetchAggregateView.mock.calls.length;

    let answerRecovery!: (view: AggregateViewResponse) => void;
    let answerQueue!: (view: AggregateViewResponse) => void;
    mockFetchAggregateView
      .mockReturnValueOnce(new Promise((r) => (answerRecovery = r)))
      .mockReturnValueOnce(new Promise((r) => (answerQueue = r)));
    mockApplyOp
      .mockRejectedValueOnce(
        new ApiError(422, {
          error: "nothing to change: repo 'vendor' is already kept",
        }),
      )
      .mockResolvedValueOnce({});

    // The refused op starts the recovery fetch, which stays out.
    fireEvent.click(screen.getByRole("switch"));
    await screen.findByTestId("repo-failure-vendor");
    await waitFor(() =>
      expect(mockFetchAggregateView.mock.calls.length).toBe(fetchesBefore + 1),
    );

    // The next op waits for it, then is accepted.
    const opsBefore = mockApplyOp.mock.calls.length;
    fireEvent.click(screen.getByRole("switch"));
    await act(async () => {});
    expect(mockApplyOp.mock.calls.length).toBe(opsBefore);
    await act(async () => answerRecovery(kept));
    await waitFor(() =>
      expect(mockFetchAggregateView.mock.calls.length).toBe(fetchesBefore + 2),
    );
    expect(mockApplyOp.mock.calls.length).toBe(opsBefore + 1);
    await act(async () => answerQueue(excluded));
    await waitFor(() => expect(screen.getByRole("switch")).not.toBeChecked());

    expect(screen.getByRole("switch")).not.toBeChecked();
    expect(
      screen.getByText(
        "2 of 2 packages, repo files 0 of 1 carried, excluded in refine",
      ),
    ).toBeInTheDocument();
  });
});

// The fleet's Configuration rows for a repo's file and key, from the
// `repos-aggregate` session of
// `crates/web/tests/system_tuning_fixtures_test.rs`: both carry
// `shadowed_by: "repositories"`, and repo `custom` owns both.
const RECORDED = import.meta.glob<{ default: AggregateViewResponse }>(
  "../../../__tests__/fixtures/system-tuning/repos-aggregate.aggregate-view.json",
  { eager: true },
);

function recordedFleetView(): AggregateViewResponse {
  const [entry] = Object.values(RECORDED);
  if (!entry) throw new Error("no recorded repos-aggregate view");
  return structuredClone(entry.default);
}

describe("A fleet Configuration row a repo decides", () => {
  const PATHS = [
    "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom",
    "/etc/yum.repos.d/custom.repo",
  ];

  function configRow(path: string): HTMLElement {
    const row = screen
      .getAllByTestId("aggregate-item-row")
      .find(
        (el) =>
          el.getAttribute("data-item-id") ===
          JSON.stringify({ key: { path }, kind: "Config" }),
      );
    if (!row) throw new Error(`no row for ${path}`);
    return row;
  }

  async function openConfiguration() {
    mockFetchAggregateView.mockImplementation(() =>
      Promise.resolve(recordedFleetView()),
    );
    renderAggregateApp();
    await waitForContent();
    fireEvent.click(
      within(screen.getByTestId("aggregate-sidebar")).getByText(
        "Configuration Files",
      ),
    );
    await waitFor(() => expect(configRow(PATHS[1])).toBeInTheDocument());
  }

  it("is read-only, says the repo section decides it, and sends no op", async () => {
    await openConfiguration();
    const opsBefore = mockApplyOp.mock.calls.length;

    for (const path of PATHS) {
      const row = configRow(path);
      expect(row).toHaveAttribute("data-shadowed-by", "repositories");
      expect(within(row).queryByRole("switch")).toBeNull();
      expect(within(row).queryByRole("checkbox")).toBeNull();
      expect(within(row).getByTestId("shadow-owner-badge")).toHaveTextContent(
        "Decided under Repositories",
      );
      expect(
        within(row).getByRole("button", { name: "Go to repo custom" }),
      ).toBeInTheDocument();

      // Neither a click nor Enter nor Space opens the row.
      fireEvent.click(row);
      fireEvent.keyDown(row, { key: "Enter" });
      fireEvent.keyDown(row, { key: " " });
    }
    expect(screen.queryByTestId("item-detail-pane")).toBeNull();
    expect(mockApplyOp.mock.calls.length).toBe(opsBefore);
    expect(screen.queryByTestId("aggregate-op-notice")).toBeNull();
  });

  it("reveals the repo's switch under Repositories", async () => {
    await openConfiguration();
    fireEvent.click(
      within(configRow(PATHS[0])).getByRole("button", {
        name: "Go to repo custom",
      }),
    );
    const repoRow = await screen.findByTestId("repo-bar-row-custom");
    await waitFor(() =>
      expect(within(repoRow).getByRole("switch")).toHaveFocus(),
    );
  });
});

describe("a fleet repo cascade that leaves warn packages says so (spec § 9.1)", () => {
  beforeEach(() => {
    for (const mock of [mockFetchAggregateView, mockApplyOp, mockUndo, mockRedo]) {
      mock.mockReset();
    }
  });

  /** The recorded fleet-rows `localtool` row's id: a repo-less leaf at `warn`. */
  function localtoolId() {
    const view = fleetRowsJson as unknown as AggregateViewResponse;
    const rows = view.sections.flatMap((s) => [
      ...(s.items ?? []),
      ...Object.values(s.zones ?? {}).flatMap((z) => z?.items ?? []),
    ]);
    const row = rows.find(
      (r) => r.item_id.kind === "Package" && r.item_id.key.name === "localtool",
    );
    if (!row) throw new Error("the recording holds localtool");
    return row.item_id;
  }

  it("announces the rows an applied include left unchanged, as single-host does", async () => {
    serveSequence(["10-disabled-all-included", "11-after-include"]);
    // The recorded op answer with `left_unchanged` set by hand: no recorded
    // fleet produces one, since a fleet merges no package groups and the
    // presets' repo members are not repo-less, so no cascade there reaches
    // a `warn` row. The id is a recorded `warn` row's.
    const left = [localtoolId()];
    mockApplyOp.mockImplementation(async () => {
      mockFetchAggregateView.mockImplementation(() =>
        Promise.resolve(step("11-after-include")),
      );
      return { ...structuredClone(opResponseJson), left_unchanged: left };
    });
    renderAggregateApp();
    await waitForContent();
    fireEvent.click(screen.getByRole("switch"));
    expect(
      await screen.findByText(
        "1 package needs confirmation and stayed excluded: localtool.x86_64. Include each from its row.",
      ),
    ).toBeInTheDocument();
  });

  it("announces the rows a refused include names", async () => {
    serveSequence(["10-disabled-all-included"]);
    mockApplyOp.mockRejectedValue(
      new ApiError(422, {
        error: "warn_rows_left_unchanged",
        item_ids: [localtoolId()],
      } as { error: string }),
    );
    renderAggregateApp();
    await waitForContent();
    fireEvent.click(screen.getByRole("switch"));
    expect(
      await screen.findByText(
        "1 package needs confirmation and stayed excluded: localtool.x86_64. Include each from its row.",
      ),
    ).toBeInTheDocument();
  });
});
