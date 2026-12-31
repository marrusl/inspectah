import { useState, useCallback, useRef } from "react";
import type { RefinementOp, AggregateViewResponse, ItemId } from "../api/types";
import {
  applyOp,
  batchToggleGroup,
  undo as apiUndo,
  redo as apiRedo,
  resetDefaults,
} from "../api/client";
import { ApiError } from "../api/types";
import { fetchAggregateView } from "../api/aggregate-client";

/**
 * What became of a queued op: the server applied it, the server refused
 * it (and `onError` was called with it), or an earlier op's failure
 * dropped it from the queue before it was sent.
 */
export type MutationOutcome = "applied" | "refused" | "dropped";

export interface UseAggregateMutationResult {
  /**
   * Queues `op`. The promise settles once the op and the view refresh
   * after it are done, or the op was dropped by an earlier failure: never
   * rejects, so a caller can hold the op's row as pending until then. It
   * resolves to the op's outcome, so an editor knows whether to close and
   * an owner whether a draft it sent was refused or never sent.
   */
  mutate: (op: RefinementOp) => Promise<MutationOutcome>;
  /**
   * Queues "Exclude all" on a section. Resolves once the server applied it
   * and the view refresh after it is done. Rejects with the refusal, which
   * `onError` was called with too, or when an earlier entry's failure
   * dropped it.
   */
  excludeAll: (slug: string) => Promise<void>;
  undo: () => void;
  redo: () => void;
  /**
   * Queues a reset, so it runs after a request in flight. An earlier
   * entry's failure does not drop it: whatever that entry did, the reset
   * clears it. Settles as `mutate` does.
   */
  reset: () => Promise<MutationOutcome>;
  isPending: boolean;
  /**
   * Why the view on screen is older than the server's: the last refresh's
   * failure. It holds while the queue runs, until a refresh works.
   */
  refetchError: string | null;
  /**
   * Queues an upload or a removal of RPMs, which `send` makes. Resolves to
   * its answer once the view refresh after it is done or has failed: a
   * failed refresh is `refetchError`'s to say, not a failed upload. Rejects
   * with the refusal, which `onError` does not get. No decision depends on
   * an RPM and an RPM on none, so neither failure drops what is queued
   * behind it, and no failure ahead drops it.
   */
  changeRpms: <T>(send: () => Promise<T>) => Promise<T>;
  /**
   * Queues a refresh of the view alone. Unlike a change, its failure
   * drops nothing queued behind it, and no failure ahead drops it.
   * Resolves to whether the view is now the server's.
   */
  retry: () => Promise<boolean>;
  lastConfirmedView: React.RefObject<AggregateViewResponse | null>;
}

type QueueWork =
  | { kind: "op"; op: RefinementOp }
  | { kind: "excludeAll"; slug: string }
  | { kind: "undo" }
  | { kind: "redo" }
  | { kind: "reset" }
  | { kind: "rpms"; send: () => Promise<void> }
  | { kind: "refresh" };

/** Whether `entry` stands alone: an earlier entry's failure does not drop it. */
function standsAlone(entry: QueueWork): boolean {
  return entry.kind === "refresh" || entry.kind === "rpms";
}

/** The server's refusal of a reset when the session has no steps. */
const NOTHING_TO_UNDO = "nothing to undo";

/** Reset the session; one with nothing to undo is already reset. */
async function resetSession(): Promise<void> {
  try {
    await resetDefaults();
  } catch (err) {
    if (err instanceof ApiError && err.body.error === NOTHING_TO_UNDO) return;
    throw err;
  }
}

/** A refresh of the view alone is `applied` when it worked. */
type Settle = (outcome: MutationOutcome, refusal?: Error) => void;

type QueueEntry = QueueWork & {
  /** Called once the entry is done or dropped, with its outcome. */
  settle: Settle;
};

export function useAggregateMutation(
  onViewUpdate: (view: AggregateViewResponse) => void,
  /** `op` is the refused op; absent when another kind of change failed. */
  onError: (err: Error, op?: RefinementOp) => void,
  /**
   * The `warn` rows an applied repo cascade or group switch left
   * unchanged (the op response's `left_unchanged`, spec § 9.1), called
   * before the view is fetched again; never with an empty list.
   */
  onLeftUnchanged?: (left: ItemId[]) => void,
): UseAggregateMutationResult {
  const [isPending, setIsPending] = useState(false);
  // Why the view on screen is older than the server's, until a refresh
  // works. Every refresh runs in the queue, so the last one to end is the
  // last one asked for.
  const [refetchError, setRefetchError] = useState<string | null>(null);
  const lastConfirmedView = useRef<AggregateViewResponse | null>(null);
  const queueRef = useRef<QueueEntry[]>([]);
  const processingRef = useRef(false);

  /**
   * Settles as dropped every change queued ahead of a reset, or all.
   * Refreshes and RPM changes stay: they depend on no earlier entry.
   */
  const dropQueue = useCallback(() => {
    const queue = queueRef.current;
    const reset = queue.findIndex((entry) => entry.kind === "reset");
    const end = reset === -1 ? queue.length : reset;
    const drops = (entry: QueueEntry, i: number) =>
      i < end && !standsAlone(entry);
    const dropped = queue.filter(drops);
    queueRef.current = queue.filter((entry, i) => !drops(entry, i));
    for (const entry of dropped) entry.settle("dropped");
  }, []);

  const processQueue = useCallback(async () => {
    if (processingRef.current) return;
    processingRef.current = true;
    setIsPending(true);

    while (queueRef.current.length > 0) {
      const entry = queueRef.current[0];
      try {
        // Apply the mutation; a refresh has none. Its view is the
        // single-host one, so the aggregate view is fetched again below;
        // only its `left_unchanged` is read here.
        if (entry.kind === "op") {
          const response = await applyOp(entry.op);
          const left = response?.left_unchanged ?? [];
          if (left.length > 0) onLeftUnchanged?.(left);
        } else if (entry.kind === "excludeAll") {
          await batchToggleGroup(entry.slug, false);
        } else if (entry.kind === "undo") {
          await apiUndo();
        } else if (entry.kind === "redo") {
          await apiRedo();
        } else if (entry.kind === "reset") {
          await resetSession();
        } else if (entry.kind === "rpms") {
          await entry.send();
        }
        queueRef.current.shift();

        // Re-fetch aggregated view
        try {
          const aggregateView = await fetchAggregateView();
          lastConfirmedView.current = aggregateView;
          onViewUpdate(aggregateView);
          setRefetchError(null);
          entry.settle("applied");
        } catch (refetchErr: unknown) {
          setRefetchError(
            refetchErr instanceof Error
              ? refetchErr.message
              : "View update failed",
          );
          if (entry.kind === "refresh") {
            entry.settle("refused");
          } else {
            entry.settle("applied");
            if (!standsAlone(entry)) dropQueue();
          }
        }
      } catch (err: unknown) {
        queueRef.current.shift();
        const refusal = err instanceof Error ? err : new Error(String(err));
        if (!standsAlone(entry)) {
          dropQueue();
          onError(refusal, entry.kind === "op" ? entry.op : undefined);
        }
        entry.settle("refused", refusal);
      }
    }

    processingRef.current = false;
    setIsPending(false);
  }, [onViewUpdate, onError, onLeftUnchanged, dropQueue]);

  const enqueue = useCallback(
    (work: QueueWork): Promise<MutationOutcome> =>
      new Promise<MutationOutcome>((settle) => {
        queueRef.current.push({ ...work, settle });
        processQueue();
      }),
    [processQueue],
  );

  const mutate = useCallback(
    (op: RefinementOp) => enqueue({ kind: "op", op }),
    [enqueue],
  );

  const excludeAll = useCallback(
    (slug: string) =>
      new Promise<void>((resolve, reject) => {
        const settle: Settle = (outcome, refusal) =>
          outcome === "applied"
            ? resolve()
            : reject(refusal ?? new Error("an earlier change failed"));
        queueRef.current.push({ kind: "excludeAll", slug, settle });
        processQueue();
      }),
    [processQueue],
  );

  const changeRpms = useCallback(
    <T,>(send: () => Promise<T>) =>
      new Promise<T>((resolve, reject) => {
        let answer: T;
        queueRef.current.push({
          kind: "rpms",
          send: async () => {
            answer = await send();
          },
          settle: (outcome, refusal) =>
            outcome === "applied" ? resolve(answer) : reject(refusal),
        });
        processQueue();
      }),
    [processQueue],
  );

  const undo = useCallback(() => {
    void enqueue({ kind: "undo" });
  }, [enqueue]);

  const redo = useCallback(() => {
    void enqueue({ kind: "redo" });
  }, [enqueue]);

  const reset = useCallback(() => enqueue({ kind: "reset" }), [enqueue]);

  const retry = useCallback(
    async () => (await enqueue({ kind: "refresh" })) === "applied",
    [enqueue],
  );

  return {
    mutate,
    excludeAll,
    changeRpms,
    undo,
    redo,
    reset,
    isPending,
    refetchError,
    retry,
    lastConfirmedView,
  };
}
