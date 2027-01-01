import { useState, useEffect, useLayoutEffect, useCallback, useRef, useMemo } from "react";
import {
  Alert,
  AlertActionCloseButton,
  AlertGroup,
  Button,
  Page,
  PageSection,
  EmptyState,
  EmptyStateBody,
  Spinner,
} from "@patternfly/react-core";
import type {
  MachineStateRowDto,
  AggregateHealthInfo,
  HealthResponse,
  AggregateViewResponse,
  AggregateSection,
  AggregateItem,
  ItemId,
  RefinementOp,
  RefineStats,
  ReferenceSection,
  RepoGroupInfo,
  LanguagePackageMetadata,
  NotCarriedRow,
  UnmanagedFileMetadata,
} from "../api/types";
import { fetchAggregateView } from "../api/aggregate-client";
import "../aggregate.css";
import { useAggregateMutation } from "../hooks/useAggregateMutation";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";
import { usePendingGuard } from "../hooks/usePendingGuard";
import { useItemFailures } from "../hooks/useItemFailures";
import {
  PrevalenceDisplayContext,
  usePrevalenceDisplayState,
} from "../hooks/usePrevalenceDisplay";
import { fleetPackages, fleetRpmPackages } from "./aggregate/fleetPackages";
import { packagesMissingRpm } from "./MissingRpmNotice";
import { usePackageRpmUploads, type RunRpmChange } from "./usePackageRpmUploads";
import { catalogSentence } from "../catalog/catalog";
import { useVariantAck, type UseVariantAckResult } from "../hooks/useVariantAck";
import { useAggregateDiff } from "../hooks/useAggregateDiff";
import { useFocusReturn } from "../hooks/useFocusReturn";
import { useAggregateFocusRecovery } from "../hooks/useAggregateFocusRecovery";
import { CURRENT_FLEET_ROW_SELECTOR, focusFirstShown } from "../hooks/useCurrentRow";
import { useGroups } from "../hooks/useGroups";
import { useNotCarriedReveal } from "../hooks/useNotCarriedReveal";
import { initialSectionFromHash, useSectionHistory } from "../hooks/useSectionHistory";
import { isModalOpen, useModalFocusFallback } from "../hooks/useModalFocusFallback";
import { AppShell } from "./AppShell";
import {
  MACHINE_STATE_ITEM_PREFIX,
  MachineStateGroup,
  machineStateItemId,
  revealMachineStateRow,
  rowIncluded,
  versionChoiceConfirmation,
} from "./MachineStateGroup";
import { WarnConfirmDialog } from "./WarnConfirmDialog";
import { leftUnchangedMessage, leftUnchangedRefusal } from "./MainContent";
import { OpFailureAlert, useOpFailure } from "./OpFailureAlert";
import { AutosaveAlert, AutosaveAnnouncer, useAutosaveAlert } from "./AutosaveAlert";
import { FleetAccounts } from "./aggregate/FleetAccounts";
import {
  AggregateSidebar,
  sidebarSectionIds,
} from "./aggregate/AggregateSidebar";
import { AggregateBanner, reviewCountText } from "./aggregate/AggregateBanner";
import { AggregateSectionContent, sectionRows } from "./aggregate/AggregateSection";
import type { KernelArgumentEdits } from "./aggregate/VariantView";
import { itemDisplayName } from "./aggregate/AggregateItemRow";
import { RepoBar } from "./RepoBar";
import {
  REPO_ROW_TESTID_PREFIX,
  hasRepoSwitch,
  inventoryRefusalText,
  repoFailure,
  type RepoFailure,
} from "./repoControl";
import { needsIncludeConfirmation } from "../api/disposition";
import { NotCarriedGroup } from "./NotCarriedGroup";
import { packageWarnConfirmation } from "./packageConfirmation";
import { SysctlPanel } from "./SysctlPanel";
import { TmpfilesOwnerNotice } from "./TmpfilesOwnerNotice";
import { RepoFileVersions, repoFileVersionsTestId } from "./aggregate/RepoFileVersions";
import { UnownedRepoFiles } from "./aggregate/UnownedRepoFiles";
import { VersionsDisclosure } from "./aggregate/VersionsDisclosure";
import { FcontextRuleList } from "./aggregate/FleetLists";
import { PackageList } from "./PackageList";
import { elementByTestId, findPackageRow } from "./packageRow";
import type { PackageListPackage } from "./PackageList";
import { rpmUploadKey, type PackageIdentity } from "../hooks/useRpmUpload";

/**
 * The stats `kind` the toolbar and the Export dialog look up, for the one
 * fleet section id that differs from it. The registry's `config` is its
 * own kind already.
 */
const STATS_KIND_OF_SECTION: Record<string, string> = {
  packages: "package",
};

/** The confirming button of a version chosen on an included `warn` row. */
const SELECT_VERSION_LABEL = "Use this version in image";

/** Shown in place of the failure while the view is refreshed again. */
export const REFRESHING_TEXT = "Refreshing the view.";

/** What the page says, before the reason, when the view could not be fetched again. */
export const REFRESH_FAILED_TEXT =
  "The fleet view could not be refreshed and may be out of date.";

/** Announced once a reset is done. */
const RESET_ANNOUNCEMENT = "The fleet is back to its defaults, with no review marks.";

/**
 * The failed refresh and its Retry. The text changes while a refresh runs,
 * so one that fails again is announced again, and Retry stays in place,
 * busy, with its focus. When a refresh works both leave, and a focus on
 * Retry goes to `focusTargetRef`: a layout cleanup runs before React
 * removes the button, while it still holds it.
 */
function RefreshFailure({
  error,
  isRefreshing,
  onRetry,
  focusTargetRef,
}: {
  error: string;
  isRefreshing: boolean;
  onRetry: () => void;
  focusTargetRef: React.RefObject<HTMLElement | null>;
}) {
  const buttonRef = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const button = buttonRef.current;
    return () => {
      if (button !== null && document.activeElement === button) {
        focusTargetRef.current?.focus();
      }
    };
  }, [focusTargetRef]);
  return (
    <div className="refetch-error" data-testid="refetch-error">
      {isRefreshing ? REFRESHING_TEXT : `${REFRESH_FAILED_TEXT} ${error}`}
      <Button
        ref={buttonRef}
        variant="link"
        isAriaDisabled={isRefreshing}
        aria-busy={isRefreshing}
        onClick={onRetry}
      >
        Retry
      </Button>
    </div>
  );
}

export interface AggregateAppProps {
  aggregate: AggregateHealthInfo;
  health: HealthResponse;
}

/**
 * The toolbar's review counter. A live region, so a change in the count is
 * announced; a refresh that leaves the text as it was says nothing.
 */
function ReviewCount({ ack }: { ack: UseVariantAckResult }) {
  if (ack.totalCount === 0) return null;
  return (
    <span
      className="aggregate-review-count"
      data-testid="review-count"
      role="status"
    >
      {reviewCountText(ack)}
    </span>
  );
}

/**
 * Build enriched searchable text for a single aggregate item.
 * For language_packages and unmanaged_files, appends section_metadata
 * fields so that searches like "flask" or "elf" match the right items.
 */
function itemSearchableText(
  sectionId: string,
  displayName: string,
  item: AggregateItem,
): string {
  if (sectionId === "language_packages" && item.section_metadata) {
    const meta = item.section_metadata as unknown as LanguagePackageMetadata;
    const packageNames = (meta.packages ?? []).map((p) => p.name).join(" ");
    return [
      displayName,
      meta.ecosystem,
      packageNames,
      meta.manifest_basis ?? "",
    ]
      .filter(Boolean)
      .join(" ");
  }
  if (sectionId === "unmanaged_files" && item.section_metadata) {
    const meta = item.section_metadata as unknown as UnmanagedFileMetadata;
    return [displayName, meta.file_type].filter(Boolean).join(" ");
  }
  return displayName;
}

/** Build ReferenceSection[] from aggregate sections for GlobalSearch indexing. */
export function buildAggregateSearchSections(
  sections: AggregateSection[],
): ReferenceSection[] {
  return sections.map((s) => ({
    id: s.id,
    display_name: s.display_name,
    items: sectionRows(s).map((item) => {
      const name = itemDisplayName(item.item_id);
      return {
        id: JSON.stringify(item.item_id),
        title: name,
        subtitle: null,
        detail: null,
        searchable_text: itemSearchableText(s.id, name, item),
      };
    }),
  }));
}

/**
 * The repo whose switch decides each path a repo owns: the first owner, by
 * section id, that has a switch, as the single-host row's link picks it
 * (`owningSwitch`). Joined on the server's `owns` spellings as given.
 */
function buildRepoOwners(repos: RepoGroupInfo[]): Map<string, string> {
  const owners = new Map<string, string>();
  const withSwitch = repos
    .filter(hasRepoSwitch)
    .sort((a, b) =>
      a.section_id < b.section_id ? -1 : a.section_id > b.section_id ? 1 : 0,
    );
  for (const repo of withSwitch) {
    for (const path of repo.owns) {
      if (!owners.has(path)) owners.set(path, repo.section_id);
    }
  }
  return owners;
}

/** The fleet section's heading: what takes focus when no row can. */
const SECTION_HEADING_TESTID = "aggregate-section-heading";

/**
 * Focus the current row of the fleet section's first list that shows one:
 * its first row, in a section just opened. A section with none, its rows
 * filtered out or in collapsed zones included, has its heading focused,
 * which names the section.
 */
function focusFleetSectionContent(): void {
  const content = document.querySelector<HTMLElement>(
    '[data-testid="aggregate-content"]',
  );
  if (!content) return;
  if (focusFirstShown(content.querySelectorAll<HTMLElement>(CURRENT_FLEET_ROW_SELECTOR))) {
    return;
  }
  content
    .querySelector<HTMLElement>(`[data-testid="${SECTION_HEADING_TESTID}"]`)
    ?.focus();
}

/** Build the correct RefinementOp for a aggregate item toggle. */
function buildToggleOp(
  itemId: ItemId,
  include: boolean,
  acknowledged: boolean,
): RefinementOp {
  return { op: "SetInclude", target: { item_id: itemId, include, acknowledged } };
}

export function AggregateApp({
  aggregate,
  health: _health,
}: AggregateAppProps) {
  const prevalenceDisplay = usePrevalenceDisplayState();
  const [view, setView] = useState<AggregateViewResponse | null>(null);
  // Every fetched view is shown through this. The server's generation only
  // grows, undo and redo included, so an older view never replaces a newer
  // one, in whatever order fetches answer.
  const publishView = useCallback((next: AggregateViewResponse) => {
    setView((prev) =>
      prev !== null && next.generation < prev.generation ? prev : next,
    );
  }, []);
  const [activeSection, setActiveSection] = useState(initialSectionFromHash);
  const [error, setError] = useState<string | null>(null);
  const [expandedItemId, setExpandedItemId] = useState<ItemId | null>(null);
  const [filterText, setFilterText] = useState("");
  /** The repo the package list is narrowed to from the repo bar, if any. */
  const [repoFilter, setRepoFilter] = useState<string | null>(null);
  const [pendingNavTarget, setPendingNavTarget] = useState<{
    sectionId: string;
    itemId: ItemId;
  } | null>(null);
  useEffect(() => {
    fetchAggregateView()
      .then(publishView)
      .catch((e) => setError(e.message));
  }, [publishView]);

  // A refused repo op is shown on its row, the way the single-host
  // Repositories section shows it; a `nothing to change:` means the view
  // was stale, so it is fetched again. A refused op on a row another
  // section decides is information about that row, never a failure.
  const [repoFailures, setRepoFailures] = useState<
    ReadonlyMap<string, RepoFailure>
  >(() => new Map());
  const [opNotice, setOpNotice] = useState<string | null>(null);
  const clearRepoFailure = useCallback((sectionId: string) => {
    setRepoFailures((prev) => {
      if (!prev.has(sectionId)) return prev;
      const next = new Map(prev);
      next.delete(sectionId);
      return next;
    });
  }, []);
  // A repo or group switch that includes leaves `warn` packages out and
  // lists them in its response, or, when they are all it would move, in
  // its `warn_rows_left_unchanged` refusal; say so, naming each, as the
  // single-host page does (spec § 9.1).
  const [toasts, setToasts] = useState<{ id: number; message: string }[]>(
    [],
  );
  const toastIdRef = useRef(0);
  const announceLeftUnchanged = useCallback((left: ItemId[]) => {
    const message = leftUnchangedMessage(left);
    if (message === null) return;
    const id = ++toastIdRef.current;
    setToasts((prev) => [...prev, { id, message }]);
  }, []);
  // The recorder of each kernel argument edit or discard in flight, by its
  // op: a refusal of one goes to its row's editor, with the draft it
  // refused, not to the page (kernel argument rows spec § 7, Fleet).
  const kernelEditRecorders = useRef(new Map<RefinementOp, (message: string) => void>());
  // A refused change with no row of its own to show it, shown above the
  // section. `error` is the load failure, rendered only while no view has
  // loaded, so it cannot carry this.
  const opFailure = useOpFailure();
  const reportOpFailure = opFailure.report;
  // The session file's save state from each view, and whether the
  // operator collapsed the failure on screen.
  const autosaveAlert = useAutosaveAlert();
  // The main content container: where focus goes when the save alert
  // leaves while its button has focus.
  const mainContentRef = useRef<HTMLDivElement>(null);
  // The mutation hook's view refresh, set once the hook below is called:
  // a refused repo op's recovery fetch goes through it, so a failure shows
  // as a failed refresh with Retry, as one after an applied op does.
  const refreshViewRef = useRef<() => Promise<unknown>>(async () => {});
  const handleMutationError = useCallback(
    (err: Error, op?: RefinementOp) => {
      const recordKernelEdit = op ? kernelEditRecorders.current.get(op) : undefined;
      if (recordKernelEdit) {
        recordKernelEdit(err.message);
        return;
      }
      const left = leftUnchangedRefusal(err);
      if (left !== null) {
        announceLeftUnchanged(left);
        return;
      }
      const inventory = inventoryRefusalText(err);
      if (inventory !== null) {
        setOpNotice(inventory);
        return;
      }
      if (op?.op === "SetInclude" && op.target.item_id.kind === "Repo") {
        const sectionId = op.target.item_id.key.path;
        const failure = repoFailure(err);
        setRepoFailures((prev) => new Map(prev).set(sectionId, failure));
        if (failure.kind === "nothing_to_change") void refreshViewRef.current();
        return;
      }
      reportOpFailure(err);
    },
    [announceLeftUnchanged, reportOpFailure],
  );
  const {
    mutate,
    excludeAll,
    changeRpms,
    undo: undoOp,
    redo: redoOp,
    reset: resetOp,
    isPending,
    refetchError,
    retry,
  } = useAggregateMutation(
    publishView,
    handleMutationError,
    announceLeftUnchanged,
  );
  useEffect(() => {
    refreshViewRef.current = retry;
  }, [retry]);
  // "Exclude all" requests in flight, by section id.
  const excludeAllGuard = usePendingGuard();
  // A kernel argument row's refused edit or discard, kept here so it
  // survives the row's editor unmounting, and the draft of each one in
  // flight, by argument name. An edit or discard an earlier failure
  // dropped from the queue keeps its draft with no message: nothing
  // refused it, but the operator's text is not lost.
  const kernelEditFailures = useItemFailures<{ message?: string; draft: string }>();
  const {
    begin: beginKernelEdit,
    clear: clearKernelEditFailure,
    clearAll: clearKernelEditFailures,
    retain: retainKernelEditFailures,
    end: endKernelEditFailures,
  } = kernelEditFailures;
  const [kernelSentDrafts, setKernelSentDrafts] = useState<ReadonlyMap<string, string>>(
    () => new Map(),
  );
  const setKernelSentDraft = useCallback((name: string, draft: string | undefined) => {
    setKernelSentDrafts((prev) => {
      const next = new Map(prev);
      if (draft === undefined) next.delete(name);
      else next.set(name, draft);
      return next;
    });
  }, []);
  // An Undo or Redo can replace any repo's or kernel argument's state, so
  // it ends every failure the rows show.
  const clearRowFailures = useCallback(() => {
    setRepoFailures(new Map());
    setOpNotice(null);
    clearKernelEditFailures();
  }, [clearKernelEditFailures]);
  const undo = useCallback(() => {
    clearRowFailures();
    undoOp();
  }, [undoOp, clearRowFailures]);
  const redo = useCallback(() => {
    clearRowFailures();
    redoOp();
  }, [redoOp, clearRowFailures]);
  // A kernel argument's failure ends when its row leaves the view, and
  // when a view confirms another selection for it: the refused draft and
  // its refusal described the value that was selected before (spec § 7,
  // the draft is reset whenever the selection's hash changes).
  const kernelSelections = useRef(new Map<string, string>());
  useEffect(() => {
    const tuning = view?.sections.find((s) => s.id === "system_tuning");
    const selections = new Map(
      (tuning ? sectionRows(tuning) : []).flatMap((row) =>
        row.item_id.kind === "KernelArgument"
          ? [[row.item_id.key.name, row.variants?.selected ?? ""] as const]
          : [],
      ),
    );
    const previous = kernelSelections.current;
    kernelSelections.current = selections;
    retainKernelEditFailures(new Set(selections.keys()));
    endKernelEditFailures(
      [...selections].flatMap(([name, hash]) =>
        previous.has(name) && previous.get(name) !== hash ? [name] : [],
      ),
    );
  }, [view, retainKernelEditFailures, endKernelEditFailures]);

  const ack = useVariantAck(
    aggregate.label,
    aggregate.merged_at,
    view?.summary.actionable_variant_items,
  );
  // Reset clears the server's steps, then this browser's marks. With marks
  // alone there is nothing for the server to undo, unless the view on
  // screen could not be refreshed and may not show a step.
  const [announcement, announce] = useLiveAnnouncement();
  const { clearMarks } = ack;
  const hasSteps =
    view !== null && (view.can_undo || view.can_redo || refetchError !== null);
  const handleReset = useCallback(async () => {
    if (hasSteps && (await resetOp()) !== "applied") return;
    clearRowFailures();
    clearMarks();
    announce(RESET_ANNOUNCEMENT);
  }, [hasSteps, resetOp, clearRowFailures, clearMarks, announce]);
  const diffHook = useAggregateDiff();
  // The sidebar's registry (spec § 9.3 item 3). Until it loads, or if it
  // fails, the sidebar lists the sent sections in the server's order.
  const groups = useGroups();

  // Restore focus to the last-focused aggregate item after view updates,
  // or to the section heading when no row is left to take it
  useAggregateFocusRecovery(view?.generation ?? null, focusFleetSectionContent);

  // Portal flow: when pendingNavTarget is set (by banner or search),
  // switch the active section. AggregateSectionContent handles the rest:
  // force-expand the zone, auto-expand variants, scroll, highlight, focus.
  useEffect(() => {
    if (!pendingNavTarget) return;
    setActiveSection(pendingNavTarget.sectionId);
  }, [pendingNavTarget]);

  const handleNavTargetConsumed = useCallback(() => {
    setPendingNavTarget(null);
  }, []);

  // Section navigation by the user (sidebar, number keys, a search result
  // with no item) supersedes any portal target still waiting to be revealed.
  // Without this, leaving the section before its reveal ran left the target
  // pending, and the next visit to that section revealed it.
  const handleSelectSection = useCallback((sectionId: string) => {
    setPendingNavTarget(null);
    setActiveSection(sectionId);
  }, []);

  // Back and Forward move between visited sections, handled as a sidebar
  // click is. The fleet's sections are the ones its view sends.
  const knownSections = useMemo(
    () => (view ? view.sections.map((s) => s.id) : null),
    [view?.sections],
  );
  const sectionNames = useMemo(
    () => new Map((view?.sections ?? []).map((s) => [s.id, s.display_name] as const)),
    [view?.sections],
  );
  useSectionHistory(activeSection, handleSelectSection, knownSections);

  const notCarriedReveal = useNotCarriedReveal(handleSelectSection);

  // Track shell's filterClearCounter to reset filterText when
  // GlobalSearch navigation clears the section search.
  const filterClearRef = useRef(0);

  // A GlobalSearch pick of a machine-state row: its section opens with the
  // block expanded, and the row is scrolled to and focused. Each reveal is
  // consumed once the row has focus, so picking the same row again, after
  // the block was collapsed, is a new reveal.
  const [machineStateReveal, setMachineStateReveal] = useState<
    string | undefined
  >(undefined);
  // Read by the section-change focus below, which must not move focus to
  // the section's first row while a machine-state row is being revealed.
  const machineStateRevealRef = useRef<string | undefined>(undefined);
  machineStateRevealRef.current = machineStateReveal;

  // Clear section filter and close variant view when switching sections,
  // then move focus to the first reviewable item in the new section. While
  // a dialog is open focus stays in it; when it closes, the section takes
  // focus if it has nowhere to return to.
  useEffect(() => {
    setFilterText("");
    // A link that brought the page here has just opened its row's versions,
    // which stay open; any other row's close.
    const linkedTo = JSON.stringify(pendingNavTarget?.itemId ?? null);
    setExpandedItemId((prev) => (JSON.stringify(prev) === linkedTo ? prev : null));
    // Defer focus to next frame so the section content has rendered.
    const timer = setTimeout(() => {
      if (machineStateRevealRef.current !== undefined) return;
      if (isModalOpen()) return;
      focusFleetSectionContent();
    }, 0);
    return () => clearTimeout(timer);
  }, [activeSection]);
  useModalFocusFallback(focusFleetSectionContent);

  // A row's toggle is held from its request until the view after it
  // arrives (or the request fails): a second activation against the same
  // stale disposition sends nothing (spec § 9.3 item 2).
  const { pendingKeys, runGuarded } = usePendingGuard();
  const handleToggle = useCallback(
    (itemId: ItemId, include: boolean, acknowledged: boolean) => {
      runGuarded(JSON.stringify(itemId), () =>
        mutate(buildToggleOp(itemId, include, acknowledged)),
      );
    },
    [mutate, runGuarded],
  );

  const handleExpandVariant = useCallback((itemId: ItemId) => {
    setExpandedItemId((prev) =>
      prev && JSON.stringify(prev) === JSON.stringify(itemId) ? null : itemId,
    );
  }, []);

  const handleForceExpandVariant = useCallback((itemId: ItemId) => {
    setExpandedItemId(itemId);
  }, []);

  // A selection is held as a toggle is, under the row's key: until the
  // view after it arrives, a second choice against the stale selection,
  // or a toggle of the same row, sends nothing.
  // `acknowledged` is true only from a confirmation (spec § 9.1).
  const handleSelectVariant = useCallback(
    (itemId: ItemId, hash: string, acknowledged = false) => {
      runGuarded(JSON.stringify(itemId), () =>
        mutate({
          op: "SelectVariant",
          target: { item_id: itemId, target: hash, acknowledged },
        }),
      );
    },
    [mutate, runGuarded],
  );

  // A kernel argument's edit or discard is held under the row's key, as
  // its toggle and selection are, and answers whether the server applied
  // it, so the editor closes or keeps the draft it refused or never sent.
  const sendKernelValueOp = useCallback(
    (itemId: ItemId, op: RefinementOp, draft: string): Promise<boolean> => {
      if (itemId.kind !== "KernelArgument") return Promise.resolve(false);
      const name = itemId.key.name;
      return new Promise<boolean>((resolve) => {
        let sent = false;
        runGuarded(JSON.stringify(itemId), () => {
          sent = true;
          const record = beginKernelEdit(name);
          kernelEditRecorders.current.set(op, (message) => record({ message, draft }));
          setKernelSentDraft(name, draft);
          return mutate(op)
            .then((outcome) => {
              if (outcome === "dropped") record({ draft });
              resolve(outcome === "applied");
            })
            .finally(() => {
              kernelEditRecorders.current.delete(op);
              setKernelSentDraft(name, undefined);
            });
        });
        if (!sent) resolve(false);
      });
    },
    [runGuarded, beginKernelEdit, setKernelSentDraft, mutate],
  );
  const kernelArgumentEdits = useMemo<KernelArgumentEdits>(
    () => ({
      failure: (name) => kernelEditFailures.failures.get(name)?.message,
      keptDraft: (name) =>
        kernelSentDrafts.get(name) ?? kernelEditFailures.failures.get(name)?.draft,
      apply: (itemId, content) =>
        sendKernelValueOp(
          itemId,
          { op: "EditVariant", target: { item_id: itemId, content, based_on: null } },
          content,
        ),
      discard: (itemId, hash, draft) =>
        sendKernelValueOp(
          itemId,
          { op: "DiscardVariant", target: { item_id: itemId, variant: hash } },
          draft,
        ),
      dismiss: clearKernelEditFailure,
    }),
    [kernelEditFailures.failures, kernelSentDrafts, sendKernelValueOp, clearKernelEditFailure],
  );

  // A machine-state row's include goes through the same guarded op as any
  // fleet toggle, keyed by its `item_id`; the block's control sends the
  // acknowledgement only from its confirmation.
  const handleMachineStateInclude = useCallback(
    (row: MachineStateRowDto, include: boolean, acknowledged: boolean) => {
      if (row.item_id === undefined) return;
      handleToggle(row.item_id, include, acknowledged);
    },
    [handleToggle],
  );
  // A version chosen on an included `warn` row changes what the image
  // ships, so it waits on the row's confirmation and then carries the
  // acknowledgement; on an excluded row it ships nothing and is sent as
  // is (spec § 9.1).
  const [selectionToConfirm, setSelectionToConfirm] = useState<{
    row: MachineStateRowDto;
    hash: string;
  } | null>(null);
  const handleMachineStateSelect = useCallback(
    (row: MachineStateRowDto, hash: string) => {
      if (row.item_id === undefined) return;
      if (row.override === "warn" && rowIncluded(row)) {
        if (pendingKeys.has(JSON.stringify(row.item_id))) return;
        setSelectionToConfirm({ row, hash });
        return;
      }
      handleSelectVariant(row.item_id, hash);
    },
    [handleSelectVariant, pendingKeys],
  );
  // The machine-state rows whose request is in flight, by the block's keys.
  const machineStatePending: ReadonlySet<string> = useMemo(
    () =>
      new Set(
        (view?.machine_state ?? [])
          .filter(
            (row) =>
              row.item_id !== undefined &&
              pendingKeys.has(JSON.stringify(row.item_id)),
          )
          .map((row) => machineStateItemId(row.path)),
      ),
    [view, pendingKeys],
  );

  // The machine-state and repo files have no fleet row: the banner's link
  // opens the one's block and focuses its row, and focuses the other's
  // versions under its repo.
  const [repoFileReveal, setRepoFileReveal] = useState<string | undefined>(undefined);
  const handleBannerNavigate = useCallback(
    (sectionId: string, itemId: ItemId) => {
      setFilterText("");
      if (itemId.kind === "RepoFile") {
        setRepoFileReveal(itemId.key.path);
        handleSelectSection(sectionId);
        return;
      }
      if (itemId.kind === "Config") {
        const path = itemId.key.path;
        if (view?.machine_state.some((row) => row.path === path)) {
          setMachineStateReveal(machineStateItemId(path));
          handleSelectSection(sectionId);
          return;
        }
      }
      setPendingNavTarget({ sectionId, itemId });
    },
    [handleSelectSection, view],
  );
  // Declared after the section-change focus, so its focus stands.
  useEffect(() => {
    if (repoFileReveal === undefined || activeSection !== "packages") return;
    const timer = setTimeout(() => {
      setRepoFileReveal(undefined);
      const versions = elementByTestId(repoFileVersionsTestId(repoFileReveal));
      versions?.scrollIntoView({ behavior: "smooth", block: "nearest" });
      versions?.querySelector("button")?.focus();
    }, 0);
    return () => clearTimeout(timer);
  }, [repoFileReveal, activeSection]);

  // Scroll to and focus the revealed machine-state row, then consume the
  // reveal. Declared after the section-change focus above, so on a section
  // change this timer runs after that one, which leaves focus alone while
  // a reveal is pending. The block expands in the render that set the
  // reveal, so the row is in the document by now.
  useEffect(() => {
    if (machineStateReveal === undefined) return;
    const timer = setTimeout(() => {
      if (revealMachineStateRow(machineStateReveal)) {
        setMachineStateReveal(undefined);
      }
    }, 0);
    return () => clearTimeout(timer);
  }, [machineStateReveal, activeSection, view]);

  // A GlobalSearch pick of a package: its row in the package list or under
  // its excluded repo, never its row under Not carried when it has both, as
  // on a single host. Consumed whether or not the row is there, so a later
  // view cannot take focus for it.
  const [packageReveal, setPackageReveal] = useState<string | undefined>(undefined);
  // Declared after the section-change focus, as the reveal above is.
  useEffect(() => {
    if (packageReveal === undefined || activeSection !== "packages") return;
    const timer = setTimeout(() => {
      setPackageReveal(undefined);
      const found = findPackageRow(packageReveal);
      if (!found) return;
      const { row, focusTarget } = found;
      row.scrollIntoView({ behavior: "smooth", block: "nearest" });
      row.classList.add("inspectah-highlight");
      focusTarget.focus();
      setTimeout(() => row.classList.remove("inspectah-highlight"), 1500);
    }, 0);
    return () => clearTimeout(timer);
  }, [packageReveal, activeSection]);

  const handleSearchNavigate = useCallback(
    (sectionId: string, itemId: string) => {
      setFilterText(""); // clear any active section filter
      if (itemId.startsWith(MACHINE_STATE_ITEM_PREFIX)) {
        setMachineStateReveal(itemId);
        handleSelectSection(sectionId);
        return;
      }
      // itemId was serialized via JSON.stringify in buildAggregateSearchSections
      try {
        const parsed = JSON.parse(itemId) as ItemId;
        if (parsed.kind === "Package") {
          // The row must be on the page, so the repo filter goes.
          setRepoFilter(null);
          setPackageReveal(itemDisplayName(parsed));
          handleSelectSection(sectionId);
          return;
        }
        setPendingNavTarget({ sectionId, itemId: parsed });
      } catch {
        // Fallback: just navigate to the section
        handleSelectSection(sectionId);
      }
    },
    [handleSelectSection],
  );
  const handleReviewPackage = useCallback(
    ({ name, arch }: PackageIdentity) => {
      const itemId: ItemId = { kind: "Package", key: { name, arch } };
      handleSearchNavigate("packages", JSON.stringify(itemId));
    },
    [handleSearchNavigate],
  );

  // A repo-owned Configuration row's link: open Packages and focus the
  // repo's switch under Repositories, or its row when it has none.
  // The repo files whose hosts hold more than one version, by path: each
  // is chosen in the detail of the repos that own it (spec § 9.2).
  const repoFiles = useMemo(
    () => new Map((view?.repo_files ?? []).map((f) => [f.item_id.key.path, f] as const)),
    [view],
  );
  // A repo file no repo's switch owns, such as the distro's default file,
  // still offers its versions, under Repositories on its own.
  const unownedRepoFiles = useMemo(() => {
    const owned = new Set((view?.repo_groups ?? []).flatMap((r) => r.owns));
    return (view?.repo_files ?? []).filter((f) => !owned.has(f.item_id.key.path));
  }, [view]);
  const repoOwners = useMemo(
    () => buildRepoOwners(view?.repo_groups ?? []),
    [view],
  );
  const [repoReveal, setRepoReveal] = useState<string | undefined>(undefined);
  const handleNavigateToRepo = useCallback(
    (sectionId: string) => {
      setRepoReveal(sectionId);
      handleSelectSection("packages");
    },
    [handleSelectSection],
  );
  // Declared after the section-change focus, so on a section change this
  // timer runs after that one and its focus stands.
  useEffect(() => {
    if (repoReveal === undefined || activeSection !== "packages") return;
    const timer = setTimeout(() => {
      const row = elementByTestId(`${REPO_ROW_TESTID_PREFIX}${repoReveal}`);
      if (!row) return;
      setRepoReveal(undefined);
      row.scrollIntoView({ behavior: "smooth", block: "nearest" });
      (row.querySelector<HTMLElement>("input[role='switch']") ?? row).focus();
    }, 0);
    return () => clearTimeout(timer);
  }, [repoReveal, activeSection, view]);

  // --- Dismissed conflict state (bridges PackageList → RepoBar) ---
  const [dismissedCount, setDismissedCount] = useState(0);
  const [restoreDismissed, setRestoreDismissed] = useState(false);

  const handleRestoreDismissed = useCallback(() => {
    setRestoreDismissed(true);
    // Reset the flag after PackageList consumes it
    Promise.resolve().then(() => setRestoreDismissed(false));
  }, []);

  // --- Package / repo toggle handlers for unified PackageList ---

  // Convert AggregateItem[] from the packages section to PackageListPackage[]
  const aggregatePackages: PackageListPackage[] = useMemo(
    () => (view ? fleetPackages(view) : []),
    [view],
  );
  // A package's row in the view. Two name and arch pairs can join to one
  // `name.arch`, so the pair finds it, never the joined name.
  const packageItemId = useCallback(
    ({ name, arch }: PackageIdentity): ItemId | undefined => {
      const section = view?.sections.find((s) => s.id === "packages");
      return (section ? sectionRows(section) : [])
        .map((item) => item.item_id)
        .find((id) => id.kind === "Package" && id.key.name === name && id.key.arch === arch);
    },
    [view],
  );

  // Uploads and removals run in the change queue, which refreshes the view
  // after each, so none overlaps another change.
  const rpmPackages = useMemo(() => (view ? fleetRpmPackages(view) : undefined), [view]);
  const runRpmChange: RunRpmChange = useCallback(
    (send) => changeRpms(() => send(() => {})),
    [changeRpms],
  );
  const rpmUploads = usePackageRpmUploads({
    packages: rpmPackages,
    runChange: runRpmChange,
    note: catalogSentence({ kind: "rpm_upload_serves_fleet" }),
    onBatchDone: (files) => announce(files === 1 ? "1 RPM uploaded" : `${files} RPMs uploaded`),
  });
  const { rowStates: rpmRowStates, removeUpload } = rpmUploads;
  // Held under the row's key, so its switch waits for the removal. The
  // button goes with the upload, and its focus to the row, also when the
  // refresh after it fails and no new view moves it.
  // A removal takes its button away: its row, or an excluded row's switch
  // once that is enabled again, gets the focus.
  const [removedUpload, setRemovedUpload] = useState({ itemKey: "", nameArch: "" });
  const removalSent = useFocusReturn(pendingKeys.has(removedUpload.itemKey), () =>
    findPackageRow(removedUpload.nameArch)?.focusTarget.focus(),
  );
  const handleRemoveRpmUpload = useCallback(
    (pkg: PackageIdentity) => {
      const itemId = packageItemId(pkg);
      if (!itemId) return;
      const itemKey = JSON.stringify(itemId);
      const nameArch = `${pkg.name}.${pkg.arch}`;
      runGuarded(itemKey, () => {
        setRemovedUpload({ itemKey, nameArch });
        removalSent();
        return removeUpload(pkg).then(
          () => announce(`RPM removed for ${nameArch}`),
          reportOpFailure,
        );
      });
    },
    [packageItemId, runGuarded, removalSent, removeUpload, announce, reportOpFailure],
  );
  const missingRpm = useMemo(
    () => packagesMissingRpm(aggregatePackages, rpmRowStates, view?.repo_groups ?? []),
    [aggregatePackages, rpmRowStates, view],
  );

  // The packages whose toggle is in flight, by `packagePendingKey` (the
  // name and arch pair), for the list and the Not carried group, which can
  // hold a package the list does not show.
  const pendingPackages: ReadonlySet<string> = useMemo(() => {
    const pkgSection = view?.sections.find((s) => s.id === "packages");
    const keys = new Set<string>();
    for (const item of [
      ...(pkgSection ? sectionRows(pkgSection) : []),
      ...(view?.not_carried_packages ?? []),
    ]) {
      if (item.item_id.kind !== "Package") continue;
      if (!pendingKeys.has(JSON.stringify(item.item_id))) continue;
      keys.add(rpmUploadKey(item.item_id.key));
    }
    return keys;
  }, [view, pendingKeys]);

  // Package toggle for unified PackageList.
  const handleAggregatePackageToggle = useCallback(
    (
      _nameArch: string,
      include: boolean,
      acknowledged: boolean,
      identity?: PackageIdentity,
    ) => {
      const itemId = identity && packageItemId(identity);
      if (itemId) handleToggle(itemId, include, acknowledged);
    },
    [packageItemId, handleToggle],
  );

  // An include from the Not carried group. A package with no repo source
  // is at `warn`, so it waits on a confirmation, as on a single host.
  const [notCarriedToConfirm, setNotCarriedToConfirm] =
    useState<NotCarriedRow | null>(null);
  const handleNotCarriedInclude = useCallback(
    (row: NotCarriedRow) => {
      const { name, arch } = row.item_id.key;
      const listed = aggregatePackages.find(
        (p) => p.identity?.name === name && p.identity.arch === arch,
      );
      if (listed && needsIncludeConfirmation(listed.disposition)) {
        setNotCarriedToConfirm(row);
      } else {
        handleToggle(row.item_id, true, false);
      }
    },
    [aggregatePackages, handleToggle],
  );

  // Repo toggle for unified RepoBar
  const handleAggregateRepoToggle = useCallback(
    (sectionId: string, include: boolean) => {
      if (!view) return;
      const repo = view.repo_groups.find((r) => r.section_id === sectionId);
      if (!repo) return;
      clearRepoFailure(sectionId);
      mutate({
        op: "SetInclude",
        target: {
          item_id: { kind: "Repo", key: { path: sectionId } },
          include,
        },
      });
    },
    [view, mutate, clearRepoFailure],
  );

  // The status region for save announcements stays the same node through
  // the loading, error and loaded layouts: each returns it second, after
  // its own layout. The first view records its save state before the
  // loaded layout mounts, and a region mounted already holding text is
  // not reliably announced (autosave spec § 3).
  const announcer = (
    <AutosaveAnnouncer announcement={autosaveAlert.announcement} />
  );

  // Loading state
  if (!view && !error) {
    return (
      <>
        <Page className="inspectah-page" data-testid="aggregate-app">
          <PageSection>
            <EmptyState titleText="Loading aggregate view..." headingLevel="h2">
              <Spinner size="xl" />
            </EmptyState>
          </PageSection>
        </Page>
        {announcer}
      </>
    );
  }

  // Error state (no data at all)
  if (error && !view) {
    return (
      <>
        <Page className="inspectah-page" data-testid="aggregate-app">
          <PageSection>
            <EmptyState
              titleText="Failed to load aggregate view"
              headingLevel="h2"
            >
              <EmptyStateBody>
                {error}
                <br />
                <Button
                  variant="link"
                  onClick={() => {
                    setError(null);
                    fetchAggregateView()
                      .then(publishView)
                      .catch((e) => setError(e.message));
                  }}
                >
                  Retry
                </Button>
              </EmptyStateBody>
            </EmptyState>
          </PageSection>
        </Page>
        {announcer}
      </>
    );
  }

  // view is guaranteed non-null past this point
  const aggregateView = view!;

  const activeAggregateSection = aggregateView.sections.find(
    (s) => s.id === activeSection,
  );

  const searchContextSections = buildAggregateSearchSections(
    aggregateView.sections,
  );

  // Every count is the server's, built with core's `bucket` per section
  // (spec § 9.3 item 1). The toolbar and the Export dialog find the
  // package and config sections by `kind`, so those two take the
  // single-host kinds; every section is passed so the dialog's
  // informational sum covers the whole fleet.
  const aggregateStats: RefineStats = {
    sections: Object.entries(aggregateView.stats).map(([id, counts]) => ({
      kind: STATS_KIND_OF_SECTION[id] ?? id,
      ...counts,
    })),
    needs_review_count: ack.totalCount - ack.reviewedCount,
    ops_applied: 0,
    can_undo: aggregateView.can_undo,
    can_redo: aggregateView.can_redo,
  };

  // The fleet's rows, as the server counts them per section.
  const totalItems = Object.values(aggregateView.stats).reduce(
    (sum, counts) => sum + counts.total,
    0,
  );

  const loaded = (
    <PrevalenceDisplayContext.Provider value={prevalenceDisplay}>
      <div data-testid="aggregate-app">
        <AppShell
          sidebar={null}
          containerfilePreview={aggregateView.containerfile_preview}
          stats={aggregateStats}
          generation={aggregateView.generation}
          sessionIsSensitive={aggregateView.session_is_sensitive}
          onUndo={undo}
          onRedo={redo}
          onReset={handleReset}
          onExportComplete={() => retry()}
          isPending={isPending}
          activeSection={activeSection}
          onNavigateSection={handleSelectSection}
          searchPackageItems={[]}
          searchConfigItems={[]}
          searchContextSections={searchContextSections}
          onSearchNavigate={handleSearchNavigate}
          focusSectionContent={focusFleetSectionContent}
          machineStateRows={aggregateView.machine_state}
          machineStateSteps={aggregateView.machine_state_steps}
          machineStateNotices={aggregateView.machine_state_notices}
          notCarriedPackages={aggregateView.not_carried_packages}
          notCarriedNotice={aggregateView.not_carried_notice}
          onReviewNotCarried={notCarriedReveal.review}
          packagesMissingRpm={missingRpm}
          onReviewPackage={handleReviewPackage}
          unmatchedUploadCount={rpmUploads.unmatchedCount}
          toolbarExtra={
            <>
              <ReviewCount ack={ack} />
              {rpmUploads.toolbarButton}
            </>
          }
          aggregateSummary={{
            hostCount: aggregate.host_count,
            hostnames: aggregate.hostnames,
            totalItems,
            canReset: hasSteps || ack.hasMarks,
          }}
          isAggregateMode
          sectionIds={sidebarSectionIds(groups.data, aggregateView.sections)}
        >
          {({
            sectionSearchOpen,
            onSectionSearchClose,
            filterClearCounter,
            searchSlot,
          }) => {
            // Sync filterText reset with shell's filterClearCounter
            if (filterClearCounter !== filterClearRef.current) {
              filterClearRef.current = filterClearCounter;
              // Schedule state update outside render via microtask
              Promise.resolve().then(() => setFilterText(""));
            }

            return (
              <>
                <div className="inspectah-layout__sidebar">
                  <AggregateSidebar
                    sections={aggregateView.sections}
                    stats={aggregateView.stats}
                    groups={groups.data}
                    activeSection={activeSection}
                    onSelect={handleSelectSection}
                    searchSlot={searchSlot}
                    excludeTargets={aggregateView.batch_exclude_targets}
                    onExcludeAll={excludeAll}
                    excludeAllGuard={excludeAllGuard}
                  />
                </div>
                <div
                  className="inspectah-layout__main aggregate-content"
                  data-testid="aggregate-content"
                  ref={mainContentRef}
                  tabIndex={-1}
                >
                  <AutosaveAlert
                    alert={autosaveAlert}
                    focusTargetRef={mainContentRef}
                  />
                  {/* The section's name for screen readers, and focus's
                      landing when no row can take it. Visually hidden; the
                      content area shows the focus (aggregate.css). */}
                  <h2
                    className="inspectah-sr-only aggregate-section-heading"
                    tabIndex={-1}
                    data-testid={SECTION_HEADING_TESTID}
                  >
                    {activeAggregateSection?.display_name ?? activeSection}
                  </h2>
                  <AggregateBanner
                    summary={aggregateView.summary}
                    ackState={ack}
                    onNavigate={handleBannerNavigate}
                    activeSection={activeSection}
                    sectionNames={sectionNames}
                  />
                  {sectionSearchOpen && (
                    <div
                      className="aggregate-section-search"
                      data-testid="aggregate-section-search"
                    >
                      <input
                        type="text"
                        placeholder="Filter items..."
                        autoFocus
                        value={filterText}
                        onChange={(e) => setFilterText(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Escape") {
                            setFilterText("");
                            onSectionSearchClose();
                          }
                        }}
                        aria-label="Filter section items"
                      />
                    </div>
                  )}
                  <OpFailureAlert
                    failure={opFailure.failure}
                    onDismiss={opFailure.dismiss}
                  />
                  {/* A polite live region kept in the page, so a failed
                      refresh that lands later is announced. */}
                  <div aria-live="polite" data-testid="refetch-error-region">
                    {refetchError !== null && (
                      <RefreshFailure
                        error={refetchError}
                        isRefreshing={isPending}
                        onRetry={() => void retry()}
                        focusTargetRef={mainContentRef}
                      />
                    )}
                  </div>
                  {opNotice && (
                    <Alert
                      variant="info"
                      isInline
                      isPlain
                      title={opNotice}
                      data-testid="aggregate-op-notice"
                      actionClose={
                        <AlertActionCloseButton
                          aria-label="Dismiss the message"
                          onClose={() => setOpNotice(null)}
                        />
                      }
                    />
                  )}
                  {activeSection === "packages" ? (
                    <>
                      <RepoBar
                        repos={aggregateView.repo_groups}
                        renderRepoDetail={(repo) =>
                          repo.owns
                            .map((path) => repoFiles.get(path))
                            .filter((file) => file !== undefined)
                            .map((file) => (
                              <RepoFileVersions
                                key={file.item_id.key.path}
                                file={file}
                                ack={ack}
                                onSelectVariant={handleSelectVariant}
                                pending={pendingKeys.has(JSON.stringify(file.item_id))}
                              />
                            ))
                        }
                        unownedDetail={
                          unownedRepoFiles.length > 0 && (
                            <UnownedRepoFiles
                              files={unownedRepoFiles}
                              ack={ack}
                              onSelectVariant={handleSelectVariant}
                              pendingKeys={pendingKeys}
                            />
                          )
                        }
                        onToggle={handleAggregateRepoToggle}
                        failures={repoFailures}
                        onDismissFailure={clearRepoFailure}
                        conflictCount={aggregateView.repo_conflict_count}
                        dismissedCount={dismissedCount}
                        onRestoreDismissed={handleRestoreDismissed}
                        repoFilter={repoFilter}
                        onRepoFilterChange={setRepoFilter}
                      />
                      <PackageList
                        mode="aggregate"
                        repoFilter={repoFilter}
                        onClearRepoFilter={() => setRepoFilter(null)}
                        revealPackage={packageReveal}
                        searchQuery={filterText}
                        packages={aggregatePackages}
                        rpmRowStates={rpmRowStates}
                        onUploadClick={rpmUploads.onUploadClick}
                        onRemoveRpmUpload={handleRemoveRpmUpload}
                        repoGroups={aggregateView.repo_groups}
                        onToggle={handleAggregatePackageToggle}
                        pendingKeys={pendingPackages}
                        onRepoToggle={handleAggregateRepoToggle}
                        onDismissedCountChange={setDismissedCount}
                        onRestoreDismissed={restoreDismissed}
                      />
                      <NotCarriedGroup
                        rows={aggregateView.not_carried_packages}
                        onInclude={handleNotCarriedInclude}
                        pendingKeys={pendingPackages}
                        reveal={notCarriedReveal.reveal}
                        onRevealed={notCarriedReveal.onRevealed}
                      />
                      {notCarriedToConfirm !== null && (
                        <WarnConfirmDialog
                          {...packageWarnConfirmation(
                            itemDisplayName(notCarriedToConfirm.item_id),
                          )}
                          confirmLabel="Include in image"
                          restoreFocus
                          onConfirm={() => {
                            setNotCarriedToConfirm(null);
                            handleToggle(notCarriedToConfirm.item_id, true, true);
                          }}
                          onCancel={() => setNotCarriedToConfirm(null)}
                        />
                      )}
                    </>
                  ) : (
                    <>
                    {activeSection === "config" && (
                      <TmpfilesOwnerNotice
                        rows={aggregateView.tmpfiles_missing_owners}
                      />
                    )}
                    <AggregateSectionContent
                      section={activeAggregateSection}
                      filterText={filterText}
                      onToggle={handleToggle}
                      pendingKeys={pendingKeys}
                      ack={ack}
                      onExpandVariant={handleExpandVariant}
                      onForceExpandVariant={handleForceExpandVariant}
                      pendingNavTarget={pendingNavTarget}
                      onNavTargetConsumed={handleNavTargetConsumed}
                      expandedItemId={expandedItemId}
                      onSelectVariant={handleSelectVariant}
                      diffHook={diffHook}
                      repoOwners={repoOwners}
                      onNavigateToRepo={handleNavigateToRepo}
                      kernelArgumentEdits={kernelArgumentEdits}
                    />
                    {activeSection === "system_tuning" && (
                      <SysctlPanel sysctl={aggregateView.sysctl} />
                    )}
                    {activeSection === "selinux" && (
                      <FcontextRuleList
                        rows={aggregateView.fcontext_rules}
                        onToggle={handleToggle}
                        pendingKeys={pendingKeys}
                      />
                    )}
                    {activeSection === "config" && (
                      // A row whose hosts hold more than one version offers
                      // them; a choice on an included `warn` row waits on
                      // the row's confirmation.
                      <MachineStateGroup
                        rows={aggregateView.machine_state}
                        stepCount={aggregateView.machine_state_steps.length}
                        defaultCertificateLeftOut={aggregateView.default_certificate_left_out}
                        filterText={filterText}
                        onSetInclude={handleMachineStateInclude}
                        pendingKeys={machineStatePending}
                        revealItemId={machineStateReveal}
                        renderRowDetail={(row) =>
                          row.variants !== undefined &&
                          row.item_id !== undefined && (
                            <VersionsDisclosure
                              itemId={row.item_id}
                              variants={row.variants}
                              path={row.path}
                              ack={ack}
                              onSelectVariant={(_itemId, hash) =>
                                handleMachineStateSelect(row, hash)
                              }
                              pending={pendingKeys.has(JSON.stringify(row.item_id))}
                              testId={`machine-state-versions-${row.path}`}
                            />
                          )
                        }
                      />
                    )}
                    {activeSection === "users_groups" && (
                      <FleetAccounts accounts={aggregateView.users_groups} />
                    )}
                    {selectionToConfirm !== null && (
                      <WarnConfirmDialog
                        {...versionChoiceConfirmation(
                          selectionToConfirm.row,
                          selectionToConfirm.hash,
                        )}
                        confirmLabel={SELECT_VERSION_LABEL}
                        restoreFocus
                        onConfirm={() => {
                          const { row, hash } = selectionToConfirm;
                          setSelectionToConfirm(null);
                          if (row.item_id !== undefined) {
                            handleSelectVariant(row.item_id, hash, true);
                          }
                        }}
                        onCancel={() => setSelectionToConfirm(null)}
                      />
                    )}
                    </>
                  )}
                </div>
              </>
            );
          }}
        </AppShell>
        <div className="inspectah-sr-only" role="status" data-testid="page-announcement">
          <span key={announcement.id}>{announcement.text}</span>
        </div>
        {rpmUploads.dialogs}
        {toasts.length > 0 && (
          <AlertGroup isToast isLiveRegion data-testid="aggregate-toasts">
            {toasts.map((toast) => (
              <Alert
                key={toast.id}
                variant="info"
                title={toast.message}
                actionClose={
                  <AlertActionCloseButton
                    onClose={() =>
                      setToasts((prev) => prev.filter((t) => t.id !== toast.id))
                    }
                  />
                }
              />
            ))}
          </AlertGroup>
        )}
      </div>
    </PrevalenceDisplayContext.Provider>
  );

  return (
    <>
      {loaded}
      {announcer}
    </>
  );
}
