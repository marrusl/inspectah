import { useState, useEffect } from "react";
import { ExpandableSection, Badge } from "@patternfly/react-core";
import { detailText } from "./PayloadDetail";

export interface ZoneGroupProps {
  zone: "consensus" | "near_consensus" | "divergent";
  count: number;
  /** How many of the rows carry a comparison note, said in the header. */
  noteCount?: number;
  defaultExpanded: boolean;
  /** When true, forces the zone open regardless of internal state. */
  forceExpanded?: boolean;
  children: React.ReactNode;
}

/**
 * What each group is called on the page. Each name holds for every row the
 * server's one grouping rule (`row_zone`) puts there.
 */
export const ZONE_LABELS: Record<ZoneGroupProps["zone"], string> = {
  consensus: "Same on every host",
  near_consensus: "On at least half the hosts",
  divergent: "Versions differ, or on few hosts",
};

export function ZoneGroup({
  zone,
  count,
  noteCount = 0,
  defaultExpanded,
  forceExpanded,
  children,
}: ZoneGroupProps) {
  const [isExpanded, setIsExpanded] = useState(defaultExpanded);
  const label = ZONE_LABELS[zone];

  useEffect(() => {
    if (forceExpanded) setIsExpanded(true);
  }, [forceExpanded]);

  return (
    <div
      className={`aggregate-zone-group aggregate-zone-group--${zone}`}
      data-testid={`zone-${zone}`}
    >
      <ExpandableSection
        isExpanded={isExpanded}
        onToggle={(_event, expanded) => setIsExpanded(expanded)}
        toggleContent={
          <span className="aggregate-zone-group__header">
            <span className="aggregate-zone-group__label">{label}</span>{" "}
            <Badge isRead>{count}</Badge>
            {noteCount > 0 && (
              <span className="aggregate-zone-group__notes">
                {" "}
                ({detailText({ kind: "rows_with_note", count: noteCount })})
              </span>
            )}
          </span>
        }
      >
        {children}
      </ExpandableSection>
    </div>
  );
}
