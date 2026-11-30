// Predicates over a finding's disposition.
//
// These mirror `Disposition::is_included()` and the non-toggleable guard in
// inspectah-core, so the UI answers "is this in the image?" and "can the user
// change that?" the same way the session does. Reading `.include` directly is
// what produced the bug these replace: locked and informational rows carry
// no such key, and `?? true` read the absence as a decision the user had
// made.

import type { Disposition, ReportAdvisory } from "./types";

/** True when this finding is baked into the exported image. */
export function isIncluded(disposition: Disposition): boolean {
  return disposition.kind === "decided" && disposition.include;
}

/**
 * True when the user can change the finding's include state: a decided
 * row. A machine-state row is decided through its own list, which offers
 * it there.
 */
export function isToggleable(disposition: Disposition): boolean {
  return disposition.kind === "decided";
}

/** The report advisory an informational row carries, if any. */
export function advisoryOf(disposition: Disposition): ReportAdvisory | null {
  return disposition.kind === "informational" ? (disposition.advisory ?? null) : null;
}
