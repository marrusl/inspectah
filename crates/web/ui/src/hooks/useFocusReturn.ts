import { useEffect, useRef } from "react";

/**
 * Gives a control its focus back after its request settles. A control is
 * disabled while its request is in flight, which drops its focus to the
 * body. Focus returns only if no other element received it meanwhile, even
 * one that has since let it go: the operator who moved on is not pulled
 * back.
 *
 * Returns the function to call as the operator's change is sent. A request
 * the control did not send, such as one still in flight when the control
 * mounts, never moves focus.
 */
export function useFocusReturn(pending: boolean, focus: () => void): () => void {
  const request = useRef<"none" | "sent" | "in_flight">("none");
  const focusRef = useRef(focus);
  focusRef.current = focus;

  useEffect(() => {
    if (request.current === "none") return;
    if (pending) {
      request.current = "in_flight";
      const cancel = () => {
        request.current = "none";
      };
      document.addEventListener("focusin", cancel);
      return () => document.removeEventListener("focusin", cancel);
    }
    if (request.current !== "in_flight") return;
    request.current = "none";
    if (document.activeElement === document.body) focusRef.current();
  }, [pending]);

  return () => {
    request.current = "sent";
  };
}
