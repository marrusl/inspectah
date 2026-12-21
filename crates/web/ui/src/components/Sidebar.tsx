import { isIncluded } from "../api/disposition";
import { useState, useEffect, useRef, useCallback, type ReactNode } from "react";
import {
  Nav,
  NavExpandable,
  NavItem,
  NavList,
  Badge,
  Content,
  Skeleton,
  Dropdown,
  DropdownItem,
  DropdownList,
  MenuToggle,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
  Button,
} from "@patternfly/react-core";
import { EllipsisVIcon } from "@patternfly/react-icons";
import type { PendingGuard } from "../hooks/usePendingGuard";
import { useLiveAnnouncement } from "../hooks/useLiveAnnouncement";
import type { ReferenceSection } from "../api/types";
import type { HealthResponse } from "../api/types";
import type { ViewResponse } from "../api/types";
import type { SectionGroupMeta } from "../api/types";
import { ApiError } from "../api/types";
import { NOTHING_TO_CHANGE_PREFIX } from "./repoControl";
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
 * The batch slugs whose toggle reaches the unit rows. The server's units
 * bulk toggle leaves the default target out: it keeps its own toggle.
 */
const UNIT_BATCH_SLUGS = new Set(["units", "services-scheduling"]);

/**
 * What a batch toggle on `slug` reaches, as its menu and announcement say
 * it: everything, or everything but a default target the view holds.
 */
function batchScope(slug: string, viewData?: ViewResponse | null): string {
  return UNIT_BATCH_SLUGS.has(slug) && viewData?.default_target
    ? "all except the default target"
    : "all";
}

/**
 * Whether "Exclude all" on `slug` has a row to exclude in the live view.
 * The server counts the rows its batch would exclude, so an all-advisory
 * section, or one with no decision row at all, offers no action that
 * would change nothing; before the view loads, nothing is offered.
 */
function hasExcludeTarget(slug: string, viewData?: ViewResponse | null): boolean {
  return (viewData?.batch_exclude_targets[slug] ?? 0) > 0;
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
  sections?: ReferenceSection[] | null,
): string | null {
  if (id === "users_groups") {
    return userDecisionCount != null ? String(userDecisionCount) : "...";
  }
  // Every generated-timer toggle the section renders (§ 9.4): a row whose
  // generated timer the view holds, less one excluded with its cron job,
  // which shows a reason in place of a toggle.
  if (id === "scheduled_tasks") {
    if (!sections || !viewData) return "...";
    const timers = new Map(viewData.generated_timers.map((t) => [t.name, t]));
    const sec = sections.find((s) => s.id === id);
    const items = [
      ...(sec?.items ?? []),
      ...(sec?.subsections ?? []).flatMap((sub) => sub.items),
    ];
    return String(
      items.filter((item) => {
        const timer =
          item.generated_timer === undefined ? undefined : timers.get(item.generated_timer);
        return timer !== undefined && !(!isIncluded(timer.disposition) && timer.cron_job_excluded);
      }).length,
    );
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

/**
 * A section link with its batch-action kebab beside it, as one list item.
 *
 * PatternFly's NavItem renders its own `<li>` and puts its children inside
 * the link, so it has no room for a second control. Wrapping a NavItem and
 * the kebab in a `<div>` put a non-list-item straight inside the nav list
 * (axe aria-required-children and listitem). This renders the `<li>` and
 * link NavItem would, with PatternFly's nav classes, and the kebab inside
 * the same item.
 *
 * The `data-group-*` attributes are what Ctrl+Shift+X looks up from the
 * focused link.
 */
function NavItemWithKebab({
  sectionId,
  isActive,
  onSelect,
  groupSlug,
  groupLabel,
  kebab,
  children,
}: {
  sectionId: string;
  isActive: boolean;
  onSelect: (sectionId: string) => void;
  groupSlug: string;
  groupLabel: string;
  kebab: ReactNode;
  children: ReactNode;
}) {
  return (
    <li
      className="pf-v6-c-nav__item inspectah-sidebar__group-wrapper inspectah-sidebar__group-wrapper--singleton"
      data-group-slug={groupSlug}
      data-group-actionable="true"
      data-group-label={groupLabel}
    >
      <a
        href={sectionHref(sectionId)}
        className={isActive ? "pf-v6-c-nav__link pf-m-current" : "pf-v6-c-nav__link"}
        aria-current={isActive ? "page" : undefined}
        onClick={(e) => {
          e.preventDefault();
          onSelect(sectionId);
        }}
      >
        <span className="pf-v6-c-nav__link-text">{children}</span>
      </a>
      {kebab}
    </li>
  );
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

  // --- Batch-toggle state ---
  const [openMenuSlug, setOpenMenuSlug] = useState<string | null>(null);
  // Not shared with the per-item toggles in the main view.
  const { pendingKeys: batchPending, runGuarded: runBatch } = batchGuard;
  const [pkgConfirmSlug, setPkgConfirmSlug] = useState<string | null>(null);
  const [batchAnnouncement, announceBatch] = useLiveAnnouncement();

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

  /** Execute "Exclude all" and announce the result. It is the only bulk
   *  action: an include of every row has no request (spec § 9.1). */
  const executeBatchExclude = useCallback(
    (groupSlug: string, groupLabel: string) => {
      if (!onBatchToggle) return;
      // What the batch leaves out, a default target the view holds, said
      // in both the success and the no-op announcement.
      const except =
        batchScope(groupSlug, viewData) === "all" ? "" : " except the default target";
      runBatch(groupSlug, () =>
        onBatchToggle(groupSlug, false)
          .then(() => announceBatch(`All items${except} excluded from ${groupLabel}`))
          .catch((err: unknown) => {
            // A 422 `nothing to change:` is the server refusing a batch
            // whose rows are all already excluded: nothing failed. Any
            // other refusal is the owner's to show, on the page.
            if (
              err instanceof ApiError &&
              err.status === 422 &&
              err.message.startsWith(NOTHING_TO_CHANGE_PREFIX)
            ) {
              announceBatch(
                `Nothing to change in ${groupLabel}: all items${except} are already excluded`,
              );
            }
          }),
      );
    },
    [announceBatch, onBatchToggle, runBatch, viewData],
  );

  /** Handle "Exclude all", gating Packages behind confirmation. */
  const handleBatchAction = useCallback(
    (groupSlug: string, groupLabel: string) => {
      setOpenMenuSlug(null);
      if (groupSlug === "packages-group") {
        setPkgConfirmSlug(groupSlug);
        return;
      }
      executeBatchExclude(groupSlug, groupLabel);
    },
    [executeBatchExclude],
  );

  /** Confirm Packages exclude from the safety dialog. */
  const handlePkgConfirm = useCallback(() => {
    const slug = pkgConfirmSlug;
    if (!slug) return;
    const group = groups?.find((g) => g.slug === slug);
    setPkgConfirmSlug(null);
    executeBatchExclude(slug, group?.label ?? slug);
  }, [pkgConfirmSlug, groups, executeBatchExclude]);

  /** ArrowDown on a group heading focuses the first child when expanded.
   *  This completes the heading row Tab order contract:
   *  group label -> kebab menu (if present) -> no more stops.
   *  ArrowDown moves into children; ArrowUp on first child returns to heading.
   *
   *  Ctrl+Shift+X (or Cmd+Shift+X): "Exclude all" when a section that
   *  offers it has focus: only those render the actionable wrapper, so it
   *  is a no-op on reference-only groups and on a section the live view
   *  gives nothing to exclude. There is no include shortcut: "Include all" was removed
   *  (spec § 9.1). */
  const handleSidebarKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      const target = e.target as HTMLElement;

      // --- Ctrl+Shift+X: exclude the focused group ---
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey) {
        const key = e.key.toLowerCase();
        if (key === "x") {
          const wrapper = target.closest<HTMLElement>(
            "[data-group-slug][data-group-actionable]",
          );
          if (wrapper) {
            e.preventDefault();
            const slug = wrapper.getAttribute("data-group-slug")!;
            const label = wrapper.getAttribute("data-group-label")!;
            handleBatchAction(slug, label);
          }
        }
      }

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
    [handleBatchAction],
  );

  /** Decision count for a triage section's badge. */
  const badge = useCallback(
    (sectionId: string): string | null =>
      decisionCount(sectionId, userDecisionCount, viewData, sections),
    [sections, userDecisionCount, viewData],
  );

  /** Track cleared state (count === "0") for triage sections with aria-live announcements. */
  useEffect(() => {
    if (!groups) return;
    const newClearedState: Record<string, boolean> = {};
    groups.forEach((group) => {
      group.sections.forEach((sec) => {
        if (sec.is_triage) {
          const count = decisionCount(sec.id, userDecisionCount, viewData, sections);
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
      const hasKebab = group.has_actionable_sections && !!onBatchToggle && group.slug !== "identity";
      const isPending = batchPending.has(group.slug);
      const isMenuOpen = openMenuSlug === group.slug;

      /** Render the kebab action menu for a triage group. */
      const kebabMenu = hasKebab ? (
        <span
          className="inspectah-sidebar__kebab"
          onClick={(e) => e.stopPropagation()}
          onKeyDown={(e) => e.stopPropagation()}
        >
          <Dropdown
            isOpen={isMenuOpen}
            onSelect={(_event, value) => {
              setOpenMenuSlug(null);
              if (value === "exclude") {
                handleBatchAction(group.slug, group.label);
              }
            }}
            onOpenChange={(open) =>
              setOpenMenuSlug(open ? group.slug : null)
            }
            popperProps={{ position: "right" }}
            toggle={(toggleRef) => (
              <MenuToggle
                ref={toggleRef}
                variant="plain"
                onClick={(e) => {
                  e.stopPropagation();
                  e.preventDefault();
                  setOpenMenuSlug(isMenuOpen ? null : group.slug);
                }}
                isExpanded={isMenuOpen}
                isDisabled={isPending}
                aria-label={`Actions for ${group.label}`}
                data-testid={`kebab-${group.slug}`}
                className="inspectah-sidebar__kebab-toggle"
              >
                <EllipsisVIcon />
              </MenuToggle>
            )}
          >
            <DropdownList>
              <DropdownItem
                key="exclude"
                value="exclude"
                isDisabled={isPending}
                data-testid={`exclude-all-${group.slug}`}
              >
                Exclude {batchScope(group.slug, viewData)}
              </DropdownItem>
            </DropdownList>
          </Dropdown>
        </span>
      ) : null;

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

        if (hasKebab && hasExcludeTarget(group.slug, viewData)) {
          return (
            <NavItemWithKebab
              key={sec.id}
              sectionId={sec.id}
              isActive={activeSection === sec.id}
              onSelect={onSelect}
              groupSlug={group.slug}
              groupLabel={group.label}
              kebab={kebabMenu}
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

      /** Build a per-section kebab for a triage section inside a multi-section group. */
      const sectionKebab = (sec: { id: string; label: string; is_triage: boolean }) => {
        if (!sec.is_triage || !onBatchToggle || !hasExcludeTarget(sec.id, viewData)) {
          return null;
        }
        const secMenuOpen = openMenuSlug === sec.id;
        const secPending = batchPending.has(sec.id);
        return (
          <span
            className="inspectah-sidebar__kebab"
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => e.stopPropagation()}
          >
            <Dropdown
              isOpen={secMenuOpen}
              onSelect={(_event, value) => {
                setOpenMenuSlug(null);
                if (value === "exclude") {
                  handleBatchAction(sec.id, sec.label);
                }
              }}
              onOpenChange={(open) =>
                setOpenMenuSlug(open ? sec.id : null)
              }
              popperProps={{ position: "right" }}
              toggle={(toggleRef) => (
                <MenuToggle
                  ref={toggleRef}
                  variant="plain"
                  onClick={(e) => {
                    e.stopPropagation();
                    e.preventDefault();
                    setOpenMenuSlug(secMenuOpen ? null : sec.id);
                  }}
                  isExpanded={secMenuOpen}
                  isDisabled={secPending}
                  aria-label={`Actions for ${sec.label}`}
                  data-testid={`kebab-${sec.id}`}
                  className="inspectah-sidebar__kebab-toggle"
                >
                  <EllipsisVIcon />
                </MenuToggle>
              )}
            >
              <DropdownList>
                <DropdownItem
                  key="exclude"
                  value="exclude"
                  isDisabled={secPending}
                  data-testid={`exclude-all-${sec.id}`}
                >
                  Exclude {batchScope(sec.id, viewData)}
                </DropdownItem>
              </DropdownList>
            </Dropdown>
          </span>
        );
      };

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
            const secKebab = hasKebab ? sectionKebab(sec) : null;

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
      {/* Polite: each result answers the key the user just pressed
          rather than interrupting unprompted. A refusal is not said here;
          the owner shows it on the page. */}
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        className="pf-v6-screen-reader"
        data-testid="batch-toggle-announce"
      >
        <span key={batchAnnouncement.id}>{batchAnnouncement.text}</span>
      </div>
    </nav>
  );

  const pkgConfirmModal = pkgConfirmSlug ? (
    <Modal
      isOpen
      onClose={() => setPkgConfirmSlug(null)}
      aria-label="Confirm package exclusion"
      variant="small"
      data-testid="packages-confirm-modal"
    >
      <ModalHeader title="Exclude all packages?" />
      <ModalBody>
        This will exclude all packages, producing an image missing critical
        runtime dependencies. Continue?
      </ModalBody>
      <ModalFooter>
        <Button
          variant="danger"
          onClick={handlePkgConfirm}
          data-testid="packages-confirm-yes"
        >
          Exclude all
        </Button>
        <Button variant="link" onClick={() => setPkgConfirmSlug(null)}>
          Cancel
        </Button>
      </ModalFooter>
    </Modal>
  ) : null;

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
        {pkgConfirmModal}
      </>
    );
  }

  return (
    <>
      {sidebarContent}
      {pkgConfirmModal}
    </>
  );
}
