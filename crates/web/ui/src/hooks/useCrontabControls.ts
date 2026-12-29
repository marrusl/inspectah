import { useCallback, useEffect, useMemo } from "react";
import type { CronFileDto, ViewResponse } from "../api/types";
import { applyOp, fetchView } from "../api/client";
import { crontabSwitches, type CrontabSwitchRow } from "../components/crontabs";
import { repoFailure, type RepoFailure } from "../components/repoControl";
import type { HistoryChange } from "../components/userHistory";
import { useItemFailures } from "./useItemFailures";
import { usePendingGuard } from "./usePendingGuard";

/** The personal crontabs' switches, and what they show around a request. */
export interface CrontabControls {
  /** The crontabs that have a switch. */
  rows: readonly CrontabSwitchRow[];
  /** A request for the crontab at `path` is in flight. */
  isPending: (path: string) => boolean;
  /** The last failed request for the crontab at `path`. */
  failure: (path: string) => RepoFailure | undefined;
  setInclude: (path: string, include: boolean, acknowledged: boolean) => void;
}

export interface CrontabControlsOptions {
  cronFiles: readonly CronFileDto[];
  onViewUpdate: (view: ViewResponse) => void;
  /** Takes the failure of the refetch after a stale view, which no row shows. */
  onMutationError: (err: Error) => void;
  /** Bumped after a successful reset, which ends every failure. */
  resetCounter: number;
  /** Set after a successful Undo or Redo, which ends every failure. */
  historyChange?: HistoryChange;
}

/**
 * The guard and the kept failures of the personal crontabs' switches, both
 * keyed by path. Call it from a component that stays mounted for the
 * session (`MainContent`), so a request in flight and its failure survive a
 * section switch (`process-docs/skills/web-ui-direct-request-guard.md`).
 */
export function useCrontabControls({
  cronFiles,
  onViewUpdate,
  onMutationError,
  resetCounter,
  historyChange,
}: CrontabControlsOptions): CrontabControls {
  const { pendingKeys, runGuarded } = usePendingGuard();
  const { failures, begin, clearAll, retain } = useItemFailures<RepoFailure>();
  const rows = useMemo(() => crontabSwitches(cronFiles), [cronFiles]);

  useEffect(() => {
    clearAll();
  }, [resetCounter, clearAll]);
  useEffect(() => {
    if (historyChange) clearAll();
  }, [historyChange, clearAll]);
  useEffect(() => {
    retain(new Set(rows.map((r) => r.path)));
  }, [rows, retain]);

  const setInclude = useCallback(
    (path: string, include: boolean, acknowledged: boolean) => {
      runGuarded(path, () => {
        const recordFailure = begin(path);
        return applyOp({
          op: "SetInclude",
          target: {
            item_id: { kind: "CronJob", key: { path } },
            include,
            acknowledged,
          },
        })
          .then((view) => onViewUpdate(view))
          .catch((err: unknown) => {
            const failure = repoFailure(err);
            recordFailure(failure);
            // The row already held the decision, so this view is stale:
            // fetch the server's, which the row then shows.
            if (failure.kind === "nothing_to_change") {
              return fetchView()
                .then((view) => onViewUpdate(view))
                .catch((refetchErr: unknown) =>
                  onMutationError(
                    refetchErr instanceof Error
                      ? refetchErr
                      : new Error(String(refetchErr)),
                  ),
                );
            }
          });
      });
    },
    [runGuarded, begin, onViewUpdate, onMutationError],
  );

  return {
    rows,
    isPending: (path) => pendingKeys.has(path),
    failure: (path) => failures.get(path),
    setInclude,
  };
}
