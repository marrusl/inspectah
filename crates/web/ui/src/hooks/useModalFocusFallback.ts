import { useEffect, useRef } from "react";
import { isFocusReturnAwaited } from "./useFocusReturn";

/** PatternFly's modal box sets `aria-modal`. */
export const MODAL_SELECTOR = '[aria-modal="true"]';

/** Whether a modal dialog is open. */
export function isModalOpen(): boolean {
  return document.querySelector(MODAL_SELECTOR) !== null;
}

/** Whether `node` is, or holds, a modal dialog. */
export function containsModal(node: Node): boolean {
  return (
    node instanceof Element &&
    (node.matches(MODAL_SELECTOR) || node.querySelector(MODAL_SELECTOR) !== null)
  );
}

/**
 * Whether focus is nowhere: on the body, or on an element no longer in the
 * page, with no control waiting to take it back.
 */
function focusIsLost(): boolean {
  if (isFocusReturnAwaited()) return false;
  const focused = document.activeElement;
  return focused === null || focused === document.body || !focused.isConnected;
}

/**
 * Calls `fallback` when the last open modal closes and focus has nowhere to
 * go. PatternFly returns focus to the element that had it when the modal
 * opened, which is right while that element is still in the page; when it
 * is not (Back or Forward changed the section behind the modal, or the
 * modal's own action removed it), focus would be left on the body, and the
 * section's own target takes it instead.
 *
 * The section-change focus skips its move while a modal is open (focus
 * belongs to the modal then); this hook is what moves it on close.
 * PatternFly portals each modal into the body, so watching the body's
 * children sees every open and close.
 */
export function useModalFocusFallback(fallback: () => void): void {
  const fallbackRef = useRef(fallback);
  fallbackRef.current = fallback;

  useEffect(() => {
    let frame = 0;
    const observer = new MutationObserver((records) => {
      // Judged from the removed nodes, not from a remembered open state:
      // an open and a close can arrive in one batch of records.
      const closed = records.some((record) =>
        Array.from(record.removedNodes).some(containsModal),
      );
      if (!closed || isModalOpen()) return;
      // A frame later, so PatternFly's focus return has run either way.
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        if (!isModalOpen() && focusIsLost()) fallbackRef.current();
      });
    });
    observer.observe(document.body, { childList: true });
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  }, []);
}
