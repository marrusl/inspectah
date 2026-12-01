// The repo-file picker (convergence spec § 9.2, decision 9): a repo file
// whose hosts hold more than one version is chosen on the file, in its
// repo group's detail, with the variant view every other kind uses. The
// file has no row of its own: its include is its repo's switch, and its
// `RepoFile` id names it only for the selection and the diff.

import { useId, useState } from "react";
import { Button } from "@patternfly/react-core";
import type { AggregateRepoFile, ItemId } from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import type { UseAggregateDiffResult } from "../../hooks/useAggregateDiff";
import { VariantView } from "./VariantView";

export interface RepoFileVersionsProps {
  file: AggregateRepoFile;
  ack: UseVariantAckResult;
  onSelectVariant: (itemId: ItemId, hash: string) => void;
  diffHook: UseAggregateDiffResult;
  /** A selection for this file is in flight. */
  pending: boolean;
}

function basename(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

export function RepoFileVersions({
  file,
  ack,
  onSelectVariant,
  diffHook,
  pending,
}: RepoFileVersionsProps) {
  const [expanded, setExpanded] = useState(false);
  const panelId = useId();
  const path = file.item_id.key.path;
  return (
    <div className="inspectah-repo-file-versions" data-testid={`repo-file-versions-${path}`}>
      <Button
        variant="link"
        isInline
        aria-expanded={expanded}
        aria-controls={panelId}
        onClick={() => setExpanded((open) => !open)}
      >
        {`${file.variants.count} versions of ${basename(path)}`}
      </Button>
      {/* Always in the document, so `aria-controls` names an element. */}
      <div id={panelId} hidden={!expanded}>
        {expanded && (
          <VariantView
            item={{ item_id: file.item_id, variants: file.variants }}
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
