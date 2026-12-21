import { useState, useEffect, useCallback, useRef } from "react";
import type { ViewResponse } from "../api/types";
import { fetchView } from "../api/client";

export interface UseViewResult {
  data: ViewResponse | null;
  loading: boolean;
  error: Error | null;
  refetch: () => void;
  /** Bump to trigger a refetch from mutation hooks. */
  invalidate: () => void;
  /**
   * Refetch after a change the server answered at `generation`, and from
   * now on show no view older than that, from a fetch or a publish. A
   * view requested before the change can answer after it; without the
   * floor it would undo the change on screen whenever the refetch fails
   * or answers first.
   */
  invalidateAt: (generation: number) => void;
  /**
   * Show no view older than `generation` from now on, as `invalidateAt`
   * does, without refetching: for a run of changes that refetches once at
   * the end, so each change is guarded from the moment it is accepted.
   */
  raiseFloor: (generation: number) => void;
  /**
   * Show a view the caller already fetched, in the same render, without
   * another request, unless the view on screen has a newer generation.
   * Fetches still in flight are judged by generation when they answer, so
   * one carrying a newer generation still replaces this view.
   */
  publish: (view: ViewResponse) => void;
}

export function useView(): UseViewResult {
  const [data, setData] = useState<ViewResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<Error | null>(null);
  // Server generation of the view on screen; null until one is shown.
  const shownGenerationRef = useRef<number | null>(null);
  // The generation of the latest change the page made and the server
  // answered with one. No view below it is shown.
  const floorRef = useRef(0);
  // Bumped by each fetch and each publish. A fetch sets `loading` and
  // `error` only while it is still the latest of either, and at an equal
  // generation a view replaces the one on screen only from the latest.
  const latestRef = useRef(0);
  const mountedRef = useRef(true);
  const [tick, setTick] = useState(0);

  // Generations order views, whichever way they arrive: an older one never
  // replaces a newer one, and none is shown below the floor. A refused
  // view leaves `error` as it is. A tie at the shown generation goes to
  // the latest fetch or publish.
  const show = useCallback((view: ViewResponse, isLatest: boolean) => {
    const shown = shownGenerationRef.current;
    if (
      view.generation < floorRef.current ||
      (shown !== null &&
        (view.generation < shown || (view.generation === shown && !isLatest)))
    ) {
      return false;
    }
    shownGenerationRef.current = view.generation;
    setData(view);
    setError(null);
    return true;
  }, []);

  const refetch = useCallback(() => {
    setTick((t) => t + 1);
  }, []);

  const invalidate = useCallback(() => {
    setTick((t) => t + 1);
  }, []);

  const raiseFloor = useCallback((generation: number) => {
    floorRef.current = Math.max(floorRef.current, generation);
  }, []);

  const invalidateAt = useCallback(
    (generation: number) => {
      raiseFloor(generation);
      setTick((t) => t + 1);
    },
    [raiseFloor],
  );

  const publish = useCallback(
    (view: ViewResponse) => {
      if (!show(view, true)) return;
      latestRef.current += 1;
      setLoading(false);
    },
    [show],
  );

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const request = ++latestRef.current;
    const superseded = () => request !== latestRef.current;
    setLoading(true);

    fetchView()
      .then((view) => {
        if (mountedRef.current) show(view, !superseded());
      })
      .catch((err: unknown) => {
        if (!mountedRef.current || superseded()) return;
        setError(err instanceof Error ? err : new Error(String(err)));
      })
      .finally(() => {
        if (mountedRef.current && !superseded()) setLoading(false);
      });
  }, [tick, show]);

  return {
    data,
    loading,
    error,
    refetch,
    invalidate,
    invalidateAt,
    raiseFloor,
    publish,
  };
}
