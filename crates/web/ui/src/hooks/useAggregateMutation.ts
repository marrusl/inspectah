import { useState, useCallback, useRef } from "react";
import type { RefinementOp, AggregateViewResponse, ItemId } from "../api/types";
import { applyOp, undo as apiUndo, redo as apiRedo } from "../api/client";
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
  undo: () => void;
  redo: () => void;
  isPending: boolean;
  refetchError: string | null;
  retry: () => Promise<void>;
  lastConfirmedView: React.RefObject<AggregateViewResponse | null>;
}

type QueueWork =
  { kind: "op"; op: RefinementOp } | { kind: "undo" } | { kind: "redo" };

type QueueEntry = QueueWork & {
  /** Called once the entry is done or dropped, with its outcome. */
  settle: (outcome: MutationOutcome) => void;
};

export function useAggregateMutation(
  onViewUpdate: (view: AggregateViewResponse) => void,
  /** `op` is the refused op; absent when an undo or redo failed. */
  onError: (err: Error, op?: RefinementOp) => void,
  /**
   * The `warn` rows an applied repo cascade or group switch left
   * unchanged (the op response's `left_unchanged`, spec § 9.1), called
   * before the view is fetched again; never with an empty list.
   */
  onLeftUnchanged?: (left: ItemId[]) => void,
): UseAggregateMutationResult {
  const [isPending, setIsPending] = useState(false);
  const [refetchError, setRefetchError] = useState<string | null>(null);
  const lastConfirmedView = useRef<AggregateViewResponse | null>(null);
  const queueRef = useRef<QueueEntry[]>([]);
  const processingRef = useRef(false);

  /** Empties the queue, settling every entry in it as dropped. */
  const dropQueue = useCallback(() => {
    const dropped = queueRef.current;
    queueRef.current = [];
    for (const entry of dropped) entry.settle("dropped");
  }, []);

  const processQueue = useCallback(async () => {
    if (processingRef.current) return;
    processingRef.current = true;
    setIsPending(true);
    setRefetchError(null);

    while (queueRef.current.length > 0) {
      const entry = queueRef.current[0];
      try {
        // Apply the mutation. Its view is the single-host one, so the
        // aggregate view is fetched again below; only its `left_unchanged`
        // is read here.
        if (entry.kind === "op") {
          const response = await applyOp(entry.op);
          const left = response?.left_unchanged ?? [];
          if (left.length > 0) onLeftUnchanged?.(left);
        } else if (entry.kind === "undo") {
          await apiUndo();
        } else {
          await apiRedo();
        }
        queueRef.current.shift();

        // Re-fetch aggregated view
        try {
          const aggregateView = await fetchAggregateView();
          lastConfirmedView.current = aggregateView;
          onViewUpdate(aggregateView);
          entry.settle("applied");
        } catch (refetchErr: unknown) {
          setRefetchError(
            refetchErr instanceof Error
              ? refetchErr.message
              : "View update failed",
          );
          entry.settle("applied");
          dropQueue();
          break;
        }
      } catch (err: unknown) {
        queueRef.current.shift();
        dropQueue();
        onError(
          err instanceof Error ? err : new Error(String(err)),
          entry.kind === "op" ? entry.op : undefined,
        );
        entry.settle("refused");
        break;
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

  const undo = useCallback(() => {
    void enqueue({ kind: "undo" });
  }, [enqueue]);

  const redo = useCallback(() => {
    void enqueue({ kind: "redo" });
  }, [enqueue]);

  const retry = useCallback(async () => {
    setRefetchError(null);
    try {
      const aggregateView = await fetchAggregateView();
      lastConfirmedView.current = aggregateView;
      onViewUpdate(aggregateView);
    } catch (err: unknown) {
      setRefetchError(err instanceof Error ? err.message : "Retry failed");
    }
  }, [onViewUpdate]);

  return {
    mutate,
    undo,
    redo,
    isPending,
    refetchError,
    retry,
    lastConfirmedView,
  };
}
