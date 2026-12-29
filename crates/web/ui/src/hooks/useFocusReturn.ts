import { useEffect, useRef } from "react";

type Request = { status: "none" | "sent" | "in_flight" };

/** The requests whose control gets focus back when they settle. */
const awaited = new Set<Request>();

/**
 * Whether a control is to get focus back once its request settles. Focus
 * on the body is not lost then, so nothing else need take it.
 */
export function isFocusReturnAwaited(): boolean {
  return awaited.size > 0;
}

/**
 * Gives a control its focus back after its request settles. A control is
 * disabled while its request is in flight, which drops its focus to the
 * body. Focus returns only if no other element received it meanwhile, even
 * one that has since let it go: the operator who moved on is not pulled
 * back.
 *
 * Returns the function to call as the operator's change is sent. A request
 * the control did not send, such as one still in flight when the control
 * mounts, never moves focus. One group may use it for all its rows, with
 * `pending` that of the row changed last: a change sent while an earlier
 * row's request still runs takes over from it.
 */
export function useFocusReturn(pending: boolean, focus: () => void): () => void {
  const request = useRef<Request>({ status: "none" }).current;
  const focusRef = useRef(focus);
  focusRef.current = focus;
  const wasPending = useRef(pending);
  wasPending.current = pending;

  useEffect(() => {
    if (request.status === "none") return;
    if (pending) {
      request.status = "in_flight";
      awaited.add(request);
      const cancel = () => {
        request.status = "none";
        awaited.delete(request);
      };
      document.addEventListener("focusin", cancel);
      return () => {
        awaited.delete(request);
        document.removeEventListener("focusin", cancel);
      };
    }
    if (request.status !== "in_flight") return;
    request.status = "none";
    if (document.activeElement === document.body) focusRef.current();
  }, [pending, request]);

  return () => {
    if (!wasPending.current) {
      request.status = "sent";
      return;
    }
    // `pending` was true already and stays so: the effect does not run.
    request.status = "in_flight";
    awaited.add(request);
  };
}
