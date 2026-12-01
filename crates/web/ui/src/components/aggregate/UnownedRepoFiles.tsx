// Repo files no repo's switch owns (convergence spec § 9.2): the
// distro's default repo file, for one, which the base image supplies. No
// repo's detail lists such a file, so its versions are offered here,
// under Repositories, with the picker every repo file uses.

import { useId } from "react";
import type { AggregateRepoFile, ItemId } from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import { RepoFileVersions } from "./RepoFileVersions";

export interface UnownedRepoFilesProps {
  files: readonly AggregateRepoFile[];
  ack: UseVariantAckResult;
  onSelectVariant: (itemId: ItemId, hash: string) => void;
  /** Rows whose request is in flight, keyed by their JSON `item_id`. */
  pendingKeys: ReadonlySet<string>;
}

export function UnownedRepoFiles({ files, ack, onSelectVariant, pendingKeys }: UnownedRepoFilesProps) {
  const headingId = useId();
  return (
    <section
      className="inspectah-repo-bar__unowned"
      data-testid="repo-bar-unowned-files"
      aria-labelledby={headingId}
    >
      <div className="inspectah-repo-bar__unlisted-title" id={headingId}>
        Repo files no repo switch owns
      </div>
      <ul className="inspectah-repo-bar__unowned-list">
        {files.map((file) => (
          <li key={file.item_id.key.path}>
            <code>{file.item_id.key.path}</code>
            <RepoFileVersions
              file={file}
              ack={ack}
              onSelectVariant={onSelectVariant}
              pending={pendingKeys.has(JSON.stringify(file.item_id))}
            />
          </li>
        ))}
      </ul>
    </section>
  );
}
