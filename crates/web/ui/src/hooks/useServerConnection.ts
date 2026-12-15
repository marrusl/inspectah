import { useCallback, useEffect, useRef, useState } from "react";
import { fetchHealth } from "../api/client";
import { ApiError } from "../api/types";

/**
 * How often the page asks the refine server whether it is still there.
 * `/api/health` is a small loopback GET, so this costs next to nothing;
 * ten seconds is short enough that an operator who stopped refine, or whose
 * laptop slept, learns it before their next change fails, and long enough
 * to stay out of the server log's way.
 */
export const HEALTH_POLL_INTERVAL_MS = 10_000;

export interface ServerConnection {
  /** False once a poll got no answer; true again when one does. */
  connected: boolean;
  /** Poll now instead of waiting for the next interval. */
  checkNow: () => void;
}

/**
 * Polls `/api/health` every `HEALTH_POLL_INTERVAL_MS` while the page is
 * visible, pausing while it is hidden and checking at once when it is shown
 * again. Only a request that gets no answer counts as disconnected: an HTTP
 * error status is still the server answering. The first poll waits one
 * interval, since the app has just loaded health itself.
 */
export function useServerConnection(enabled: boolean): ServerConnection {
  const [connected, setConnected] = useState(true);
  const checkRef = useRef<() => void>(() => {});

  useEffect(() => {
    if (!enabled) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let inFlight = false;
    let stopped = false;

    const schedule = () => {
      clearTimeout(timer);
      if (stopped || document.visibilityState === "hidden") return;
      timer = setTimeout(check, HEALTH_POLL_INTERVAL_MS);
    };

    const check = () => {
      if (inFlight || stopped) return;
      clearTimeout(timer);
      inFlight = true;
      // `then` rather than a direct call, so a throw becomes a rejection.
      Promise.resolve()
        .then(() => fetchHealth())
        .then(
          () => true,
          (err: unknown) => err instanceof ApiError,
        )
        .then((answered) => {
          inFlight = false;
          if (stopped) return;
          setConnected(answered);
          schedule();
        });
    };
    checkRef.current = check;

    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        clearTimeout(timer);
      } else {
        check();
      }
    };

    document.addEventListener("visibilitychange", onVisibility);
    schedule();
    return () => {
      stopped = true;
      clearTimeout(timer);
      checkRef.current = () => {};
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [enabled]);

  const checkNow = useCallback(() => checkRef.current(), []);
  return { connected, checkNow };
}
