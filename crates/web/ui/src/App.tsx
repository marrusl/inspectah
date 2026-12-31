import { useState, useCallback, useEffect, useRef, useMemo } from "react";
import {
  Page,
  PageSection,
  EmptyState,
  EmptyStateBody,
  EmptyStateFooter,
  Button,
  ToolbarItem,
} from "@patternfly/react-core";
import { UploadIcon } from "@patternfly/react-icons";
import type { ViewResponse, RpmUploadRowState } from "./api/types";
import { fetchOps, batchToggleGroup, setPackagePin, setBulkPackagePin, resetDefaults } from "./api/client";
import { isIncluded } from "./api/disposition";
import type { AnnotatedTimelineEntry } from "./api/types";
import { useView } from "./hooks/useView";
import { useSections } from "./hooks/useSections";
import { useHealth } from "./hooks/useHealth";
import { useServerConnection } from "./hooks/useServerConnection";
import {
  ServerConnectionNotice,
  changesPausedReason,
} from "./components/ServerConnectionNotice";
import { pauseChanges } from "./api/changeGate";
import { initialSectionFromHash, useSectionHistory } from "./hooks/useSectionHistory";
import { isModalOpen, useModalFocusFallback } from "./hooks/useModalFocusFallback";
import { useMutation } from "./hooks/useMutation";
import { OpFailureAlert, useOpFailure } from "./components/OpFailureAlert";
import {
  AutosaveAlert,
  AutosaveAnnouncer,
  useAutosaveAlert,
} from "./components/AutosaveAlert";
import type { MutationKind } from "./hooks/useMutation";
import { usePendingGuard } from "./hooks/usePendingGuard";
import { useRpmUpload, rpmUploadKey } from "./hooks/useRpmUpload";
import type { PackageIdentity } from "./hooks/useRpmUpload";
import { useGroups } from "./hooks/useGroups";
import { useNotCarriedReveal } from "./hooks/useNotCarriedReveal";
import { isTextInput } from "./hooks/useKeyboard";
import { Sidebar } from "./components/Sidebar";
import { NAV_FOCUS_FRAMES, focusActiveNavItem } from "./components/navFocus";
import { HEADING_FOCUS_SECTIONS, MainContent } from "./components/MainContent";
import { PACKAGE_ITEM_PREFIX, PACKAGE_ROW_SELECTOR } from "./components/PackageList";
import { elementByTestId, findGroupMember, findPackageRow } from "./components/packageRow";
import { NOT_CARRIED_ROW_TESTID_PREFIX } from "./components/NotCarriedGroup";
import { USER_CARD_TESTID_PREFIX, USER_ITEM_PREFIX } from "./components/UserCard";
import { changedUsers } from "./components/userHistory";
import type { HistoryChange } from "./components/userHistory";
import type { PinOutcome } from "./components/LanguagePackageList";
import { AppShell } from "./components/AppShell";
import { packagesMissingRpm } from "./components/MissingRpmNotice";
import { AggregateApp } from "./components/AggregateApp";
import { RpmUploadModal } from "./components/RpmUploadModal";
import { RpmBatchUploadModal } from "./components/RpmBatchUploadModal";
import { rowKeyForItemId, type RowKey } from "./components/unitOutcome";
import {
  MACHINE_STATE_ITEM_PREFIX,
  MACHINE_STATE_ROW_SWITCH_SELECTOR,
  MACHINE_STATE_ROW_TESTID_PREFIX,
} from "./components/MachineStateGroup";
import {
  REPO_ITEM_PREFIX,
  REPO_ROW_TESTID_PREFIX,
} from "./components/repoControl";
import "highlight.js/styles/github.css";
import "./App.css";

/**
 * Top-level router. Uses only useHealth to decide between aggregate and
 * single-host mode. Aggregate sessions fork here and never instantiate
 * the single-host hooks (useView, useSections).
 *
 * Gate: returns null until health resolves at least once, so aggregate
 * sessions never transiently mount SingleHostApp during the loading
 * window. Tests mock fetch synchronously, so null is never visible.
 */
function App() {
  const health = useHealth();
  // Once the page has loaded, keep asking whether the server is still there.
  const connection = useServerConnection(health.data !== null);
  // While it is not answering, and after it answers again until the page
  // is reloaded, the page sends no changes.
  const pausedReason = changesPausedReason(connection.status);
  useEffect(() => {
    pauseChanges(pausedReason);
    return () => pauseChanges(null);
  }, [pausedReason]);

  // Wait for health to resolve before choosing a path. Without this,
  // aggregate sessions would transiently mount SingleHostApp (and its
  // useView/useSections hooks) on first paint while health.data is null.
  if (!health.data && !health.error) {
    return null;
  }

  return (
    <ServerConnectionNotice connection={connection} onReload={reloadPage}>
      {health.data?.aggregate ? (
        <AggregateApp aggregate={health.data.aggregate} health={health.data} />
      ) : (
        <SingleHostApp healthFromRouter={health} />
      )}
    </ServerConnectionNotice>
  );
}

/** Reload the page; the URL's hash keeps the section on screen. */
function reloadPage() {
  window.location.reload();
}

/** Row test id prefixes a reveal looks for, in order. */
const REVEAL_TESTID_PREFIXES = [
  "decision-item-",
  "context-item-",
  "lang-env-row-",
  "dropin-item-",
  "service-item-",
  "unmanaged-item-",
];

/**
 * The first element, in document order, whose `data-unit-key` is exactly
 * `key`: the units section's reveal lookup (spec § 6.11). Compared as a
 * string, never built into a selector, as `elementByTestId` does.
 */
function elementByUnitKey(key: RowKey): HTMLElement | null {
  for (const el of document.querySelectorAll<HTMLElement>("[data-unit-key]")) {
    if (el.getAttribute("data-unit-key") === key) return el;
  }
  return null;
}

/**
 * Whether a focus frame scheduled while `focusedWhenScheduled` had focus
 * should give way. Keys and clicks can arrive before the frame runs; if one
 * has moved focus into a text field since (Ctrl+K, "/", a click in a search
 * box), that request is newer and keeps focus, so what the operator types
 * next lands where they asked. Focus that moved anywhere else does not
 * count: on mobile, the overlay's frame focuses the hamburger just before
 * the section's frame, and the section must still win.
 */
function focusMovedIntoTextField(focusedWhenScheduled: Element | null): boolean {
  const focused = document.activeElement;
  return focused !== focusedWhenScheduled && isTextInput(focused);
}

/** Section ids no longer shown; a URL or stale state naming one opens Packages. */
const RETIRED_SECTIONS = ["version_changes"];

/**
 * Section ids the single-host view shows that `/api/groups` does not list:
 * `configs` (global search, number keys) and `compose` both render a
 * section of their own.
 */
const SECTION_ALIASES = ["configs", "compose"];

/** The single-host section to open on load, from the URL's hash. */
function initialSingleHostSection(): string {
  const section = initialSectionFromHash();
  return RETIRED_SECTIONS.includes(section) ? "packages" : section;
}

/**
 * Single-host refine UI. All single-host hooks (useView, useSections,
 * useMutation) live here and are never instantiated in aggregate mode.
 */
function SingleHostApp({
  healthFromRouter,
}: {
  healthFromRouter: import("./hooks/useHealth").UseHealthResult;
}) {
  const [activeSection, setActiveSection] = useState(initialSingleHostSection);
  const [sidebarOverlayOpen, setSidebarOverlayOpen] = useState(false);
  const [isMobile, setIsMobile] = useState(false);
  const [revealItemId, setRevealItemId] = useState<string | undefined>();
  const [searchNavCounter, setSearchNavCounter] = useState(0);
  const mainContentRef = useRef<HTMLDivElement>(null);
  const hamburgerRef = useRef<HTMLButtonElement>(null);
  const pendingFocusItemRef = useRef<string | null>(null);
  /** Tracks whether the current section change came from a keyboard number
   *  key press. When true, the focus effect targets the sidebar nav control
   *  instead of main content, so the user's keyboard position stays in the
   *  sidebar after pressing 1-8. The focus effect clears it as it runs. */
  const keyboardNavRef = useRef<boolean>(false);
  /** Counts number-key jumps. A jump to the section already open changes
   *  no section, so this is what reruns the focus effect and the Sidebar's
   *  auto-expand for it. */
  const [numberKeyJumps, setNumberKeyJumps] = useState(0);

  // The active section, for focus moves that run after the render that
  // changed it (a frame later, or when a dialog closes).
  const activeSectionRef = useRef(activeSection);
  activeSectionRef.current = activeSection;

  /**
   * Focus the active section's first reviewable row, else its heading:
   * where a sidebar click, Back or Forward puts focus.
   */
  const focusSectionContent = useCallback(() => {
    const container = mainContentRef.current;
    if (!container) return;

    const section = activeSectionRef.current;

    // For version_changes, prefer context-item data rows over group header
    // rows (which also have role="row") per the approved spec.
    const preferContextItem = section === "version_changes";

    if (preferContextItem) {
      const firstContextItem = container.querySelector(
        '[data-testid^="context-item-"]',
      ) as HTMLElement | null;
      if (firstContextItem) {
        firstContextItem.focus();
        return;
      }
    }

    // Language packages: focus first environment row
    if (section === "language_packages") {
      const firstLangRow = container.querySelector(
        '[data-testid^="lang-env-row-"]',
      ) as HTMLElement | null;
      if (firstLangRow) {
        firstLangRow.focus();
        return;
      }
    }

    // Unmanaged files: focus first group header (data-focusable on group headers)
    if (section === "unmanaged_files") {
      const firstGroupHeader = container.querySelector(
        '[data-focusable="true"]',
      ) as HTMLElement | null;
      if (firstGroupHeader) {
        firstGroupHeader.focus();
        return;
      }
    }

    // Packages: the first group or package row the list shows. Its sort
    // header is a `role="row"` too, but not a focusable one.
    if (section === "packages") {
      const firstPackageRow =
        container.querySelector<HTMLElement>(PACKAGE_ROW_SELECTOR);
      if (firstPackageRow) {
        firstPackageRow.focus();
        return;
      }
    }

    // Mount points and Scheduled Tasks: the section heading, so a screen
    // reader hears the name and reads on into the intro line. MainContent
    // gives it tabIndex -1.
    if (HEADING_FOCUS_SECTIONS.has(section)) {
      const heading = container.querySelector<HTMLElement>("h2");
      if (heading) {
        heading.focus();
        return;
      }
    }

    // Only a row that can take focus: one with no tabindex cannot, and
    // focusing it would leave focus on the body.
    const firstRow = container.querySelector(
      '[role="row"][tabindex]',
    ) as HTMLElement | null;
    if (firstRow) {
      firstRow.focus();
      return;
    }

    if (!preferContextItem) {
      const firstContextItem = container.querySelector(
        '[data-testid^="context-item-"]',
      ) as HTMLElement | null;
      if (firstContextItem) {
        firstContextItem.focus();
        return;
      }
    }

    const heading = container.querySelector("h2, h3") as HTMLElement | null;
    if (heading) {
      heading.setAttribute("tabindex", "-1");
      heading.focus();
      return;
    }

    container.focus();
  }, []);

  useEffect(() => {
    // Read the number-key intent now, so it belongs to this navigation
    // and never carries over to the next one.
    const fromNumberKey = keyboardNavRef.current;
    keyboardNavRef.current = false;
    const focusedWhenScheduled = document.activeElement;
    let superseded = false;
    let stopNavFocusRetry: (() => void) | null = null;
    requestAnimationFrame(() => {
      if (superseded) return;
      if (pendingFocusItemRef.current) return;

      // Focus belongs to an open dialog; when it closes, the section
      // takes focus if it has nowhere to return to (below).
      if (isModalOpen()) return;

      if (focusMovedIntoTextField(focusedWhenScheduled)) return;

      // When navigation came from a keyboard number key press,
      // focus the sidebar nav control instead of main content.
      if (fromNumberKey) {
        stopNavFocusRetry = focusActiveNavItem(NAV_FOCUS_FRAMES);
        return;
      }

      focusSectionContent();
    });
    // A newer navigation takes over focus: this one's frame and any
    // number-key retry it started stop.
    return () => {
      superseded = true;
      stopNavFocusRetry?.();
    };
  }, [activeSection, numberKeyJumps, focusSectionContent]);
  useModalFocusFallback(focusSectionContent);

  useEffect(() => {
    const mql = window.matchMedia("(max-width: 1023px)");
    const handler = (e: MediaQueryListEvent | MediaQueryList) => {
      setIsMobile(e.matches);
      if (!e.matches) setSidebarOverlayOpen(false);
    };
    handler(mql);
    mql.addEventListener("change", handler);
    return () => mql.removeEventListener("change", handler);
  }, []);

  const view = useView();
  const sections = useSections();
  const groups = useGroups();
  const health = healthFromRouter;

  // Redirect retired section IDs to first section (handles stale session state).
  useEffect(() => {
    if (RETIRED_SECTIONS.includes(activeSection)) {
      setActiveSection("packages");
    }
  }, [activeSection]);

  const undoFocusRef = useRef<string | null>(null);

  // The view on screen, to compare with the view an Undo or Redo returns.
  // A ref, so a step that settles while others wait in the queue compares
  // against the latest view rather than the one its callback closed over.
  const shownViewRef = useRef(view.data);
  useEffect(() => {
    shownViewRef.current = view.data;
  }, [view.data]);
  // Set to a new object after every successful Undo or Redo, naming the
  // users whose record the step changed (possibly none). MainContent drops
  // the failures kept for those users.
  const [historyChange, setHistoryChange] = useState<HistoryChange>();

  const onMutationSuccess = useCallback(
    (result: ViewResponse, kind?: MutationKind) => {
      if (kind === "undo" || kind === "redo") {
        const users = changedUsers(
          shownViewRef.current?.users_groups_decisions,
          result.users_groups_decisions,
        );
        shownViewRef.current = result;
        setHistoryChange({ users });
      }
      view.publish(result);

      const testId = undoFocusRef.current;
      if (testId) {
        undoFocusRef.current = null;
        requestAnimationFrame(() => {
          const el = document.querySelector(`[data-testid="${testId}"]`);
          if (el instanceof HTMLElement) {
            el.focus();
          } else {
            const section = testId.includes("packages:")
              ? "packages"
              : "configs";
            const itemId = testId.replace("decision-item-", "");
            setActiveSection(section);
            pendingFocusItemRef.current = itemId;
          }
        });
      }
    },
    [view.publish],
  );

  // The last change the server refused, or that never reached it, shown
  // above the section. A failure a row or a toast already shows is not
  // reported here.
  const opFailure = useOpFailure();
  const reportOpFailure = opFailure.report;
  // The session file's save state from each view, and whether the
  // operator collapsed the failure on screen.
  const autosaveAlert = useAutosaveAlert();

  const onMutationError = useCallback(
    (err: Error) => {
      view.invalidate();
      console.error("Mutation failed:", err.message);
      reportOpFailure(err);
      undoFocusRef.current = null;
    },
    [view.invalidate, reportOpFailure],
  );

  // A section's own request failed and its row shows nothing of it.
  const onSectionMutationError = useCallback(
    (err: Error) => {
      console.error("Mutation failed:", err.message);
      reportOpFailure(err);
    },
    [reportOpFailure],
  );

  const mutation = useMutation(onMutationSuccess, onMutationError);

  // Batch toggles in flight. The guard lives here because the sidebar does
  // not stay mounted: the mobile overlay unmounts on close, and the desktop
  // sidebar unmounts when the viewport narrows.
  const batchGuard = usePendingGuard();

  /**
   * Batch-toggle all actionable items in a section group. A refusal is
   * shown on the page here, not by the sidebar: its announcer is for
   * screen readers only, and the overlay that holds it may be closed by
   * the time the request settles. The rejection still reaches the
   * sidebar, which announces a `nothing to change:` no-op and nothing
   * else.
   */
  const handleBatchToggle = useCallback(
    async (groupSlug: string, include: boolean) => {
      try {
        view.publish(await batchToggleGroup(groupSlug, include));
      } catch (err) {
        console.error("Batch toggle failed:", err);
        reportOpFailure(err);
        throw err;
      }
    },
    [view.publish, reportOpFailure],
  );

  // --- RPM upload ---
  const rpmUpload = useRpmUpload();
  const [uploadTarget, setUploadTarget] = useState<{
    name: string;
    arch: string;
  } | null>(null);
  const [batchUploadOpen, setBatchUploadOpen] = useState(false);
  const uploadTriggerRef = useRef<HTMLElement | null>(null);

  // Initialize rpmUpload from backend repoless_annotation fields
  useEffect(() => {
    if (view.data?.packages) {
      const repolessEntries = view.data.packages
        .filter((p) => p.entry.repoless_annotation)
        .map((p) => ({
          name: p.entry.name,
          arch: p.entry.arch,
          repoless_annotation: p.entry.repoless_annotation!,
          repoless_cached: p.entry.repoless_cached ?? false,
          uploaded: p.entry.uploaded ?? false,
        }));
      // Every view, even one with none: a package whose route a repo
      // switch restored has no annotation any more, and its upload
      // control must go with it.
      rpmUpload.initFromBackend(repolessEntries);
    }
  }, [view.data?.packages]); // eslint-disable-line react-hooks/exhaustive-deps

  // Derive per-row RPM upload states, merging hook state with view include state.
  // Keyed by `rpmUploadKey`, not "name.arch": two packages can join to one.
  const rpmRowStates = useMemo(() => {
    const states: Record<string, RpmUploadRowState> = {};
    for (const pkg of view.data?.packages ?? []) {
      const key = rpmUploadKey(pkg.entry);
      const state = rpmUpload.getRowState(pkg.entry);
      if (state) {
        const pkgIncluded = isIncluded(pkg.entry.disposition);
        if (state === "cached_excluded" && pkgIncluded) {
          states[key] = "cached_included";
        } else if (state === "uploaded_excluded" && pkgIncluded) {
          states[key] = "uploaded_included";
        } else {
          states[key] = state;
        }
      }
    }
    return states;
  }, [view.data?.packages, rpmUpload]); // eslint-disable-line react-hooks/exhaustive-deps

  const missingRpm = useMemo(
    () =>
      packagesMissingRpm(
        (view.data?.packages ?? []).map(({ entry }) => ({
          identity: entry,
          source_repo: entry.source_repo,
          disposition: entry.disposition,
        })),
        rpmRowStates,
        view.data?.repo_groups ?? [],
      ),
    [view.data, rpmRowStates],
  );

  // --- Language package + unmanaged file toggle callbacks ---
  const handleToggleLangEnv = useCallback(
    (ecosystem: string, path: string) => {
      const env = view.data?.language_packages?.find(
        (e) => e.ecosystem === ecosystem && e.path === path,
      );
      if (env) {
        mutation.mutate({
          op: "SetInclude",
          target: {
            item_id: { kind: "LanguageEnv", key: { ecosystem, path } },
            include: !isIncluded(env.disposition),
          },
        });
      }
    },
    [view.data?.language_packages, mutation],
  );

  const handleToggleUnmanagedFile = useCallback(
    (filePath: string) => {
      const allItems =
        view.data?.unmanaged_files?.flatMap((g) => g.items) ?? [];
      const item = allItems.find((i) => i.path === filePath);
      if (item) {
        mutation.mutate({
          op: "SetInclude",
          target: {
            item_id: { kind: "UnmanagedFile", key: { path: filePath } },
            include: !isIncluded(item.disposition),
          },
        });
      }
    },
    [view.data?.unmanaged_files, mutation],
  );

  const handleToggleUnmanagedGroup = useCallback(
    (directory: string, include: boolean) => {
      const group = view.data?.unmanaged_files?.find(
        (g) => g.directory === directory,
      );
      if (group) {
        for (const item of group.items) {
          mutation.mutate({
            op: "SetInclude",
            target: {
              item_id: { kind: "UnmanagedFile", key: { path: item.path } },
              include,
            },
          });
        }
      }
    },
    [view.data?.unmanaged_files, mutation],
  );

  const handleUnmanagedIncludeNone = useCallback(() => {
    const allItems = view.data?.unmanaged_files?.flatMap((g) => g.items) ?? [];
    for (const item of allItems) {
      if (isIncluded(item.disposition)) {
        mutation.mutate({
          op: "SetInclude",
          target: {
            item_id: { kind: "UnmanagedFile", key: { path: item.path } },
            include: false,
          },
        });
      }
    }
  }, [view.data?.unmanaged_files, mutation]);

  // --- Language package pin callbacks ---
  // Each returns its request, so the pin control can hold its pending guard
  // until the request settles. A refusal is reported here, on the page, and
  // resolves as `refused`, so the pin list announces only an applied pin.
  const handleSetPackagePin = useCallback(
    (
      ecosystem: string,
      envPath: string,
      pkg: string,
      version: string,
      pinned: boolean,
    ): Promise<PinOutcome> =>
      setPackagePin(ecosystem, envPath, pkg, version, pinned).then(
        (updated) => {
          view.publish(updated);
          return "applied";
        },
        (err: unknown) => {
          console.error("Failed to set package pin:", err);
          reportOpFailure(err);
          return "refused";
        },
      ),
    [view.publish, reportOpFailure],
  );

  const handleSetBulkPackagePin = useCallback(
    (ecosystem: string, envPath: string, pinned: boolean): Promise<PinOutcome> =>
      setBulkPackagePin(ecosystem, envPath, pinned).then(
        (updated) => {
          view.publish(updated);
          return "applied";
        },
        (err: unknown) => {
          console.error("Failed to set bulk package pin:", err);
          reportOpFailure(err);
          return "refused";
        },
      ),
    [view.publish, reportOpFailure],
  );

  // An upload or a removal moves the view's generation like any other
  // change, but the page has no view that includes it until it asks: the
  // server alone knows what a removal restores (the dnf-cache RPM an
  // upload had displaced). So each answers with its generation, and the
  // page refetches with that as its floor. Until a view at or past it
  // arrives, the row keeps the state the change gave it; a view requested
  // before the change, answering late, is not shown at all, even when the
  // refetch fails.
  const handleRemoveRpmUpload = useCallback(
    (pkg: PackageIdentity) => {
      rpmUpload.removeUpload(pkg).then(view.invalidateAt, (err: unknown) => {
        console.error("Failed to remove uploaded RPM:", err);
        reportOpFailure(err);
      });
    },
    [rpmUpload, view.invalidateAt, reportOpFailure],
  );

  const handleUploadRpm = useCallback(
    async (file: File) => {
      const result = await rpmUpload.uploadRpm(file);
      view.invalidateAt(result.generation);
      return result;
    },
    [rpmUpload, view.invalidateAt],
  );

  // A batch changes a row as each file is accepted, so the floor rises
  // with each one, before the next is sent; one refetch at the end then
  // brings everything the batch changed.
  const handleBatchUpload = useCallback(
    async (files: File[]) => {
      const { outcomes, generation } = await rpmUpload.uploadFiles(
        files,
        view.raiseFloor,
      );
      if (generation !== null) view.invalidateAt(generation);
      return outcomes;
    },
    [rpmUpload, view.raiseFloor, view.invalidateAt],
  );

  // The button clicked gets focus back when the dialog closes: a lookup by
  // its label could find a look-alike row's button, or fail on a quote.
  const handleUploadClick = useCallback(
    ({ name, arch }: PackageIdentity, trigger: HTMLElement) => {
      uploadTriggerRef.current = trigger;
      setUploadTarget({ name, arch });
    },
    [],
  );

  function getItemTestIdFromEntry(
    entry: AnnotatedTimelineEntry,
  ): string | null {
    if (entry.kind === "View") {
      if (entry.directive === "UngroupGroup") {
        return `group-row-${entry.group_name}`;
      }
      return null;
    }
    // kind === "Op"
    if (entry.op === "SetInclude") {
      const t = entry.target as {
        item_id: { kind: string; key: Record<string, string> };
        include: boolean;
      };
      if (t.item_id.kind === "Package") {
        return `decision-item-packages:${t.item_id.key.name}.${t.item_id.key.arch}`;
      }
      if (t.item_id.kind === "Config") {
        return `decision-item-configs:${t.item_id.key.path}`;
      }
    }
    // Legacy op format fallback
    if (entry.op === "ExcludePackage" || entry.op === "IncludePackage") {
      const t = entry.target as { name: string; arch: string };
      return `decision-item-packages:${t.name}.${t.arch}`;
    }
    if (entry.op === "ExcludeConfig" || entry.op === "IncludeConfig") {
      const t = entry.target as { path: string };
      return `decision-item-configs:${t.path}`;
    }
    return null;
  }

  const handleSetUndoFocusTarget = useCallback((testId: string | null) => {
    undoFocusRef.current = testId;
  }, []);

  const handleUndo = useCallback(() => {
    fetchOps()
      .then((ops) => {
        const lastActive = [...ops].reverse().find((o) => o.active);
        undoFocusRef.current = lastActive
          ? getItemTestIdFromEntry(lastActive)
          : null;
        mutation.undo();
      })
      .catch(() => {
        undoFocusRef.current = null;
        mutation.undo();
      });
  }, [mutation]);

  const handleRedo = useCallback(() => {
    fetchOps()
      .then((ops) => {
        const firstInactive = ops.find((o) => !o.active);
        undoFocusRef.current = firstInactive
          ? getItemTestIdFromEntry(firstInactive)
          : null;
        mutation.redo();
      })
      .catch(() => {
        undoFocusRef.current = null;
        mutation.redo();
      });
  }, [mutation]);

  // Bumped on each successful reset, so MainContent can drop what it
  // keeps for the records the reset replaced.
  const [resetCounter, setResetCounter] = useState(0);
  const handleReset = useCallback(async () => {
    try {
      const result = await resetDefaults();
      setResetCounter((n) => n + 1);
      onMutationSuccess(result);
    } catch (err) {
      view.invalidate();
      console.error("Reset failed:", err);
      reportOpFailure(err);
    }
  }, [view, onMutationSuccess, reportOpFailure]);

  const closeSidebarOverlay = useCallback(() => {
    setSidebarOverlayOpen(false);
    const focusedWhenScheduled = document.activeElement;
    requestAnimationFrame(() => {
      if (focusMovedIntoTextField(focusedWhenScheduled)) return;
      hamburgerRef.current?.focus();
    });
  }, []);

  const handleNavigateFromSearch = useCallback(
    (sectionId: string, itemId: string) => {
      pendingFocusItemRef.current = itemId;
      setRevealItemId(itemId);
      setActiveSection(sectionId);
      setSearchNavCounter((c) => c + 1);
      if (isMobile && sidebarOverlayOpen) closeSidebarOverlay();
    },
    [isMobile, sidebarOverlayOpen, closeSidebarOverlay],
  );
  const handleReviewPackage = useCallback(
    ({ name, arch }: PackageIdentity) =>
      handleNavigateFromSearch("packages", `${PACKAGE_ITEM_PREFIX}${name}.${arch}`),
    [handleNavigateFromSearch],
  );

  useEffect(() => {
    const itemId = pendingFocusItemRef.current;
    if (!itemId) return;

    requestAnimationFrame(() => {
      let el: HTMLElement | null;
      // The element that takes focus, when it is not `el` itself.
      let focusTarget: HTMLElement | null = null;
      if (itemId.startsWith(MACHINE_STATE_ITEM_PREFIX)) {
        // A machine-state row: its switch takes focus, or the row itself
        // when it has none (a withheld or locked row).
        el = elementByTestId(
          `${MACHINE_STATE_ROW_TESTID_PREFIX}${itemId.slice(MACHINE_STATE_ITEM_PREFIX.length)}`,
        );
        focusTarget =
          el?.querySelector<HTMLElement>(MACHINE_STATE_ROW_SWITCH_SELECTOR) ?? null;
      } else if (itemId.startsWith(REPO_ITEM_PREFIX)) {
        // A repo row under Repositories: its switch takes focus, or the
        // row itself when it has none.
        el = elementByTestId(
          `${REPO_ROW_TESTID_PREFIX}${itemId.slice(REPO_ITEM_PREFIX.length)}`,
        );
        focusTarget =
          el?.querySelector<HTMLElement>("input[role='switch']") ?? null;
      } else if (itemId.startsWith(PACKAGE_ITEM_PREFIX)) {
        // A package's row in the list or under its excluded repo, else its
        // row under Not carried, whose Include button takes focus, else its
        // place in the package group that shows it.
        const nameArch = itemId.slice(PACKAGE_ITEM_PREFIX.length);
        const found = findPackageRow(nameArch);
        el = found?.row ?? null;
        focusTarget = found?.focusTarget ?? null;
        if (!el) {
          el = elementByTestId(`${NOT_CARRIED_ROW_TESTID_PREFIX}${nameArch}`);
          focusTarget = el?.querySelector("button") ?? null;
        }
        el ??= findGroupMember(nameArch);
        // The view on screen has no row for it: the reveal ends here, or a
        // later view that has one would take focus from the operator.
        if (!el && activeSection === "packages" && view.data) {
          pendingFocusItemRef.current = null;
          setRevealItemId(undefined);
        }
      } else if (itemId.startsWith(USER_ITEM_PREFIX)) {
        // A user's card: the button that opens it takes focus.
        el = elementByTestId(
          `${USER_CARD_TESTID_PREFIX}${itemId.slice(USER_ITEM_PREFIX.length)}`,
        );
        focusTarget = el?.querySelector("button") ?? null;
      } else if (activeSection === "units") {
        // The units section names its rows by row key, not by test id
        // (spec § 6.11); an id that names no row finds nothing.
        const key = rowKeyForItemId(itemId);
        el = key === null ? null : elementByUnitKey(key);
      } else {
        // Try multiple testid patterns to find the target element:
        // decision items, context items, language env rows, drop-in and unit
        // rows, unmanaged items
        el = REVEAL_TESTID_PREFIXES.reduce<HTMLElement | null>(
          (found, prefix) => found ?? elementByTestId(`${prefix}${itemId}`),
          null,
        );
      }
      if (!el) return;

      pendingFocusItemRef.current = null;
      setRevealItemId(undefined);

      const hiddenAncestor = el.closest("[hidden]");
      if (hiddenAncestor) {
        const group = hiddenAncestor.closest(
          "[data-testid^='attention-group-']",
        );
        const toggle = group?.querySelector("button") as HTMLElement | null;
        toggle?.click();
        requestAnimationFrame(() => {
          el.scrollIntoView({ behavior: "smooth", block: "nearest" });
          el.classList.add("inspectah-highlight");
          (focusTarget ?? el).focus();
          setTimeout(() => el.classList.remove("inspectah-highlight"), 1500);
        });
      } else {
        el.scrollIntoView({ behavior: "smooth", block: "nearest" });
        el.classList.add("inspectah-highlight");
        (focusTarget ?? el).focus();
        setTimeout(() => el.classList.remove("inspectah-highlight"), 1500);
      }
    });
  }, [activeSection, view.data, searchNavCounter]);

  /** Section change from keyboard number key (1-8). Sets the ref so the
   *  focus effect targets the sidebar nav control instead of main content,
   *  and counts the jump so it expands its group and moves focus even when
   *  the section is already open. */
  const handleKeyboardNav = useCallback((sectionId: string) => {
    keyboardNavRef.current = true;
    setActiveSection(sectionId);
    setNumberKeyJumps((n) => n + 1);
  }, []);

  const handleSidebarSelect = useCallback(
    (sectionId: string) => {
      setActiveSection(sectionId);
      if (isMobile) closeSidebarOverlay();
    },
    [isMobile, closeSidebarOverlay],
  );

  // Back and Forward move between visited sections, handled as a sidebar
  // click is, so focus lands where a click would put it.
  const knownSections = useMemo(
    () =>
      groups.data
        ? [
            ...groups.data.flatMap((g) => g.sections.map((s) => s.id)),
            ...SECTION_ALIASES,
          ]
        : null,
    [groups.data],
  );
  useSectionHistory(activeSection, handleSidebarSelect, knownSections);

  // The Export dialog's not-carried link ("See all N not-carried packages in
  // Packages"): bring up the packages view and have the Not carried group
  // expand and scroll into view.
  const notCarriedReveal = useNotCarriedReveal(setActiveSection);

  // The Export dialog's machine-state link ("See all N machine-state files in
  // Configuration Files"): bring up Configuration and have the machine-state
  // block expand into view.
  const [revealMachineState, setRevealMachineState] = useState(false);
  const handleReviewMachineState = useCallback(() => {
    setActiveSection("config");
    setRevealMachineState(true);
  }, []);
  const handleMachineStateRevealed = useCallback(() => {
    setRevealMachineState(false);
  }, []);

  // The Export dialog fetched this view after a stale export. Show it in the
  // same render the dialog re-enables Export in, so the dialog's generation
  // is the one on screen; a refetch here would leave Export live at the old
  // generation until it landed.
  const handleExportViewUpdate = useCallback(
    (updatedView: ViewResponse) => {
      view.publish(updatedView);
    },
    [view.publish],
  );

  const viewLoading = view.loading && view.data === null;

  const initialLoadError =
    !view.loading && view.error && view.data === null
      ? view.error
      : !health.loading && health.error && health.data === null
        ? health.error
        : !sections.loading && sections.error && sections.data === null
          ? sections.error
          : !groups.loading && groups.error && groups.data === null
            ? groups.error
            : null;

  // The status region for save announcements stays the same node through
  // the initial error and the loaded layout, the loading state included:
  // each returns it second, after its own layout. The first view can
  // record a save failure while the error is on screen, and after Retry
  // the same failure is not announced again (autosave spec § 3).
  const announcer = (
    <AutosaveAnnouncer announcement={autosaveAlert.announcement} />
  );

  if (initialLoadError) {
    return (
      <>
        <Page className="inspectah-page">
          <PageSection>
            <EmptyState
              titleText="Failed to load"
              headingLevel="h2"
              data-testid="initial-load-error"
            >
              <EmptyStateBody>
                {initialLoadError.message ||
                  "Could not connect to the inspectah server."}
              </EmptyStateBody>
              <EmptyStateFooter>
                <Button
                  variant="primary"
                  onClick={() => {
                    view.refetch();
                    health.refetch();
                    sections.refetch();
                    groups.refetch();
                  }}
                >
                  Retry
                </Button>
              </EmptyStateFooter>
            </EmptyState>
          </PageSection>
        </Page>
        {announcer}
      </>
    );
  }

  const packageItems = view.data
    ? view.data.packages.map((p) => ({ type: "package" as const, data: p }))
    : [];
  const configItems = view.data
    ? view.data.config_files.map((c) => ({ type: "config" as const, data: c }))
    : [];

  return (
    <>
      <AppShell
        sidebar={null}
        containerfilePreview={view.data?.containerfile_preview}
        containerfileLoading={viewLoading}
        stats={view.data?.stats ?? null}
        generation={view.data?.generation ?? 0}
        sessionIsSensitive={view.data?.session_is_sensitive ?? false}
        onUndo={handleUndo}
        onRedo={handleRedo}
        onReset={handleReset}
        onExportComplete={handleExportViewUpdate}
        isPending={mutation.isPending}
        activeSection={activeSection}
        onNavigateSection={handleKeyboardNav}
        searchPackageItems={packageItems}
        searchConfigItems={configItems}
        searchUserDecisions={view.data?.users_groups_decisions}
        searchContextSections={sections.data}
        searchServiceDropins={view.data?.unit_dropins}
        searchUnitStates={view.data?.unit_states}
        searchDefaultTarget={view.data?.default_target}
        searchMountFindings={view.data?.mount_findings}
        searchManualLinks={view.data?.manual_links}
        searchUndeterminedInstalls={view.data?.undetermined_installs}
        searchLanguagePackageEnvs={view.data?.language_packages}
        searchUnmanagedFileGroups={view.data?.unmanaged_files}
        onSearchNavigate={handleNavigateFromSearch}
        groups={groups.data ?? undefined}
        unmatchedUploadCount={rpmUpload.unmatchedUploads.length}
        packagesMissingRpm={missingRpm}
        onReviewPackage={handleReviewPackage}
        notCarriedPackages={view.data?.not_carried_packages}
        notCarriedNotice={view.data?.not_carried_notice}
        onReviewNotCarried={notCarriedReveal.review}
        machineStateRows={view.data?.machine_state}
        machineStateSteps={view.data?.machine_state_steps}
        machineStateNotices={view.data?.machine_state_notices}
        onReviewMachineState={handleReviewMachineState}
        toolbarExtra={
          rpmUpload.needsUploadCount > 0 ? (
            <ToolbarItem>
              <Button
                variant="secondary"
                onClick={() => setBatchUploadOpen(true)}
                icon={<UploadIcon />}
              >
                Upload RPMs ({rpmUpload.needsUploadCount})
              </Button>
            </ToolbarItem>
          ) : undefined
        }
        hamburger={
          isMobile ? (
            <button
              ref={hamburgerRef}
              type="button"
              className="inspectah-hamburger"
              aria-label={
                sidebarOverlayOpen ? "Close navigation" : "Open navigation"
              }
              aria-expanded={sidebarOverlayOpen}
              aria-controls="inspectah-sidebar-overlay"
              onClick={() => setSidebarOverlayOpen((prev) => !prev)}
            >
              &#x2630;
            </button>
          ) : undefined
        }
      >
        {({
          sectionSearchOpen,
          onSectionSearchClose,
          filterClearCounter,
          searchSlot,
        }) => (
          <>
            {!isMobile && (
              <div className="inspectah-layout__sidebar">
                <Sidebar
                  activeSection={activeSection}
                  onSelect={handleSidebarSelect}
                  numberKeyJumps={numberKeyJumps}
                  sections={sections.data}
                  health={health.data}
                  viewData={view.data}
                  userDecisionCount={view.data?.users_groups_decisions?.length}
                  hasUnmanagedScan={view.data?.has_unmanaged_scan ?? false}
                  groups={groups.data}
                  searchSlot={searchSlot}
                  onBatchToggle={handleBatchToggle}
                  batchGuard={batchGuard}
                />
              </div>
            )}
            <div
              className="inspectah-layout__main"
              ref={mainContentRef}
              tabIndex={-1}
            >
              <AutosaveAlert alert={autosaveAlert} focusTargetRef={mainContentRef} />
              <OpFailureAlert
                failure={opFailure.failure}
                onDismiss={opFailure.dismiss}
              />
              <MainContent
                activeSection={activeSection}
                loading={viewLoading}
                viewData={view.data}
                sections={sections.data}
                // Every section passes the view a change or a refetch
                // answered with. A refetch here would leave the control
                // enabled at its old value until it landed, and for good
                // if it failed.
                onViewUpdate={view.publish}
                onMutationError={onSectionMutationError}
                sectionSearchOpen={sectionSearchOpen}
                onSectionSearchClose={onSectionSearchClose}
                filterClearCounter={filterClearCounter}
                resetCounter={resetCounter}
                historyChange={historyChange}
                revealItemId={revealItemId}
                onSetUndoFocusTarget={handleSetUndoFocusTarget}
                onNavigateToItem={handleNavigateFromSearch}
                onSelectSection={handleSidebarSelect}
                onToggleLangEnv={handleToggleLangEnv}
                onSetPackagePin={handleSetPackagePin}
                onSetBulkPackagePin={handleSetBulkPackagePin}
                onToggleUnmanagedFile={handleToggleUnmanagedFile}
                onToggleUnmanagedGroup={handleToggleUnmanagedGroup}
                onUnmanagedIncludeNone={handleUnmanagedIncludeNone}
                isPending={mutation.isPending}
                hasUnmanagedScan={view.data?.has_unmanaged_scan ?? false}
                rpmRowStates={rpmRowStates}
                onUploadClick={handleUploadClick}
                onRemoveRpmUpload={handleRemoveRpmUpload}
                revealNotCarried={notCarriedReveal.reveal}
                onNotCarriedRevealed={notCarriedReveal.onRevealed}
                revealMachineState={revealMachineState}
                onMachineStateRevealed={handleMachineStateRevealed}
              />
            </div>
            {isMobile && sidebarOverlayOpen && (
              <Sidebar
                activeSection={activeSection}
                onSelect={handleSidebarSelect}
                numberKeyJumps={numberKeyJumps}
                sections={sections.data}
                health={health.data}
                viewData={view.data}
                userDecisionCount={view.data?.users_groups_decisions?.length}
                hasUnmanagedScan={view.data?.has_unmanaged_scan ?? false}
                groups={groups.data}
                overlay
                onClose={closeSidebarOverlay}
                searchSlot={searchSlot}
                onBatchToggle={handleBatchToggle}
                batchGuard={batchGuard}
              />
            )}
          </>
        )}
      </AppShell>
      {announcer}

      <RpmUploadModal
        isOpen={uploadTarget !== null}
        packageName={uploadTarget?.name ?? ""}
        packageArch={uploadTarget?.arch ?? "x86_64"}
        onUpload={async (_name, file) => {
          if (uploadTarget) {
            return handleUploadRpm(file);
          }
        }}
        onClose={() => setUploadTarget(null)}
        triggerRef={uploadTriggerRef}
      />

      <RpmBatchUploadModal
        isOpen={batchUploadOpen}
        needsUploadPackages={rpmUpload.needsUploadPackages}
        onBatchUpload={handleBatchUpload}
        onClose={() => setBatchUploadOpen(false)}
      />
    </>
  );
}

export default App;
