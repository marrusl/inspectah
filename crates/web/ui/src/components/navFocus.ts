import { isModalOpen } from "../hooks/useModalFocusFallback";

/**
 * How many animation frames a number-key jump waits for its sidebar link
 * to show. A link in a collapsed group stays inside the group's `hidden`
 * subnav until the Sidebar's auto-expand effect has rendered, and a
 * hidden element cannot take focus.
 */
export const NAV_FOCUS_FRAMES = 5;

/**
 * Whether something newer than the retry has asked for focus: a modal has
 * opened, or focus has moved off the element it was on when the retry
 * started. Focus that fell to the body (its element left the page) does
 * not count.
 */
function retrySuperseded(focusedAtStart: Element | null): boolean {
  if (isModalOpen()) return true;
  const focused = document.activeElement;
  return focused !== null && focused !== document.body && focused !== focusedAtStart;
}

/**
 * Focus the active section's sidebar link, where a number-key jump leaves
 * focus, once it is no longer inside a collapsed group: try again on each
 * of the next `frames` frames. Each try gives way to a newer request (see
 * `retrySuperseded`), and the returned function stops the remaining tries,
 * for a newer navigation.
 */
export function focusActiveNavItem(frames: number): () => void {
  const focusedAtStart = document.activeElement;
  let cancelled = false;
  const attempt = (framesLeft: number) => {
    if (cancelled || retrySuperseded(focusedAtStart)) return;
    const link = document.querySelector<HTMLElement>(
      'nav[aria-label="Section navigation"] [aria-current="page"]',
    );
    if (link && !link.closest("[hidden]")) {
      link.focus();
      return;
    }
    if (framesLeft > 0) {
      requestAnimationFrame(() => attempt(framesLeft - 1));
    }
  };
  attempt(frames);
  return () => {
    cancelled = true;
  };
}
