import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { ApiError } from "../../api/types";

const mockFetchHealth = vi.fn();
vi.mock("../../api/client", () => ({
  fetchHealth: (...args: unknown[]) => mockFetchHealth(...(args as [])),
}));

import {
  HEALTH_POLL_INTERVAL_MS,
  useServerConnection,
} from "../useServerConnection";

/** Let the poll's promise settle under fake timers. */
async function settle() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function tick() {
  await act(async () => {
    vi.advanceTimersByTime(HEALTH_POLL_INTERVAL_MS);
  });
  await settle();
}

function setVisibility(state: "visible" | "hidden") {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => state,
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

beforeEach(() => {
  vi.useFakeTimers();
  mockFetchHealth.mockReset();
  mockFetchHealth.mockResolvedValue({ status: "ok" });
  setVisibility("visible");
});

afterEach(() => {
  vi.useRealTimers();
});

describe("useServerConnection", () => {
  it("does not poll before the first interval, nor while disabled", async () => {
    renderHook(() => useServerConnection(false));
    await tick();
    expect(mockFetchHealth).not.toHaveBeenCalled();
  });

  it("polls health once per interval while the page is visible", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    expect(mockFetchHealth).not.toHaveBeenCalled();
    await tick();
    expect(mockFetchHealth).toHaveBeenCalledTimes(1);
    await tick();
    expect(mockFetchHealth).toHaveBeenCalledTimes(2);
    expect(result.current.connected).toBe(true);
  });

  it("reports disconnected when the server stops answering, and connected when it answers again", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    mockFetchHealth.mockRejectedValue(new TypeError("Failed to fetch"));
    await tick();
    expect(result.current.connected).toBe(false);

    mockFetchHealth.mockResolvedValue({ status: "ok" });
    await tick();
    expect(result.current.connected).toBe(true);
  });

  it("counts an HTTP error answer as connected: the server answered", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    mockFetchHealth.mockRejectedValue(new ApiError(500, { error: "boom" }));
    await tick();
    expect(result.current.connected).toBe(true);
  });

  it("pauses while the page is hidden and checks at once when it is shown", async () => {
    renderHook(() => useServerConnection(true));
    act(() => setVisibility("hidden"));
    await tick();
    await tick();
    expect(mockFetchHealth).not.toHaveBeenCalled();

    act(() => setVisibility("visible"));
    await settle();
    expect(mockFetchHealth).toHaveBeenCalledTimes(1);
  });

  it("checkNow polls at once", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    act(() => result.current.checkNow());
    await settle();
    expect(mockFetchHealth).toHaveBeenCalledTimes(1);
  });

  it("stops polling on unmount", async () => {
    const { unmount } = renderHook(() => useServerConnection(true));
    unmount();
    await tick();
    expect(mockFetchHealth).not.toHaveBeenCalled();
  });
});
