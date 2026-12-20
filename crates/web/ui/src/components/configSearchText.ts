import type { RefinedConfig } from "../api/types";
import { catalogLabel, isCatalogKey } from "../catalog/catalog";
import { advisoryEntries } from "./advisoryEntries";

/**
 * The lowercased text a config row matches a search against: the section
 * filter and the sidebar search both read it, so they agree. It holds the
 * path, kind, category, package, attention reasons, and each advisory as
 * the row shows it: its catalog label (with the wire key beside an
 * unknown one) and its sentence or stored rationale.
 */
export function configSearchText(row: RefinedConfig): string {
  const e = row.entry;
  const reasons = (row.attention ?? []).map((a) => a.detail ?? "");
  const advisories = advisoryEntries(e.disposition, row.advisories).map(({ key, text }) =>
    [catalogLabel(key), isCatalogKey(key) ? "" : key, text].join(" "),
  );
  return [e.path, e.kind, e.category, e.package ?? "", ...reasons, ...advisories]
    .join(" ")
    .toLowerCase();
}
