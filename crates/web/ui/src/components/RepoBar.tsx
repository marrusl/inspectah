import { useEffect, useId, useMemo, useRef, type ReactNode } from "react";
import {
  Alert,
  AlertActionCloseButton,
  Button,
  Label,
  Switch,
} from "@patternfly/react-core";
import { FilterIcon } from "@patternfly/react-icons";
import type { RepoGroupInfo, RepoOwnedEntry } from "../api/types";
import {
  CARRIAGE_ONLY_NOTE,
  REPO_ROW_TESTID_PREFIX,
  basename,
  carriageOnlyBadge,
  hasRepoSwitch,
  ownedStateWord,
  repoCountText,
  repoNoControlText,
  repoDisplayName,
  repoOwnedExplanation,
  repoSwitchChecked,
  type RepoFailure,
} from "./repoControl";
import { HostOwnership } from "./HostOwnership";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";

export interface RepoBarProps {
  repos: RepoGroupInfo[];
  onToggle: (sectionId: string, include: boolean) => void;
  /** Repos (by `section_id`) whose toggle request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  conflictCount?: number;
  dismissedCount?: number;
  onRestoreDismissed?: () => void;
  /**
   * The view's `repo_owned`: what the export does with each file and key a
   * repo owns. Absent on a fleet, whose view has none; the owns line then
   * names the files without a state.
   */
  repoOwned?: RepoOwnedEntry[];
  /** The last failed request of a repo, by `section_id`. */
  failures?: ReadonlyMap<string, RepoFailure>;
  /** Clears a repo's failure, when the operator dismisses it. */
  onDismissFailure?: (sectionId: string) => void;
  /**
   * More of a repo's detail, under its files and keys: on a fleet, the
   * versions of each repo file the repo owns whose hosts disagree.
   */
  renderRepoDetail?: (repo: RepoGroupInfo) => ReactNode;
  /**
   * After the repos: on a fleet, the versions of each repo file no repo
   * owns, which no repo's detail can show.
   */
  unownedDetail?: ReactNode;
  /** The repo (`section_id`) the package list is narrowed to, if any. */
  repoFilter?: string | null;
  /**
   * Narrows the package list to a repo, or clears it with null. Without it
   * the repo names are plain text.
   */
  onRepoFilterChange?: (sectionId: string | null) => void;
}

const tierColors: Record<string, string> = {
  distro: "var(--pf-t--global--text--color--subtle)",
  official_optional: "var(--pf-t--global--color--status--success--default)",
  // Set per theme in App.css: no PatternFly warning text token reaches
  // 4.5:1 on the light background.
  third_party: "var(--inspectah-warning-text--Color)",
};

const NO_FAILURES: ReadonlyMap<string, RepoFailure> = new Map();

type ExportState = RepoOwnedEntry["export"]["state"];

/**
 * Whether the built image has an owned file: `present` whether shipped or
 * already in the base image, `lost` when the build drops it. A state this
 * UI does not know is `unsupported`, so it is shown as sent rather than
 * guessed at. A new state in the union fails to compile here until it is
 * placed.
 */
function inImage(state: ExportState): "present" | "lost" | "unsupported" {
  switch (state) {
    case "ships":
    case "base_image":
    case "default_repo_file":
      return "present";
    case "not_shipped":
    case "rejected":
    case "withheld":
    case "no_owner":
      return "lost";
    default: {
      const unsupported: never = state;
      logUnsupportedState(String(unsupported));
      return "unsupported";
    }
  }
}

const loggedUnsupported = new Set<string>();

function logUnsupportedState(state: string): void {
  if (loggedUnsupported.has(state)) return;
  loggedUnsupported.add(state);
  console.warn(`inspectah refine: unsupported repo file export state "${state}"`);
}

function displayName(repo: RepoGroupInfo): string {
  return repoDisplayName(repo.section_id);
}

/**
 * The files and keys a repo owns, one per item, by basename, with the
 * full destination and the export's state as its accessible name (spec
 * § 7.2). Nothing is said of a file that simply ships. Each item also
 * shows, and is described by, the scan's host ownership record (carried-
 * file ownership spec § 7), a key no config row lists included.
 */
function OwnsLine({
  repo,
  owned,
}: {
  repo: RepoGroupInfo;
  owned: ReadonlyMap<string, RepoOwnedEntry> | null;
}) {
  const idPrefix = useId();
  if (repo.owns.length === 0) return null;
  return (
    // role="list": see the Repositories list below for why.
    <ul
      className="inspectah-repo-bar__owns"
      role="list"
      aria-label={`Files and keys of repo ${displayName(repo)}`}
    >
      {repo.owns.map((destination, i) => {
        const entry = owned?.get(destination);
        const presence = entry ? inImage(entry.export.state) : "present";
        // An unsupported state has no word of its own: show it as sent.
        const word = !entry
          ? ""
          : presence === "unsupported"
            ? entry.export.state
            : ownedStateWord(entry);
        // Struck through only when the build loses the file. A base image
        // key or default repo file is not shipped either, but the image
        // already has it, and the state word says so.
        const leftOut = presence === "lost";
        // The li names itself, so its ownership is its description.
        const ownershipId = `${idPrefix}-owned-${i}`;
        return (
          <li
            key={destination}
            aria-label={
              entry ? `${destination}: ${word || "ships"}` : destination
            }
            aria-describedby={entry ? ownershipId : undefined}
            className={
              leftOut
                ? "inspectah-repo-bar__owned inspectah-repo-bar__owned--left-out"
                : "inspectah-repo-bar__owned"
            }
          >
            <span className="inspectah-repo-bar__owned-name">
              {basename(destination)}
            </span>
            {word && (
              <span className="inspectah-repo-bar__owned-state">{word}</span>
            )}
            {entry && (
              <HostOwnership
                id={ownershipId}
                record={entry.ownership}
                testId={`host-ownership-repo-${destination}`}
                className="inspectah-repo-bar__ownership"
              />
            )}
          </li>
        );
      })}
    </ul>
  );
}

/** The repo bar's filter toggle that is pressed, if one is. */
export const PRESSED_REPO_FILTER_SELECTOR =
  '.inspectah-repo-bar__filter[aria-pressed="true"]';

/**
 * A repo's name: a toggle button that narrows the package list to the
 * repo's packages, pressed while it does. A repo with no packages, or no
 * name, has nothing to filter to and stays plain text, as does every repo
 * when no filter handler is given.
 */
function RepoName({
  repo,
  nameId,
  color,
  repoFilter,
  onRepoFilterChange,
}: {
  repo: RepoGroupInfo;
  /** The name's id: the repo row takes its accessible name from it. */
  nameId: string;
  color: string;
  repoFilter: string | null;
  onRepoFilterChange?: (sectionId: string | null) => void;
}) {
  const name = (
    <span id={nameId} style={{ color }}>
      {displayName(repo)}
    </span>
  );
  if (!onRepoFilterChange || repo.package_count === 0 || repo.section_id === "") {
    return name;
  }
  const pressed = repoFilter === repo.section_id;
  // The pressed repo carries a filter icon and a bold name, which stay
  // after focus moves on; aria-pressed says the same to screen readers.
  return (
    <Button
      variant="link"
      isInline
      className={
        pressed
          ? "inspectah-repo-bar__filter inspectah-repo-bar__filter--active"
          : "inspectah-repo-bar__filter"
      }
      aria-pressed={pressed}
      aria-label={`Show only packages from ${displayName(repo)}`}
      onClick={() => onRepoFilterChange(pressed ? null : repo.section_id)}
    >
      {pressed && (
        <span
          className="inspectah-repo-bar__filter-marker"
          aria-hidden="true"
          data-testid="repo-filter-marker"
        >
          <FilterIcon />
        </span>
      )}
      {name}
    </Button>
  );
}

export function RepoBar({
  repos,
  onToggle,
  pendingKeys,
  conflictCount,
  dismissedCount,
  onRestoreDismissed,
  repoOwned,
  failures = NO_FAILURES,
  onDismissFailure,
  renderRepoDetail,
  unownedDetail,
  repoFilter = null,
  onRepoFilterChange,
}: RepoBarProps) {
  const distroRepos = repos.filter((r) => r.is_distro);
  // Non-distro repos with no switch: nothing the op could move.
  const noControlRepos = repos.filter(
    (r) => !r.is_distro && !hasRepoSwitch(r),
  );
  const switchRepos = repos.filter((r) => !r.is_distro && hasRepoSwitch(r));

  const owned = useMemo(
    () =>
      repoOwned
        ? new Map(repoOwned.map((e) => [e.destination, e] as const))
        : null,
    [repoOwned],
  );
  // Files and keys no row lists: owned by no repo, or only by repos with
  // no row. They still ship or not, so the section still says which.
  const unlisted = useMemo(() => {
    if (!repoOwned) return [];
    const listed = new Set(repos.flatMap((r) => r.owns));
    return repoOwned.filter((e) => !listed.has(e.destination));
  }, [repoOwned, repos]);

  const visibleConflicts = (conflictCount ?? 0) - (dismissedCount ?? 0);
  const idPrefix = useId();
  const listLabelId = `${idPrefix}-label`;

  // Screen reader announcement for dismiss/restore actions
  const [announcement, announce] = useLiveAnnouncement();
  const prevDismissedRef = useRef(dismissedCount ?? 0);

  useEffect(() => {
    const prev = prevDismissedRef.current;
    const curr = dismissedCount ?? 0;
    prevDismissedRef.current = curr;

    if (curr > prev) {
      const delta = curr - prev;
      announce(`${delta} ${delta === 1 ? "conflict" : "conflicts"} dismissed`);
    } else if (curr < prev) {
      announce("All conflicts restored");
    }
  }, [dismissedCount, announce]);

  // Said on every change of the repo filter, whichever control made it.
  const prevFilterRef = useRef(repoFilter);
  useEffect(() => {
    const prev = prevFilterRef.current;
    prevFilterRef.current = repoFilter;
    if (prev === repoFilter) return;
    const repo = repos.find((r) => r.section_id === repoFilter);
    announce(
      repoFilter === null
        ? "Package list shows every repo"
        : `Package list shows only ${repo ? displayName(repo) : repoFilter}`,
    );
  }, [repoFilter, repos, announce]);

  // A switch is disabled while its request is in flight, which drops its
  // focus to the body. Give it back once the request settles, only if
  // nothing else has received focus meanwhile, even if it has since let go.
  const repoBarRef = useRef<HTMLDivElement>(null);
  const toggledRef = useRef<{ sectionId: string; inFlight: boolean } | null>(null);
  useEffect(() => {
    const toggled = toggledRef.current;
    if (!toggled) return;
    if (pendingKeys?.has(toggled.sectionId)) {
      toggled.inFlight = true;
      const forget = () => {
        toggledRef.current = null;
      };
      document.addEventListener("focusin", forget);
      return () => document.removeEventListener("focusin", forget);
    }
    if (!toggled.inFlight) return;
    toggledRef.current = null;
    if (document.activeElement !== document.body) return;
    repoBarRef.current
      ?.querySelector<HTMLElement>(`#${CSS.escape(`repo-toggle-${toggled.sectionId}`)}`)
      ?.focus();
  }, [pendingKeys]);

  return (
    <div className="inspectah-repo-bar" data-testid="repo-bar" ref={repoBarRef}>
      <div className="inspectah-repo-bar__label" id={listLabelId}>
        Repositories
      </div>

      {/* The role is not redundant: WebKit drops list semantics from a ul
          styled with list-style: none, so VoiceOver would not read it as a
          list without it. */}
      <ul
        className="inspectah-repo-bar__repos"
        role="list"
        aria-labelledby={listLabelId}
      >
        {[...distroRepos, ...noControlRepos, ...switchRepos].map((repo, index) => {
          const failure = failures.get(repo.section_id);
          const hasSwitch = hasRepoSwitch(repo);
          const badge = hasSwitch
            ? carriageOnlyBadge(repo)
            : repoNoControlText(repo);
          const isChecked = repoSwitchChecked(repo);
          const countText = repoCountText(repo);
          const carriageOnly = repo.control === "carriage_only";
          // The row is named by its repo and described by its badge, the
          // state text a row with no switch shows ("disabled on host"), so
          // the subject and its state are read together. Ids are by
          // position: a repo id may hold characters an id list cannot.
          const nameId = `${idPrefix}-repo-${index}-name`;
          const badgeId = `${idPrefix}-repo-${index}-state`;
          return (
            <li
              key={repo.section_id}
              className="inspectah-repo-bar__repo"
              data-testid={`${REPO_ROW_TESTID_PREFIX}${repo.section_id}`}
              tabIndex={-1}
              aria-labelledby={nameId}
              aria-describedby={badge ? badgeId : undefined}
            >
              <div className="inspectah-repo-bar__row">
                <div className="inspectah-repo-bar__name">
                  <RepoName
                    repo={repo}
                    nameId={nameId}
                    color={
                      hasSwitch
                        ? (tierColors[repo.tier] ?? tierColors.distro)
                        : tierColors.distro
                    }
                    repoFilter={repoFilter}
                    onRepoFilterChange={onRepoFilterChange}
                  />
                  {(!hasSwitch || repo.is_distro) && (
                    <span className="inspectah-repo-bar__count">
                      {repo.package_count}
                    </span>
                  )}
                </div>
                {hasSwitch && repo.provenance === "incomplete" && (
                  <span className="inspectah-repo-bar__incomplete">
                    repo definition incomplete
                  </span>
                )}
                {badge && (
                  <span id={badgeId} className="inspectah-repo-bar__always">
                    {badge}
                  </span>
                )}
                {carriageOnly && (
                  <span className="inspectah-repo-bar__carriage-note">
                    {CARRIAGE_ONLY_NOTE}
                  </span>
                )}
                {hasSwitch && (
                  <Switch
                    id={`repo-toggle-${repo.section_id}`}
                    label={countText}
                    // aria-label overrides the visible repo name, so the id
                    // has to be in here too: two repos with equal counts
                    // would otherwise announce identically. A carriage-only
                    // switch says it leaves the packages alone.
                    aria-label={
                      carriageOnly
                        ? `${displayName(repo)}: ${countText}; ${CARRIAGE_ONLY_NOTE}, packages unchanged`
                        : `${displayName(repo)}: ${countText}`
                    }
                    isChecked={isChecked}
                    isDisabled={pendingKeys?.has(repo.section_id)}
                    onChange={() => {
                      toggledRef.current = {
                        sectionId: repo.section_id,
                        inFlight: false,
                      };
                      onToggle(repo.section_id, !isChecked);
                    }}
                    isReversed
                  />
                )}
              </div>
              <OwnsLine repo={repo} owned={owned} />
              {renderRepoDetail?.(repo)}
              <div aria-live="polite" className="inspectah-repo-bar__failure">
                {failure && (
                  <Alert
                    variant={failure.kind === "failed" ? "warning" : "info"}
                    isInline
                    isPlain
                    title={failure.text}
                    data-testid={`repo-failure-${repo.section_id}`}
                    actionClose={
                      onDismissFailure ? (
                        <AlertActionCloseButton
                          aria-label={`Dismiss the message for repo ${displayName(repo)}`}
                          onClose={() => onDismissFailure(repo.section_id)}
                        />
                      ) : undefined
                    }
                  />
                )}
              </div>
            </li>
          );
        })}
      </ul>

      {unownedDetail}

      {unlisted.length > 0 && (
        <div
          className="inspectah-repo-bar__unlisted"
          data-testid="repo-bar-unlisted"
        >
          <div className="inspectah-repo-bar__unlisted-title" id="repo-bar-unlisted-title">
            Files and keys no repo switch decides
          </div>
          {/* role="list": see the Repositories list above for why. */}
          <ul role="list" aria-labelledby="repo-bar-unlisted-title">
            {unlisted.map((entry) => {
              const word = ownedStateWord(entry);
              return (
                <li
                  key={entry.destination}
                  className="inspectah-repo-bar__unlisted-item"
                >
                  <span className="inspectah-repo-bar__owned-name">
                    {entry.destination}
                  </span>
                  {word && (
                    <span className="inspectah-repo-bar__owned-state">
                      {word}
                    </span>
                  )}
                  <p className="inspectah-repo-bar__unlisted-why">
                    {repoOwnedExplanation(entry)}
                  </p>
                  <HostOwnership
                    record={entry.ownership}
                    testId={`host-ownership-repo-${entry.destination}`}
                    className="inspectah-repo-bar__ownership"
                  />
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {(visibleConflicts > 0 || (dismissedCount ?? 0) > 0) && (
        <div className="inspectah-repo-bar__controls">
          {visibleConflicts > 0 && (
            <Label color="orange" isCompact aria-live="polite">
              {visibleConflicts}{" "}
              {visibleConflicts === 1 ? "conflict" : "conflicts"}
            </Label>
          )}
          {dismissedCount != null &&
            dismissedCount > 0 &&
            onRestoreDismissed && (
              <Button
                variant="link"
                isInline
                onClick={onRestoreDismissed}
                style={{
                  fontSize: "var(--pf-t--global--font--size--body--sm)",
                }}
              >
                Show {dismissedCount} dismissed
              </Button>
            )}
        </div>
      )}
      <span
        className="inspectah-sr-only"
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-testid="repo-bar-announcement"
      >
        <span key={announcement.id}>{announcement.text}</span>
      </span>
    </div>
  );
}
