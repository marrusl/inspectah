import { useState, useCallback, useEffect, useMemo, useRef } from "react";
import { Page } from "@patternfly/react-core";
import { useKeyboard } from "../hooks/useKeyboard";
import { StatsBar } from "./StatsBar";
import { ContainerfilePanel } from "./ContainerfilePanel";
import { ShortcutOverlay } from "./ShortcutOverlay";
import { GlobalSearch } from "./GlobalSearch";
import type { GlobalSearchHandle } from "./GlobalSearch";
import { ExportDialog, type ExportDialogProps } from "./ExportDialog";
import { useConnectionBanner } from "./ServerConnectionNotice";
import type {
  DefaultTargetView,
  DropInDecisionDto,
  ManualLinkView,
  MountFindingDto,
  ServiceDecisionDto,
  UndeterminedInstallView,
  RefineStats,
  ReferenceSection,
  LanguagePackageEnv,
  UnmanagedFileGroup,
  SectionGroupMeta,
  NotCarriedRow,
  MachineStateRowDto,
  ProvisioningStepDto,
} from "../api/types";
import type { ExportWarning } from "../api/exportWarnings";
import type { DecisionItemKind } from "./DecisionItem";
import type { UserDecision } from "../api/types";
import { focusFirstShown } from "../hooks/useCurrentRow";
import type { AggregateSummary } from "./StatsBar";
import type { MissingRpmPackage } from "./MissingRpmNotice";
import type { PackageIdentity } from "../hooks/useRpmUpload";

const LS_PANEL_KEY = "inspectah-cf-panel-open";

function readPanelPref(): boolean {
  try {
    const v = localStorage.getItem(LS_PANEL_KEY);
    if (v === "false") return false;
    return true; // default open
  } catch {
    return true;
  }
}

/** Compute initial panel state synchronously to avoid flash on narrow viewports. */
function initialPanelOpen(): boolean {
  const savedOpen = readPanelPref();
  if (
    typeof window !== "undefined" &&
    window.matchMedia("(max-width: 1279px)").matches
  ) {
    return false;
  }
  return savedOpen;
}

export interface AppShellProps {
  /** Section navigation sidebar content. */
  sidebar: React.ReactNode;
  /** Main content area -- receives shell state including section search and the search slot for sidebar. */
  children: (shellState: {
    sectionSearchOpen: boolean;
    onSectionSearchClose: () => void;
    filterClearCounter: number;
    searchSlot: React.ReactNode;
  }) => React.ReactNode;
  /** Containerfile panel preview content. */
  containerfilePreview?: string | null;
  /** Whether containerfile data is still loading. */
  containerfileLoading?: boolean;
  /** Stats for the StatsBar. */
  stats: RefineStats | null;
  /** Generation counter for export dialog staleness detection. */
  generation: number;
  /** Whether the session contains sensitive data. */
  sessionIsSensitive: boolean;
  /** Undo callback. */
  onUndo: () => void;
  /** Redo callback. */
  onRedo: () => void;
  /** Reset to analysis defaults callback. */
  onReset?: () => Promise<unknown> | void;
  /** The Export dialog's `onViewUpdate`, called after a stale export. */
  onExportComplete: ExportDialogProps["onViewUpdate"];
  /** Whether a mutation is pending (disables undo/redo buttons). */
  isPending?: boolean;
  /** Section list for keyboard 1-9 navigation (unused by shell -- delegated to useKeyboard). */
  activeSection: string;
  /** Callback when section changes via keyboard shortcut. */
  onNavigateSection: (sectionId: string) => void;
  /** GlobalSearch data props. */
  searchPackageItems: DecisionItemKind[];
  searchConfigItems: DecisionItemKind[];
  searchUserDecisions?: UserDecision[];
  searchContextSections: ReferenceSection[] | null;
  /** Service drop-in decision rows for GlobalSearch. */
  searchServiceDropins?: DropInDecisionDto[];
  /** The units rows GlobalSearch indexes in single-host mode (§ 6.12); the fleet view sets none. */
  searchUnitStates?: ServiceDecisionDto[];
  searchDefaultTarget?: DefaultTargetView;
  searchMountFindings?: MountFindingDto[];
  searchManualLinks?: ManualLinkView[];
  searchUndeterminedInstalls?: UndeterminedInstallView[];
  /** Language package environments for GlobalSearch. */
  searchLanguagePackageEnvs?: LanguagePackageEnv[];
  /** Unmanaged file groups for GlobalSearch. */
  searchUnmanagedFileGroups?: UnmanagedFileGroup[];
  /** Machine-state rows for GlobalSearch and the Export dialog. */
  machineStateRows?: MachineStateRowDto[];
  /** The view's owed provisioning steps, for the Export dialog. */
  machineStateSteps?: ProvisioningStepDto[];
  /** The view's machine-state export notices, for the Export dialog. */
  machineStateNotices?: ExportWarning[];
  /** Shows the machine-state block (the Export dialog's review link). */
  onReviewMachineState?: () => void;
  /** GlobalSearch result navigation. */
  onSearchNavigate: (sectionId: string, itemId: string) => void;
  /** Gives the active section the focus, as a section change does. */
  focusSectionContent: () => void;
  /** Aggregate-specific toolbar additions. */
  toolbarExtra?: React.ReactNode;
  /** Hamburger button for mobile responsive layout. */
  hamburger?: React.ReactNode;
  /** Aggregate-mode one-line summary for StatsBar. */
  aggregateSummary?: AggregateSummary;
  /**
   * True in the fleet view, false in single-host mode. Four uses: the
   * Containerfile panel defaults to open regardless of viewport width;
   * GlobalSearch indexes the fleet view's `units` section as before instead
   * of the single-host units rows; and the Containerfile panel's footer
   * keeps its fleet text instead of the single-host one (spec § 6.15).
   */
  isAggregateMode?: boolean;
  /** Override section IDs for 1-9 keyboard navigation (aggregate mode). */
  sectionIds?: string[];
  /** Section groups from /api/groups for group-aware 1-8 keyboard navigation. */
  groups?: SectionGroupMeta[];
  /** Number of uploaded RPMs that did not match any package (gates export). */
  unmatchedUploadCount?: number;
  /** The included packages the image will not have, for the Export dialog. */
  packagesMissingRpm?: MissingRpmPackage[];
  /** Shows a package's row (the Export dialog's links to those packages). */
  onReviewPackage?: (pkg: PackageIdentity) => void;
  /** The view's not-carried rows, for the Export dialog's notice. */
  notCarriedPackages?: NotCarriedRow[];
  /** The view's not-carried notice; null or absent shows none. */
  notCarriedNotice?: ExportWarning | null;
  /** Shows the Not carried group (the notice's review link). */
  onReviewNotCarried?: () => void;
}

/**
 * Shared application shell providing:
 * - StatsBar (toolbar with undo/redo/export)
 * - GlobalSearch (Ctrl+K)
 * - Section search state (/ key)
 * - ShortcutOverlay (? key)
 * - ExportDialog (Ctrl+Shift+E)
 * - ContainerfilePanel (Ctrl+E)
 * - useKeyboard bindings
 *
 * Used by both single-host mode (App.tsx) and aggregate mode (AggregateApp).
 */
export function AppShell({
  sidebar,
  children,
  containerfilePreview,
  containerfileLoading = false,
  stats,
  generation,
  sessionIsSensitive,
  onUndo,
  onRedo,
  onReset,
  onExportComplete,
  isPending = false,
  activeSection,
  onNavigateSection,
  searchPackageItems,
  searchConfigItems,
  searchUserDecisions,
  searchContextSections,
  searchServiceDropins,
  searchUnitStates,
  searchDefaultTarget,
  searchMountFindings,
  searchManualLinks,
  searchUndeterminedInstalls,
  searchLanguagePackageEnvs,
  searchUnmanagedFileGroups,
  machineStateRows,
  machineStateSteps,
  machineStateNotices,
  onReviewMachineState,
  onSearchNavigate,
  focusSectionContent,
  toolbarExtra,
  hamburger,
  aggregateSummary,
  isAggregateMode = false,
  sectionIds,
  groups,
  unmatchedUploadCount = 0,
  packagesMissingRpm,
  onReviewPackage,
  notCarriedPackages,
  notCarriedNotice,
  onReviewNotCarried,
}: AppShellProps) {
  const [cfPanelOpen, setCfPanelOpen] = useState(() =>
    isAggregateMode ? readPanelPref() : initialPanelOpen(),
  );
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [sectionSearchOpen, setSectionSearchOpen] = useState(false);
  const [exportDialogOpen, setExportDialogOpen] = useState(false);
  const [filterClearCounter, setFilterClearCounter] = useState(0);
  const globalSearchRef = useRef<GlobalSearchHandle>(null);
  // Shown above the stats bar while the refine server is not answering,
  // or has answered again and the page needs a reload.
  const connectionBanner = useConnectionBanner();

  // Reset section search when active section changes
  useEffect(() => {
    setSectionSearchOpen(false);
  }, [activeSection]);

  const togglePanel = useCallback(() => {
    setCfPanelOpen((prev) => {
      const next = !prev;
      try {
        localStorage.setItem(LS_PANEL_KEY, String(next));
      } catch {
        /* ignore */
      }
      return next;
    });
  }, []);

  const handleExport = useCallback(() => {
    setExportDialogOpen(true);
  }, []);

  const handleToggleShortcuts = useCallback(() => {
    setShortcutsOpen((prev) => !prev);
  }, []);

  const handleOpenGlobalSearch = useCallback(() => {
    globalSearchRef.current?.focus();
  }, []);

  // The section filter opens from a key, not a button, and its input takes
  // the focus with it when it closes. What had the focus gets it back; a
  // row the filter took off the page is drawn anew, so then the section
  // does, as after a section change.
  const filterOpenedFrom = useRef<HTMLElement | null>(null);
  const filterClosed = useRef(false);

  const handleOpenSectionSearch = useCallback(() => {
    if (sectionSearchOpen) return;
    const active = document.activeElement;
    filterOpenedFrom.current =
      active instanceof HTMLElement && active !== document.body ? active : null;
    setSectionSearchOpen(true);
  }, [sectionSearchOpen]);

  const handleSectionSearchClose = useCallback(() => {
    filterClosed.current = true;
    setSectionSearchOpen(false);
  }, []);

  useEffect(() => {
    if (sectionSearchOpen || !filterClosed.current) return;
    filterClosed.current = false;
    const opener = filterOpenedFrom.current;
    if (!opener || !focusFirstShown([opener])) focusSectionContent();
  }, [sectionSearchOpen, focusSectionContent]);

  const handleSearchNavigate = useCallback(
    (sectionId: string, itemId: string) => {
      setFilterClearCounter((c) => c + 1);
      onSearchNavigate(sectionId, itemId);
    },
    [onSearchNavigate],
  );

  // The Export dialog's machine-state link reveals the block in
  // Configuration. A section query would filter its rows away, and when
  // Configuration is already the active section nothing else clears it.
  const handleReviewMachineState = useMemo(
    () =>
      onReviewMachineState
        ? () => {
            setFilterClearCounter((c) => c + 1);
            onReviewMachineState();
          }
        : undefined,
    [onReviewMachineState],
  );

  // The same for a package's row, in Packages.
  const handleReviewPackage = useCallback(
    (pkg: PackageIdentity) => {
      setFilterClearCounter((c) => c + 1);
      onReviewPackage?.(pkg);
    },
    [onReviewPackage],
  );

  useKeyboard({
    onUndo,
    onRedo,
    onTogglePanel: togglePanel,
    onExport: handleExport,
    onSectionChange: onNavigateSection,
    onOpenSearch: handleOpenSectionSearch,
    onOpenGlobalSearch: handleOpenGlobalSearch,
    onOpenShortcuts: handleToggleShortcuts,
    sectionIds,
    groups,
  });

  const searchSlot = (
    <GlobalSearch
      ref={globalSearchRef}
      packageItems={searchPackageItems}
      configItems={searchConfigItems}
      userDecisions={searchUserDecisions}
      contextSections={searchContextSections}
      serviceDropins={searchServiceDropins}
      languagePackageEnvs={searchLanguagePackageEnvs}
      unmanagedFileGroups={searchUnmanagedFileGroups}
      isAggregateMode={isAggregateMode}
      unitStates={searchUnitStates}
      defaultTarget={searchDefaultTarget}
      mountFindings={searchMountFindings}
      manualLinks={searchManualLinks}
      undeterminedInstalls={searchUndeterminedInstalls}
      machineStateRows={machineStateRows}
      onNavigate={handleSearchNavigate}
    />
  );

  return (
    <Page className="inspectah-page" data-testid="app-shell">
      {/* The page's one top-level heading, for screen readers to jump to;
          each section's own heading is an h2 under it. */}
      <h1 className="inspectah-sr-only">inspectah refine</h1>
      {connectionBanner}
      <StatsBar
        stats={stats}
        onUndo={onUndo}
        onRedo={onRedo}
        onReset={onReset}
        onExport={handleExport}
        isPending={isPending}
        hamburger={hamburger}
        aggregateSummary={aggregateSummary}
      />
      {toolbarExtra && (
        <div className="inspectah-toolbar-extra" data-testid="toolbar-extra">
          {toolbarExtra}
        </div>
      )}
      <div className="inspectah-layout">
        {sidebar}
        {children({
          sectionSearchOpen,
          onSectionSearchClose: handleSectionSearchClose,
          filterClearCounter,
          searchSlot,
        })}
        <ContainerfilePanel
          content={containerfilePreview ?? null}
          isOpen={cfPanelOpen}
          onToggle={togglePanel}
          loading={containerfileLoading}
          sessionIsSensitive={sessionIsSensitive}
          isAggregateMode={isAggregateMode}
        />
      </div>
      <ShortcutOverlay
        isOpen={shortcutsOpen}
        onClose={() => setShortcutsOpen(false)}
        isAggregateMode={isAggregateMode}
      />
      <ExportDialog
        isOpen={exportDialogOpen}
        onClose={() => setExportDialogOpen(false)}
        stats={stats}
        generation={generation}
        sessionIsSensitive={sessionIsSensitive}
        onViewUpdate={onExportComplete}
        unmatchedUploadCount={unmatchedUploadCount}
        packagesMissingRpm={packagesMissingRpm}
        onReviewPackage={handleReviewPackage}
        notCarriedPackages={notCarriedPackages}
        notCarriedNotice={notCarriedNotice}
        onReviewNotCarried={onReviewNotCarried}
        machineStateRows={machineStateRows}
        machineStateSteps={machineStateSteps}
        machineStateNotices={machineStateNotices}
        onReviewMachineState={handleReviewMachineState}
      />
    </Page>
  );
}
