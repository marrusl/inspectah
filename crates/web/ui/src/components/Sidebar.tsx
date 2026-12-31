import { useState, useEffect, useRef, useCallback, type ReactNode } from "react";
import {
  Nav,
  NavExpandable,
  NavItem,
  NavList,
  Badge,
  Content,
  Skeleton,
} from "@patternfly/react-core";
import type { PendingGuard } from "../hooks/usePendingGuard";
import type { ReferenceSection } from "../api/types";
import type { HealthResponse } from "../api/types";
import type { ViewResponse } from "../api/types";
import type { SectionGroupMeta } from "../api/types";
import { NavItemWithKebab, useExcludeAll } from "./ExcludeAll";
import { crontabSwitches } from "./crontabs";
import { sectionName } from "../catalog/sectionText";
import { sectionHref } from "./sectionHref";

/** localStorage key for persisting group expand/collapse state. */
const EXPANDED_STORAGE_KEY = "inspectah-sidebar-expanded";

/**
 * The sidebar link for a section that `/api/groups` does not list
 * (`SECTION_ALIASES` in `App.tsx`): `#configs` shows the Configuration
 * Files section and `#compose` the containers reference, so with either
 * open, that link is the current one.
 */
const ALIAS_LINK = new Map([
  ["configs", "config"],
  ["compose", "containers"],
]);

/**
 * What an Escape in the overlay belongs to before it closes the overlay: an
 * open Actions menu, on its button or in the menu, and a dialog. Each closes
 * itself. PatternFly puts the last two outside the sidebar's element, and
 * closes the menu after the overlay's own listener has run.
 */
const ABOVE_OVERLAY =
  '.inspectah-sidebar__kebab-toggle[aria-expanded="true"], .inspectah-sidebar__menu, [role="dialog"]';

export interface SidebarProps {
  activeSection: string;
  onSelect: (sectionId: string) => void;
  /**
   * Changes on each number-key jump, so a jump to the section already
   * open still expands its collapsed group.
   */
  numberKeyJumps?: number;
  sections: ReferenceSection[] | null;
  health: HealthResponse | null;
  /** View data for counting decision items (containers, tuning and others). */
  viewData?: ViewResponse | null;
  /** Number of user decisions (for the Users & Groups badge). */
  userDecisionCount?: number;
  /** Whether the snapshot was collected with --include-unmanaged. */
  hasUnmanagedScan?: boolean;
  /** Section groups from /api/groups. */
  groups?: SectionGroupMeta[] | null;
  /** When true, renders as a fixed overlay with backdrop. */
  overlay?: boolean;
  /** Called to close the overlay (Escape, backdrop click). */
  onClose?: () => void;
  /** Optional search component rendered at the top of the sidebar. */
  searchSlot?: ReactNode;
  /**
   * Callback for batch-toggling all actionable items in a group. The
   * owner shows a refusal on the page, since this sidebar may unmount
   * before the request settles; the sidebar announces only success and a
   * `nothing to change:` no-op.
   */
  onBatchToggle?: (groupSlug: string, include: boolean) => Promise<void>;
  /**
   * Batch toggles in flight, by the group or section slug the request
   * sends. The owner must outlive the sidebar: the mobile overlay unmounts
   * on close while its request is still running.
   */
  batchGuard: PendingGuard;
}

/**
 * A reference section's badge: grey and empty. A reference section is not
 * a work queue, so a count beside it would read as outstanding work (refine
 * UX convergence spec, badge differentiation). With nothing to read, it is
 * hidden from assistive technology.
 */
export function ReferenceBadge({ sectionId }: { sectionId: string }) {
  return (
    <Badge isRead aria-hidden="true" data-testid={`reference-badge-${sectionId}`} />
  );
}

/**
 * A triage section's decision count as badge text, "..." while its data
 * loads, or `null` for a section this sidebar does not count. That is a
 * section with no rule to count it (Kernel & Boot, Security & Access
 * Control, Non-RPM Software), and Packages, Configuration Files and
 * Services, whose row totals are always large on a real host and never
 * move as the operator decides. An uncounted section shows the reference
 * badge and is never announced as cleared: only a computed "0" means no
 * decisions remain.
 */
function decisionCount(
  id: string,
  userDecisionCount?: number,
  viewData?: ViewResponse | null,
): string | null {
  if (id === "users_groups") {
    return userDecisionCount != null ? String(userDecisionCount) : "...";
  }
  // The personal crontabs' switches: a cron file under `/etc` is decided in
  // Configuration Files, and a timer in Systemd units.
  if (id === "scheduled_tasks") {
    return viewData ? String(crontabSwitches(viewData.cron_files).length) : "...";
  }
  // Tuned and kernel argument rows: the sysctl panel holds no decisions.
  if (id === "system_tuning") {
    if (!viewData) return "...";
    return String(viewData.tuned.length + viewData.kernel_arguments.length);
  }
  if (id === "containers") {
    if (!viewData) return "...";
    return String(viewData.quadlets.length + viewData.flatpaks.length);
  }
  if (id === "language_packages") {
    if (!viewData) return "...";
    return String(viewData.language_packages?.length ?? 0);
  }
  if (id === "unmanaged_files") {
    if (!viewData) return "...";
    return String(viewData.unmanaged_files?.length ?? 0);
  }
  return null;
}

function getInitialExpanded(): Record<string, boolean> {
  try {
    const stored = localStorage.getItem(EXPANDED_STORAGE_KEY);
    if (stored) return JSON.parse(stored);
  } catch {
    /* ignore malformed localStorage */
  }
  return {};
}

export function Sidebar({
  activeSection: openSection,
  onSelect,
  numberKeyJumps,
  sections,
  health,
  viewData,
  userDecisionCount,
  groups,
  hasUnmanagedScan = false,
  overlay = false,
  onClose,
  searchSlot,
  onBatchToggle,
  batchGuard,
}: SidebarProps) {
  // The id of the link that leads to the open section.
  const activeSection = ALIAS_LINK.get(openSection) ?? openSection;
  const sidebarRef = useRef<HTMLElement>(null);
  const [expandedGroups, setExpandedGroups] = useState<
    Record<string, boolean>
  >(getInitialExpanded);
  const [clearedState, setClearedState] = useState<Record<string, boolean>>({});

  // Not shared with the per-item toggles in the main view.
  const excludeAll = useExcludeAll(
    viewData?.batch_exclude_targets,
    onBatchToggle,
    batchGuard,
  );
  const handleExcludeAllKey = excludeAll.handleKeyDown;

  // Auto-expand the group containing the active section when navigating.
  // This ensures keyboard (1-8) and search navigation reveal the target
  // section even if the user previously collapsed its parent group. A
  // number key for the section already open changes only
  // `numberKeyJumps`, which is why it is a dependency.
  useEffect(() => {
    if (!groups) return;
    const parentGroup = groups.find(
      (g) =>
        g.sections.length > 1 &&
        g.sections.some((s) => s.id === activeSection),
    );
    if (!parentGroup) return;

    setExpandedGroups((prev) => {
      // Default is expanded (true), so only act when explicitly collapsed
      if (prev[parentGroup.slug] ?? true) return prev;
      const next = { ...prev, [parentGroup.slug]: true };
      try {
        localStorage.setItem(EXPANDED_STORAGE_KEY, JSON.stringify(next));
      } catch {
        /* ignore */
      }
      return next;
    });
  }, [activeSection, groups, numberKeyJumps]);

  // Focus trap and Escape handler for overlay mode
  useEffect(() => {
    if (!overlay) return;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if ((e.target as Element).closest(ABOVE_OVERLAY)) return;
        onClose?.();
        return;
      }

      // Focus trap: cycle through focusable elements
      if (e.key === "Tab") {
        const sidebar = sidebarRef.current;
        if (!sidebar) return;
        const focusable = sidebar.querySelectorAll<HTMLElement>(
          'a, button, [tabindex]:not([tabindex="-1"])',
        );
        if (focusable.length === 0) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };

    document.addEventListener("keydown", handleKeyDown);

    // Focus first nav link on open
    const sidebar = sidebarRef.current;
    if (sidebar) {
      const firstLink = sidebar.querySelector<HTMLElement>("a, button");
      firstLink?.focus();
    }

    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [overlay, onClose]);

  const handleBackdropClick = useCallback(() => {
    onClose?.();
  }, [onClose]);

  const handleNavToggle = useCallback(
    (
      _event: React.MouseEvent<HTMLButtonElement>,
      toggledItem: { groupId: number | string; isExpanded: boolean },
    ) => {
      const slug = String(toggledItem.groupId);
      const isCollapsing = !toggledItem.isExpanded;

      setExpandedGroups((prev) => {
        const next = { ...prev, [slug]: toggledItem.isExpanded };
        try {
          localStorage.setItem(EXPANDED_STORAGE_KEY, JSON.stringify(next));
        } catch {
          /* ignore */
        }
        return next;
      });

      // Focus restoration: when collapsing a group that contains the
      // active section, move focus to the group heading button so the
      // user doesn't lose their place. aria-current stays on the
      // (now hidden) child NavItem and content keeps showing.
      if (isCollapsing && groups) {
        const group = groups.find((g) => g.slug === slug);
        if (group?.sections.some((s) => s.id === activeSection)) {
          requestAnimationFrame(() => {
            const groupEl = document.getElementById(slug);
            const headingBtn = groupEl?.querySelector("button");
            (headingBtn as HTMLElement | null)?.focus();
          });
        }
      }
    },
    [activeSection, groups],
  );

  /** ArrowDown on a group heading focuses the first child when expanded.
   *  This completes the heading row Tab order contract:
   *  group label -> kebab menu (if present) -> no more stops.
   *  ArrowDown moves into children; ArrowUp on first child returns to heading.
   *
   *  Ctrl+Shift+X (or Cmd+Shift+X) is "Exclude all". There is no include
   *  shortcut: "Include all" was removed (spec § 9.1). */
  const handleSidebarKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      const target = e.target as HTMLElement;

      handleExcludeAllKey(e);

      if (e.key === "ArrowDown" && target.tagName === "BUTTON") {
        // Only act on NavExpandable toggle buttons (identified by aria-expanded)
        if (target.getAttribute("aria-expanded") === "true") {
          const parentLi = target.closest("li");
          if (!parentLi) return;
          const firstChildLink = parentLi.querySelector(
            "section a, ul a",
          ) as HTMLElement | null;
          if (firstChildLink) {
            e.preventDefault();
            firstChildLink.focus();
          }
        }
      }

      if (e.key === "ArrowUp") {
        // From first child back to group heading
        const link = target.closest("a");
        if (!link) return;
        const section = link.closest("section");
        if (!section) return;
        const allLinks = section.querySelectorAll("a");
        if (allLinks.length > 0 && allLinks[0] === link) {
          const parentLi = section.closest("li");
          const headingBtn = parentLi?.querySelector(
            ":scope > button",
          ) as HTMLElement | null;
          if (headingBtn) {
            e.preventDefault();
            headingBtn.focus();
          }
        }
      }
    },
    [handleExcludeAllKey],
  );

  /** Decision count for a triage section's badge. */
  const badge = useCallback(
    (sectionId: string): string | null =>
      decisionCount(sectionId, userDecisionCount, viewData),
    [userDecisionCount, viewData],
  );

  /** Track cleared state (count === "0") for triage sections with aria-live announcements. */
  useEffect(() => {
    if (!groups) return;
    const newClearedState: Record<string, boolean> = {};
    groups.forEach((group) => {
      group.sections.forEach((sec) => {
        if (sec.is_triage) {
          const count = decisionCount(sec.id, userDecisionCount, viewData);
          const isCleared = count === "0";
          newClearedState[sec.id] = isCleared;
        }
      });
    });
    setClearedState(newClearedState);
  }, [groups, userDecisionCount, viewData, sections]);

  const renderNavContent = () => {
    if (!groups) {
      return (
        <>
          <Skeleton width="80%" />
          <Skeleton width="60%" />
          <Skeleton width="70%" />
        </>
      );
    }

    // Each section's name resolved once: the UI catalog's, else the
    // server's label, else the id (storage mounts spec § 11.4).
    const namedGroups = groups.map((group) => ({
      ...group,
      sections: group.sections.map((sec) => ({
        ...sec,
        label: sectionName(sec.id, sec.label),
      })),
    }));

    const items = namedGroups.map((group) => {
      // Identity batch-toggle deferred — handler only covers groups, not individual users
      const hasKebab = group.has_actionable_sections && group.slug !== "identity";

      if (group.sections.length === 1) {
        // Singleton group — render as a plain NavItem (no chevron)
        const sec = group.sections[0];
        const badgeText = sec.is_triage ? badge(sec.id) : undefined;
        const isCleared = sec.is_triage && clearedState[sec.id];

        // Badge and announcement after the label. NavItem treats a single
        // element child as its link, so the label stays a separate child.
        const linkExtras = (
          <>
            {sec.is_triage && badgeText != null ? (
              <Badge aria-label={`${badgeText} decisions`}>{badgeText}</Badge>
            ) : (
              <ReferenceBadge sectionId={sec.id} />
            )}
            {isCleared && (
              <span className="pf-v6-screen-reader" aria-live="polite">
                {sec.label}: 0 decisions remaining
              </span>
            )}
          </>
        );

        const kebab = hasKebab ? excludeAll.menuFor(group.slug, group.label) : null;
        if (kebab) {
          return (
            <NavItemWithKebab
              key={sec.id}
              sectionId={sec.id}
              isActive={activeSection === sec.id}
              onSelect={onSelect}
              groupSlug={group.slug}
              groupLabel={group.label}
              kebab={kebab}
            >
              {sec.label}{" "}
              {linkExtras}
            </NavItemWithKebab>
          );
        }

        return (
          <NavItem
            key={sec.id}
            itemId={sec.id}
            to={sectionHref(sec.id)}
            preventDefault
            isActive={activeSection === sec.id}
            aria-current={activeSection === sec.id ? "page" : undefined}
            onClick={() => onSelect(sec.id)}
          >
            {sec.label}{" "}
            {linkExtras}
          </NavItem>
        );
      }

      // Multi-section group — NavExpandable with child NavItems.
      // Batch-toggle menus are anchored per-section (not at the group
      // heading) so that "Exclude all" for config files
      // appears next to "Configuration Files", not "System Configuration".
      const groupIsActive = group.sections.some(
        (s) => activeSection === s.id,
      );

      return (
        <NavExpandable
          key={group.slug}
          title={group.label}
          groupId={group.slug}
          isExpanded={expandedGroups[group.slug] ?? true}
          isActive={groupIsActive}
          id={group.slug}
        >
          {group.sections.map((sec) => {
            const badgeText = sec.is_triage ? badge(sec.id) : undefined;
            const isCleared = sec.is_triage && clearedState[sec.id];
            const secKebab =
              hasKebab && sec.is_triage ? excludeAll.menuFor(sec.id, sec.label) : null;

            // Badge and announcement after the label. NavItem treats a single
            // element child as its link, so the label stays a separate child.
            const linkExtras = (
              <>
                {sec.is_triage && badgeText != null ? (
                  <Badge aria-label={`${badgeText} decisions`}>{badgeText}</Badge>
                ) : (
                  <ReferenceBadge sectionId={sec.id} />
                )}
                {isCleared && (
                  <span className="pf-v6-screen-reader" aria-live="polite">
                    {sec.label}: 0 decisions remaining
                  </span>
                )}
              </>
            );

            if (secKebab) {
              return (
                <NavItemWithKebab
                  key={sec.id}
                  sectionId={sec.id}
                  isActive={activeSection === sec.id}
                  onSelect={onSelect}
                  groupSlug={sec.id}
                  groupLabel={sec.label}
                  kebab={secKebab}
                >
                  {sec.label}{" "}
                  {linkExtras}
                </NavItemWithKebab>
              );
            }

            return (
              <NavItem
                key={sec.id}
                itemId={sec.id}
                to={sectionHref(sec.id)}
                preventDefault
                isActive={activeSection === sec.id}
                aria-current={activeSection === sec.id ? "page" : undefined}
                onClick={() => onSelect(sec.id)}
              >
                {sec.label}{" "}
                {linkExtras}
              </NavItem>
            );
          })}
          {/* Its own list item: NavExpandable's children sit in a <ul>. */}
          {group.slug === "software" && !hasUnmanagedScan && (
            <li>
              <Content
                component="small"
                className="inspectah-sidebar__hint"
                data-testid="unmanaged-hint"
              >
                Unmanaged files not scanned. Re-run with{" "}
                <code>--include-unmanaged</code> to review.
              </Content>
            </li>
          )}
        </NavExpandable>
      );
    });

    // NavList supplies the <ul> the top-level items belong in; Nav alone
    // renders only the <nav>.
    return <NavList>{items}</NavList>;
  };

  const sidebarContent = (
    <nav
      className={`inspectah-sidebar${overlay ? " inspectah-sidebar--overlay" : ""}`}
      aria-label="Section navigation"
      id={overlay ? "inspectah-sidebar-overlay" : undefined}
      ref={sidebarRef}
      onKeyDown={handleSidebarKeyDown}
    >
      <div className="inspectah-sidebar__host">
        {health ? (
          <>
            {health.host.hostname && (
              <Content component="p">
                <strong>{health.host.hostname}</strong>
              </Content>
            )}
            <Content component="small">
              {health.host.os_name} {health.host.os_version}
            </Content>
          </>
        ) : (
          <Skeleton width="80%" />
        )}
      </div>
      {searchSlot}
      <Nav aria-label="Sections" onToggle={handleNavToggle}>
        {renderNavContent()}
      </Nav>
      {excludeAll.announcer}
    </nav>
  );

  if (overlay) {
    return (
      <>
        <div
          className="inspectah-sidebar-backdrop"
          onClick={handleBackdropClick}
          data-testid="sidebar-backdrop"
        >
          <div onClick={(e) => e.stopPropagation()}>{sidebarContent}</div>
        </div>
        {excludeAll.confirmDialog}
      </>
    );
  }

  return (
    <>
      {sidebarContent}
      {excludeAll.confirmDialog}
    </>
  );
}
