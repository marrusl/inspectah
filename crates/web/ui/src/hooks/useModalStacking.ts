import { useEffect } from "react";
import { containsModal } from "./useModalFocusFallback";

/**
 * The class PatternFly's Modal puts on the body while it is open, which
 * stops the page scrolling behind it (Backdrop's `backdropOpen`). Spelled
 * out: its style module imports a stylesheet the unit tests cannot load.
 */
const BACKDROP_OPEN_CLASS = "pf-v6-c-backdrop__open";

/** The body child of each open modal dialog, in page order: newest last. */
function openDialogs(): Element[] {
  return Array.from(document.body.children).filter(containsModal);
}

/**
 * Hide every child of the body from screen readers except the newest open
 * dialog's, and keep the page's scroll lock while any dialog is open.
 * Writes only what differs, so its own changes settle at once.
 */
function hideAllButNewest(dialogs: Element[]): void {
  const newest = dialogs[dialogs.length - 1];
  for (const child of Array.from(document.body.children)) {
    // A Popper menu or tooltip is left alone, as PatternFly leaves it
    // (patternfly-react#12424).
    if (child.hasAttribute("data-popper-placement")) continue;
    if (child === newest) {
      if (child.hasAttribute("aria-hidden")) child.removeAttribute("aria-hidden");
    } else if (child.getAttribute("aria-hidden") !== "true") {
      child.setAttribute("aria-hidden", "true");
    }
  }
  if (!document.body.classList.contains(BACKDROP_OPEN_CLASS)) {
    document.body.classList.add(BACKDROP_OPEN_CLASS);
  }
}

/**
 * Keeps a dialog opened over another one the only dialog screen readers
 * reach, and, once it closes, gives the one underneath back with the page
 * still hidden until that one closes too.
 *
 * Works around PatternFly react-core 6.5's Modal, which treats each modal
 * as the only one open (`toggleSiblingsFromScreenReaders` in
 * components/Modal/Modal.js). Every render of an open modal sets
 * `aria-hidden` on every other child of the body, so a dialog underneath
 * that renders as the newer one opens hides it, leaving no dialog
 * reachable; and closing any modal removes `aria-hidden` from every child
 * of the body, the page included, while another is still open, and drops
 * the body's scroll lock. react-core 6.7.0 keeps a stack of open modals
 * instead (patternfly-react#12627, for #12608); remove this hook once the
 * UI is on 6.7.0 or later.
 *
 * Acts only where PatternFly's own handling is wrong: while two or more
 * dialogs are open, and when one closes with another still open. A single
 * dialog is left to PatternFly. The newest dialog is the last in the
 * body, where PatternFly's portal appends a modal as it opens.
 */
export function useModalStacking(): void {
  useEffect(() => {
    const restack = (records: MutationRecord[]) => {
      const dialogs = openDialogs();
      if (dialogs.length === 0) return;
      const closedOne = records.some((record) =>
        Array.from(record.removedNodes).some(containsModal),
      );
      if (dialogs.length >= 2 || closedOne) hideAllButNewest(dialogs);
    };
    // Dialogs open and close as children of the body; each modal's render
    // rewrites the `aria-hidden` of those children. Two observers, so the
    // rest of the page's changes are not watched.
    const children = new MutationObserver(restack);
    children.observe(document.body, { childList: true });
    const hidden = new MutationObserver((records) => {
      if (records.some((record) => record.target.parentNode === document.body)) {
        restack(records);
      }
    });
    hidden.observe(document.body, {
      subtree: true,
      attributes: true,
      attributeFilter: ["aria-hidden"],
    });
    return () => {
      children.disconnect();
      hidden.disconnect();
    };
  }, []);
}
