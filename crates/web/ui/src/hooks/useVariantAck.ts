import { useState, useCallback, useMemo } from "react";
import type { ActionableVariantItem, ItemId } from "../api/types";

/**
 * Which of a fleet's items with versions the operator has reviewed. An
 * item is reviewed when it carries the operator's mark or when they picked
 * its version. The server says which versions are picked, so an undo takes
 * a pick back; a mark is kept in this browser and never sent, so it cannot
 * change a decision or the export.
 */
export interface UseVariantAckResult {
  /** The item is one to review: its hosts hold more than one version. */
  canReview: (itemId: ItemId) => boolean;
  /** The operator marked the item as reviewed. */
  isMarked: (itemId: ItemId) => boolean;
  /** The item is marked, or its version was picked. */
  isReviewed: (itemId: ItemId) => boolean;
  mark: (itemId: ItemId) => void;
  unmark: (itemId: ItemId) => void;
  /** Remove every mark of this fleet. */
  clearMarks: () => void;
  hasMarks: boolean;
  reviewedCount: number;
  totalCount: number;
}

/** Each marked item's key, with the versions it had when it was marked. */
type Marks = Readonly<Record<string, string>>;

const NO_ITEMS: readonly ActionableVariantItem[] = [];
const NO_MARKS: Marks = {};

function itemKey(id: ItemId): string {
  return JSON.stringify(id);
}

function versionsKey(item: ActionableVariantItem): string {
  return item.versions.join(" ");
}

function loadMarks(storageKey: string): Marks {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(storageKey) ?? "{}");
    return typeof parsed === "object" && parsed !== null ? (parsed as Marks) : NO_MARKS;
  } catch {
    // Storage is unavailable or holds something else: start with no marks.
    return NO_MARKS;
  }
}

function saveMarks(storageKey: string, marks: Marks): void {
  try {
    localStorage.setItem(storageKey, JSON.stringify(marks));
  } catch {
    // Storage is full or unavailable: the marks last until the page closes.
  }
}

/**
 * The review state of the fleet `aggregateLabel`, merged at `mergedAt`.
 * `items` is the view's list, undefined until it has loaded. A stored mark
 * counts only for an item in the list with the versions it was made for,
 * which is decided as the list is read: a mark is never dropped because
 * the view has not arrived.
 */
export function useVariantAck(
  aggregateLabel: string,
  mergedAt: string,
  items: readonly ActionableVariantItem[] = NO_ITEMS,
): UseVariantAckResult {
  const storageKey = `aggregate-ack:${aggregateLabel}:${mergedAt}`;
  const [marks, setMarks] = useState<Marks>(() => loadMarks(storageKey));

  const byKey = useMemo(
    () => new Map(items.map((item) => [itemKey(item.item_id), item] as const)),
    [items],
  );

  const update = useCallback(
    (next: Marks) => {
      setMarks(next);
      saveMarks(storageKey, next);
    },
    [storageKey],
  );

  return useMemo(() => {
    const marked = (item: ActionableVariantItem) =>
      marks[itemKey(item.item_id)] === versionsKey(item);
    const reviewed = (item: ActionableVariantItem) => item.picked || marked(item);
    const find = (id: ItemId) => byKey.get(itemKey(id));
    const holds = (id: ItemId, test: (item: ActionableVariantItem) => boolean) => {
      const item = find(id);
      return item !== undefined && test(item);
    };
    return {
      canReview: (id) => find(id) !== undefined,
      isMarked: (id) => holds(id, marked),
      isReviewed: (id) => holds(id, reviewed),
      mark: (id) => {
        const item = find(id);
        if (item) update({ ...marks, [itemKey(id)]: versionsKey(item) });
      },
      unmark: (id) => {
        const { [itemKey(id)]: _removed, ...rest } = marks;
        update(rest);
      },
      clearMarks: () => update(NO_MARKS),
      hasMarks: items.some(marked),
      reviewedCount: items.filter(reviewed).length,
      totalCount: items.length,
    };
  }, [byKey, items, marks, update]);
}
