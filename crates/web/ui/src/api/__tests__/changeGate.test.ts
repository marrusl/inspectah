import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import { ChangesPausedError, pauseChanges } from "../changeGate";
import {
  applyOp,
  batchToggleGroup,
  exportTarball,
  fetchView,
  markViewed,
  redo,
  resetDefaults,
  setBulkPackagePin,
  setLocalUserDelivery,
  setPackagePin,
  setUserPassword,
  undo,
} from "../client";
import { fetchAggregateDiff, fetchAggregateView } from "../aggregate-client";
import { useRpmUpload } from "../../hooks/useRpmUpload";

const PAUSED = "The refine server is not answering.";
const fetchMock = vi.fn<(input: RequestInfo | URL, init?: RequestInit) => Promise<Response>>();

beforeEach(() => {
  fetchMock.mockReset();
  fetchMock.mockImplementation(() =>
    Promise.resolve(new Response(JSON.stringify({ generation: 1 }))),
  );
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  pauseChanges(null);
  vi.unstubAllGlobals();
});

const op = {
  op: "SetInclude",
  target: { item_id: { kind: "Package", key: { name: "a", arch: "x86_64" } }, include: false },
} as Parameters<typeof applyOp>[0];

// Every client function that sends something other than a GET.
const writes: [string, () => Promise<unknown>][] = [
  ["applyOp", () => applyOp(op)],
  ["undo", () => undo()],
  ["redo", () => redo()],
  ["resetDefaults", () => resetDefaults()],
  ["batchToggleGroup", () => batchToggleGroup("packages", false)],
  ["markViewed", () => markViewed("x")],
  ["exportTarball", () => exportTarball(1)],
  ["setLocalUserDelivery", () => setLocalUserDelivery("kickstart" as never)],
  ["setUserPassword", () => setUserPassword("u", "none")],
  ["setPackagePin", () => setPackagePin("pip", "/env", "p", "1", true)],
  ["setBulkPackagePin", () => setBulkPackagePin("pip", "/env", true)],
  ["fetchAggregateDiff", () => fetchAggregateDiff({} as never)],
];

describe("change gate", () => {
  it.each(writes)("%s is refused before it is sent while changes are paused", async (_name, send) => {
    pauseChanges(PAUSED);
    await expect(send()).rejects.toEqual(new ChangesPausedError(PAUSED));
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it.each(writes)("%s is sent once changes resume", async (_name, send) => {
    pauseChanges(PAUSED);
    pauseChanges(null);
    await send().catch(() => {
      // The stub's body suits only some endpoints; only the send matters.
    });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("leaves reads alone: the loaded findings stay readable", async () => {
    pauseChanges(PAUSED);
    await fetchView();
    await fetchAggregateView();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("refuses RPM uploads and their removal", async () => {
    pauseChanges(PAUSED);
    const { result } = renderHook(() => useRpmUpload());
    const file = new File(["x"], "nginx-1-1.x86_64.rpm");
    await act(async () => {
      await expect(result.current.uploadRpm(file)).rejects.toBeInstanceOf(
        ChangesPausedError,
      );
      await expect(result.current.removeUpload({ name: "nginx", arch: "x86_64" })).rejects.toBeInstanceOf(
        ChangesPausedError,
      );
    });
    expect(fetchMock).not.toHaveBeenCalled();
  });
});
