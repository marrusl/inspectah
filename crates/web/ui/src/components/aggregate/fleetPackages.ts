import type { AggregateViewResponse } from "../../api/types";
import { offersRpmUpload } from "../../hooks/useRpmUpload";
import type { PackageListPackage } from "../PackageList";
import { repoToTurnOn } from "../repoControl";
import type { RpmPackage } from "../usePackageRpmUploads";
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
    uploaded_version: item.uploaded_version,
    installed_version: item.scanned_version,
  }));
}

/** The same rows' RPMs, for the page's uploads (`usePackageRpmUploads`). */
export function fleetRpmPackages(view: AggregateViewResponse): RpmPackage[] {
  const section = view.sections.find((s) => s.id === "packages");
  return (section ? sectionRows(section) : []).flatMap((item) =>
    item.item_id.kind === "Package"
      ? [
          {
            ...item,
            identity: item.item_id.key,
            offersUpload: offersRpmUpload(
              item.disposition,
              repoToTurnOn(view.repo_groups, item.source_repo),
            ),
          },
        ]
      : [],
  );
}
