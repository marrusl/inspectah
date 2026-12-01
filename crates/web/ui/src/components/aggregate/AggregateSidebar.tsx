import { Nav, NavGroup, NavItem, Badge } from "@patternfly/react-core";
import { sectionHref } from "../sectionHref";
import type { AggregateSection } from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import { isIncluded } from "../../api/disposition";
import { sectionRows } from "./AggregateSection";

export interface AggregateSidebarProps {
  sections: AggregateSection[];
  activeSection: string;
  onSelect: (sectionId: string) => void;
  ackState: UseVariantAckResult;
  searchSlot?: React.ReactNode;
}

function sectionItemCount(section: AggregateSection): number {
  if (section.zones) {
    return (
      section.zones.consensus.count +
      section.zones.near_consensus.count +
      section.zones.divergent.count
    );
  }
  return section.items?.length ?? 0;
}

/**
 * Whether the section is reference only: it has rows and none of them
 * offers a decision. The rows' dispositions say so, not the section
 * (spec § 9.3 item 2). Until the sidebar is fed from the groups endpoint
 * (§ 9.3 item 3), this sorts the sections into Review and Reference.
 */
function isReferenceOnly(section: AggregateSection): boolean {
  const rows = sectionRows(section);
  return rows.length > 0 && rows.every((item) => item.disposition.kind !== "decided");
}

/** Format badge text: "N included / M" for a Review section, "N" for a Reference one. */
function badgeText(section: AggregateSection): string {
  const total = sectionItemCount(section);
  if (isReferenceOnly(section)) return String(total);
  const included = sectionRows(section).filter((item) => isIncluded(item.disposition)).length;
  return `${included} / ${total}`;
}

export function AggregateSidebar({
  sections,
  activeSection,
  onSelect,
  ackState: _ackState,
  searchSlot,
}: AggregateSidebarProps) {
  const reviewSections = sections.filter((s) => !isReferenceOnly(s));
  const referenceSections = sections.filter(isReferenceOnly);

  const renderItem = (section: AggregateSection) => {
    return (
      <NavItem
        key={section.id}
        itemId={section.id}
        to={sectionHref(section.id)}
        preventDefault
        isActive={activeSection === section.id}
        aria-current={activeSection === section.id ? "page" : undefined}
        onClick={() => onSelect(section.id)}
      >
        {section.display_name} <Badge isRead>{badgeText(section)}</Badge>
      </NavItem>
    );
  };

  return (
    <nav
      className="inspectah-sidebar"
      aria-label="Aggregate section navigation"
      data-testid="aggregate-sidebar"
    >
      {searchSlot}
      <Nav aria-label="Aggregate sections">
        <NavGroup title="Review">{reviewSections.map(renderItem)}</NavGroup>
        {referenceSections.length > 0 && (
          <NavGroup title="Reference">
            {referenceSections.map(renderItem)}
          </NavGroup>
        )}
      </Nav>
    </nav>
  );
}
