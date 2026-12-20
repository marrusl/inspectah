import type { CarryAdvisory, Disposition } from "../api/types";
import { advisoryOf } from "../api/disposition";
import { catalogSentence } from "../catalog/catalog";

/** One entry of a row's advisory list: its key and its text. */
export interface AdvisoryEntry {
  key: string;
  text: string;
}

/**
 * The advisory list: an informational row's stored advisory, with its
 * stored rationale, then the carry advisories, each with its sentence.
 * `DispositionControl` draws it and the config search text indexes it.
 */
export function advisoryEntries(
  disposition: Disposition,
  advisories: readonly CarryAdvisory[],
): AdvisoryEntry[] {
  const report = advisoryOf(disposition);
  return [
    ...(report === null ? [] : [{ key: report.advisory_type, text: report.rationale }]),
    ...advisories.map((a) => ({ key: a.key, text: catalogSentence(a) })),
  ];
}
