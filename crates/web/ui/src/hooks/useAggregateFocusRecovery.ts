import { useEffect, useRef, useCallback } from "react";
import {
  CURRENT_FLEET_ROW_SELECTOR,
  FLEET_LIST_ATTRIBUTE,
  focusFirstShown,
} from "./useCurrentRow";
import { isFocusReturnAwaited } from "./useFocusReturn";
import { isModalOpen } from "./useModalFocusFallback";

/** Where focus was last, inside an element with `data-item-id`. */
interface LastFocus {
  /** The element itself: the row, or a control in it. */
  element: HTMLElement;
  itemId: string | null;
  /** The key of the fleet list the item was in, if it was in one. */
  list: string | null;
}

/**
 * Restores focus after a view update (a refetch) that lost it, to where it
 * was last inside an aggregate item (`data-item-id`): the control, such as
 * a switch that was disabled while its request ran, else its item. When the
 * item is gone, or in a closed group, the current row of its list takes
 * over, which is the one nearest to it, else the first item that shows, else
 * what a section change focuses when it has no row to show: the heading.
 * Focus still on a control in the page is left there: an editor that closes
 * after its edit applied returns focus to its own button (kernel argument
 * rows spec § 7). A control waiting to take its focus back
 * (`useFocusReturn`) goes first: nothing moves until its wait ends.
 *
 * @param generation - The view generation counter; focus recovery runs
 *   whenever this changes (indicating a refetch).
 * @param focusSection - The section-change focus, called when no item can
 *   take the focus.
 */
export function useAggregateFocusRecovery(
  generation: number | null,
  focusSection: () => void,
): void {
  const focusSectionRef = useRef(focusSection);
  focusSectionRef.current = focusSection;
  const lastFocusRef = useRef<LastFocus | null>(null);

  const handleFocusIn = useCallback((e: FocusEvent) => {
    const target = e.target;
    if (!(target instanceof HTMLElement)) return;

    const itemEl = target.closest("[data-item-id]");
    if (itemEl) {
      lastFocusRef.current = {
        element: target,
        itemId: itemEl.getAttribute("data-item-id"),
        list:
          itemEl.closest(`[${FLEET_LIST_ATTRIBUTE}]`)?.getAttribute(FLEET_LIST_ATTRIBUTE) ?? null,
      };
    }
  }, []);

  // Listen for focusin events to track the last focused item
  useEffect(() => {
    document.addEventListener("focusin", handleFocusIn);
    return () => {
      document.removeEventListener("focusin", handleFocusIn);
    };
  }, [handleFocusIn]);

  // Restore focus after generation changes (view refetch)
  useEffect(() => {
    if (generation === null) return;
    const last = lastFocusRef.current;
    if (!last) return;

    // Focus that moves during a wait ends this recovery with the wait: the
    // operator who moved on is not pulled back, even after letting go.
    const cancel = () => cancelAnimationFrame(frame);
    if (isFocusReturnAwaited()) document.addEventListener("focusin", cancel);
    // Use requestAnimationFrame to let the DOM settle after the state update
    let frame = requestAnimationFrame(function recover() {
      // A control waiting to take its focus back goes first. Look again until
      // its wait ends: it may be gone or disabled by then, with no other
      // refresh to come, as when its change is refused.
      if (isFocusReturnAwaited()) {
        document.addEventListener("focusin", cancel);
        frame = requestAnimationFrame(recover);
        return;
      }
      document.removeEventListener("focusin", cancel);
      const active = document.activeElement;
      if (active instanceof HTMLElement && active !== document.body && active.isConnected) {
        return;
      }
      // A dialog keeps the focus, and gives it back when it closes.
      if (isModalOpen()) return;
      const all = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
      const recovered = focusFirstShown([
        last.element,
        ...all("[data-item-id]").filter((el) => el.getAttribute("data-item-id") === last.itemId),
        ...(last.list === null
          ? []
          : all(`[${FLEET_LIST_ATTRIBUTE}="${last.list}"] ${CURRENT_FLEET_ROW_SELECTOR}`)),
        ...all(CURRENT_FLEET_ROW_SELECTOR),
        ...all("[data-item-id]"),
      ]);
      if (!recovered) focusSectionRef.current();
    });
    return () => {
      cancel();
      document.removeEventListener("focusin", cancel);
    };
  }, [generation]);
}
