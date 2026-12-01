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
  /** When set, only show items for this section; summarize others. */
  activeSection?: string;
}

/** Convert a snake_case section_id to a readable tag label. */
function sectionTag(sectionId: string): string {
  const labels: Record<string, string> = {
    config: "Config",
    packages: "Packages",
    repos: "Repos",
    users_groups: "Users",
  };
  return labels[sectionId] ?? sectionId;
}

type Severity = "success" | "warning" | "danger";

function getSeverity(unacked: number, total: number): Severity {
  if (total === 0 || unacked === 0) return "success";
  if (unacked < total) return "warning";
  return "danger";
}

export function AggregateBanner({
  summary,
  ackState,
  onNavigate,
  activeSection,
}: AggregateBannerProps) {
  const { actionable_variant_items, variants_without_picker } = summary;

  if (actionable_variant_items.length === 0) return null;

  // Filter items to the active section when specified
  const sectionItems = activeSection
    ? actionable_variant_items.filter(
        (item) => item.section_id === activeSection,
      )
    : actionable_variant_items;

  const otherSectionItems = activeSection
    ? actionable_variant_items.filter(
        (item) => item.section_id !== activeSection,
      )
    : [];

  // On a section with no variant items there is nothing to review here, so
  // the banner is hidden rather than saying every variant is reviewed
  // (spec § 9.3 item 1).
  if (activeSection && sectionItems.length === 0) return null;

  // Count unacked items within the visible set
  const unackedSectionItems = sectionItems.filter(
    (item) => !ackState.isAcked(item.item_id),
  );

  // Severity is scoped to the active section so color matches what the user sees
  const severity = activeSection
    ? getSeverity(unackedSectionItems.length, sectionItems.length)
    : getSeverity(ackState.unackedCount, ackState.totalCount);

  // Build cross-section summary for other sections
  const otherSectionSummary = otherSectionItems.reduce<Record<string, number>>(
    (acc, item) => {
      if (!ackState.isAcked(item.item_id)) {
        const tag = sectionTag(item.section_id);
        acc[tag] = (acc[tag] ?? 0) + 1;
      }
      return acc;
    },
    {},
  );

  // Rows with versions and no picker, in the section on screen and in the
  // others (core `VariantsWithoutPicker`), each said only when there are
  // any.
  const noPickerHere = activeSection ? (variants_without_picker[activeSection] ?? 0) : 0;
  const noPickerElsewhere =
    Object.values(variants_without_picker).reduce((sum, n) => sum + n, 0) - noPickerHere;
  const noPickerLines = [
    { kind: "variants_without_picker_here", count: noPickerHere },
    { kind: "variants_without_picker_elsewhere", count: noPickerElsewhere },
  ]
    .filter((message) => message.count > 0)
    .map((message) => catalogSentence(message));

  const sectionLabel = activeSection
    ? sectionTag(activeSection).toLowerCase()
    : "items";
  const unackedInSection = unackedSectionItems.length;

  // The reviewed count is the section's when one is active, the fleet's
  // otherwise, as the severity is.
  const reviewedTotal = activeSection ? sectionItems.length : ackState.totalCount;
  const headline =
    severity === "success"
      ? `All ${reviewedTotal} variants reviewed`
      : activeSection
        ? `${unackedInSection} ${sectionLabel} ${unackedInSection === 1 ? "item has" : "items have"} variants requiring review`
        : `${ackState.unackedCount} items have variants requiring review`;

  return (
    <div
      className={`aggregate-banner aggregate-banner--${severity}`}
      data-testid="aggregate-banner"
      data-severity={severity}
      role="status"
    >
      <div className="aggregate-banner__headline">{headline}</div>

      {unackedSectionItems.length > 0 && (
        <ul className="aggregate-banner__items">
          {unackedSectionItems.map((item) => (
            <BannerItem
              key={JSON.stringify(item.item_id)}
              item={item}
              onNavigate={onNavigate}
            />
          ))}
        </ul>
      )}

      {Object.keys(otherSectionSummary).length > 0 && (
        <div className="aggregate-banner__cross-section">
          Also:{" "}
          {Object.entries(otherSectionSummary)
            .map(
              ([tag, count]) =>
                `${count} ${tag.toLowerCase()} variant${count !== 1 ? "s" : ""}`,
            )
            .join(", ")}
        </div>
      )}

      {noPickerLines.map((line) => (
        <div key={line} className="aggregate-banner__info">
          {line}
        </div>
      ))}
    </div>
  );
}

function BannerItem({
  item,
  onNavigate,
}: {
  item: ActionableVariantItem;
  onNavigate: (sectionId: string, itemId: ItemId) => void;
}) {
  const name = itemDisplayName(item.item_id);
  const tag = sectionTag(item.section_id);

  return (
    <li className="aggregate-banner__item">
      <span className="aggregate-banner__item-tag">[{tag}]</span>
      <button
        type="button"
        className="aggregate-banner__item-link"
        onClick={() => onNavigate(item.section_id, item.item_id)}
        aria-label={`Navigate to ${name}`}
      >
        {name}
      </button>
      <span className="aggregate-banner__item-count">
        {" — "}
        {item.variant_count} variants
      </span>
    </li>
  );
}
