import { EXCLUDED_PACKAGE_ROW_TESTID_PREFIX } from "./ExcludedZone";
import { PACKAGE_ROW_TESTID_PREFIX } from "./PackageList";

/**
 * The element whose `data-testid` is exactly `testId`. Compared as a
 * string rather than built into a CSS selector: an item id is host data,
 * and a unit name can hold a backslash (`backup\x2djob.timer`), which a
 * selector reads as an escape.
 */
export function elementByTestId(testId: string): HTMLElement | null {
  for (const el of document.querySelectorAll<HTMLElement>("[data-testid]")) {
    if (el.getAttribute("data-testid") === testId) return el;
  }
  return null;
}

/**
 * What an excluded repository's package offers: its checkbox, or the
 * Upload button in its place. Not the fleet counts, a button as well.
 */
const EXCLUDED_ROW_CONTROL_SELECTOR =
  '[data-testid="disposition-switch"], :scope > button';

/**
 * The row of the package `nameArch` that `PackageList` shows, and the
 * element in it that takes focus: the row itself in the list, or the
 * control of its row under "From excluded repos". Null when neither is on
 * the page. The caller hands `PackageList` the same name as
 * `revealPackage`, which opens the excluded area when it is collapsed.
 */
export function findPackageRow(
  nameArch: string,
): { row: HTMLElement; focusTarget: HTMLElement } | null {
  const listed = elementByTestId(`${PACKAGE_ROW_TESTID_PREFIX}${nameArch}`);
  if (listed) return { row: listed, focusTarget: listed };
  const excluded = elementByTestId(`${EXCLUDED_PACKAGE_ROW_TESTID_PREFIX}${nameArch}`);
  if (!excluded) return null;
  return {
    row: excluded,
    focusTarget:
      excluded.querySelector<HTMLElement>(EXCLUDED_ROW_CONTROL_SELECTOR) ?? excluded,
  };
}
