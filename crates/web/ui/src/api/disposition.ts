// Predicates over a finding's disposition.
//
// These mirror `Disposition::is_included()` and the non-toggleable guard in
// inspectah-core, so the UI answers "is this in the image?" and "can the user
// change that?" the same way the session does. Reading `.include` directly is
// what produced the bug these replace: locked and informational rows carry
// no such key, and `?? true` read the absence as a decision the user had
// made.

import type { CarryAdvisory, Disposition, DispositionReason, ReportAdvisory } from "./types";
import { catalogLabel, catalogSentence } from "../catalog/catalog";

/** Which count a row falls in: core's `Bucket`. */
export type Bucket = "included" | "excluded" | "informational";

/**
 * The bucket one row's disposition counts in, as core's `bucket` answers
 * it: the counts the client makes over the rows it lists use this, so
 * they agree with the server's section counts.
 */
export function bucketOf(disposition: Disposition): Bucket {
  switch (disposition.kind) {
    case "decided":
      return disposition.include ? "included" : "excluded";
    case "locked":
      return "excluded";
    case "informational":
      return "informational";
    default: {
      const unhandled: never = disposition;
      throw new Error(`no bucket for disposition ${JSON.stringify(unhandled)}`);
    }
  }
}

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

/**
 * Whether including this package needs the operator's confirmation: a
 * package with no repo source is at `warn` (spec § 9.1), and the server
 * refuses its include without `acknowledged: true`.
 */
export function needsIncludeConfirmation(disposition: Disposition): boolean {
  return (
    disposition.kind === "decided" &&
    disposition.reason?.kind === "unknown_provenance"
  );
}

/** The report advisory an informational row carries, if any. */
export function advisoryOf(disposition: Disposition): ReportAdvisory | null {
  return disposition.kind === "informational" ? (disposition.advisory ?? null) : null;
}

/** True when the row is locked: on the host, never shipped, no decision. */
export function isLocked(disposition: Disposition): boolean {
  return disposition.kind === "locked";
}

/** The reason a locked row carries, or `null` on any other row. */
export function lockReasonOf(disposition: Disposition): DispositionReason | null {
  return disposition.kind === "locked" ? disposition.reason : null;
}

/** A locked row's reason as words, from the catalog; `null` when not locked. */
export function lockLabelOf(disposition: Disposition): string | null {
  const reason = lockReasonOf(disposition);
  return reason === null ? null : catalogLabel(reason.kind, "reason");
}

/** Each carry advisory's sentence from the catalog, in the order sent. */
export function advisorySentences(advisories: readonly CarryAdvisory[]): string[] {
  return advisories.map((advisory) => catalogSentence(advisory));
}
