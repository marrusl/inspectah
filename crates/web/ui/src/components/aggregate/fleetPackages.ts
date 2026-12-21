import type { AggregateViewResponse } from "../../api/types";
import type { PackageListPackage } from "../PackageList";
import { itemDisplayName } from "./AggregateItemRow";
import { sectionRows } from "./AggregateSection";

/**
 * The fleet package list's rows: each row of the view's Packages section,
 * with its decision fields and host counts as the server sends them
 * (spec § 9.2), named `name.arch` and carrying its name and arch as
 * `identity`: two packages can join to one `name.arch`.
 */
export function fleetPackages(view: AggregateViewResponse): PackageListPackage[] {
  const section = view.sections.find((s) => s.id === "packages");
  if (!section) return [];
  return sectionRows(section).map((item) => ({
    name: itemDisplayName(item.item_id),
    identity:
      item.item_id.kind === "Package"
        ? { name: item.item_id.key.name, arch: item.item_id.key.arch }
        : undefined,
    source_repo: item.source_repo,
    disposition: item.disposition,
    level: item.level,
    advisories: item.advisories,
    prevalence: item.prevalence,
    repo_conflict: item.repo_conflict,
  }));
}
