import { useLayoutEffect, useRef } from "react";
import { Nav, NavGroup, NavItem, NavList, Badge } from "@patternfly/react-core";
import { sectionHref } from "../sectionHref";
import { ReferenceBadge } from "../Sidebar";
import { NavItemWithKebab, useExcludeAll } from "../ExcludeAll";
import type { PendingGuard } from "../../hooks/usePendingGuard";
import type {
  AggregateSection,
  AggregateSectionStats,
  SectionGroupMeta,
} from "../../api/types";

export interface AggregateSidebarProps {
  sections: AggregateSection[];
  /** The server's counts per section id (spec § 9.3 item 1). */
  stats: Record<string, AggregateSectionStats>;
  /** The groups endpoint's registry, or null until it has loaded. */
  groups: SectionGroupMeta[] | null;
  activeSection: string;
  onSelect: (sectionId: string) => void;
  searchSlot?: React.ReactNode;
  /** The view's `batch_exclude_targets`. */
  excludeTargets: Record<string, number>;
  /** Excludes every item of a section; rejects when it did not. */
  onExcludeAll: (sectionId: string) => Promise<void>;
  /** The "Exclude all" requests in flight, by section id. */
  excludeAllGuard: PendingGuard;
}

interface SidebarEntry {
  id: string;
  label: string;
  /** The registry's triage flag; unknown in the flat list before it loads. */
  isTriage?: boolean;
}

interface SidebarGroup {
  slug: string;
  label: string;
  entries: SidebarEntry[];
}

/**
 * The sidebar's groups: the registry's, in its order, each with the
 * member sections the aggregate sent, joined by section id (spec § 9.3
 * item 3). A registry section the aggregate does not send is hidden, and
 * a group left with none is too.
 */
function sidebarGroups(
  groups: SectionGroupMeta[],
  sections: AggregateSection[],
): SidebarGroup[] {
  const sent = new Set(sections.map((s) => s.id));
  return groups
    .map((group) => ({
      slug: group.slug,
      label: group.label,
      entries: group.sections
        .filter((s) => sent.has(s.id))
        // Every section the fleet sends has a registry label; a section
        // whose name is a catalog key is never sent here.
        .map((s) => ({ id: s.id, label: s.label ?? s.id, isTriage: s.is_triage })),
    }))
    .filter((group) => group.entries.length > 0);
}

/**
 * The section ids the sidebar lists, in its order: the order number keys
 * jump in. The server's order until the groups have loaded.
 */
export function sidebarSectionIds(
  groups: SectionGroupMeta[] | null,
  sections: AggregateSection[],
): string[] {
  if (!groups) return sections.map((s) => s.id);
  return sidebarGroups(groups, sections).flatMap((g) => g.entries.map((e) => e.id));
}

/**
 * Sections that list reference text and no rows: Users & Groups holds only
 * the accounts whose ids differ, which are not decisions, so a count of
 * its rows ("0 / 0") would say nothing true about it.
 */
const REFERENCE_LISTINGS: ReadonlySet<string> = new Set(["users_groups"]);

/**
 * The entry's badge: "N / M" (included of all rows, from the server's
 * stats) on a section with something to decide, an empty one included,
 * and the grey empty reference badge on a section with nothing to decide.
 * That is a reference section, or one whose rows are all informational.
 * Before the groups load the triage flag is unknown, so only the
 * informational rule applies.
 */
function EntryBadge({
  entry,
  stats,
}: {
  entry: SidebarEntry;
  stats: AggregateSectionStats | undefined;
}) {
  const { total = 0, included = 0, informational = 0 } = stats ?? {};
  const informationalOnly = total > 0 && informational === total;
  if (entry.isTriage === false || informationalOnly) {
    return <ReferenceBadge sectionId={entry.id} />;
  }
  return (
    <Badge isRead aria-label={`${included} of ${total} included`}>
      {`${included} / ${total}`}
    </Badge>
  );
}

export function AggregateSidebar({
  sections,
  stats,
  groups,
  activeSection,
  onSelect,
  searchSlot,
  excludeTargets,
  onExcludeAll,
  excludeAllGuard,
}: AggregateSidebarProps) {
  const excludeAll = useExcludeAll(excludeTargets, onExcludeAll, excludeAllGuard);

  // The flat list shown until the groups answer is replaced by the grouped
  // one, which unmounts every link. The section whose link has keyboard
  // focus is kept here, and its new link takes the focus back, unless the
  // focus has gone somewhere else meanwhile.
  const navRef = useRef<HTMLElement>(null);
  const focusedSection = useRef<string | null>(null);
  const grouped = groups !== null;
  useLayoutEffect(() => {
    const sectionId = focusedSection.current;
    if (sectionId === null) return;
    const active = document.activeElement;
    if (active !== null && active !== document.body) return;
    const href = sectionHref(sectionId);
    for (const link of navRef.current?.querySelectorAll<HTMLElement>("a[href]") ?? []) {
      if (link.getAttribute("href") === href) {
        link.focus();
        return;
      }
    }
  }, [grouped]);

  const handleFocus = (e: React.FocusEvent<HTMLElement>) => {
    const href = (e.target as HTMLElement).closest("a[href]")?.getAttribute("href");
    focusedSection.current = href?.startsWith("#") ? href.slice(1) : null;
  };
  // Focus that moves to another element outside the sidebar ends the
  // carry-over. A link removed with the focus on it gives no element.
  const handleBlur = (e: React.FocusEvent<HTMLElement>) => {
    const next = e.relatedTarget;
    if (next instanceof Node && !e.currentTarget.contains(next)) {
      focusedSection.current = null;
    }
  };

  const renderItem = (entry: SidebarEntry) => {
    const isActive = activeSection === entry.id;
    const badge = !REFERENCE_LISTINGS.has(entry.id) && (
      <>
        {" "}
        <EntryBadge entry={entry} stats={stats[entry.id]} />
      </>
    );
    // A section with something to exclude has the menu, by its own id: a
    // fleet's group of one is still a heading over its section.
    const menu = excludeAll.menuFor(entry.id, entry.label);
    if (menu) {
      return (
        <NavItemWithKebab
          key={entry.id}
          sectionId={entry.id}
          isActive={isActive}
          onSelect={onSelect}
          groupSlug={entry.id}
          groupLabel={entry.label}
          kebab={menu}
        >
          {entry.label}
          {badge}
        </NavItemWithKebab>
      );
    }
    return (
      <NavItem
        key={entry.id}
        itemId={entry.id}
        to={sectionHref(entry.id)}
        preventDefault
        isActive={isActive}
        aria-current={isActive ? "page" : undefined}
        onClick={() => onSelect(entry.id)}
      >
        {entry.label}
        {badge}
      </NavItem>
    );
  };

  return (
    <>
      <nav
        className="inspectah-sidebar aggregate-sidebar"
        aria-label="Aggregate section navigation"
        data-testid="aggregate-sidebar"
        ref={navRef}
        onFocus={handleFocus}
        onBlur={handleBlur}
        onKeyDown={excludeAll.handleKeyDown}
      >
        {searchSlot}
        <Nav aria-label="Aggregate sections">
          {groups
            ? sidebarGroups(groups, sections).map((group) => (
                <NavGroup key={group.slug} title={group.label}>
                  {group.entries.map(renderItem)}
                </NavGroup>
              ))
            : (
              <NavList>
                {sections
                  .map((s) => ({ id: s.id, label: s.display_name }))
                  .map(renderItem)}
              </NavList>
            )}
        </Nav>
        {excludeAll.announcer}
      </nav>
      {excludeAll.confirmDialog}
    </>
  );
}
