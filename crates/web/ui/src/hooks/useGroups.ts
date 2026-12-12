import { useState, useEffect, useRef, useCallback } from "react";
import type { SectionGroupMeta } from "../api/types";
import { fetchGroups } from "../api/client";

/**
 * Groups the refine UI leaves out of what the server sends. Secrets and
 * Subscription have no renderer yet and opened to a placeholder, so their
 * group is hidden until they do (Mark Russell, 2026-12-11). Filtered here,
 * not in the shared registry, because the HTML report lists them too; the
 * sidebar, number-key navigation and the fleet sidebar all read this list.
 */
const HIDDEN_GROUP_SLUGS: ReadonlySet<string> = new Set(["secrets"]);

export interface UseGroupsResult {
  data: SectionGroupMeta[] | null;
  loading: boolean;
  error: Error | null;
  refetch: () => void;
}

export function useGroups(): UseGroupsResult {
  const [data, setData] = useState<SectionGroupMeta[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<Error | null>(null);
  const [tick, setTick] = useState(0);
  const initialFetch = useRef(false);

  const refetch = useCallback(() => {
    setTick((t) => t + 1);
  }, []);

  useEffect(() => {
    // Skip only the duplicate strict-mode mount, not manual refetches
    if (tick === 0 && initialFetch.current) return;
    initialFetch.current = true;

    setLoading(true);
    fetchGroups()
      .then((groups) => {
        setData(groups.filter((g) => !HIDDEN_GROUP_SLUGS.has(g.slug)));
        setError(null);
      })
      .catch((err: unknown) => {
        setError(err instanceof Error ? err : new Error(String(err)));
      })
      .finally(() => {
        setLoading(false);
      });
  }, [tick]);

  return { data, loading, error, refetch };
}
