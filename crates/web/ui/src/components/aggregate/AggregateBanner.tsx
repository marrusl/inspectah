import { useState } from "react";
import { ExpandableSection } from "@patternfly/react-core";
import type {
  AggregateSummary,
  ActionableVariantItem,
  ItemId,
} from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import { itemDisplayName } from "./AggregateItemRow";
import { catalogSentence } from "../../catalog/catalog";

export interface AggregateBannerProps {
  summary: AggregateSummary;
  ackState: UseVariantAckResult;
  onNavigate: (sectionId: string, itemId: ItemId) => void;
  activeSection: string;
  /** Each section's name, by its id. */
  sectionNames: ReadonlyMap<string, string>;
}

type Severity = "success" | "warning" | "danger";

/** The review counter's text, which the toolbar and the banner share. */
export function reviewCountText(ack: UseVariantAckResult): string {
  return catalogSentence({
    kind: "versions_reviewed",
    reviewed: ack.reviewedCount,
    total: ack.totalCount,
  });
}

/**
 * The items with versions left to review, each a link to its row: the
 * section on screen's in full, the other sections' behind a disclosure.
 * Shown on every section while the fleet has such an item. Not a live
 * region: the toolbar's counter announces a change.
 */
export function AggregateBanner({
  summary,
  ackState,
  onNavigate,
  activeSection,
  sectionNames,
}: AggregateBannerProps) {
  const [othersOpen, setOthersOpen] = useState(false);
  const { actionable_variant_items: items, variants_without_picker } = summary;

  if (items.length === 0) return null;

  const unreviewed = items.filter((item) => !ackState.isReviewed(item.item_id));
  const here = unreviewed.filter((item) => item.section_id === activeSection);
  const elsewhere = unreviewed.filter((item) => item.section_id !== activeSection);
  const severity: Severity =
    unreviewed.length === 0
      ? "success"
      : unreviewed.length < items.length
        ? "warning"
        : "danger";

  // Rows with versions and no picker, in the section on screen and in the
  // others (core `VariantsWithoutPicker`), each said only when there are
  // any.
  const noPickerHere = variants_without_picker[activeSection] ?? 0;
  const noPickerElsewhere =
    Object.values(variants_without_picker).reduce((sum, n) => sum + n, 0) - noPickerHere;
  const noPickerLines = [
    { kind: "variants_without_picker_here", count: noPickerHere },
    { kind: "variants_without_picker_elsewhere", count: noPickerElsewhere },
  ]
    .filter((message) => message.count > 0)
    .map((message) => catalogSentence(message));

  const links = (list: ActionableVariantItem[], named: boolean) => (
    <ul className="aggregate-banner__items">
      {list.map((item) => (
        <BannerItem
          key={JSON.stringify(item.item_id)}
          item={item}
          sectionName={
            named ? (sectionNames.get(item.section_id) ?? item.section_id) : undefined
          }
          onNavigate={onNavigate}
        />
      ))}
    </ul>
  );

  return (
    <section
      className={`aggregate-banner aggregate-banner--${severity}`}
      data-testid="aggregate-banner"
      data-severity={severity}
      aria-label="Versions to review"
    >
      <div className="aggregate-banner__headline">
        {unreviewed.length === 0
          ? catalogSentence({ kind: "all_versions_reviewed", total: items.length })
          : reviewCountText(ackState)}
      </div>

      {here.length > 0 && links(here, false)}

      {elsewhere.length > 0 && (
        <ExpandableSection
          className="aggregate-banner__elsewhere"
          isExpanded={othersOpen}
          onToggle={(_event, open) => setOthersOpen(open)}
          toggleText={`Not reviewed in other sections: ${elsewhere.length}`}
        >
          {links(elsewhere, true)}
        </ExpandableSection>
      )}

      {noPickerLines.map((line) => (
        <div key={line} className="aggregate-banner__info">
          {line}
        </div>
      ))}
    </section>
  );
}

function BannerItem({
  item,
  sectionName,
  onNavigate,
}: {
  item: ActionableVariantItem;
  /** Shown before an item of another section. */
  sectionName?: string;
  onNavigate: (sectionId: string, itemId: ItemId) => void;
}) {
  const name = itemDisplayName(item.item_id);

  return (
    <li className="aggregate-banner__item">
      {sectionName !== undefined && (
        <span className="aggregate-banner__item-tag">{sectionName}:</span>
      )}
      <button
        type="button"
        className="aggregate-banner__item-link"
        onClick={() => onNavigate(item.section_id, item.item_id)}
        aria-label={`Navigate to ${name}`}
      >
        {name}
      </button>
      <span className="aggregate-banner__item-count">
        {item.versions.length} versions
      </span>
    </li>
  );
}
