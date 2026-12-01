// A file's versions behind a disclosure, for a file with no fleet row of
// its own (convergence spec § 9.2): a repo file, chosen in its repo
// group's detail, and a carriable machine-state file whose hosts differ,
// chosen in its machine-state row. Each disclosure keeps its own diff, so
// two open at once never show each other's comparison.

import { useId, useState } from "react";
import { Button } from "@patternfly/react-core";
import type { AggregateVariants, ItemId } from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import { useAggregateDiff } from "../../hooks/useAggregateDiff";
import { VariantView } from "./VariantView";

export interface VersionsDisclosureProps {
  itemId: ItemId;
  variants: AggregateVariants;
  /** The file's path; the disclosure names its basename. */
  path: string;
  ack: UseVariantAckResult;
  onSelectVariant: (itemId: ItemId, hash: string) => void;
  /** A request for this file is in flight. */
  pending: boolean;
  testId: string;
}

function basename(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

export function VersionsDisclosure({
  itemId,
  variants,
  path,
  ack,
  onSelectVariant,
  pending,
  testId,
}: VersionsDisclosureProps) {
  const [expanded, setExpanded] = useState(false);
  const panelId = useId();
  const diffHook = useAggregateDiff();
  return (
    <div className="inspectah-versions-disclosure" data-testid={testId}>
      <Button
        variant="link"
        isInline
        aria-expanded={expanded}
        aria-controls={panelId}
        onClick={() => setExpanded((open) => !open)}
      >
        {`${variants.count} versions of ${basename(path)}`}
      </Button>
      {/* Always in the document, so `aria-controls` names an element. */}
      <div id={panelId} hidden={!expanded}>
        {expanded && (
          <VariantView
            item={{ item_id: itemId, variants }}
            ack={ack}
            onSelectVariant={onSelectVariant}
            diffHook={diffHook}
            pending={pending}
          />
        )}
      </div>
    </div>
  );
}
