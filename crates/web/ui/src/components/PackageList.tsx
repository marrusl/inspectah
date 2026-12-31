import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { Button } from "@patternfly/react-core";
import { UploadIcon } from "@patternfly/react-icons";
import { SortHeader } from "./SortHeader";
import { ExcludedZone, type ExcludedPackage } from "./ExcludedZone";
import { GroupRow } from "./GroupRow";
import { RepoConflictPopover } from "./aggregate/RepoConflictPopover";
import { isRowToggleKey, useRowNavigation } from "../hooks/useRowNavigation";
import {
  FLEET_LIST_ATTRIBUTE,
  useCurrentRow,
  useRowControlTabStops,
} from "../hooks/useCurrentRow";
import { fleetRowName } from "./aggregate/AggregateItemRow";
import type {
  AggregateItemPrevalence,
  CarryAdvisory,
  Disposition,
  GroupInfo,
  OverrideLevel,
  PackageProvenance,
  RepoGroupInfo,
  RepoTier,
  RpmUploadRowState,
} from "../api/types";
import {
  DispositionControl,
  hasDispositionNotes,
  type DispositionControlHandle,
} from "./DispositionControl";
import { packageWarnConfirmation } from "./packageConfirmation";
import { PRESSED_REPO_FILTER_SELECTOR } from "./RepoBar";
import { repoDisplayName, repoToTurnOn } from "./repoControl";
import { FleetRpmButton, FleetRpmState, RpmStateLabel } from "./RpmStateLabel";
import {
  offersRpmUpload,
  packagePendingKey,
  rpmRowState,
  rpmUploadKey,
  type PackageIdentity,
} from "../hooks/useRpmUpload";

// --- Types ---

/** Prefix of a package's GlobalSearch and reveal item id; `name.arch` follows. */
export const PACKAGE_ITEM_PREFIX = "packages:";

/** Prefix of a package row's test id; `name.arch` follows. */
export const PACKAGE_ROW_TESTID_PREFIX = "package-row-";

/**
 * The rows j/k/g/G move between, in document order: group rows, the shown
 * members of expanded groups, and individual package rows.
 */
export const PACKAGE_ROW_SELECTOR =
  '[data-testid^="group-row-"], [data-testid^="group-member-"], [data-testid^="package-row-"]';

export interface PackageListPackage {
  /** `name.arch`. */
  name: string;
  /**
   * The package's name and arch, on single-host and fleet rows. The
   * row's key, pending guard, toggle and RPM upload controls go by it:
   * two packages can join to one `name`.
   */
  identity?: PackageIdentity;
  source_repo: string;
  /** The row's decision fields, as the server sends them (spec § 9.2). */
  disposition: Disposition;
  level: OverrideLevel;
  advisories: CarryAdvisory[];
  /** The fleet row's host counts, as the server sends them (spec § 9.2). */
  prevalence?: AggregateItemPrevalence;
  repo_conflict?: { repo: string; host_count: number }[];
  /** Version of the uploaded RPM when it differs from installed. */
  uploaded_version?: string;
  /** The version the scan found, to show beside `uploaded_version`. */
  installed_version?: string;
}

export interface PackageListProps {
  mode: "single" | "aggregate";
  packages: PackageListPackage[];
  repoGroups: RepoGroupInfo[];
  /** Groups from the view response (package_groups). */
  packageGroups?: GroupInfo[];
  /** Package provenance data for spillover badges. */
  packageProvenances?: Record<string, PackageProvenance>;
  /** Current section search text. Groups with matching members auto-expand. */
  searchQuery?: string;
  /**
   * A package's include changed. `acknowledged` is true only from the
   * `warn` confirmation. `identity` is the row's own package.
   */
  onToggle: (
    packageName: string,
    include: boolean,
    acknowledged: boolean,
    identity?: PackageIdentity,
  ) => void;
  onRepoToggle: (sectionId: string, include: boolean) => void;
  /** Called when a group's include toggle changes. */
  onGroupToggle?: (groupName: string, include: boolean) => void;
  /** Called when a group is ungrouped (dissolved into individual packages). */
  onGroupUngroup?: (groupName: string) => void;
  /** Packages (by `packagePendingKey`) whose toggle request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  /** Groups (by name) whose request is in flight. */
  pendingGroups?: ReadonlySet<string>;
  onDismissedCountChange?: (count: number) => void;
  /** When toggled from false to true, clears all dismissed conflicts. */
  onRestoreDismissed?: boolean;
  /** Per-package RPM row state derived from backend + upload state, by `rpmUploadKey`. */
  rpmRowStates?: Record<string, RpmUploadRowState>;
  /**
   * Callback when upload icon is clicked on a blocked row, with the button
   * clicked, which gets focus back when the upload dialog closes.
   */
  onUploadClick?: (pkg: PackageIdentity, trigger: HTMLElement) => void;
  /** Callback when remove button is clicked on an uploaded row. */
  onRemoveRpmUpload?: (pkg: PackageIdentity) => void;
  /**
   * The repo (`section_id`) chosen in the repo bar: only its packages are
   * listed, and only the groups with a member from it. Combines with the
   * section search: a package must match both.
   */
  repoFilter?: string | null;
  /** Clears the repo filter, from the control the summary shows with it. */
  onClearRepoFilter?: () => void;
  /**
   * The package (`name.arch`) a navigation reveals: when its repository is
   * excluded, the collapsed area that lists it opens, and when only a
   * package group shows it, the group does. The page finds and focuses the
   * row (`findPackageRow`, `findGroupMember`).
   */
  revealPackage?: string;
}

// --- Tier ordering for sort ---

const TIER_ORDER: Record<RepoTier, number> = {
  distro: 0,
  official_optional: 1,
  third_party: 2,
  // A repo with no identity sorts after every named repo.
  none: 3,
};

// --- Repo text styling per tier ---

const repoStyles: Record<string, React.CSSProperties> = {
  distro: {
    color: "var(--pf-t--global--text--color--subtle)",
  },
  official_optional: {
    color: "var(--pf-t--global--color--status--success--default)",
    textDecoration: "underline",
    textDecorationStyle: "dotted" as const,
    textUnderlineOffset: "3px",
  },
  third_party: {
    // The text takes the regular text token and the warning colour goes to
    // the underline: no PatternFly warning token holds 4.5:1 as text on the
    // light background (the status colour reads 1.51:1, and the light
    // theme's warning text token is the same yellow family).
    color: "var(--pf-t--global--text--color--regular)",
    textDecoration: "underline",
    textDecorationColor: "var(--pf-t--global--color--status--warning--default)",
    textDecorationStyle: "solid" as const,
    textUnderlineOffset: "3px",
  },
};

// --- Component ---

/**
 * An excluded repo whose switch moved its packages. A carriage-only switch
 * drops only the repo's files and keys, so its packages stay where they
 * are in the list.
 */
function excludesItsPackages(rg: RepoGroupInfo): boolean {
  return !rg.kept && rg.control === "full";
}

export function PackageList({
  mode,
  packages,
  repoGroups,
  packageGroups,
  packageProvenances,
  searchQuery = "",
  onToggle,
  onRepoToggle: _onRepoToggle,
  onGroupToggle,
  onGroupUngroup,
  pendingKeys,
  pendingGroups,
  onDismissedCountChange,
  onRestoreDismissed,
  rpmRowStates,
  onUploadClick,
  onRemoveRpmUpload,
  repoFilter = null,
  onClearRepoFilter,
  revealPackage,
}: PackageListProps) {
  // Sort state: defaults differ by mode
  const [activeColumn, setActiveColumn] = useState<"left" | "right">(
    mode === "aggregate" ? "right" : "left",
  );
  const [direction, setDirection] = useState<"asc" | "desc">("asc");

  // Track groups the user manually expanded (persists across search changes)
  const [userExpandedGroups, setUserExpandedGroups] = useState<Set<string>>(
    () => new Set(),
  );

  // Dismissed conflicts state (owned by PackageList)
  const [dismissedConflicts, setDismissedConflicts] = useState<Set<string>>(
    () => new Set(),
  );

  // Latched: once any non-distro repo's packages are excluded with it,
  // stays true for the session. Set during render, so the area is on the
  // page when a navigation that opened this section looks for a row in it.
  const [hasEverToggled, setHasEverToggled] = useState(false);
  if (
    !hasEverToggled &&
    repoGroups.some((r) => !r.is_distro && excludesItsPackages(r))
  ) {
    setHasEverToggled(true);
  }

  // Report dismissed count to parent
  useEffect(() => {
    onDismissedCountChange?.(dismissedConflicts.size);
  }, [dismissedConflicts.size, onDismissedCountChange]);

  // Handle restore dismissed from parent
  useEffect(() => {
    if (onRestoreDismissed) {
      setDismissedConflicts(new Set());
    }
  }, [onRestoreDismissed]);

  // Build repo tier lookup
  const repoTierMap = useMemo(() => {
    const map = new Map<string, RepoTier>();
    for (const rg of repoGroups) {
      map.set(rg.section_id, rg.tier);
    }
    return map;
  }, [repoGroups]);

  // Build the set of repos whose packages went with them
  const disabledRepos = useMemo(() => {
    const set = new Set<string>();
    for (const rg of repoGroups) {
      if (excludesItsPackages(rg)) set.add(rg.section_id);
    }
    return set;
  }, [repoGroups]);

  // Split packages: included vs excluded
  const { includedPackages, excludedPackages } = useMemo(() => {
    const included: PackageListPackage[] = [];
    const excluded: ExcludedPackage[] = [];
    for (const pkg of packages) {
      if (repoFilter !== null && pkg.source_repo !== repoFilter) continue;
      if (disabledRepos.has(pkg.source_repo)) {
        excluded.push({
          name: pkg.name,
          identity: pkg.identity,
          repoOff: repoToTurnOn(repoGroups, pkg.source_repo),
          repo: pkg.source_repo,
          disposition: pkg.disposition,
          level: pkg.level,
          advisories: pkg.advisories,
          prevalence: pkg.prevalence,
        });
      } else {
        included.push(pkg);
      }
    }
    return { includedPackages: included, excludedPackages: excluded };
  }, [packages, disabledRepos, repoFilter, repoGroups]);

  // Sort logic
  const sortedPackages = useMemo(() => {
    const sorted = [...includedPackages];

    if (mode === "single") {
      if (activeColumn === "left") {
        // Alphabetical by name
        sorted.sort((a, b) => {
          const cmp = a.name.localeCompare(b.name);
          return direction === "asc" ? cmp : -cmp;
        });
      } else {
        // Tier → repo → name: group by tier, then by repo within tier, then alpha
        sorted.sort((a, b) => {
          const tierA = TIER_ORDER[repoTierMap.get(a.source_repo) ?? "distro"];
          const tierB = TIER_ORDER[repoTierMap.get(b.source_repo) ?? "distro"];
          if (tierA !== tierB) {
            return direction === "asc" ? tierA - tierB : tierB - tierA;
          }
          const repoCmp = a.source_repo.localeCompare(b.source_repo);
          if (repoCmp !== 0) {
            return direction === "asc" ? repoCmp : -repoCmp;
          }
          return a.name.localeCompare(b.name);
        });
      }
    } else {
      // Aggregate mode
      if (activeColumn === "right" || activeColumn === "left") {
        // Prevalence ascending (rarest first) is the default for aggregate
        sorted.sort((a, b) => {
          const prevA = a.prevalence?.count ?? 0;
          const prevB = b.prevalence?.count ?? 0;

          if (activeColumn === "right") {
            // Sort by prevalence
            if (prevA !== prevB) {
              return direction === "asc" ? prevA - prevB : prevB - prevA;
            }
            // Within same prevalence: conflicts first (if not dismissed)
            const conflictA = hasUndismissedConflict(a, dismissedConflicts);
            const conflictB = hasUndismissedConflict(b, dismissedConflicts);
            if (conflictA !== conflictB) {
              return conflictA ? -1 : 1;
            }
            return a.name.localeCompare(b.name);
          } else {
            // Left column = alphabetical
            const cmp = a.name.localeCompare(b.name);
            return direction === "asc" ? cmp : -cmp;
          }
        });
      }
    }

    return sorted;
  }, [
    includedPackages,
    mode,
    activeColumn,
    direction,
    repoTierMap,
    dismissedConflicts,
  ]);

  // Sort handler
  const handleSort = useCallback(
    (column: "left" | "right") => {
      if (column === activeColumn) {
        setDirection((d) => (d === "asc" ? "desc" : "asc"));
      } else {
        setActiveColumn(column);
        setDirection("asc");
      }
    },
    [activeColumn],
  );

  // Dismiss handler for conflict popovers (Task 10 will use this)
  const handleDismiss = useCallback((key: string) => {
    setDismissedConflicts((prev) => {
      const next = new Set(prev);
      next.add(key);
      return next;
    });
  }, []);

  // All non-ungrouped groups are visible: renderable, excluded, and degraded.
  // Under a repo filter, only the groups with a member from that repo; a
  // member carries a bare name, so it is matched to its package by that.
  const visibleGroups = useMemo(() => {
    const groups = (packageGroups ?? []).filter(
      (g) => g.render_state !== "ungrouped",
    );
    if (repoFilter === null) return groups;
    const fromRepo = new Set(
      packages
        .filter((p) => p.source_repo === repoFilter)
        .map((p) => extractBareName(p.name)),
    );
    return groups.filter((g) => g.members.some((m) => fromRepo.has(m.name)));
  }, [packageGroups, packages, repoFilter]);

  // Build suppression set: renderable group members should not appear individually
  const renderableMemberSet = useMemo(() => {
    const set = new Set<string>();
    for (const group of visibleGroups) {
      if (group.render_state === "renderable") {
        for (const member of group.members) {
          set.add(member.name);
        }
      }
    }
    return set;
  }, [visibleGroups]);

  // The group a navigation opens: the first that shows the package in place
  // of a row of its own.
  const revealMember =
    revealPackage !== undefined &&
    includedPackages.some((pkg) => pkg.name === revealPackage)
      ? extractBareName(revealPackage)
      : undefined;
  const revealGroup =
    revealMember === undefined
      ? undefined
      : visibleGroups.find(
          (g) =>
            g.render_state === "renderable" &&
            g.members.some((m) => m.name === revealMember),
        );

  // Compute which groups should be auto-expanded by search
  const searchLower = searchQuery.trim().toLowerCase();
  const autoExpandedGroups = useMemo(() => {
    if (!searchLower) return new Set<string>();
    const set = new Set<string>();
    for (const group of visibleGroups) {
      // Only auto-expand if search matches a member name, NOT the group name
      const groupNameMatches = group.name.toLowerCase().includes(searchLower);
      if (groupNameMatches) continue;

      const hasMemberMatch = group.members.some((m) =>
        m.name.toLowerCase().includes(searchLower),
      );
      if (hasMemberMatch) {
        set.add(group.name);
      }
    }
    return set;
  }, [visibleGroups, searchLower]);

  // Handler for user manual expand/collapse
  const handleGroupExpandChange = useCallback(
    (groupName: string, expanded: boolean) => {
      setUserExpandedGroups((prev) => {
        const next = new Set(prev);
        if (expanded) {
          next.add(groupName);
        } else {
          next.delete(groupName);
        }
        return next;
      });
    },
    [],
  );

  // Remove renderable group members from the individual zone.
  // Package names use canonical "name.arch" format (e.g. "httpd.x86_64")
  // while GroupMemberInfo carries bare names (e.g. "httpd").  Extract the
  // bare portion before the last dot for suppression comparison.
  const individualPackages = useMemo(() => {
    return sortedPackages.filter((pkg) => {
      const bare = extractBareName(pkg.name);
      return !renderableMemberSet.has(bare);
    });
  }, [sortedPackages, renderableMemberSet]);

  // Filter individual packages by search
  const filteredIndividualPackages = useMemo(() => {
    if (!searchLower) return individualPackages;
    return individualPackages.filter((pkg) =>
      pkg.name.toLowerCase().includes(searchLower),
    );
  }, [individualPackages, searchLower]);

  // Summary counts - unique packages across renderable groups (deduplicates overlaps)
  const { newCount, baseCount } = useMemo(() => {
    const newSet = new Set<string>();
    const baseSet = new Set<string>();
    for (const group of visibleGroups) {
      for (const member of group.members) {
        if (member.in_base_image) {
          baseSet.add(member.name);
        } else {
          newSet.add(member.name);
        }
      }
    }
    // Remove any package from baseSet that also appears in newSet (new takes precedence)
    for (const name of newSet) baseSet.delete(name);
    return { newCount: newSet.size, baseCount: baseSet.size };
  }, [visibleGroups]);

  const groupSummaryLabel = useMemo(() => {
    if (newCount === 0) return "all from base";
    if (baseCount === 0)
      return `${newCount} ${newCount === 1 ? "package" : "packages"}`;
    return `${newCount} new, ${baseCount} from base`;
  }, [newCount, baseCount]);
  // Each group's count is the optional members the export installs by
  // name, whatever the group's state, so every listed group contributes.
  const optionalSpilloverCount = useMemo(
    () =>
      visibleGroups.reduce((sum, g) => sum + g.optional_spillover_count, 0),
    [visibleGroups],
  );

  // Filter groups by search: show group if its name or any member matches
  const filteredGroups = useMemo(() => {
    if (!searchLower) return visibleGroups;
    return visibleGroups.filter((g) => {
      if (g.name.toLowerCase().includes(searchLower)) return true;
      return g.members.some((m) => m.name.toLowerCase().includes(searchLower));
    });
  }, [visibleGroups, searchLower]);

  // Excluded repos' packages, by the same search as the rest
  const displayExcluded = useMemo(() => {
    if (!searchLower) return excludedPackages;
    return excludedPackages.filter((pkg) =>
      pkg.name.toLowerCase().includes(searchLower),
    );
  }, [excludedPackages, searchLower]);

  // Determine which groups and packages to display
  const displayGroups = searchLower ? filteredGroups : visibleGroups;
  const displayPackages = searchLower
    ? filteredIndividualPackages
    : individualPackages;

  // Group toggle handler
  const handleGroupToggle = useCallback(
    (groupName: string, include: boolean) => {
      onGroupToggle?.(groupName, include);
    },
    [onGroupToggle],
  );

  // Group ungroup handler
  const handleGroupUngroup = useCallback(
    (groupName: string) => {
      onGroupUngroup?.(groupName);
    },
    [onGroupUngroup],
  );

  const handleRowNavigation = useRowNavigation(PACKAGE_ROW_SELECTOR);

  // A fleet's packages have one row in the Tab order, as its other lists do.
  const isFleet = mode === "aggregate";
  const packagesRef = useRef<HTMLUListElement>(null);
  const { current: currentRow, setCurrent } = useCurrentRow("packages", {
    [FLEET_PACKAGES_LIST]: isFleet ? displayPackages.map(packageRowKey) : [],
  });
  const makeRowCurrent = useCallback(
    (key: string) => setCurrent(FLEET_PACKAGES_LIST, key),
    [setCurrent],
  );
  useRowControlTabStops(packagesRef, isFleet);

  // Labels by mode
  const rightLabel = mode === "single" ? "Repo" : "Prevalence";

  const hasGroups = visibleGroups.length > 0;
  const showGroupsZone = hasGroups && displayGroups.length > 0;

  return (
    <div data-testid="package-list" onKeyDown={handleRowNavigation}>
      <div
        data-testid="package-list-summary"
        className="inspectah-package-list__summary"
      >
        {searchLower ? (
          // Filtered view during search
          <>
            {hasGroups && (
              <>
                {displayGroups.length}{" "}
                {displayGroups.length === 1 ? "group" : "groups"} (
                {groupSummaryLabel}) &middot;{" "}
              </>
            )}
            {displayPackages.length} {hasGroups ? "other " : ""}
            {displayPackages.length === 1 ? "package" : "packages"}
          </>
        ) : (
          // Full view when not searching
          <>
            {hasGroups && (
              <>
                {visibleGroups.length}{" "}
                {visibleGroups.length === 1 ? "group" : "groups"} (
                {groupSummaryLabel}) &middot;{" "}
              </>
            )}
            {displayPackages.length} {hasGroups ? "other " : ""}
            {displayPackages.length === 1 ? "package" : "packages"}
            {hasGroups && optionalSpilloverCount > 0 && (
              <> &middot; {optionalSpilloverCount} optional from groups</>
            )}
          </>
        )}
        {repoFilter !== null && (
          <>
            {" "}from {repoDisplayName(repoFilter)}{" "}
            {onClearRepoFilter && (
              <Button
                variant="link"
                isInline
                onClick={() => {
                  // This button goes with the filter; focus moves to the
                  // repo toggle that set it, which stays.
                  const toggle = document.querySelector<HTMLElement>(
                    PRESSED_REPO_FILTER_SELECTOR,
                  );
                  onClearRepoFilter();
                  toggle?.focus();
                }}
              >
                Show all repos
              </Button>
            )}
          </>
        )}
      </div>

      {showGroupsZone && (
        <ul
          className="inspectah-row-list"
          data-testid="groups-zone"
          role="list"
          aria-label="Package groups"
        >
          {displayGroups.map((group) => (
            <GroupRow
              key={group.name}
              group={group}
              searchQuery={searchQuery}
              isIncluded={
                group.render_state !== "excluded" &&
                group.render_state !== "inert"
              }
              forceExpanded={autoExpandedGroups.has(group.name)}
              defaultExpanded={userExpandedGroups.has(group.name)}
              onExpandChange={handleGroupExpandChange}
              onToggle={handleGroupToggle}
              onUngroup={handleGroupUngroup}
              isPending={pendingGroups?.has(group.name)}
              revealMember={group === revealGroup ? revealMember : undefined}
            />
          ))}
        </ul>
      )}

      {hasGroups && (
        <div
          data-testid="zone-divider"
          className="inspectah-package-list__zone-divider"
        >
          Individual Packages
        </div>
      )}

      <SortHeader
        leftLabel="Packages"
        rightLabel={rightLabel}
        activeColumn={activeColumn}
        direction={direction}
        onSort={handleSort}
        grouped={mode === "aggregate"}
      />

      <ul
        ref={packagesRef}
        className="inspectah-row-list"
        role="list"
        aria-label={hasGroups ? "Individual packages" : "Packages"}
        data-testid="individual-packages-zone"
        {...(isFleet ? { [FLEET_LIST_ATTRIBUTE]: FLEET_PACKAGES_LIST } : {})}
      >
        {displayPackages.map((pkg) => (
          <PackageRow
            key={packageRowKey(pkg)}
            isCurrent={isFleet && currentRow[FLEET_PACKAGES_LIST] === packageRowKey(pkg)}
            onCurrent={isFleet ? makeRowCurrent : undefined}
            pkg={pkg}
            mode={mode}
            tier={repoTierMap.get(pkg.source_repo) ?? "distro"}
            dismissed={dismissedConflicts.has(pkg.name)}
            packageProvenances={packageProvenances}
            onToggle={onToggle}
            isPending={pendingKeys?.has(packagePendingKey(pkg))}
            onDismiss={handleDismiss}
            rowState={rpmRowState(rpmRowStates, pkg.identity)}
            repoOff={repoToTurnOn(repoGroups, pkg.source_repo)}
            onUploadClick={onUploadClick}
            onRemoveRpmUpload={onRemoveRpmUpload}
          />
        ))}
      </ul>

      <ExcludedZone
        mode={mode}
        packages={displayExcluded}
        hasEverToggled={hasEverToggled}
        onToggle={onToggle}
        pendingKeys={pendingKeys}
        rpmRowStates={rpmRowStates}
        onUploadClick={onUploadClick}
        onRemoveRpmUpload={onRemoveRpmUpload}
        revealPackage={revealPackage}
      />
    </div>
  );
}

// --- Internal: PackageRow ---

/** The fleet package list's name for the current row and for focus recovery. */
const FLEET_PACKAGES_LIST = "packages";

/** A row's identity in the list: its name and arch, not the joined name. */
function packageRowKey(pkg: PackageListPackage): string {
  return pkg.identity ? rpmUploadKey(pkg.identity) : pkg.name;
}

interface PackageRowProps {
  pkg: PackageListPackage;
  mode: "single" | "aggregate";
  /** On a fleet, whether this is the list's one row in the Tab order. */
  isCurrent: boolean;
  /** On a fleet: focus or a click reached this row. */
  onCurrent?: (key: string) => void;
  tier: RepoTier;
  dismissed: boolean;
  packageProvenances?: Record<string, PackageProvenance>;
  onToggle: PackageListProps["onToggle"];
  isPending?: boolean;
  onDismiss: (key: string) => void;
  rowState?: RpmUploadRowState;
  /** The package's repo, when it is off and turning it on installs the package. */
  repoOff?: string;
  onUploadClick?: PackageListProps["onUploadClick"];
  onRemoveRpmUpload?: (pkg: PackageIdentity) => void;
}

function PackageRow({
  pkg,
  mode,
  isCurrent,
  onCurrent,
  tier,
  dismissed,
  packageProvenances,
  onToggle,
  isPending = false,
  onDismiss,
  rowState,
  repoOff,
  onUploadClick,
  onRemoveRpmUpload,
}: PackageRowProps) {
  const style = repoStyles[tier] ?? repoStyles.distro;
  const controlRef = useRef<DispositionControlHandle>(null);

  const rpmStateId = useId();
  const notesId = useId();
  const makeCurrent = onCurrent && (() => onCurrent(packageRowKey(pkg)));
  // A fleet row is named by its package, not by all it holds, and one with
  // no switch says why itself.
  const fleetProps =
    mode === "aggregate"
      ? {
          "data-item-id": JSON.stringify({ kind: "Package", key: pkg.identity }),
          "aria-label": fleetRowName(pkg.name, pkg.disposition),
          "aria-describedby":
            pkg.disposition.kind !== "decided" &&
            hasDispositionNotes(pkg.disposition, pkg.advisories)
              ? notesId
              : undefined,
          onFocus: makeCurrent,
          onClickCapture: makeCurrent,
        }
      : {};

  // RPM upload row state derivations. Only on a single host does the
  // Upload button replace the switch.
  const isBlocked = mode === "single" && rowState === "needs_upload";
  const isUploaded =
    rowState === "uploaded_excluded" || rowState === "uploaded_included";

  // Repo text transitions per spec
  const repoText = isBlocked
    ? "none"
    : isUploaded
      ? "uploaded"
      : repoDisplayName(pkg.source_repo);

  // Track previous rowState for transition announcements
  const prevRowStateRef = useRef(rowState);
  const [liveAnnouncement, setLiveAnnouncement] = useState("");

  useEffect(() => {
    const prev = prevRowStateRef.current;
    prevRowStateRef.current = rowState;
    // A fleet's page announces its own uploads and removals.
    if (mode !== "single") return;

    if (
      prev === "needs_upload" &&
      (rowState === "uploaded_excluded" || rowState === "uploaded_included")
    ) {
      setLiveAnnouncement(
        `RPM provided for ${pkg.name}, now available for inclusion`,
      );
      // Focus the new checkbox after the upload trigger is replaced
      requestAnimationFrame(() => controlRef.current?.focus());
    } else if (
      (prev === "uploaded_excluded" || prev === "uploaded_included") &&
      rowState === "needs_upload"
    ) {
      setLiveAnnouncement(`RPM removed for ${pkg.name}, upload required`);
    }
  }, [rowState, pkg.name, mode]);

  // Look up provenance for this package.  The map is keyed by "name.arch"
  // but PackageListPackage carries only name, so do a direct lookup with a
  // dot-boundary guard to avoid "foo" matching "foobar.x86_64".
  const provenance = packageProvenances
    ? Object.entries(packageProvenances).find(
        ([key]) =>
          key === pkg.name ||
          (key.startsWith(pkg.name) && key[pkg.name.length] === "."),
      )?.[1]
    : undefined;

  // Generate badge text from provenance
  const provenanceBadge = (() => {
    if (!provenance) return null;
    switch (provenance.kind) {
      case "optional_spillover":
        return `optional from "${provenance.group_name}"`;
      case "ungrouped_member":
        return `ungrouped from "${provenance.group_name}"`;
      case "degraded_member":
        return `from "${provenance.group_name}" (rendered individually)`;
      default:
        return null;
    }
  })();

  const rowClassName = `inspectah-package-row${isBlocked ? " inspectah-package-row--blocked" : ""}`;

  return (
    <li
      tabIndex={isCurrent ? 0 : -1}
      {...fleetProps}
      data-testid={`package-row-${pkg.name}`}
      className={rowClassName}
      onKeyDown={(e) => {
        if (e.target !== e.currentTarget || !isRowToggleKey(e)) return;
        // Taken even when it changes nothing (a held key, a request in
        // flight, no switch), or Space would scroll the page.
        e.preventDefault();
        if (e.repeat) return;
        controlRef.current?.requestChange(mode === "aggregate" ? e.currentTarget : undefined);
      }}
    >
      <div data-testid="left-column" className="inspectah-package-row__left">
        {isBlocked ? (
          <Button
            variant="plain"
            aria-label={`Upload RPM for ${pkg.name}`}
            onClick={(e) => {
              e.stopPropagation();
              if (pkg.identity) onUploadClick?.(pkg.identity, e.currentTarget);
            }}
            icon={<UploadIcon />}
            className="inspectah-package-row__upload-btn"
          />
        ) : (
          <DispositionControl
            ref={controlRef}
            notesId={notesId}
            disposition={pkg.disposition}
            level={pkg.level}
            advisories={pkg.advisories}
            fleet={mode === "aggregate" ? pkg.prevalence : undefined}
            label={pkg.name}
            pending={isPending}
            describedBy={mode === "aggregate" && rowState ? rpmStateId : undefined}
            onChange={(include, acknowledged) =>
              onToggle(pkg.name, include, acknowledged, pkg.identity)
            }
            confirmation={packageWarnConfirmation(pkg.name)}
          />
        )}
        <div className="inspectah-package-row__name-container">
          <span className="inspectah-package-row__name">{pkg.name}</span>
          {provenanceBadge && (
            <span
              data-testid="provenance-badge"
              className="inspectah-package-row__provenance-badge"
            >
              {provenanceBadge}
            </span>
          )}
        </div>
        {rowState && mode === "aggregate" && (
          <>
            <FleetRpmState id={rpmStateId} rowState={rowState} repoOff={repoOff} />
            <FleetRpmButton
              name={pkg.name}
              rowState={rowState}
              offersUpload={offersRpmUpload(pkg.disposition, repoOff)}
              isPending={isPending}
              onUpload={(trigger) => pkg.identity && onUploadClick?.(pkg.identity, trigger)}
              onRemove={() => pkg.identity && onRemoveRpmUpload?.(pkg.identity)}
            />
          </>
        )}
        {rowState && mode === "single" && (
          <RpmStateLabel rowState={rowState}>
            {isUploaded && (
              <Button
                variant="plain"
                size="sm"
                aria-label={`Remove uploaded RPM for ${pkg.name}`}
                onClick={(e) => {
                  e.stopPropagation();
                  if (pkg.identity) onRemoveRpmUpload?.(pkg.identity);
                }}
              >
                x
              </Button>
            )}
          </RpmStateLabel>
        )}
        {pkg.uploaded_version && pkg.installed_version && (
          <span
            data-testid="version-mismatch-info"
            className="inspectah-package-row__version-mismatch"
            style={{
              color: "var(--pf-t--global--text--color--subtle)",
              fontSize: "var(--pf-t--global--font--size--xs)",
            }}
          >
            Uploaded: {pkg.uploaded_version} (
            {mode === "single" ? "installed" : "scanned"}:{" "}
            {pkg.installed_version})
          </span>
        )}
        {mode === "aggregate" && (
          <>
            <span
              data-testid="repo-text"
              className="inspectah-package-row__repo"
              style={style}
            >
              {repoText}
            </span>
            {pkg.repo_conflict && pkg.repo_conflict.length > 0 && (
              <RepoConflictPopover
                packageName={pkg.name}
                identityKey={pkg.name}
                entries={pkg.repo_conflict}
                isDismissed={dismissed}
                onDismiss={onDismiss}
                focusTargetRef={controlRef}
              />
            )}
          </>
        )}
      </div>

      {/* A fleet row's host counts sit beside its switch, in the control,
          so the fleet list has no column here; its Prevalence sort control
          sits beside the Packages one (`SortHeader`'s `grouped`). */}
      {mode === "single" && (
        <div data-testid="right-column" className="inspectah-package-row__right">
          <span data-testid="repo-text" style={style}>
            {repoText}
          </span>
        </div>
      )}

      {/* Row-level aria-live for RPM upload state transitions */}
      {rowState && mode === "single" && (
        <span
          role="status"
          aria-live="polite"
          className="inspectah-package-row__live"
        >
          {liveAnnouncement}
        </span>
      )}
    </li>
  );
}

// --- Helpers ---

/** Known RPM architecture suffixes used in canonical "name.arch" identifiers. */
const RPM_ARCHES = new Set([
  "x86_64",
  "noarch",
  "i686",
  "aarch64",
  "s390x",
  "ppc64le",
  "src",
]);

/**
 * Extract the bare package name from a canonical "name.arch" string.
 * Falls back to the full string when no recognised arch suffix is present,
 * so plain bare names pass through unchanged.
 */
export function extractBareName(nameArch: string): string {
  const dotIdx = nameArch.lastIndexOf(".");
  if (dotIdx === -1) return nameArch;
  const suffix = nameArch.slice(dotIdx + 1);
  return RPM_ARCHES.has(suffix) ? nameArch.slice(0, dotIdx) : nameArch;
}

function hasUndismissedConflict(
  pkg: PackageListPackage,
  dismissed: Set<string>,
): boolean {
  return (
    pkg.repo_conflict != null &&
    pkg.repo_conflict.length > 0 &&
    !dismissed.has(pkg.name)
  );
}
