/**
 * The page's save state (autosave spec § 2.4): recorded from every view
 * the client receives, in generation order, and never from a request that
 * fails.
 */
import { describe, it, expect, vi, afterEach } from "vitest";
import type { AutosaveState } from "../types";
import {
  readAutosaveState,
  recordView,
  subscribeAutosaveState,
} from "../autosaveState";
import {
  applyOp,
  fetchView,
  redo,
  resetDefaults,
  setPackagePin,
  undo,
} from "../client";
import { fetchAggregateView } from "../aggregate-client";
import { ChangesPausedError, pauseChanges } from "../changeGate";

const SAVED: AutosaveState = { state: "saved" };
const FAILED: AutosaveState = {
  state: "failed",
  path: "/scans/.inspectah-session-web.json",
  error: "Permission denied (os error 13)",
  retrying: false,
};

/** Answer every request with `body` and `status`. */
function answer(body: unknown, status = 200) {
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => ({ ok: status < 400, status, json: async () => body })),
  );
}

const EXCLUDE = {
  op: "SetInclude",
  target: {
    item_id: { kind: "Package", key: { name: "httpd", arch: "x86_64" } },
    include: false,
  },
} as const;

afterEach(() => {
  vi.unstubAllGlobals();
  pauseChanges(null);
});

describe("recordView", () => {
  it("keeps the state of the highest generation and ignores a lower one", () => {
    recordView({ generation: 3, autosave: FAILED });
    recordView({ generation: 2, autosave: SAVED });
    expect(readAutosaveState()).toEqual(FAILED);
  });

  it("lets an equal or higher generation replace the state", () => {
    recordView({ generation: 3, autosave: FAILED });
    recordView({ generation: 3, autosave: SAVED });
    expect(readAutosaveState()).toEqual(SAVED);
    recordView({ generation: 4, autosave: FAILED });
    expect(readAutosaveState()).toEqual(FAILED);
  });

  it("starts empty", () => {
    expect(readAutosaveState()).toBeNull();
  });

  it("tells subscribers about a change, and not about the same state again", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeAutosaveState(listener);
    recordView({ generation: 1, autosave: SAVED });
    const first = readAutosaveState();
    recordView({ generation: 2, autosave: { state: "saved" } });
    expect(listener).toHaveBeenCalledTimes(1);
    expect(readAutosaveState()).toBe(first);
    unsubscribe();
    recordView({ generation: 3, autosave: FAILED });
    expect(listener).toHaveBeenCalledTimes(1);
  });
});

describe("the client records every view it receives", () => {
  it.each([
    ["applyOp", () => applyOp(EXCLUDE)],
    ["undo", () => undo()],
    ["redo", () => redo()],
    ["resetDefaults", () => resetDefaults()],
    ["setPackagePin", () => setPackagePin("pip", "/opt/app", "flask", "3.0", true)],
    ["fetchView", () => fetchView()],
    ["fetchAggregateView", () => fetchAggregateView()],
  ])("%s", async (_name, call) => {
    answer({ generation: 5, autosave: FAILED });
    await call();
    expect(readAutosaveState()).toEqual(FAILED);
  });

  it("records nothing from a refused request", async () => {
    recordView({ generation: 1, autosave: SAVED });
    answer({ error: "internal error" }, 500);
    await expect(applyOp(EXCLUDE)).rejects.toThrow();
    expect(readAutosaveState()).toEqual(SAVED);
  });

  it("records nothing from a request that gets no answer", async () => {
    recordView({ generation: 1, autosave: SAVED });
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("Failed to fetch"))));
    await expect(undo()).rejects.toThrow();
    expect(readAutosaveState()).toEqual(SAVED);
  });

  it("records nothing from a change the page holds back while paused", async () => {
    recordView({ generation: 1, autosave: FAILED });
    pauseChanges("Changes are paused while the refine server is not answering.");
    await expect(applyOp(EXCLUDE)).rejects.toBeInstanceOf(ChangesPausedError);
    expect(readAutosaveState()).toEqual(FAILED);
  });
});
