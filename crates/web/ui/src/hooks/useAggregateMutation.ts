import { useState, useCallback, useRef } from "react";
import type { RefinementOp, AggregateViewResponse } from "../api/types";
import { applyOp, undo as apiUndo, redo as apiRedo } from "../api/client";
import { fetchAggregateView } from "../api/aggregate-client";

export interface UseAggregateMutationResult {
  /**
   * Queues `op`. The promise settles once the op and the view refresh
   * after it are done, or the op was dropped by an earlier failure: never
   * rejects, so a caller can hold the op's row as pending until then.
   */
  mutate: (op: RefinementOp) => Promise<void>;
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
  /** Called once the entry is done or dropped. */
  settle: () => void;
};

export function useAggregateMutation(
  onViewUpdate: (view: AggregateViewResponse) => void,
  /** `op` is the refused op; absent when an undo or redo failed. */
  onError: (err: Error, op?: RefinementOp) => void,
): UseAggregateMutationResult {
  const [isPending, setIsPending] = useState(false);
  const [refetchError, setRefetchError] = useState<string | null>(null);
  const lastConfirmedView = useRef<AggregateViewResponse | null>(null);
  const queueRef = useRef<QueueEntry[]>([]);
  const processingRef = useRef(false);

  /** Empties the queue, settling every entry in it. */
  const dropQueue = useCallback(() => {
    const dropped = queueRef.current;
    queueRef.current = [];
    for (const entry of dropped) entry.settle();
  }, []);

  const processQueue = useCallback(async () => {
    if (processingRef.current) return;
    processingRef.current = true;
    setIsPending(true);
    setRefetchError(null);

    while (queueRef.current.length > 0) {
      const entry = queueRef.current[0];
      try {
        // Apply the mutation (ignore the ViewResponse — we refetch aggregate view)
        if (entry.kind === "op") {
          await applyOp(entry.op);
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
          entry.settle();
        } catch (refetchErr: unknown) {
          setRefetchError(
            refetchErr instanceof Error
              ? refetchErr.message
              : "View update failed",
          );
          entry.settle();
          dropQueue();
          break;
        }
      } catch (err: unknown) {
        dropQueue();
        onError(
          err instanceof Error ? err : new Error(String(err)),
          entry.kind === "op" ? entry.op : undefined,
        );
        break;
      }
    }

    processingRef.current = false;
    setIsPending(false);
  }, [onViewUpdate, onError, dropQueue]);

  const enqueue = useCallback(
    (work: QueueWork): Promise<void> =>
      new Promise<void>((settle) => {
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
