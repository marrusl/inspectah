// The fleet lists' roving tab stop: each list has one current row, the only
// one in the Tab order, and only that row's controls are Tab stops. The
// keys that move it are `useRowNavigation`'s.
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

/** A row of a fleet list: the element focus lands on, named by its item. */
export const FLEET_ROW_SELECTOR = "[data-item-id][tabindex]";

/** Marks a list `useRowControlTabStops` runs, by its key, for focus recovery. */
export const FLEET_LIST_ATTRIBUTE = "data-fleet-list";

/** The current row of a list: the one in the Tab order. */
export const CURRENT_FLEET_ROW_SELECTOR = '[data-item-id][tabindex="0"]';

/**
 * Focus the first of `rows` that shows and takes focus. A closed group
 * keeps its rows in the page under a `hidden` region, where `.focus()`
 * does nothing, so each focus is checked rather than assumed.
 */
export function focusFirstShown(rows: Iterable<HTMLElement>): boolean {
  for (const row of rows) {
    if (row.closest("[hidden]") !== null) continue;
    row.focus();
    if (document.activeElement === row) return true;
  }
  return false;
}

/** The keys of each list's rows, in the order drawn, by the list's own key. */
type RowLists = Readonly<Record<string, readonly string[]>>;

/** The rows made current so far: the last one, and the last in each list. */
interface Chosen {
  scope: string;
  latest: string | null;
  byList: Readonly<Record<string, string>>;
}

/**
 * The row that takes over from `gone`: of the rows still there, the first
 * after it in the old order, else the last before it.
 */
function nearestRow(
  before: readonly string[],
  gone: string,
  now: readonly string[],
): string | undefined {
  const at = before.indexOf(gone);
  if (at === -1) return undefined;
  const kept = (key: string) => now.includes(key);
  return before.slice(at).find(kept) ?? before.slice(0, at).reverse().find(kept);
}

/**
 * The current row of each of a section's lists. It is held by its key, so it
 * survives a refresh and follows its item to another list; when the item is
 * gone the nearest row takes over. Another `scope` (section) starts afresh,
 * on the first row of each list.
 */
export function useCurrentRow(
  scope: string,
  lists: RowLists,
): {
  current: Readonly<Record<string, string | undefined>>;
  setCurrent: (list: string, key: string) => void;
} {
  const [chosen, setChosen] = useState<Chosen>({ scope, latest: null, byList: {} });
  const shown = useRef<{ scope: string; lists: RowLists; current: Record<string, string | undefined> }>();
  const before = shown.current?.scope === scope ? shown.current : undefined;

  const current: Record<string, string | undefined> = {};
  for (const [list, keys] of Object.entries(lists)) {
    const held = chosen.scope === scope ? [chosen.latest, chosen.byList[list]] : [];
    const last = before?.current[list];
    current[list] =
      held.find((key): key is string => key != null && keys.includes(key)) ??
      (last !== undefined ? nearestRow(before!.lists[list], last, keys) : undefined) ??
      keys[0];
  }
  useLayoutEffect(() => {
    shown.current = { scope, lists, current };
  });

  const setCurrent = useCallback(
    (list: string, key: string) =>
      setChosen((prev) => {
        const byList = prev.scope === scope ? prev.byList : {};
        if (prev.scope === scope && prev.latest === key && byList[list] === key) return prev;
        return { scope, latest: key, byList: { ...byList, [list]: key } };
      }),
    [scope],
  );
  return { current, setCurrent };
}

/**
 * What can be a Tab stop inside a row. `pre` is here because a browser
 * makes one that scrolls a stop of its own.
 */
const CONTROL_SELECTOR = "a[href], button, input, select, textarea, summary, pre, [tabindex]";

/**
 * Takes the controls of every row but the current one out of the Tab order,
 * and puts them back when their row becomes current. Only `tabindex`
 * changes: they stay enabled, clickable and in the accessibility tree.
 *
 * It works on the page rather than through props so that whatever a row's
 * detail draws is covered, PatternFly's own controls included. The observer
 * runs before the next key press, on a row that became current or stopped
 * being so, and on controls drawn later, such as a diff's.
 */
export function useRowControlTabStops(listRef: React.RefObject<HTMLElement>, enabled = true): void {
  /**
   * Each control taken out, with the `tabindex` it had. Outside the effect:
   * a second run of it must still know the controls the first took out.
   */
  const parkedRef = useRef(new WeakMap<Element, string | null>());
  useEffect(() => {
    const list = listRef.current;
    const parked = parkedRef.current;
    if (!list || !enabled) return;
    const sync = (row: Element) => {
      const isCurrent = row.getAttribute("tabindex") === "0";
      for (const control of row.querySelectorAll(CONTROL_SELECTOR)) {
        const tabIndex = control.getAttribute("tabindex");
        if (!isCurrent) {
          if (tabIndex?.startsWith("-")) continue;
          parked.set(control, tabIndex);
          control.setAttribute("tabindex", "-1");
        } else if (parked.has(control)) {
          const had = parked.get(control) ?? null;
          parked.delete(control);
          if (had === null) control.removeAttribute("tabindex");
          else control.setAttribute("tabindex", had);
        }
      }
    };
    list.querySelectorAll(FLEET_ROW_SELECTOR).forEach(sync);
    const observer = new MutationObserver((records) => {
      const rows = new Set<Element>();
      for (const { target, addedNodes } of records) {
        const row = (target as Element).closest(FLEET_ROW_SELECTOR);
        if (row) rows.add(row);
        else {
          for (const node of addedNodes) {
            if (node instanceof Element && node.matches(FLEET_ROW_SELECTOR)) rows.add(node);
          }
        }
      }
      rows.forEach(sync);
    });
    observer.observe(list, { childList: true, subtree: true, attributeFilter: ["tabindex"] });
    return () => observer.disconnect();
  }, [listRef, enabled]);
}
