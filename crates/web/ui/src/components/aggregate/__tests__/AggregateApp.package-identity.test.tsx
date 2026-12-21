/**
 * Two fleet packages whose name and arch join to one string:
 * `custom-tool.x86` for `noarch` and `custom-tool` for `x86.noarch` both
 * spell `custom-tool.x86.noarch`. Each row toggles and holds only its own
 * package, in either order the server sends them. The rows are the
 * recorded fleet-rows `jq` row with the identity and host count changed.
 */
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateHealthInfo,
  AggregateItem,
  AggregateViewResponse,
  HealthResponse,
} from "../../../api/types";
import { applyOp } from "../../../api/client";
import { fleetRowsView, recordedRow } from "./recordedRows";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn(),
}));

vi.mock("../../../api/client", () => ({
  applyOp: vi.fn(),
  undo: vi.fn().mockResolvedValue({}),
  redo: vi.fn().mockResolvedValue({}),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

const JOINED = "custom-tool.x86.noarch";
const FIRST = { name: "custom-tool.x86", arch: "noarch" };
const SECOND = { name: "custom-tool", arch: "x86.noarch" };
/** The host counts that tell the two rows apart on screen. */
const FIRST_HOSTS = 20;
const SECOND_HOSTS = 15;

const AGGREGATE: AggregateHealthInfo = {
  host_count: 20,
  hostnames: [],
  zones_active: true,
  variant_count: 0,
  label: "look-alikes",
  merged_at: "2025-01-01T00:00:00Z",
};

const HEALTH: HealthResponse = {
  status: "ok",
  host: {
    hostname: "host1",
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

function lookAlike(key: { name: string; arch: string }, hosts: number): AggregateItem {
  const row = recordedRow(fleetRowsView, "packages", "jq");
  row.item_id = { kind: "Package", key };
  row.prevalence = { ...row.prevalence!, count: hosts };
  return row;
}

/** The fleet-rows view with `jq`'s row replaced by the two look-alikes. */
function view(order: "first-then-second" | "second-then-first"): AggregateViewResponse {
  const v = structuredClone(fleetRowsView);
  const section = v.sections.find((s) => s.id === "packages")!;
  const rows = [lookAlike(FIRST, FIRST_HOSTS), lookAlike(SECOND, SECOND_HOSTS)];
  if (order === "second-then-first") rows.reverse();
  for (const zone of Object.values(section.zones!)) {
    const at = zone.items.findIndex(
      (i: AggregateItem) => i.item_id.kind === "Package" && i.item_id.key.name === "jq",
    );
    if (at !== -1) zone.items.splice(at, 1, ...rows);
  }
  return v;
}

/** Each look-alike's row, told apart by its host count. */
function rows(): { first: HTMLElement; second: HTMLElement } {
  const all = screen.getAllByTestId(`package-row-${JOINED}`);
  expect(all).toHaveLength(2);
  const by = (hosts: number) => {
    const found = all.filter((r) =>
      within(r).getByTestId("disposition-fleet").textContent?.startsWith(`on ${hosts}/`),
    );
    expect(found).toHaveLength(1);
    return found[0];
  };
  return { first: by(FIRST_HOSTS), second: by(SECOND_HOSTS) };
}

const toggle = (row: HTMLElement) => within(row).getByRole("checkbox", { name: JOINED });

describe.each(["first-then-second", "second-then-first"] as const)(
  "fleet look-alike packages (%s)",
  (order) => {
    let consoleError: MockInstance<typeof console.error>;
    beforeEach(() => {
      vi.stubGlobal("fetch", vi.fn());
      mockFetchAggregateView.mockReset();
      mockFetchAggregateView.mockImplementation(() => Promise.resolve(view(order)));
      vi.mocked(applyOp).mockReset();
      // Every request stays in flight, so the pending guard holds.
      vi.mocked(applyOp).mockReturnValue(new Promise(() => {}));
      consoleError = vi.spyOn(console, "error");
    });
    afterEach(() => consoleError.mockRestore());

    it("renders each row under its own React key", async () => {
      render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
      await screen.findAllByTestId(`package-row-${JOINED}`);
      rows();
      const keyWarnings = consoleError.mock.calls.filter((args: unknown[]) =>
        args.some((a: unknown) => String(a).includes("same key")),
      );
      expect(keyWarnings).toEqual([]);
    });

    it("each row's toggle sends its own package and holds only its own control", async () => {
      type Applied = Awaited<ReturnType<typeof applyOp>>;
      let releaseFirst: (value: Applied) => void = () => {};
      vi.mocked(applyOp).mockReturnValueOnce(
        new Promise<Applied>((resolve) => {
          releaseFirst = resolve;
        }),
      );
      render(<AggregateApp aggregate={AGGREGATE} health={HEALTH} />);
      await screen.findAllByTestId(`package-row-${JOINED}`);

      await userEvent.click(toggle(rows().second));
      await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(1));
      expect(vi.mocked(applyOp).mock.calls[0][0]).toMatchObject({
        op: "SetInclude",
        target: { item_id: { kind: "Package", key: SECOND } },
      });
      await waitFor(() => expect(toggle(rows().second)).toBeDisabled());
      expect(toggle(rows().first)).not.toBeDisabled();

      // The other row's toggle queues behind the first request, held
      // under its own pair, and goes out with its own package.
      await userEvent.click(toggle(rows().first));
      await waitFor(() => expect(toggle(rows().first)).toBeDisabled());
      releaseFirst({} as Applied);
      await waitFor(() => expect(applyOp).toHaveBeenCalledTimes(2));
      expect(vi.mocked(applyOp).mock.calls[1][0]).toMatchObject({
        target: { item_id: { kind: "Package", key: FIRST } },
      });
    });
  },
);
