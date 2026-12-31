import type { AggregateViewResponse, RpmUploadRowState } from "../../api/types";
import { isIncluded } from "../../api/disposition";
import { rpmUploadKey } from "../../hooks/useRpmUpload";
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

/**
 * The RPM state of each fleet package row that has one, by `rpmUploadKey`,
 * from the server's fields alone: a fleet has no upload of its own yet,
 * but one made through the API counts.
 */
export function fleetRpmRowStates(
  view: AggregateViewResponse,
): Record<string, RpmUploadRowState> {
  const states: Record<string, RpmUploadRowState> = {};
  const section = view.sections.find((s) => s.id === "packages");
  for (const item of section ? sectionRows(section) : []) {
    if (item.item_id.kind !== "Package" || !item.repoless_annotation) continue;
    const included = isIncluded(item.disposition);
    let state: RpmUploadRowState = "needs_upload";
    if (item.uploaded) {
      state = included ? "uploaded_included" : "uploaded_excluded";
    } else if (item.repoless_cached) {
      state = included ? "cached_included" : "cached_excluded";
    }
    states[rpmUploadKey(item.item_id.key)] = state;
  }
  return states;
}
