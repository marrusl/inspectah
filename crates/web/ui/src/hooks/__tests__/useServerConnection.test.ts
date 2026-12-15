import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import {
  HEALTH_CHECK_TIMEOUT_MS,
  HEALTH_POLL_INTERVAL_MS,
  useServerConnection,
} from "../useServerConnection";

// The hook goes through the real client to a stubbed `fetch`, so what a
// check counts as an answer is decided on real `Response` objects.
const fetchMock = vi.fn<(input: RequestInfo | URL, init?: RequestInit) => Promise<Response>>();

const ok = () => Promise.resolve(new Response(JSON.stringify({ status: "ok" })));
const refused = () => Promise.reject(new TypeError("Failed to fetch"));

/**
 * A request that answers only when told to. `honourAbort` false stands for
 * a fetch that ignores its signal, so only the hook's own deadline ends it.
 */
function deferred(honourAbort = true) {
  let answer: (res: Response) => void = () => {};
  let fail: (err: unknown) => void = () => {};
  const signals: AbortSignal[] = [];
  const request = (_input: RequestInfo | URL, init?: RequestInit) =>
    new Promise<Response>((resolve, reject) => {
      answer = resolve;
      fail = reject;
      const signal = init?.signal;
      if (signal) {
        signals.push(signal);
        if (honourAbort) {
          signal.addEventListener("abort", () =>
            reject(new DOMException("The operation was aborted.", "AbortError")),
          );
        }
      }
    });
  return {
    request,
    signals,
    answer: (res: Response) => answer(res),
    fail: (err: unknown) => fail(err),
  };
}

/** Let the check's promises settle under fake timers. */
async function settle() {
  await act(async () => {
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
  });
}

async function advance(ms: number) {
  await act(async () => {
    vi.advanceTimersByTime(ms);
  });
  await settle();
}

const tick = () => advance(HEALTH_POLL_INTERVAL_MS);

function setVisibility(state: "visible" | "hidden") {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => state,
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

beforeEach(() => {
  vi.useFakeTimers();
  fetchMock.mockReset();
  fetchMock.mockImplementation(ok);
  vi.stubGlobal("fetch", fetchMock);
  setVisibility("visible");
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("useServerConnection", () => {
  it("does not poll before the first interval, nor while disabled", async () => {
    renderHook(() => useServerConnection(false));
    await tick();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("polls health once per interval while the page is visible", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    expect(fetchMock).not.toHaveBeenCalled();
    await tick();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(String(fetchMock.mock.calls[0][0])).toBe("/api/health");
    await tick();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(result.current.status).toBe("connected");
  });

  it("reports disconnected when the server stops answering, then restored, not connected, when it answers again", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    fetchMock.mockImplementation(refused);
    await tick();
    expect(result.current.status).toBe("disconnected");
    expect(result.current.outage).toBe(1);

    fetchMock.mockImplementation(ok);
    await tick();
    // The page still holds what it loaded before the outage: it stays
    // restored, never connected, until the operator reloads.
    expect(result.current.status).toBe("restored");
    await tick();
    expect(result.current.status).toBe("restored");
  });

  it("starts a new outage when a restored server stops answering again", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    fetchMock.mockImplementation(refused);
    await tick();
    fetchMock.mockImplementation(ok);
    await tick();
    fetchMock.mockImplementation(refused);
    await tick();
    expect(result.current.status).toBe("disconnected");
    expect(result.current.outage).toBe(2);
    await tick();
    // Further failed polls are the same outage.
    expect(result.current.outage).toBe(2);
  });

  it.each([
    ["a plain-text 500", () => new Response("Internal Server Error", { status: 500 })],
    ["an empty 503", () => new Response(null, { status: 503 })],
    ["an HTML 502", () => new Response("<html>Bad gateway</html>", { status: 502, headers: { "Content-Type": "text/html" } })],
    ["a 200 that is not JSON", () => new Response("not json")],
  ])("counts %s as an answer: the server is reachable", async (_label, response) => {
    const { result } = renderHook(() => useServerConnection(true));
    fetchMock.mockImplementation(() => Promise.resolve(response()));
    await tick();
    expect(result.current.status).toBe("connected");
  });

  it("recovers from disconnected on an empty error response", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    fetchMock.mockImplementation(refused);
    await tick();
    expect(result.current.status).toBe("disconnected");
    fetchMock.mockImplementation(() => Promise.resolve(new Response(null, { status: 503 })));
    await tick();
    expect(result.current.status).toBe("restored");
  });

  it("gives up on a check that never answers, counts it as disconnected, and keeps polling", async () => {
    const hung = deferred(false);
    fetchMock.mockImplementation(hung.request);
    const { result } = renderHook(() => useServerConnection(true));
    await tick();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(result.current.status).toBe("connected");

    await advance(HEALTH_CHECK_TIMEOUT_MS);
    expect(result.current.status).toBe("disconnected");
    expect(hung.signals[0].aborted).toBe(true);

    // The next poll is scheduled again, and its answer is heard.
    fetchMock.mockImplementation(ok);
    await tick();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(result.current.status).toBe("restored");

    // The abandoned request answering late changes nothing.
    hung.answer(new Response(null, { status: 200 }));
    await settle();
    expect(result.current.status).toBe("restored");
  });

  it("Check now works again once a hung check has timed out", async () => {
    const hung = deferred();
    fetchMock.mockImplementation(hung.request);
    const { result } = renderHook(() => useServerConnection(true));
    await tick();
    await advance(HEALTH_CHECK_TIMEOUT_MS);
    expect(result.current.status).toBe("disconnected");

    fetchMock.mockImplementation(ok);
    act(() => result.current.checkNow());
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(result.current.status).toBe("restored");
  });

  it("sends one request for repeated Check now and visibility checks while one is in flight", async () => {
    const pending = deferred();
    fetchMock.mockImplementation(pending.request);
    const { result } = renderHook(() => useServerConnection(true));
    act(() => result.current.checkNow());
    act(() => result.current.checkNow());
    act(() => setVisibility("hidden"));
    act(() => setVisibility("visible"));
    act(() => result.current.checkNow());
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(result.current.checkingNow).toBe(true);

    pending.fail(new TypeError("Failed to fetch"));
    await settle();
    expect(result.current.checkingNow).toBe(false);
    expect(result.current.status).toBe("disconnected");
    // One unanswered check the operator asked for, however often they asked.
    expect(result.current.failedManualChecks).toBe(1);
  });

  it("counts only the checks the operator asked for as failed manual checks", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    fetchMock.mockImplementation(refused);
    await tick();
    await tick();
    expect(result.current.status).toBe("disconnected");
    expect(result.current.failedManualChecks).toBe(0);

    act(() => result.current.checkNow());
    expect(result.current.checkingNow).toBe(true);
    await settle();
    expect(result.current.checkingNow).toBe(false);
    expect(result.current.failedManualChecks).toBe(1);
  });

  it("Check now during an automatic check waits for that check's answer", async () => {
    const pending = deferred();
    fetchMock.mockImplementation(pending.request);
    const { result } = renderHook(() => useServerConnection(true));
    await tick();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    act(() => result.current.checkNow());
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(result.current.checkingNow).toBe(true);
    pending.fail(new TypeError("Failed to fetch"));
    await settle();
    expect(result.current.failedManualChecks).toBe(1);
  });

  it("pauses while the page is hidden and checks at once when it is shown", async () => {
    renderHook(() => useServerConnection(true));
    act(() => setVisibility("hidden"));
    await tick();
    await tick();
    expect(fetchMock).not.toHaveBeenCalled();

    act(() => setVisibility("visible"));
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("checkNow polls at once", async () => {
    const { result } = renderHook(() => useServerConnection(true));
    act(() => result.current.checkNow());
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("stops polling on unmount", async () => {
    const { unmount } = renderHook(() => useServerConnection(true));
    unmount();
    await tick();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("aborts a check in flight on unmount, and its late answer changes nothing", async () => {
    const pending = deferred(false);
    fetchMock.mockImplementation(pending.request);
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    const { result, unmount } = renderHook(() => useServerConnection(true));
    act(() => result.current.checkNow());
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);

    unmount();
    expect(pending.signals[0].aborted).toBe(true);
    pending.answer(new Response(null, { status: 200 }));
    await settle();
    await tick();
    await advance(HEALTH_CHECK_TIMEOUT_MS);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(errors).not.toHaveBeenCalled();
    errors.mockRestore();
  });
});
