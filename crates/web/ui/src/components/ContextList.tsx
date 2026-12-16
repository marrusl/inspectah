import { Content, EmptyState, EmptyStateBody } from "@patternfly/react-core";
import { CubesIcon } from "@patternfly/react-icons";
import type {
  ContextItem as ContextItemType,
  DeclinedView,
  ReferenceSection,
} from "../api/types";
import { ContextItem } from "./ContextItem";
import type { ContextRowControl } from "./ContextItem";
import {
  EMPTY_GROUP_TEXT,
  sectionName,
  subsectionName,
} from "../catalog/sectionText";
import type { SectionEmptyStates } from "../catalog/sectionText";

/** Subtle text, as the other "nothing here" lines in the main view. */
const SUBTLE_TEXT = { color: "var(--pf-t--global--text--color--subtle)" };

export interface ContextListProps {
  section: ReferenceSection;
  /**
   * The section's own empty-state text, by the server's `empty_reason`.
   * A reason with no entry shows the generic text.
   */
  emptyStates?: SectionEmptyStates;
  /** Opens the unit row a scheduled timer row names. */
  onNavigateToUnit?: (unit: string) => void;
  /** The declined generated unit a row shows, if any. */
  declinedFor?: (item: ContextItemType) => DeclinedView | undefined;
  /** The include control a row offers, if any. */
  controlFor?: (item: ContextItemType) => ContextRowControl | undefined;
}

export function ContextList({
  section,
  emptyStates,
  onNavigateToUnit,
  declinedFor,
  controlFor,
}: ContextListProps) {
  const name = sectionName(section.id, section.display_name);
  // Every group the server sends renders, an empty one included: the
  // server sends an empty group only where its absence would say less
  // than its heading and the empty line (Mount points).
  const subsections = section.subsections ?? [];
  const hasAnyItems =
    section.items.length > 0 || subsections.some((sub) => sub.items.length > 0);

  if (!hasAnyItems) {
    const text =
      section.empty_reason !== undefined
        ? emptyStates?.[section.empty_reason]
        : undefined;
    return (
      <EmptyState
        titleText={text?.title ?? `No ${name} data in this snapshot`}
        icon={CubesIcon}
        headingLevel="h3"
      >
        <EmptyStateBody>
          {text?.body ?? "This section contains no items from the scanned host."}
        </EmptyStateBody>
      </EmptyState>
    );
  }

  return (
    <>
      {section.items.length > 0 && (
        <div role="list" aria-label={`${name} context items`}>
          {section.items.map((item) => (
            <ContextItem
              key={item.id}
              item={item}
              onNavigateToUnit={onNavigateToUnit}
              declined={declinedFor?.(item)}
              control={controlFor?.(item)}
            />
          ))}
        </div>
      )}

      {subsections.map((sub) => {
        const groupName = subsectionName(section.id, sub);
        return (
          <section
            key={sub.id}
            className="inspectah-context-subsection"
            aria-labelledby={`subsection-${sub.id}`}
          >
            <h3
              id={`subsection-${sub.id}`}
              className="inspectah-context-subsection__label"
            >
              {groupName}
            </h3>
            {sub.items.length === 0 ? (
              <Content
                component="p"
                className="inspectah-context-subsection__empty"
                style={SUBTLE_TEXT}
              >
                {EMPTY_GROUP_TEXT}
              </Content>
            ) : (
              <div role="list" aria-label={`${groupName} context items`}>
                {sub.items.map((item) => (
                  <ContextItem
                    key={item.id}
                    item={item}
                    groupName={groupName}
                    onNavigateToUnit={onNavigateToUnit}
                    declined={declinedFor?.(item)}
                    control={controlFor?.(item)}
                  />
                ))}
              </div>
            )}
          </section>
        );
      })}
    </>
  );
}
