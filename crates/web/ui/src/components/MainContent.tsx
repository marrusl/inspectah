import { useState, useMemo, useCallback, useEffect, useRef } from "react";
import type { ReactNode } from "react";
import {
  Skeleton,
  EmptyState,
  EmptyStateBody,
  Button,
  Alert,
  AlertGroup,
  AlertActionCloseButton,
  AlertVariant,
  ExpandableSection,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
} from "@patternfly/react-core";
import type {
  ViewResponse,
  KernelArgumentDto,
  RefinedConfig,
  RefinementOp,
  ReferenceSection,
  NotCarriedRow,
  ContextItem,
  DeclinedGeneratedView,
  DeclinedView,
  Disposition,
  ItemId,
  ItemIdPackage,
  MachineStateRowDto,
} from "../api/types";
import { ApiError } from "../api/types";
import { isIncluded, isLocked, isToggleable } from "../api/disposition";
import { applyOp, fetchView, ungroupGroup } from "../api/client";
import { usePendingGuard } from "../hooks/usePendingGuard";
import { useItemFailures } from "../hooks/useItemFailures";
import { useKernelArgumentControls } from "../hooks/useKernelArgumentControls";
import { DecisionList } from "./DecisionList";
import { configSearchText } from "./configSearchText";
import type { DecisionItemKind } from "./DecisionItem";
import { ContextList } from "./ContextList";
import { VersionChangesTable } from "./VersionChangesTable";
import { UsersGroupsSection } from "./UsersGroupsSection";
import type { UserFailure } from "./UserCard";
import type { HistoryChange } from "./userHistory";
import { ServiceSection } from "./ServiceSection";
import { ContainerSection } from "./ContainerSection";
import { SectionSearch } from "./SectionSearch";
import { RepoBar } from "./RepoBar";
import { PackageList, PACKAGE_ROW_SELECTOR } from "./PackageList";
import { singleHostPackages } from "./singleHostPackages";
import { LanguagePackageList } from "./LanguagePackageList";
import type { PinOutcome } from "./LanguagePackageList";
import { UnmanagedFileList } from "./UnmanagedFileList";
import { SystemTuningSection } from "./SystemTuningSection";
import { NotCarriedGroup } from "./NotCarriedGroup";
import {
  MachineStateGroup,
  filterMachineStateRows,
  machineStateItemId,
} from "./MachineStateGroup";
import type { MachineStateFailure } from "./MachineStateGroup";
import { TmpfilesOwnerNotice } from "./TmpfilesOwnerNotice";
import { buildShadowOwners } from "./shadowOwner";
import { repoFailure, type RepoFailure } from "./repoControl";
import { packageWarnConfirmation } from "./packageConfirmation";
import { rpmUploadKey, type PackageIdentity } from "../hooks/useRpmUpload";
import { Content } from "@patternfly/react-core";
import {
  SECTION_EMPTY_STATES,
  STORAGE_INTRO,
  sectionName,
} from "../catalog/sectionText";

/** Maps section IDs to human-readable heading text (mirrors Sidebar labels). */
const SECTION_LABELS: Record<string, string> = {
  packages: "Packages",
  config: "Configuration Files",
  configs: "Config Files",
  units: "Systemd units",
  containers: "Containers",
  compose: "Compose",
  network: "Network",
  scheduled_tasks: "Scheduled Tasks",
  non_rpm_software: "Non-RPM Software",
  kernel_boot: "Kernel & Boot",
  system_tuning: "System Tuning",
  selinux: "Security & Access Control",
  language_packages: "Language Packages",
  unmanaged_files: "Unmanaged Files",
};

/**
 * Sections whose heading takes focus when they open, so a screen reader
 * hears the section name and reads on into what follows it (storage
 * mounts spec § 7). `App`'s `focusSectionContent` focuses it.
 */
export const HEADING_FOCUS_SECTIONS: ReadonlySet<string> = new Set([
  "storage",
]);

/**
 * The declined generated unit a Scheduled Tasks row shows: the one whose
 * request came from the generated timer this row describes.
 */
function scheduledDeclined(
  declined: DeclinedGeneratedView[],
  item: ContextItem,
): DeclinedView | undefined {
  if (item.generated_timer === undefined) return undefined;
  return declined.find(
    (d) => d.row.row === "scheduled" && d.row.name === item.generated_timer,
  )?.declined;
}

export interface MainContentProps {
  activeSection: string;
  loading: boolean;
  viewData: ViewResponse | null;
  sections: ReferenceSection[] | null;
  onViewUpdate: (view: ViewResponse) => void;
  /**
   * A failed request that no row, toast or form on the page shows. App
   * shows it above the section. A failure a row keeps (`useItemFailures`)
   * does not come here too, or the operator hears it twice.
   */
  onMutationError: (err: Error) => void;
  sectionSearchOpen: boolean;
  onSectionSearchClose: () => void;
  /** Incremented when global search navigates, to clear section filter even for same-section nav. */
  filterClearCounter?: number;
  /**
   * Incremented after a successful reset. Every user record is replaced,
   * so failures kept for the old records are cleared.
   */
  resetCounter?: number;
  /**
   * Set to a new object after every successful Undo or Redo, naming the
   * users whose record that step changed, possibly none. Their kept
   * failures were about the record the step replaced, so they are
   * cleared; other users keep theirs. Every generated-timer failure ends
   * on any step.
   */
  historyChange?: HistoryChange;
  /** When set, auto-expands any collapsed summary containing this item ID. */
  revealItemId?: string;
  /** Called with test ID when an action needs focus restoration after undo. */
  onSetUndoFocusTarget?: (testId: string | null) => void;
  /** Navigate to a specific item in another section (shadowed config owners). */
  onNavigateToItem?: (sectionId: string, itemId: string) => void;
  /** Toggle a language package environment include/exclude. */
  onToggleLangEnv?: (ecosystem: string, path: string) => void;
  /** Toggle a single unmanaged file include/exclude. */
  onToggleUnmanagedFile?: (path: string) => void;
  /** Toggle all files in an unmanaged directory group. */
  onToggleUnmanagedGroup?: (directory: string, include: boolean) => void;
  /** Bulk-exclude all unmanaged files. */
  onUnmanagedIncludeNone?: () => void;
  /** True while an optimistic mutation is in flight. */
  isPending?: boolean;
  /** Whether the snapshot was collected with --include-unmanaged. */
  hasUnmanagedScan?: boolean;
  /** Per-package RPM upload row states for repo-less packages, by `rpmUploadKey`. */
  rpmRowStates?: Record<string, import("../api/types").RpmUploadRowState>;
  /** Called when user clicks the upload button on a repo-less package row. */
  onUploadClick?: (pkg: PackageIdentity, trigger: HTMLElement) => void;
  /** Called when user removes a previously uploaded RPM. */
  onRemoveRpmUpload?: (pkg: PackageIdentity) => void;
  /** Callback to pin/unpin a single language package. */
  onSetPackagePin?: (
    ecosystem: string,
    envPath: string,
    pkg: string,
    version: string,
    pinned: boolean,
  ) => Promise<PinOutcome>;
  /** Callback to bulk pin/unpin all packages in a language environment. */
  onSetBulkPackagePin?: (ecosystem: string, envPath: string, pinned: boolean) => Promise<PinOutcome>;
  /** Expand and scroll to the Not carried group (the Export dialog's link). */
  revealNotCarried?: boolean;
  /** Called once the Not carried group has handled a reveal. */
  onNotCarriedRevealed?: () => void;
  /** Expand and scroll to the machine-state block (the Export dialog's link). */
  revealMachineState?: boolean;
  /** Called once the machine-state block has handled a reveal. */
  onMachineStateRevealed?: () => void;
}

/** The rows of a view not loaded yet: one array, so its identity is stable. */
const NO_KERNEL_ARGUMENTS: KernelArgumentDto[] = [];

/** The prefix of a 422 the session sends for a file it will not carry. */
const NOT_CARRIED_PREFIX = "not carried:";

/**
 * The prefix of a 422 the session sends for a decision the row already
 * holds: the view the request came from was stale.
 */
const NOTHING_TO_CHANGE_PREFIX = "nothing to change:";

/** The server's reason after a 422 `prefix`, without its final period. */
function refusalReason(err: ApiError, prefix: string): string {
  return err.message.slice(prefix.length).trim().replace(/\.$/, "");
}

/**
 * What a machine-state row shows when its request failed. A 422
 * `not carried:` or `nothing to change:` is the server stating a fact
 * about the file, so it is worded as one; anything else says the change
 * did not happen.
 */

/**
 * Whether including this package needs the operator's confirmation: a
 * package with no repo source is at `warn` (spec § 9.1), and the server
 * refuses its include without `acknowledged: true`.
 */
function needsIncludeConfirmation(disposition: Disposition): boolean {
  return (
    disposition.kind === "decided" &&
    disposition.reason?.kind === "unknown_provenance"
  );
}

/**
 * The toast for the `warn` rows a repo or group switch left out: a
 * cascade never acknowledges, so each needs its own include.
 */
export function leftUnchangedMessage(left: ItemId[] | undefined): string | null {
  const names = (left ?? []).flatMap((id) =>
    id.kind === "Package" ? [`${id.key.name}.${id.key.arch}`] : [],
  );
  if (names.length === 0) return null;
  const subject = names.length === 1 ? "1 package needs" : `${names.length} packages need`;
  return `${subject} confirmation and stayed excluded: ${names.join(", ")}. Include each from its row.`;
}

/**
 * The rows a `warn_rows_left_unchanged` refusal names, or null for any
 * other error: a switch refused because only rows needing confirmation
 * were left.
 */
export function leftUnchangedRefusal(err: unknown): ItemId[] | null {
  if (!(err instanceof ApiError)) return null;
  const body = err.body as { error: string; item_ids?: ItemId[] };
  return body.error === "warn_rows_left_unchanged" ? (body.item_ids ?? []) : null;
}

/** A package include waiting on the confirmation dialog. */
interface PendingPackageConfirm {
  itemId: ItemIdPackage;
  label: string;
  guardKey: string;
}
export function machineStateFailure(err: unknown): MachineStateFailure {
  if (err instanceof ApiError && err.status === 422) {
    if (err.message.startsWith(NOT_CARRIED_PREFIX)) {
      const why = refusalReason(err, NOT_CARRIED_PREFIX);
      return {
        kind: "not_carried",
        text: `inspectah does not carry this file: ${why}. Nothing was changed.`,
      };
    }
    if (err.message.startsWith(NOTHING_TO_CHANGE_PREFIX)) {
      const why = refusalReason(err, NOTHING_TO_CHANGE_PREFIX);
      return {
        kind: "nothing_to_change",
        text: `Nothing to change: ${why}.`,
      };
    }
  }
  const message = err instanceof Error ? err.message : String(err);
  return { kind: "failed", text: `The change was not saved: ${message}` };
}

interface ToastEntry {
  id: number;
  message: string;
  variant: AlertVariant;
}

function toConfigItems(configs: RefinedConfig[]): DecisionItemKind[] {
  return configs.map((cfg) => ({ type: "config" as const, data: cfg }));
}

export function MainContent({
  activeSection,
  loading,
  viewData,
  sections,
  onViewUpdate,
  onMutationError,
  sectionSearchOpen,
  onSectionSearchClose,
  filterClearCounter = 0,
  resetCounter = 0,
  historyChange,
  revealItemId,
  onSetUndoFocusTarget,
  onNavigateToItem,
  onToggleLangEnv,
  onToggleUnmanagedFile,
  onToggleUnmanagedGroup,
  onUnmanagedIncludeNone,
  isPending = false,
  rpmRowStates,
  onUploadClick,
  onRemoveRpmUpload,
  hasUnmanagedScan = false,
  onSetPackagePin,
  onSetBulkPackagePin,
  revealNotCarried = false,
  onNotCarriedRevealed,
  revealMachineState = false,
  onMachineStateRevealed,
}: MainContentProps) {
  const [filterText, setFilterText] = useState("");
  /** The repo the package list is narrowed to from the repo bar, if any. */
  const [repoFilter, setRepoFilter] = useState<string | null>(null);
  const toastIdRef = useRef(0);
  const [toasts, setToasts] = useState<ToastEntry[]>([]);
  const [pendingFocusTarget, setPendingFocusTarget] = useState<string | null>(
    null,
  );

  // Clear stale filter when switching sections or when global search
  // navigates within same section. Adjusted during render, so the section
  // a navigation reveals a row in renders with the query already cleared
  // and plans its reveal against that (units: spec § 6.11).
  const [filterClearedFor, setFilterClearedFor] = useState({ activeSection, filterClearCounter });
  if (
    filterClearedFor.activeSection !== activeSection ||
    filterClearedFor.filterClearCounter !== filterClearCounter
  ) {
    setFilterClearedFor({ activeSection, filterClearCounter });
    setFilterText("");
  }

  // Deferred post-ungroup focus: waits for the re-render with new package rows
  // before attempting querySelector, fixing the timing race where the DOM hasn't
  // updated yet after the API round-trip.
  useEffect(() => {
    if (!pendingFocusTarget) return;
    // Use exact-match selectors for each known RPM arch to avoid prefix collisions.
    // Example: "python3" should match "python3.x86_64" but NOT "python3.11.x86_64".
    const RPM_ARCHES = [
      "x86_64",
      "noarch",
      "i686",
      "aarch64",
      "s390x",
      "ppc64le",
      "src",
    ];
    let focused = false;
    for (const arch of RPM_ARCHES) {
      const selector = `[data-testid="package-row-${CSS.escape(pendingFocusTarget)}.${arch}"]`;
      const el = document.querySelector<HTMLElement>(selector);
      if (el) {
        el.focus();
        focused = true;
        break;
      }
    }
    if (focused) {
      setPendingFocusTarget(null);
    }
  }, [pendingFocusTarget, viewData]);

  const dismissToast = useCallback((id: number) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  // Version Changes in the packages section, collapsed until opened.
  const [versionChangesExpanded, setVersionChangesExpanded] = useState(false);

  // The units section's result count and its first-row focus (§ 6.12):
  // the section computes both, since only it knows its pins and groups.
  const [unitsResultCount, setUnitsResultCount] = useState(0);
  const focusFirstUnitRow = useRef<(() => void) | null>(null);
  const registerFocusFirstUnitRow = useCallback((focus: (() => void) | null) => {
    focusFirstUnitRow.current = focus;
  }, []);
  const clearFilterText = useCallback(() => setFilterText(""), []);
  // The units section's search box, which "Clear filter" hands its focus
  // to (§ 6.13); registered by the box while it is open.
  const focusUnitsSearch = useRef<(() => void) | null>(null);
  const registerFocusUnitsSearch = useCallback((focus: (() => void) | null) => {
    focusUnitsSearch.current = focus;
  }, []);
  const handleFocusUnitsSearch = useCallback(() => focusUnitsSearch.current?.(), []);

  // Reset filter when section changes or search closes
  const handleSearchClose = useCallback(() => {
    setFilterText("");
    onSectionSearchClose();
  }, [onSectionSearchClose]);

  // Convert packages to the flat format expected by PackageList
  const packageListPackages = useMemo(
    () => (viewData ? singleHostPackages(viewData.packages) : []),
    [viewData],
  );

  const configItems = useMemo(
    () => (viewData ? toConfigItems(viewData.config_files) : []),
    [viewData],
  );

  // Machine-state rows, by path: a class path has no config row, and a
  // link to it reveals its machine-state row instead.
  const machineStatePaths = useMemo(
    () => new Set((viewData?.machine_state ?? []).map((r) => r.path)),
    [viewData],
  );

  // The units section links a required_config path to its config row, or
  // to its machine-state row.
  const configPaths = useMemo(
    () =>
      new Set([
        ...(viewData ? viewData.config_files.map((c) => c.entry.path) : []),
        ...machineStatePaths,
      ]),
    [viewData, machineStatePaths],
  );

  // The item id a link to a Configuration path reveals, and the hash the
  // units section's link writes.
  const configItemId = useCallback(
    (configPath: string) =>
      machineStatePaths.has(configPath)
        ? machineStateItemId(configPath)
        : `configs:${configPath}`,
    [machineStatePaths],
  );
  const navigateToConfig = useCallback(
    (configPath: string) =>
      onNavigateToItem?.("config", configItemId(configPath)),
    [onNavigateToItem, configItemId],
  );

  // A config entry whose path is also carried by Service Drop-ins is
  // Inventory: the session refuses SetInclude on it. Resolving the owner
  // here is what turns a dead "Inventory" badge into a pointer at the
  // control that replaced it.
  const shadowOwners = useMemo(
    () =>
      viewData
        ? buildShadowOwners(
            viewData.config_files,
            viewData.unit_dropins,
            viewData.repo_owned,
          )
        : new Map(),
    [viewData],
  );

  // Language packages filtered by SectionSearch query:
  // matches environment path, package names, and ecosystem (case-insensitive)
  const langPkgs = viewData?.language_packages ?? [];
  const filteredLangPkgs = useMemo(() => {
    if (!filterText.trim()) return langPkgs;
    const q = filterText.toLowerCase();
    return langPkgs.filter(
      (env) =>
        env.path.toLowerCase().includes(q) ||
        env.ecosystem.toLowerCase().includes(q) ||
        env.packages.some((pkg) => pkg.name.toLowerCase().includes(q)),
    );
  }, [langPkgs, filterText]);

  // Unmanaged file groups filtered by SectionSearch query:
  // matches file path and file type (case-insensitive).
  // Groups with zero matching items are excluded; groups with matches
  // are narrowed to matched items and auto-expand.
  const unmanagedGroups = viewData?.unmanaged_files ?? [];
  const filteredUnmanagedGroups = useMemo(() => {
    if (!filterText.trim()) return unmanagedGroups;
    const q = filterText.toLowerCase();
    return unmanagedGroups
      .map((group) => ({
        ...group,
        items: group.items.filter(
          (item) =>
            item.path.toLowerCase().includes(q) ||
            item.provenance.file_type.toLowerCase().includes(q),
        ),
      }))
      .filter((group) => group.items.length > 0);
  }, [unmanagedGroups, filterText]);

  const filteredConfigItems = useMemo(() => {
    if (!filterText.trim()) return configItems;
    const q = filterText.toLowerCase();
    return configItems.filter((item) => {
      if (item.type !== "config") return false;
      return configSearchText(item.data).includes(q);
    });
  }, [configItems, filterText]);

  // Requests in flight, by item: packages by "name.arch" (the package
  // toggle and the Not carried Include act on the same item), repos by
  // section id, groups by name. Each key is the whole of its op's item_id
  // key. "name.arch" is unambiguous because an RPM arch never contains a
  // dot, and it is the identifier the package rows already hand back.
  const packageGuard = usePendingGuard();
  const repoGuard = usePendingGuard();
  const groupGuard = usePendingGuard();
  // Guards for the sections that send their own requests. They live here,
  // not in the sections, because a section unmounts when the operator
  // switches away, and a guard that unmounted with it would come back
  // empty while its request was still in flight. MainContent itself stays
  // mounted for the whole session.
  const pinGuard = usePendingGuard();
  const containerGuard = usePendingGuard();
  const tunedGuard = usePendingGuard();
  const usersGuard = usePendingGuard();
  const serviceGuard = usePendingGuard();
  const scheduledGuard = usePendingGuard();
  // Failed Users requests, by username. Held here for the same reason as
  // the guards: the card that shows the failure unmounts on a section
  // switch, and a request that fails while the operator is away must
  // still be on the card when they come back. A failure ends with the
  // user record it was about: a reset replaces every record, an Undo or
  // Redo replaces the records it changed, and a user that leaves the view
  // is a new record if it comes back.
  const userFailures = useItemFailures<UserFailure>();
  const {
    clearAll: clearUserFailures,
    retain: retainUserFailures,
    end: endUserFailures,
  } = userFailures;
  useEffect(() => {
    clearUserFailures();
  }, [resetCounter, clearUserFailures]);
  useEffect(() => {
    if (historyChange) endUserFailures(historyChange.users);
  }, [historyChange, endUserFailures]);
  useEffect(() => {
    if (!viewData) return;
    retainUserFailures(
      new Set((viewData.users_groups_decisions ?? []).map((u) => u.name)),
    );
  }, [viewData, retainUserFailures]);
  // The users section's delivery switch: its own guard, one key, and its
  // failure kept here for the same reason as the users'. A reset or any
  // Undo or Redo can change the switch, so either ends the failure.
  const deliveryGuard = usePendingGuard();
  const deliveryFailures = useItemFailures<string>();
  const { clearAll: clearDeliveryFailures } = deliveryFailures;
  useEffect(() => {
    clearDeliveryFailures();
  }, [resetCounter, clearDeliveryFailures]);
  useEffect(() => {
    if (historyChange) clearDeliveryFailures();
  }, [historyChange, clearDeliveryFailures]);
  // Failed generated-timer toggles, by generated name, kept here with
  // `scheduledGuard` so a failure that settles after a section switch is
  // still on the row when the operator returns. A reset ends every one, a
  // name that leaves the view ends its own, and an Undo or Redo ends all
  // of them, since either can replace the row's state.
  const generatedFailures = useItemFailures<string>();
  const {
    begin: beginGeneratedAttempt,
    clearAll: clearGeneratedFailures,
    retain: retainGeneratedFailures,
    end: endGeneratedFailures,
  } = generatedFailures;
  useEffect(() => {
    clearGeneratedFailures();
  }, [resetCounter, clearGeneratedFailures]);
  useEffect(() => {
    if (historyChange) {
      endGeneratedFailures(
        (viewData?.generated_timers ?? []).map((g) => g.name),
      );
    }
    // Keyed on the history step alone: a new view must not end them.
  }, [historyChange, endGeneratedFailures]);
  useEffect(() => {
    if (!viewData) return;
    retainGeneratedFailures(
      new Set(viewData.generated_timers.map((g) => g.name)),
    );
  }, [viewData, retainGeneratedFailures]);
  // The single host's kernel argument rows: their guard, keyed
  // `["kernel-argument", name]` for include, edit and discard, and their
  // failures, kept here for the same reason as the users'. A reset or any
  // Undo or Redo ends every failure; a row that leaves the view ends its
  // own.
  const kernelArgumentControls = useKernelArgumentControls({
    rows: viewData?.kernel_arguments ?? NO_KERNEL_ARGUMENTS,
    onViewUpdate,
    resetCounter,
    historyChange,
  });
  // Machine-state include and exclude, keyed `machine-state:<path>` for
  // both, with their failures kept here for the same reason as the users'
  // (process-docs/skills/web-ui-direct-request-guard.md). A reset or any
  // Undo or Redo can replace a row's state, so either ends every failure;
  // a row that leaves the view ends its own.
  const machineStateGuard = usePendingGuard();
  const machineStateFailures = useItemFailures<MachineStateFailure>();
  const {
    begin: beginMachineStateAttempt,
    clear: clearMachineStateFailure,
    clearAll: clearMachineStateFailures,
    retain: retainMachineStateFailures,
  } = machineStateFailures;
  useEffect(() => {
    clearMachineStateFailures();
  }, [resetCounter, clearMachineStateFailures]);
  useEffect(() => {
    if (historyChange) clearMachineStateFailures();
  }, [historyChange, clearMachineStateFailures]);
  useEffect(() => {
    if (!viewData) return;
    retainMachineStateFailures(
      new Set((viewData.machine_state ?? []).map((r) => machineStateItemId(r.path))),
    );
  }, [viewData, retainMachineStateFailures]);
  // Repo switch failures, by section id, kept here with `repoGuard` for
  // the same reason as the machine-state ones: a reset or any Undo or Redo
  // can replace a row's state, so either ends every failure, and a repo
  // that leaves the view ends its own.
  const repoFailures = useItemFailures<RepoFailure>();
  const {
    begin: beginRepoAttempt,
    clear: clearRepoFailure,
    clearAll: clearRepoFailures,
    retain: retainRepoFailures,
  } = repoFailures;
  useEffect(() => {
    clearRepoFailures();
  }, [resetCounter, clearRepoFailures]);
  useEffect(() => {
    if (historyChange) clearRepoFailures();
  }, [historyChange, clearRepoFailures]);
  useEffect(() => {
    if (!viewData) return;
    retainRepoFailures(
      new Set((viewData.repo_groups ?? []).map((r) => r.section_id)),
    );
  }, [viewData, retainRepoFailures]);
  const runPackage = packageGuard.runGuarded;
  const runRepo = repoGuard.runGuarded;
  const runGroup = groupGuard.runGuarded;

  // The package op, guarded by `guardKey`. `acknowledged` is true only
  // from the confirmation dialog below.
  const sendPackageInclude = useCallback(
    (
      guardKey: string,
      itemId: ItemIdPackage,
      include: boolean,
      acknowledged: boolean,
    ) => {
      runPackage(guardKey, () =>
        applyOp({
          op: "SetInclude",
          target: { item_id: itemId, include, acknowledged },
        })
          .then((updatedView) => onViewUpdate(updatedView))
          .catch((err) =>
            onMutationError(
              err instanceof Error ? err : new Error(String(err)),
            ),
          ),
      );
    },
    [runPackage, onViewUpdate, onMutationError],
  );

  // A package with no repo source is at `warn`: an include from the Not
  // carried list waits on this confirmation dialog, which sends the
  // acknowledgement. A package row's own control asks for itself.
  const [confirmPackage, setConfirmPackage] =
    useState<PendingPackageConfirm | null>(null);
  const includeOrConfirm = useCallback(
    (pending: PendingPackageConfirm, disposition: Disposition | undefined) => {
      if (disposition && needsIncludeConfirmation(disposition)) {
        setConfirmPackage(pending);
      } else {
        sendPackageInclude(pending.guardKey, pending.itemId, true, false);
      }
    },
    [sendPackageInclude],
  );

  // Package toggle from its row's control, which has already asked for
  // the `warn` confirmation: build SetInclude from the row's own name and
  // arch, never their join, which two packages can share. The guard goes
  // by the pair too, so one row's request does not hold the other.
  const handlePackageToggle = useCallback(
    (
      _nameArch: string,
      include: boolean,
      acknowledged: boolean,
      identity?: PackageIdentity,
    ) => {
      if (!identity) return;
      const itemId: ItemIdPackage = {
        kind: "Package",
        key: { name: identity.name, arch: identity.arch },
      };
      sendPackageInclude(rpmUploadKey(identity), itemId, include, acknowledged);
    },
    [sendPackageInclude],
  );

  // Not carried include: the ordinary package op, with the row's item_id
  // passed back verbatim (Refine projection contract).
  const handleNotCarriedInclude = useCallback(
    (row: NotCarriedRow) => {
      const { name, arch } = row.item_id.key;
      const pkg = viewData?.packages.find(
        (p) => p.entry.name === name && p.entry.arch === arch,
      );
      includeOrConfirm(
        {
          itemId: row.item_id,
          label: `${name}.${arch}`,
          guardKey: rpmUploadKey(row.item_id.key),
        },
        pkg?.entry.disposition,
      );
    },
    [viewData, includeOrConfirm],
  );

  // A repo or group switch that includes leaves `warn` packages out and
  // lists them in its response, or, when they are all it would move, in
  // its `warn_rows_left_unchanged` refusal; say so, naming each.
  const toastLeftUnchanged = useCallback((left: ItemId[] | undefined) => {
    const message = leftUnchangedMessage(left);
    if (message === null) return;
    const id = ++toastIdRef.current;
    setToasts((prev) => [...prev, { id, message, variant: AlertVariant.info }]);
  }, []);
  const announceLeftUnchanged = useCallback(
    (view: ViewResponse) => toastLeftUnchanged(view.left_unchanged),
    [toastLeftUnchanged],
  );
  const announceRefusedLeftUnchanged = useCallback(
    (err: unknown) => {
      const left = leftUnchangedRefusal(err);
      if (left !== null) toastLeftUnchanged(left);
    },
    [toastLeftUnchanged],
  );

  // Machine-state include or exclude: the ordinary config op, with the
  // row's item_id passed back verbatim. A row without one is never sent.
  // `acknowledged` is true only from the `warn` confirmation dialog.
  const runMachineState = machineStateGuard.runGuarded;
  const handleMachineStateSetInclude = useCallback(
    (row: MachineStateRowDto, include: boolean, acknowledged: boolean) => {
      const itemId = row.item_id;
      if (itemId === undefined) return;
      const key = machineStateItemId(row.path);
      runMachineState(key, () => {
        const recordFailure = beginMachineStateAttempt(key);
        return applyOp({
          op: "SetInclude",
          target: { item_id: itemId, include, acknowledged },
        })
          .then((updatedView) => onViewUpdate(updatedView))
          .catch((err: unknown) => {
            const failure = machineStateFailure(err);
            recordFailure(failure);
            // The row already held the decision, so this view is stale:
            // fetch the server's, which the row then shows.
            if (failure.kind === "nothing_to_change") {
              return fetchView()
                .then((freshView) => onViewUpdate(freshView))
                .catch((refetchErr: unknown) =>
                  onMutationError(
                    refetchErr instanceof Error
                      ? refetchErr
                      : new Error(String(refetchErr)),
                  ),
                );
            }
          });
      });
    },
    [runMachineState, beginMachineStateAttempt, onViewUpdate, onMutationError],
  );

  // Repo toggle: build SetInclude op for repos
  const handleRepoToggle = useCallback(
    (sectionId: string, include: boolean) => {
      const repo = viewData?.repo_groups.find(
        (r) => r.section_id === sectionId,
      );
      if (!repo) return;
      const op: RefinementOp = {
        op: "SetInclude",
        target: {
          item_id: { kind: "Repo", key: { path: sectionId } },
          include,
        },
      };
      runRepo(sectionId, () => {
        const recordFailure = beginRepoAttempt(sectionId);
        return applyOp(op)
          .then((updatedView) => {
            onViewUpdate(updatedView);
            announceLeftUnchanged(updatedView);
          })
          .catch((err: unknown) => {
            const failure = repoFailure(err);
            recordFailure(failure);
            announceRefusedLeftUnchanged(err);
            // The switch posts only a direction the server accepts, so a
            // `nothing to change:` means this view was stale: fetch the
            // server's, which the row then shows.
            if (failure.kind === "nothing_to_change") {
              return fetchView()
                .then((freshView) => onViewUpdate(freshView))
                .catch((refetchErr: unknown) =>
                  onMutationError(
                    refetchErr instanceof Error
                      ? refetchErr
                      : new Error(String(refetchErr)),
                  ),
                );
            }
          });
      });
    },
    [
      viewData,
      runRepo,
      beginRepoAttempt,
      onViewUpdate,
      onMutationError,
      announceLeftUnchanged,
      announceRefusedLeftUnchanged,
    ],
  );

  // Group toggle: SetInclude with ItemId::Group
  const handleGroupToggle = useCallback(
    (groupName: string, include: boolean) => {
      const op: RefinementOp = {
        op: "SetInclude",
        target: {
          item_id: { kind: "Group", key: { name: groupName } },
          include,
        },
      };
      runGroup(groupName, () =>
        applyOp(op)
          .then((updatedView) => {
            onViewUpdate(updatedView);
            announceLeftUnchanged(updatedView);
          })
          .catch((err) => {
            announceRefusedLeftUnchanged(err);
            onMutationError(
              err instanceof Error ? err : new Error(String(err)),
            );
          }),
      );
    },
    [
      runGroup,
      onViewUpdate,
      onMutationError,
      announceLeftUnchanged,
      announceRefusedLeftUnchanged,
    ],
  );

  // Group ungroup: UngroupGroup directive
  const handleGroupUngroup = useCallback(
    (groupName: string) => {
      // Find the group to get added count and first new member for focus restoration
      const group = viewData?.package_groups?.find((g) => g.name === groupName);
      const addedCount = group?.added_count ?? 0;
      // Get first non-base-image member for focus target after ungroup.
      // GroupMemberInfo carries bare names (e.g. "httpd") but rendered package
      // rows use canonical "name.arch" (e.g. "package-row-httpd.x86_64").
      // Use a prefix-match selector to bridge the gap.
      const firstNewMember = group?.members?.find((m) => !m.in_base_image);
      const firstMemberName = firstNewMember?.name ?? null;

      // Set focus target for undo: the group row
      onSetUndoFocusTarget?.(`group-row-${groupName}`);

      runGroup(groupName, () =>
        ungroupGroup(groupName)
          .then((updatedView) => {
            onViewUpdate(updatedView);
            // Show success toast
            const id = ++toastIdRef.current;
            const message =
              addedCount === 0
                ? "Group ungrouped (all packages from base). Ctrl+Z to undo."
                : `Group ungrouped into ${addedCount} package${addedCount !== 1 ? "s" : ""}. Ctrl+Z to undo.`;
            setToasts((prev) => [
              ...prev,
              { id, message, variant: AlertVariant.success },
            ]);
            // Auto-dismiss after 5 seconds
            setTimeout(() => {
              setToasts((prev) => prev.filter((t) => t.id !== id));
            }, 5000);

            // Defer focus to post-render via useEffect — the DOM doesn't have
            // the individual package rows yet until React re-renders with the
            // updated viewData from the API response.
            if (firstMemberName) {
              setPendingFocusTarget(firstMemberName);
            }
          })
          .catch((err) =>
            onMutationError(
              err instanceof Error ? err : new Error(String(err)),
            ),
          ),
      );
    },
    [viewData, runGroup, onViewUpdate, onMutationError, onSetUndoFocusTarget],
  );

  const handleArrowDown = useCallback(() => {
    // The units section registers its own first shown row while mounted.
    if (focusFirstUnitRow.current) {
      focusFirstUnitRow.current();
      return;
    }

    // Focus the first focusable item in the active section.
    // Tries decision items first, then group headers, then any element with tabindex=-1.
    const firstDecisionItem = document.querySelector(
      "[data-testid^='decision-item-']",
    ) as HTMLElement | null;
    if (firstDecisionItem) {
      firstDecisionItem.focus();
      return;
    }

    const firstGroup = document.querySelector(
      "[role='button'][aria-expanded]",
    ) as HTMLElement | null;
    if (firstGroup) {
      firstGroup.focus();
      return;
    }

    const firstFocusable = document.querySelector(
      "[tabindex='-1']",
    ) as HTMLElement | null;
    firstFocusable?.focus();
  }, []);

  // Packages: ArrowDown from the search box goes to the first shown row,
  // since typing in the box leaves focus there.
  const focusFirstPackageRow = useCallback(() => {
    document
      .querySelector<HTMLElement>('[data-testid="package-list"]')
      ?.querySelector<HTMLElement>(PACKAGE_ROW_SELECTOR)
      ?.focus();
  }, []);

  if (loading) {
    return (
      <>
        <Skeleton screenreaderText="Loading content" width="40%" />
        <br />
        <Skeleton width="100%" />
        <Skeleton width="100%" />
        <Skeleton width="80%" />
      </>
    );
  }

  if (activeSection === "packages") {
    // Every view carries the base image its packages were compared against.
    const baselineSummary = viewData?.baseline_summary;
    const banner = baselineSummary ? (
      <Alert
        variant="info"
        isInline
        title={`Baseline compared against ${baselineSummary.image_ref} (${baselineSummary.image_digest.substring(0, 12)}…): ${baselineSummary.baseline_count} in base image, ${baselineSummary.user_added_count} user-installed, ${baselineSummary.review_count} require review`}
        style={{ marginBottom: "var(--pf-t--global--spacer--md)" }}
      />
    ) : null;

    return (
      <>
        <Content>
          <h2>{SECTION_LABELS.packages}</h2>
        </Content>
        {banner}
        {sectionSearchOpen && (
          <SectionSearch
            value={filterText}
            onChange={setFilterText}
            onClose={handleSearchClose}
            onArrowDown={focusFirstPackageRow}
            resultCount={0}
          />
        )}
        <RepoBar
          repos={viewData?.repo_groups ?? []}
          onToggle={handleRepoToggle}
          pendingKeys={repoGuard.pendingKeys}
          repoOwned={viewData?.repo_owned ?? []}
          failures={repoFailures.failures}
          onDismissFailure={clearRepoFailure}
          repoFilter={repoFilter}
          onRepoFilterChange={setRepoFilter}
        />
        <PackageList
          mode="single"
          repoFilter={repoFilter}
          onClearRepoFilter={() => setRepoFilter(null)}
          packages={packageListPackages}
          repoGroups={viewData?.repo_groups ?? []}
          packageGroups={viewData?.package_groups}
          packageProvenances={viewData?.package_provenances}
          searchQuery={filterText}
          onToggle={handlePackageToggle}
          onRepoToggle={handleRepoToggle}
          onGroupToggle={handleGroupToggle}
          onGroupUngroup={handleGroupUngroup}
          pendingKeys={packageGuard.pendingKeys}
          pendingGroups={groupGuard.pendingKeys}
          rpmRowStates={rpmRowStates}
          onUploadClick={onUploadClick}
          onRemoveRpmUpload={onRemoveRpmUpload}
        />
        <NotCarriedGroup
          rows={viewData?.not_carried_packages ?? []}
          onInclude={handleNotCarriedInclude}
          isPending={isPending}
          pendingKeys={packageGuard.pendingKeys}
          reveal={revealNotCarried}
          onRevealed={onNotCarriedRevealed}
        />
        {confirmPackage && (
          <Modal
            isOpen
            variant="small"
            onClose={() => setConfirmPackage(null)}
            aria-labelledby="package-confirm-title"
            data-testid="package-confirm"
          >
            <ModalHeader
              title={packageWarnConfirmation(confirmPackage.label).title}
              labelId="package-confirm-title"
            />
            <ModalBody>{packageWarnConfirmation(confirmPackage.label).body}</ModalBody>
            <ModalFooter>
              <Button
                variant="primary"
                isDanger
                onClick={() => {
                  const pending = confirmPackage;
                  setConfirmPackage(null);
                  sendPackageInclude(
                    pending.guardKey,
                    pending.itemId,
                    true,
                    true,
                  );
                }}
              >
                Include in image
              </Button>
              <Button variant="link" onClick={() => setConfirmPackage(null)}>
                Cancel
              </Button>
            </ModalFooter>
          </Modal>
        )}
        <div style={{ marginTop: "var(--pf-t--global--spacer--lg)" }}>
          <ExpandableSection
            toggleText="Version Changes"
            isExpanded={versionChangesExpanded}
            onToggle={(_event, expanded) => setVersionChangesExpanded(expanded)}
            data-testid="version-changes-panel"
          >
            <VersionChangesTable
              entries={viewData?.version_changes ?? []}
              revealItemId={revealItemId}
            />
          </ExpandableSection>
        </div>
        {toasts.length > 0 && (
          <AlertGroup isToast isLiveRegion>
            {toasts.map((toast) => (
              <Alert
                key={toast.id}
                variant={toast.variant}
                title={toast.message}
                actionClose={
                  <AlertActionCloseButton
                    onClose={() => dismissToast(toast.id)}
                  />
                }
              />
            ))}
          </AlertGroup>
        )}
      </>
    );
  }

  if (activeSection === "configs" || activeSection === "config") {
    const hasFilter = filterText.trim().length > 0;
    const machineStateRows = viewData?.machine_state ?? [];
    const machineStateMatches = hasFilter
      ? filterMachineStateRows(machineStateRows, filterText).length
      : machineStateRows.length;
    // "All excluded" is a statement about decisions the user made, so only
    // actionable entries can produce it. Advisories are not excluded — they
    // were never candidates — and a host whose only config findings are
    // advisories must still see them. Machine-state rows are not in
    // `config_files`, so they never count toward it.
    const anyConfigIncluded = configItems.some((item) =>
      isIncluded(item.data.entry.disposition),
    );
    const anyAdvisoryOrInventory = configItems.some(
      (item) => !isToggleable(item.data.entry.disposition),
    );
    const allConfigsExcluded =
      configItems.length > 0 && !anyConfigIncluded && !anyAdvisoryOrInventory;
    // The decision list's rows on screen: none while the all-excluded
    // state stands in for the list.
    const listedConfigCount = allConfigsExcluded ? 0 : filteredConfigItems.length;
    // The block's matches count with the decision list's, and "no
    // results" means neither has one.
    const noResults =
      hasFilter && listedConfigCount === 0 && machineStateMatches === 0;
    // One layout for every state: the heading, the search and the block
    // stay where they are, and an empty state replaces only the decision
    // list. A different tree for "all excluded" would drop the search
    // while its query still filters the block, and remount the block,
    // collapsing it.
    let decisionArea: ReactNode = null;
    if (allConfigsExcluded) {
      decisionArea = (
        <EmptyState
          titleText="All configuration files excluded"
          headingLevel="h3"
          data-testid="config-all-excluded"
        >
          <EmptyStateBody>
            Use undo or re-include individual config files to restore them.
          </EmptyStateBody>
        </EmptyState>
      );
    } else if (noResults) {
      decisionArea = (
        <EmptyState titleText="No items match your search" headingLevel="h3">
          <EmptyStateBody>
            <Button variant="link" onClick={() => setFilterText("")}>
              Clear filter
            </Button>
          </EmptyStateBody>
        </EmptyState>
      );
    } else if (filteredConfigItems.length > 0 || machineStateMatches === 0) {
      // With only block rows to show, the list's own "No items" empty
      // state would contradict the block under it.
      decisionArea = (
        <DecisionList
          items={filteredConfigItems}
          sectionLabel="Config Files"
          filterText={filterText}
          revealItemId={revealItemId}
          shadowOwners={shadowOwners}
          onViewUpdate={onViewUpdate}
          onMutationError={onMutationError}
          onNavigateToOwner={onNavigateToItem}
        />
      );
    }
    return (
      <>
        <Content>
          <h2>{SECTION_LABELS.configs}</h2>
        </Content>
        {sectionSearchOpen && (
          <SectionSearch
            value={filterText}
            onChange={setFilterText}
            onClose={handleSearchClose}
            onArrowDown={handleArrowDown}
            resultCount={
              listedConfigCount + (hasFilter ? machineStateMatches : 0)
            }
          />
        )}
        <TmpfilesOwnerNotice
          rows={viewData?.tmpfiles_missing_owners}
          remedy={viewData?.tmpfiles_owner_remedy}
        />
        {decisionArea}
        {/* At the foot of the section whatever the list area shows. */}
        <MachineStateGroup
          rows={machineStateRows}
          stepCount={viewData?.machine_state_steps.length ?? 0}
          filterText={filterText}
          onSetInclude={handleMachineStateSetInclude}
          pendingKeys={machineStateGuard.pendingKeys}
          failures={machineStateFailures.failures}
          onDismissFailure={clearMachineStateFailure}
          revealItemId={revealItemId}
          reveal={revealMachineState}
          onRevealed={onMachineStateRevealed}
        />
      </>
    );
  }

  // Users & Groups decision section — all trust-cue data (has_sudo, has_subuid,
  // ssh_key_count, classification_rationale, etc.) is enriched directly on each
  // UserDecision by the collector, delivered via ViewResponse.users_groups_decisions.
  if (activeSection === "users_groups") {
    const userDecisions = viewData?.users_groups_decisions ?? [];

    return (
      <UsersGroupsSection
        users={userDecisions}
        localUserDelivery={viewData?.local_user_delivery ?? "provisioning"}
        credentialsInImage={
          viewData?.credentials_in_image ?? { hashes: false, keys: false }
        }
        imageUsersWithoutLogin={viewData?.image_users_without_login ?? []}
        sessionIsSensitive={viewData?.session_is_sensitive ?? false}
        onViewUpdate={onViewUpdate}
        pendingGuard={usersGuard}
        userFailures={userFailures}
        deliveryGuard={deliveryGuard}
        deliveryFailures={deliveryFailures}
      />
    );
  }

  // Services decision section — promoted from context to decision.
  if (activeSection === "units") {
    const services = viewData ? viewData.unit_states : [];
    const dropins = viewData ? viewData.unit_dropins : [];
    // No fallback for a view that lacks the field: the type requires it,
    // and an empty default would hide a server that stopped sending it.
    const mountFindings = viewData ? viewData.mount_findings : [];
    const manualLinks = viewData ? viewData.manual_links : [];
    const undeterminedInstalls = viewData ? viewData.undetermined_installs : [];
    // No shadow-override count: a full shadow has its own label on its row (§ 6.14).
    return (
      <>
        <Content>
          <h2>{SECTION_LABELS.units}</h2>
        </Content>
        {sectionSearchOpen && (
          <SectionSearch
            value={filterText}
            onChange={setFilterText}
            onClose={handleSearchClose}
            onArrowDown={handleArrowDown}
            resultCount={unitsResultCount}
            registerFocus={registerFocusUnitsSearch}
          />
        )}
        <ServiceSection
          services={services}
          dropins={dropins}
          mountFindings={mountFindings}
          manualLinks={manualLinks}
          undeterminedInstalls={undeterminedInstalls}
          defaultTarget={viewData?.default_target}
          onNavigateToConfig={navigateToConfig}
          revealItemId={revealItemId}
          onNavigateToItem={onNavigateToItem}
          filterText={filterText}
          onResultCount={setUnitsResultCount}
          onClearQuery={clearFilterText}
          onFocusSearch={handleFocusUnitsSearch}
          registerFocusFirstRow={registerFocusFirstUnitRow}
          configPaths={configPaths}
          configItemId={configItemId}
          onViewUpdate={onViewUpdate}
          onMutationError={onMutationError}
          pendingGuard={serviceGuard}
        />
      </>
    );
  }

  // System Tuning: the tuned decision rows and the read-only sysctl panel,
  // whose file paths open their Configuration Files rows.
  if (activeSection === "system_tuning") {
    if (!viewData) return <p>Section data not available.</p>;
    return (
      <>
        <Content>
          <h2>{SECTION_LABELS.system_tuning}</h2>
        </Content>
        <SystemTuningSection
          sysctl={viewData.sysctl}
          tuned={viewData.tuned}
          onViewUpdate={onViewUpdate}
          onMutationError={onMutationError}
          onNavigateToConfig={navigateToConfig}
          tunedGuard={tunedGuard}
          kernelArguments={viewData.kernel_arguments}
          kernelArgumentControls={kernelArgumentControls}
        />
      </>
    );
  }

  // Containers decision section — quadlets and flatpaks as toggleable items.
  if (activeSection === "containers") {
    return (
      <>
        <Content>
          <h2>{SECTION_LABELS.containers}</h2>
        </Content>
        <ContainerSection
          quadlets={viewData?.quadlets ?? []}
          flatpaks={viewData?.flatpaks ?? []}
          flatpakDeclined={
            viewData?.declined_generated.find((d) => d.row.row === "flatpak")
              ?.declined
          }
          onViewUpdate={onViewUpdate}
          onMutationError={onMutationError}
          pendingGuard={containerGuard}
        />
      </>
    );
  }


  // Language Packages decision section
  if (activeSection === "language_packages") {
    const hasFilter = filterText.trim().length > 0;
    const noResults = hasFilter && filteredLangPkgs.length === 0;
    return (
      <div data-testid="section-language_packages">
        <Content>
          <h2>{SECTION_LABELS.language_packages}</h2>
        </Content>
        {sectionSearchOpen && (
          <SectionSearch
            value={filterText}
            onChange={setFilterText}
            onClose={handleSearchClose}
            onArrowDown={handleArrowDown}
            resultCount={filteredLangPkgs.length}
          />
        )}
        {noResults ? (
          <EmptyState titleText="No items match your search" headingLevel="h3">
            <EmptyStateBody>
              <Button variant="link" onClick={() => setFilterText("")}>
                Clear filter
              </Button>
            </EmptyStateBody>
          </EmptyState>
        ) : (
          <LanguagePackageList
            environments={filteredLangPkgs}
            onToggle={(ecosystem, path) => {
              onToggleLangEnv?.(ecosystem, path);
            }}
            isPending={isPending}
            revealItemId={revealItemId}
            onSetPackagePin={onSetPackagePin}
            onSetBulkPackagePin={onSetBulkPackagePin}
            searchQuery={filterText}
            pinGuard={pinGuard}
          />
        )}
      </div>
    );
  }

  // Unmanaged Files decision section
  if (activeSection === "unmanaged_files") {
    const hasFilter = filterText.trim().length > 0;
    const noResults = hasFilter && filteredUnmanagedGroups.length === 0;
    return (
      <div data-testid="section-unmanaged_files">
        <Content>
          <h2>{SECTION_LABELS.unmanaged_files}</h2>
        </Content>
        {sectionSearchOpen && (
          <SectionSearch
            value={filterText}
            onChange={setFilterText}
            onClose={handleSearchClose}
            onArrowDown={handleArrowDown}
            resultCount={filteredUnmanagedGroups.reduce(
              (sum, g) => sum + g.items.length,
              0,
            )}
          />
        )}
        {noResults ? (
          <EmptyState titleText="No items match your search" headingLevel="h3">
            <EmptyStateBody>
              <Button variant="link" onClick={() => setFilterText("")}>
                Clear filter
              </Button>
            </EmptyStateBody>
          </EmptyState>
        ) : (
          <UnmanagedFileList
            groups={filteredUnmanagedGroups}
            onToggleItem={(path) => {
              onToggleUnmanagedFile?.(path);
            }}
            onToggleGroup={(directory, include) => {
              onToggleUnmanagedGroup?.(directory, include);
            }}
            isPending={isPending}
            onIncludeNone={onUnmanagedIncludeNone}
            revealItemId={revealItemId}
            searchActive={hasFilter}
            hasUnmanagedScan={hasUnmanagedScan}
          />
        )}
      </div>
    );
  }

  // Context sections: compose, network, storage,
  // scheduled_tasks, non_rpm_software, kernel_boot, selinux
  const contextSectionIds = [
    "compose",
    "network",
    "storage",
    "scheduled_tasks",
    "non_rpm_software",
    "kernel_boot",
    "selinux",
  ];

  if (contextSectionIds.includes(activeSection)) {
    // "compose" sidebar entry maps to the "containers" backend context section
    const lookupId = activeSection === "compose" ? "containers" : activeSection;
    const section = sections?.find((s) => s.id === lookupId);
    if (!section) {
      return <p>Section data not available.</p>;
    }

    const heading = sectionName(activeSection, SECTION_LABELS[activeSection]);
    const hasRows =
      section.items.length > 0 ||
      (section.subsections ?? []).some((sub) => sub.items.length > 0);
    return (
      <>
        <Content>
          <h2
            tabIndex={HEADING_FOCUS_SECTIONS.has(activeSection) ? -1 : undefined}
          >
            {heading}
          </h2>
        </Content>
        {activeSection === "storage" && hasRows && (
          <Content
            component="p"
            data-testid="storage-intro"
            style={{ color: "var(--pf-t--global--text--color--subtle)" }}
          >
            {STORAGE_INTRO}
          </Content>
        )}
        {section.has_ifcfg && section.ifcfg_note && (
          <Alert
            variant="info"
            isInline
            title="ifcfg Deprecation"
            style={{ marginBottom: "var(--pf-t--global--spacer--md)" }}
          >
            {section.ifcfg_note}
          </Alert>
        )}
        <ContextList
          key={lookupId}
          section={section}
          emptyStates={SECTION_EMPTY_STATES[lookupId]}
          onNavigateToUnit={
            onNavigateToItem &&
            ((unit) => onNavigateToItem("units", unit))
          }
          declinedFor={
            lookupId === "scheduled_tasks"
              ? (item) =>
                  scheduledDeclined(viewData?.declined_generated ?? [], item)
              : undefined
          }
          controlFor={
            lookupId === "scheduled_tasks"
              ? (item) => {
                  const name = item.generated_timer;
                  const row = viewData?.generated_timers.find(
                    (g) => g.name === name,
                  );
                  if (name === undefined || !row) return undefined;
                  const key = JSON.stringify(["generated-timer", name]);
                  return {
                    include: isIncluded(row.disposition),
                    disabled:
                      isLocked(row.disposition) || scheduledGuard.pendingKeys.has(key),
                    // Including is refused while a source cron job is
                    // excluded. Excluding is not: while any record of the
                    // name is still included, the toggle stays.
                    blockedReason:
                      !isIncluded(row.disposition) && row.cron_job_excluded
                        ? `Excluded with its cron job ${row.cron_job_excluded}; include the cron job to carry this unit.`
                        : undefined,
                    failure: generatedFailures.failures.get(name),
                    onToggle: () => {
                      const include = !isIncluded(row.disposition);
                      const op: RefinementOp = {
                        op: "SetInclude",
                        target: {
                          item_id: { kind: "GeneratedTimer", key: { name } },
                          include,
                        },
                      };
                      scheduledGuard.runGuarded(key, () => {
                        const recordFailure = beginGeneratedAttempt(name);
                        return applyOp(op)
                          .then((updated) => onViewUpdate(updated))
                          .catch((err) => {
                            const error =
                              err instanceof Error ? err : new Error(String(err));
                            recordFailure(
                              `Could not ${include ? "include" : "exclude"} ${name}: ${error.message}`,
                            );
                          });
                      });
                    },
                  };
                }
              : undefined
          }
        />
      </>
    );
  }

  // Every section the sidebar lists is handled above.
  return null;
}
