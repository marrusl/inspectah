import { useCallback, useEffect, useReducer, useRef } from "react";
import { serverAnswers } from "../api/client";

/**
 * How often the page asks the refine server whether it is still there.
 * `/api/health` is a small loopback GET, so this costs next to nothing;
 * ten seconds is short enough that an operator who stopped refine, or whose
 * laptop slept, learns it before their next change fails, and long enough
 * to stay out of the server log's way.
 */
export const HEALTH_POLL_INTERVAL_MS = 10_000;

/**
 * How long one check waits for an answer before it counts as none. The
 * health handler takes the session lock, which requests hold only for
 * in-memory work (export renders outside it), so a live server answers in
 * well under a second; five seconds leaves room for a busy one and still
 * ends before the next poll is due.
 */
export const HEALTH_CHECK_TIMEOUT_MS = 5_000;

/**
 * `connected`: answering, as it was when the page loaded.
 * `disconnected`: the last check got no answer.
 * `restored`: answering again after an outage. The server may have been
 * restarted with another scan, so the page's data may not be its data: it
 * stays `restored` until the page is reloaded.
 */
export type ConnectionStatus = "connected" | "disconnected" | "restored";

export interface ServerConnection {
  status: ConnectionStatus;
  /** Bumped each time an outage starts, so a dismissal can hold for one. */
  outage: number;
  /** A check the operator asked for is waiting for its answer. */
  checkingNow: boolean;
  /** Bumped each time a check the operator asked for gets no answer. */
  failedManualChecks: number;
  /** Check now, or, if a check is in flight, report its answer as asked for. */
  checkNow: () => void;
}

interface State {
  status: ConnectionStatus;
  outage: number;
  checkingNow: boolean;
  failedManualChecks: number;
}

type Action =
  | { type: "manual" }
  | { type: "answer"; answered: boolean; manual: boolean };

const INITIAL: State = {
  status: "connected",
  outage: 0,
  checkingNow: false,
  failedManualChecks: 0,
};

function reduce(state: State, action: Action): State {
  if (action.type === "manual") {
    return state.checkingNow ? state : { ...state, checkingNow: true };
  }
  const { answered, manual } = action;
  const status: ConnectionStatus = !answered
    ? "disconnected"
    : state.status === "connected"
      ? "connected"
      : "restored";
  return {
    status,
    outage:
      status === "disconnected" && state.status !== "disconnected"
        ? state.outage + 1
        : state.outage,
    checkingNow: false,
    failedManualChecks:
      manual && !answered ? state.failedManualChecks + 1 : state.failedManualChecks,
  };
}

/**
 * Polls `/api/health` every `HEALTH_POLL_INTERVAL_MS` while the page is
 * visible, pausing while it is hidden and checking at once when it is shown
 * again. Only a request that gets no answer within
 * `HEALTH_CHECK_TIMEOUT_MS` counts as disconnected: any HTTP response is
 * the server answering. One check runs at a time; asking again while one
 * is in flight waits for its answer. The first poll waits one interval,
 * since the app has just loaded health itself.
 */
export function useServerConnection(enabled: boolean): ServerConnection {
  const [state, dispatch] = useReducer(reduce, INITIAL);
  const checkRef = useRef<() => void>(() => {});

  useEffect(() => {
    if (!enabled) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let deadline: ReturnType<typeof setTimeout> | undefined;
    // The check in flight, if any, and whether the operator asked for it.
    let inFlight: { controller: AbortController; manual: boolean } | null = null;
    let stopped = false;

    const schedule = () => {
      clearTimeout(timer);
      if (stopped || document.visibilityState === "hidden") return;
      timer = setTimeout(() => check(false), HEALTH_POLL_INTERVAL_MS);
    };

    const check = (manual: boolean) => {
      if (stopped) return;
      if (inFlight) {
        if (manual) inFlight.manual = true;
        return;
      }
      clearTimeout(timer);
      const current = { controller: new AbortController(), manual };
      inFlight = current;
      // The deadline settles the check itself rather than relying on the
      // abort: a request that ignores its signal still ends on time.
      const timedOut = new Promise<boolean>((resolve) => {
        deadline = setTimeout(() => {
          current.controller.abort();
          resolve(false);
        }, HEALTH_CHECK_TIMEOUT_MS);
      });
      void Promise.race([serverAnswers(current.controller.signal), timedOut]).then(
        (answered) => {
          if (inFlight !== current) return;
          clearTimeout(deadline);
          inFlight = null;
          if (stopped) return;
          dispatch({ type: "answer", answered, manual: current.manual });
          schedule();
        },
      );
    };
    checkRef.current = () => {
      if (stopped) return;
      dispatch({ type: "manual" });
      check(true);
    };

    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        clearTimeout(timer);
      } else {
        check(false);
      }
    };

    document.addEventListener("visibilitychange", onVisibility);
    schedule();
    return () => {
      stopped = true;
      clearTimeout(timer);
      clearTimeout(deadline);
      inFlight?.controller.abort();
      inFlight = null;
      checkRef.current = () => {};
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [enabled]);

  const checkNow = useCallback(() => checkRef.current(), []);
  return { ...state, checkNow };
}
