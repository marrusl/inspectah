import type { RefinedPackage } from "../api/types";
import type { PackageListPackage } from "./PackageList";

/**
 * The single-host package list's rows: each refined package with its
 * decision fields as the server sends them (spec § 9.2), named
 * `name.arch`.
 */
export function singleHostPackages(packages: RefinedPackage[]): PackageListPackage[] {
  return packages.map((pkg) => ({
    name: `${pkg.entry.name}.${pkg.entry.arch}`,
    identity: { name: pkg.entry.name, arch: pkg.entry.arch },
    source_repo: pkg.entry.source_repo,
    disposition: pkg.entry.disposition,
    level: pkg.level,
    advisories: pkg.advisories,
    uploaded_version: pkg.entry.uploaded_version,
    installed_version: pkg.entry.uploaded_version ? pkg.entry.version : undefined,
  }));
}
