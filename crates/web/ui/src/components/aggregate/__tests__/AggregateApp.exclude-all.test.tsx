/**
 * "Exclude all" on the fleet page: the single-host menu, shortcut,
 * confirmation and announcement, sent through the page's change queue.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateHealthInfo,
  AggregateViewResponse,
  HealthResponse,
} from "../../../api/types";
import { ApiError } from "../../../api/types";
import { applyOp, batchToggleGroup } from "../../../api/client";
import { aggregate3View } from "./recordedRows";
import excludedJson from "../../../../e2e/fixtures/sequences/fleet-exclude-all/01-after-config.json";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: () => mockFetchAggregateView(),
  fetchAggregateDiff: vi.fn(),
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn(),
  batchToggleGroup: vi.fn(),
  undo: vi.fn(),
  redo: vi.fn(),
  resetDefaults: vi.fn(),
  exportTarball: vi.fn(),
  fetchView: vi.fn(),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

const AGGREGATE: AggregateHealthInfo = {
  host_count: 3,
  hostnames: ["a", "b", "c"],
  zones_active: true,
  variant_count: 0,
  label: "exclude-all-fleet",
  merged_at: "2025-01-01T00:00:00Z",
};
const HEALTH = {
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
} satisfies HealthResponse;

const excludedView = excludedJson as unknown as AggregateViewResponse;

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  Element.prototype.scrollIntoView = vi.fn();
  mockFetchAggregateView.mockReset().mockResolvedValue(structuredClone(aggregate3View));
  vi.mocked(applyOp).mockReset().mockResolvedValue({} as never);
  vi.mocked(batchToggleGroup).mockReset().mockResolvedValue({} as never);
  window.location.hash = "";
});

const sidebar = () => screen.getByTestId("aggregate-sidebar");
const link = (name: RegExp) => within(sidebar()).getByRole("link", { name });
const announced = () => screen.getByTestId("batch-toggle-announce");

async function openFleet() {
  render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
  await screen.findByTestId("kebab-config");
}

async function pressShortcut(name: RegExp) {
  link(name).focus();
  await userEvent.keyboard("{Control>}{Shift>}x{/Shift}{/Control}");
}

describe("Exclude all on the fleet page", () => {
  it("is offered on the sections the server counts an item in", async () => {
    await openFleet();
    const offered = [...sidebar().querySelectorAll("[data-group-actionable]")].map((item) =>
      item.getAttribute("data-group-slug"),
    );
    const expected = aggregate3View.sections
      .map((section) => section.id)
      .filter((id) => aggregate3View.batch_exclude_targets[id] > 0);
    expect(offered.sort()).toEqual(expected.sort());
    expect(offered.length).toBeLessThan(aggregate3View.sections.length);

    await pressShortcut(/^System Tuning/);
    expect(batchToggleGroup).not.toHaveBeenCalled();
  });

  it("sends the section, shows the fleet's own view, and says so", async () => {
    await openFleet();
    const count = screen.getByTestId("review-count").textContent;
    mockFetchAggregateView.mockResolvedValueOnce(structuredClone(excludedView));
    await userEvent.click(screen.getByTestId("kebab-config"));
    await userEvent.click(screen.getByRole("menuitem", { name: "Exclude all" }));
    expect(batchToggleGroup).toHaveBeenCalledWith("config", false);
    await waitFor(() =>
      expect(announced()).toHaveTextContent("All items excluded from Configuration Files"),
    );
    const { included, total } = excludedView.stats.config;
    expect(link(/^Configuration Files/)).toHaveTextContent(`${included} / ${total}`);
    expect(included).toBe(0);
    expect(screen.getByTestId("review-count")).toHaveTextContent(count!);
  });

  it("asks before it excludes the packages", async () => {
    await openFleet();
    await pressShortcut(/^Packages/);
    const dialog = await screen.findByRole("dialog", { name: "Confirm package exclusion" });
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(batchToggleGroup).not.toHaveBeenCalled();

    await pressShortcut(/^Packages/);
    await userEvent.click(await screen.findByTestId("packages-confirm-yes"));
    expect(batchToggleGroup).toHaveBeenCalledExactlyOnceWith("packages", false);
    await waitFor(() =>
      expect(announced()).toHaveTextContent("All items excluded from Packages"),
    );
  });

  it("waits for a change in flight with its menu disabled, and is sent once", async () => {
    await openFleet();
    let finishOp!: () => void;
    vi.mocked(applyOp).mockReturnValueOnce(
      new Promise((resolve) => (finishOp = () => resolve({} as never))),
    );
    await userEvent.click(link(/^Configuration Files/));
    await userEvent.click(await screen.findByRole("checkbox", { name: /\/etc\/chrony\.conf/ }));
    await pressShortcut(/^Configuration Files/);
    await pressShortcut(/^Configuration Files/);
    expect(applyOp).toHaveBeenCalledTimes(1);
    expect(batchToggleGroup).not.toHaveBeenCalled();
    expect(screen.getByTestId("kebab-config")).toBeDisabled();
    expect(announced()).toHaveTextContent("");

    await act(async () => finishOp());
    await waitFor(() => expect(screen.getByTestId("kebab-config")).toBeEnabled());
    expect(batchToggleGroup).toHaveBeenCalledTimes(1);
  });

  it("shows a refusal on the page and announces no exclusion", async () => {
    vi.mocked(batchToggleGroup).mockRejectedValueOnce(
      new ApiError(500, { error: "internal error" }),
    );
    await openFleet();
    await pressShortcut(/^Configuration Files/);
    expect(await screen.findByTestId("op-failure")).toHaveTextContent("internal error");
    expect(announced()).toHaveTextContent("");
  });

  it("announces a second one as nothing to change, with no failure shown", async () => {
    vi.mocked(batchToggleGroup).mockRejectedValueOnce(
      new ApiError(422, {
        error: "nothing to change: all 2 rows in the batch are already excluded",
      }),
    );
    await openFleet();
    await pressShortcut(/^Configuration Files/);
    await waitFor(() =>
      expect(announced()).toHaveTextContent(
        "Nothing to change in Configuration Files: all items are already excluded",
      ),
    );
    expect(screen.queryByTestId("op-failure")).toBeNull();
  });
});
