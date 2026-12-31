// The repo-file picker (convergence spec § 9.2, decision 9): a repo file
// whose hosts hold more than one version is chosen on the file, in its
// repo group's detail, or under Repositories when no repo's switch owns
// it. The file has no row of its own: its include is its repo's switch,
// and its `RepoFile` id names it only for the selection and the diff.

import type { AggregateRepoFile, ItemId } from "../../api/types";
import type { UseVariantAckResult } from "../../hooks/useVariantAck";
import { VersionsDisclosure } from "./VersionsDisclosure";

export interface RepoFileVersionsProps {
  file: AggregateRepoFile;
  ack: UseVariantAckResult;
  onSelectVariant: (itemId: ItemId, hash: string) => void;
  /** A selection for this file is in flight. */
  pending: boolean;
}

/** The test id of the versions of the repo file at `path`. */
export const repoFileVersionsTestId = (path: string) => `repo-file-versions-${path}`;

export function RepoFileVersions({ file, ack, onSelectVariant, pending }: RepoFileVersionsProps) {
  const path = file.item_id.key.path;
  return (
    <VersionsDisclosure
      itemId={file.item_id}
      variants={file.variants}
      path={path}
      ack={ack}
      onSelectVariant={onSelectVariant}
      pending={pending}
      testId={repoFileVersionsTestId(path)}
    />
  );
}
