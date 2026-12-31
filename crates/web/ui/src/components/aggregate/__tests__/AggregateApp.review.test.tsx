import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateHealthInfo,
  AggregateViewResponse,
  HealthResponse,
  ItemId,
} from "../../../api/types";
import { aggregate3View, tmpfilesOwnerView, variantKindsView } from "./recordedRows";
import { applyOp, exportTarball, resetDefaults } from "../../../api/client";
import { ApiError } from "../../../api/types";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: () => mockFetchAggregateView(),
  fetchAggregateDiff: vi.fn(),
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn().mockResolvedValue({}),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  resetDefaults: vi.fn().mockResolvedValue({}),
  exportTarball: vi.fn(),
  fetchView: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

/** This environment has no `localStorage`; the marks are kept in it. */
function storageStub(): Storage {
  const held = new Map<string, string>();
  return {
    getItem: (key) => held.get(key) ?? null,
    setItem: (key, value) => void held.set(key, value),
    removeItem: (key) => void held.delete(key),
    clear: () => held.clear(),
    key: (index) => [...held.keys()][index] ?? null,
    get length() {
      return held.size;
    },
  };
}

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  vi.stubGlobal("localStorage", storageStub());
  Element.prototype.scrollIntoView = vi.fn();
  mockFetchAggregateView.mockReset();
  vi.mocked(applyOp).mockClear();
  vi.mocked(resetDefaults).mockReset().mockResolvedValue({} as never);
  window.location.hash = "";
});

const AGGREGATE: AggregateHealthInfo = {
  host_count: 4,
  hostnames: ["a", "b", "c", "d"],
  zones_active: true,
  variant_count: 0,
  label: "review-fleet",
  merged_at: "2025-01-01T00:00:00Z",
};

const HEALTH: HealthResponse = {
  status: "ok",
  host: {
    hostname: "a",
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

function renderFleet(label = AGGREGATE.label) {
  return render(<AggregateApp aggregate={{ ...AGGREGATE, label }} health={HEALTH} />);
}

const CHRONY = aggregate3View.summary.actionable_variant_items[0].item_id;

/** `aggregate-3` with chrony's version picked, as the server says it. */
function pickedView(): AggregateViewResponse {
  const view = structuredClone(aggregate3View);
  view.generation += 1;
  view.summary.actionable_variant_items[0].picked = true;
  return view;
}

const count = () => screen.findByTestId("review-count");

/** The banner's link to `name`, opening the other sections' list for it. */
async function bannerLink(name: string): Promise<HTMLElement> {
  const banner = await screen.findByTestId("aggregate-banner");
  const link = () => within(banner).queryByRole("button", { name: `Navigate to ${name}` });
  if (link() === null) {
    await userEvent.click(
      within(banner).getByRole("button", { name: /^Not reviewed in other sections/ }),
    );
  }
  return link()!;
}

describe("AggregateApp review of versions", () => {
  it("shows one counter, and neither counter nor banner without such an item", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(variantKindsView));
    const { unmount } = renderFleet();
    expect(await count()).toHaveTextContent("0 of 11 items with versions reviewed");
    unmount();

    mockFetchAggregateView.mockResolvedValue(structuredClone(tmpfilesOwnerView));
    renderFleet();
    await screen.findByTestId("aggregate-content");
    expect(screen.queryByTestId("review-count")).toBeNull();
    expect(screen.queryByTestId("aggregate-banner")).toBeNull();
  });

  it("counts a mark, sends nothing for it, and keeps it over a reload", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    const first = renderFleet();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    await userEvent.click(await screen.findByRole("button", { name: "Mark as reviewed" }));
    expect(await count()).toHaveTextContent("1 of 1 item with versions reviewed");
    expect(screen.getByTestId("aggregate-banner")).toHaveTextContent(
      "The 1 item with versions is reviewed.",
    );
    expect(applyOp).not.toHaveBeenCalled();
    first.unmount();

    const reloaded = renderFleet();
    expect(await count()).toHaveTextContent("1 of 1 item with versions reviewed");
    reloaded.unmount();

    renderFleet("another-fleet");
    expect(await count()).toHaveTextContent("0 of 1 item with versions reviewed");
  });

  it("counts a pick once the server has it, and not after its undo", async () => {
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(aggregate3View));
    renderFleet();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    mockFetchAggregateView.mockResolvedValueOnce(pickedView());
    const other = (await screen.findAllByRole("radio")).find(
      (radio) => !(radio as HTMLInputElement).checked,
    )!;
    await userEvent.click(other);
    await waitFor(async () =>
      expect(await count()).toHaveTextContent("1 of 1 item with versions reviewed"),
    );
    expect(applyOp).toHaveBeenCalledTimes(1);

    const undone = structuredClone(aggregate3View);
    undone.generation += 2;
    mockFetchAggregateView.mockResolvedValueOnce(undone);
    await userEvent.keyboard("{Control>}z{/Control}");
    await waitFor(async () =>
      expect(await count()).toHaveTextContent("0 of 1 item with versions reviewed"),
    );
  });

  it("does not count switching an item off", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    renderFleet();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    await userEvent.click(await screen.findByRole("checkbox", { name: /\/etc\/chrony\.conf/ }));
    await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));
    expect(await count()).toHaveTextContent("0 of 1 item with versions reviewed");
  });

  it("opens a closed group for a banner link and focuses the row", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    renderFleet();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    const zone = await screen.findByTestId("zone-divergent");
    const header = within(zone).getByRole("button", { name: /^Versions differ/ });
    await userEvent.click(header);
    expect(header).toHaveAttribute("aria-expanded", "false");

    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    await waitFor(() => {
      expect(header).toHaveAttribute("aria-expanded", "true");
      expect(document.activeElement).toHaveAttribute("data-item-id", JSON.stringify(CHRONY));
    });
  });

  it("focuses the row of an item hidden by the section's filter", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    renderFleet();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    await waitFor(() =>
      expect(document.activeElement).toHaveAttribute("data-item-id", JSON.stringify(CHRONY)),
    );
    await userEvent.keyboard("/");
    await userEvent.type(await screen.findByLabelText("Filter section items"), "network");
    expect(document.querySelector(`[data-item-id='${JSON.stringify(CHRONY)}']`)).toBeNull();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    await waitFor(() =>
      expect(document.activeElement).toHaveAttribute("data-item-id", JSON.stringify(CHRONY)),
    );
  });

  it("reaches every listed item from the banner, whatever its kind", async () => {
    const names: Partial<Record<ItemId["kind"], string>> = {
      DefaultTarget: "default.target",
      TunedSelection: "tuned",
    };
    for (const { item_id } of variantKindsView.summary.actionable_variant_items) {
      mockFetchAggregateView.mockResolvedValue(structuredClone(variantKindsView));
      const { unmount } = renderFleet();
      const banner = await screen.findByTestId("aggregate-banner");
      await userEvent.click(
        within(banner).getByRole("button", { name: /^Not reviewed in other sections/ }),
      );
      const key = "key" in item_id ? (item_id.key as Record<string, string>) : {};
      const wanted = key.path ?? key.name ?? names[item_id.kind]!;
      const link = within(banner)
        .getAllByRole("button", { name: /^Navigate to/ })
        .find((button) => button.textContent!.toLowerCase().includes(wanted))!;
      await userEvent.click(link);
      await waitFor(() => {
        const focused = document.activeElement as HTMLElement;
        const place = focused.closest(
          `[data-item-id='${JSON.stringify(item_id)}'], ` +
            `[data-testid="repo-file-versions-${wanted}"], ` +
            `[data-testid="machine-state-row-${wanted}"]`,
        );
        expect(place, `${JSON.stringify(item_id)}: ${focused.outerHTML.slice(0, 200)}`).not.toBeNull();
      });
      unmount();
    }
  }, 60_000);
});

describe("AggregateApp reset", () => {
  const resetButton = () => screen.getByTestId("reset-defaults-btn");
  async function confirmReset() {
    await userEvent.click(resetButton());
    await userEvent.click(screen.getByTestId("reset-confirm-yes"));
  }
  async function markChrony() {
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    await userEvent.click(await screen.findByRole("button", { name: "Mark as reviewed" }));
  }
  const announced = () => screen.getByTestId("reset-announcement");

  it("is available with something to undo or redo, or a mark, and not otherwise", async () => {
    for (const [can_undo, can_redo] of [[true, false], [false, true]]) {
      mockFetchAggregateView.mockResolvedValue({ ...aggregate3View, can_undo, can_redo });
      const { unmount } = renderFleet();
      await count();
      expect(resetButton()).toBeEnabled();
      unmount();
    }
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    renderFleet();
    await count();
    expect(resetButton()).toBeDisabled();
    await markChrony();
    expect(resetButton()).toBeEnabled();
  });

  it("clears the steps and the marks, shows the fresh view and says so", async () => {
    mockFetchAggregateView.mockResolvedValueOnce({ ...aggregate3View, can_undo: true });
    renderFleet();
    await count();
    await markChrony();
    const fresh = structuredClone(aggregate3View);
    fresh.generation += 5;
    mockFetchAggregateView.mockResolvedValueOnce(fresh);
    await confirmReset();
    await waitFor(() => expect(announced()).toHaveTextContent(/back to its defaults/));
    expect(resetDefaults).toHaveBeenCalledTimes(1);
    expect(await count()).toHaveTextContent("0 of 1 item with versions reviewed");
    expect(screen.getByRole("button", { name: "Export" })).toHaveFocus();
    expect(resetButton()).toBeDisabled();
  });

  it("runs after a first change whose refresh failed, and shows the defaults", async () => {
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(aggregate3View));
    renderFleet();
    await count();
    expect(resetButton()).toBeDisabled();
    await userEvent.click(await bannerLink("/etc/chrony.conf"));
    mockFetchAggregateView.mockRejectedValueOnce(new Error("connection lost"));
    const chrony = () => screen.findByRole("checkbox", { name: /\/etc\/chrony\.conf/ });
    await userEvent.click(await chrony());
    expect(await screen.findByTestId("refetch-error")).toHaveTextContent("connection lost");
    expect(applyOp).toHaveBeenCalledTimes(1);
    expect(resetButton()).toBeEnabled();

    const fresh = structuredClone(aggregate3View);
    fresh.generation += 2;
    mockFetchAggregateView.mockResolvedValueOnce(fresh);
    await confirmReset();
    await waitFor(() => expect(announced()).toHaveTextContent(/back to its defaults/));
    expect(resetDefaults).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("refetch-error")).toBeNull();
    expect(await chrony()).toBeChecked();
    expect(resetButton()).toBeDisabled();
  });

  it("reaches the server when confirmed while a Retry is out", async () => {
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(aggregate3View));
    renderFleet();
    await count();
    await markChrony();
    mockFetchAggregateView.mockRejectedValueOnce(new Error("connection lost"));
    const chrony = () => screen.findByRole("checkbox", { name: /\/etc\/chrony\.conf/ });
    await userEvent.click(await chrony());
    const failure = await screen.findByTestId("refetch-error");

    let failRetry!: (err: Error) => void;
    const fresh = structuredClone(aggregate3View);
    fresh.generation += 2;
    mockFetchAggregateView
      .mockReturnValueOnce(new Promise((_, reject) => (failRetry = reject)))
      .mockResolvedValueOnce(fresh);
    // The dialog is open before the Retry starts. `fireEvent` reaches the
    // Retry button behind it.
    await userEvent.click(resetButton());
    fireEvent.click(within(failure).getByText("Retry"));
    expect(resetButton()).toBeDisabled();
    await userEvent.click(screen.getByTestId("reset-confirm-yes"));
    expect(announced()).toHaveTextContent("");
    expect(await count()).toHaveTextContent("1 of 1 item with versions reviewed");

    await act(async () => failRetry(new Error("connection lost")));
    await waitFor(() => expect(announced()).toHaveTextContent(/back to its defaults/));
    expect(resetDefaults).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("refetch-error")).toBeNull();
    expect(await count()).toHaveTextContent("0 of 1 item with versions reviewed");
    expect(await chrony()).toBeChecked();
    expect(resetButton()).toBeDisabled();
  });

  it("reaches the server when the refresh after a refused export failed", async () => {
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(aggregate3View));
    renderFleet();
    await count();
    await markChrony();
    // Another tab changed the session, so the export is refused as stale.
    vi.mocked(exportTarball).mockRejectedValueOnce(new ApiError(409, { error: "stale" }));
    mockFetchAggregateView.mockRejectedValueOnce(new Error("connection lost"));
    await userEvent.click(screen.getByRole("button", { name: "Export" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: /^(Export|Download)/ }));
    expect(await screen.findByTestId("refetch-error")).toHaveTextContent("connection lost");
    expect(dialog).toHaveTextContent("The current state could not be loaded.");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(aggregate3View));
    await confirmReset();
    await waitFor(() => expect(announced()).toHaveTextContent(/back to its defaults/));
    expect(resetDefaults).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("refetch-error")).toBeNull();
  });

  it.each([
    ["works", null],
    ["fails", "connection lost"],
  ])("opens Export as new while a stale one's refresh runs, which then %s", async (_how, why) => {
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(aggregate3View));
    renderFleet();
    await count();
    vi.mocked(exportTarball).mockRejectedValueOnce(new ApiError(409, { error: "stale" }));
    let settle!: { resolve: (view: AggregateViewResponse) => void; reject: (err: Error) => void };
    mockFetchAggregateView.mockReturnValueOnce(
      new Promise((resolve, reject) => (settle = { resolve, reject })),
    );
    const open = async () => {
      await userEvent.click(screen.getByRole("button", { name: "Export" }));
      return screen.findByRole("dialog");
    };
    const first = await open();
    await userEvent.click(within(first).getByRole("button", { name: "Export" }));
    await waitFor(() => expect(mockFetchAggregateView).toHaveBeenCalledTimes(2));
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();

    const second = await open();
    expect(within(second).getByRole("button", { name: "Export" })).toBeEnabled();
    const fresh = structuredClone(aggregate3View);
    fresh.generation += 2;
    await act(async () => (why === null ? settle.resolve(fresh) : settle.reject(new Error(why))));

    // The page has its answer, and the new opening shows nothing of it.
    const generation = why === null ? fresh.generation : aggregate3View.generation;
    expect(second).toHaveTextContent(`Generation: ${generation}`);
    if (why === null) expect(screen.queryByTestId("refetch-error")).toBeNull();
    else expect(screen.getByTestId("refetch-error")).toHaveTextContent(why);
    expect(within(second).queryByText("Stale state")).toBeNull();
    expect(within(second).getByRole("button", { name: "Export" })).toBeEnabled();
  });

  it("clears marks alone without a request", async () => {
    mockFetchAggregateView.mockResolvedValue(structuredClone(aggregate3View));
    renderFleet();
    await count();
    await markChrony();
    await confirmReset();
    expect(resetDefaults).not.toHaveBeenCalled();
    expect(await count()).toHaveTextContent("0 of 1 item with versions reviewed");
    expect(announced()).toHaveTextContent(/back to its defaults/);
    expect(screen.getByRole("button", { name: "Export" })).toHaveFocus();
  });

  it("keeps the marks and reports the failure when the reset fails", async () => {
    mockFetchAggregateView.mockResolvedValue({ ...aggregate3View, can_undo: true });
    vi.mocked(resetDefaults).mockRejectedValue(new ApiError(500, { error: "disk on fire" }));
    renderFleet();
    await count();
    await markChrony();
    await confirmReset();
    expect(await screen.findByText(/disk on fire/)).toBeInTheDocument();
    expect(await count()).toHaveTextContent("1 of 1 item with versions reviewed");
    expect(announced()).toHaveTextContent("");
    expect(resetButton()).toBeEnabled();
  });
});
