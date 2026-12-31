import { describe, it, expect, beforeEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import { useVariantAck } from "../useVariantAck";
import type { ActionableVariantItem, ItemId } from "../../api/types";

// Provide a localStorage stub when jsdom doesn't expose one
function createStorageStub(): Storage {
  let store: Record<string, string> = {};
  return {
    getItem: (key: string) => store[key] ?? null,
    setItem: (key: string, value: string) => {
      store[key] = value;
    },
    removeItem: (key: string) => {
      delete store[key];
    },
    clear: () => {
      store = {};
    },
    get length() {
      return Object.keys(store).length;
    },
    key: (index: number) => Object.keys(store)[index] ?? null,
  };
}

if (typeof globalThis.localStorage === "undefined") {
  Object.defineProperty(globalThis, "localStorage", {
    value: createStorageStub(),
    writable: true,
  });
}

const LABEL = "test-aggregate";
const MERGED_AT = "2026-05-21T12:00:00Z";

const FOO: ItemId = { kind: "Config", key: { path: "/etc/foo.conf" } };
const BAR: ItemId = { kind: "RepoFile", key: { path: "/etc/yum.repos.d/bar.repo" } };

function item(item_id: ItemId, extra: Partial<ActionableVariantItem> = {}): ActionableVariantItem {
  return { item_id, section_id: "config", versions: ["aa", "bb"], picked: false, ...extra };
}

const ITEMS = [item(FOO), item(BAR)];

function renderAck(
  items: ActionableVariantItem[] | undefined = ITEMS,
  label = LABEL,
  mergedAt = MERGED_AT,
) {
  return renderHook(
    (props: { items: ActionableVariantItem[] | undefined }) =>
      useVariantAck(label, mergedAt, props.items),
    { initialProps: { items } },
  );
}

beforeEach(() => {
  localStorage.clear();
});

describe("useVariantAck", () => {
  it("counts items, none reviewed at first", () => {
    const { result } = renderAck();
    expect(result.current.totalCount).toBe(2);
    expect(result.current.reviewedCount).toBe(0);
    expect(result.current.hasMarks).toBe(false);
    expect(result.current.canReview(FOO)).toBe(true);
    expect(result.current.canReview({ kind: "TunedSelection" })).toBe(false);
  });

  it("counts a marked item until its mark is removed", () => {
    const { result } = renderAck();
    act(() => result.current.mark(FOO));
    expect(result.current.isReviewed(FOO)).toBe(true);
    expect(result.current.isReviewed(BAR)).toBe(false);
    expect(result.current.reviewedCount).toBe(1);
    act(() => result.current.unmark(FOO));
    expect(result.current.reviewedCount).toBe(0);
  });

  it("counts a picked item while the server says it is picked", () => {
    const { result, rerender } = renderAck([item(FOO, { picked: true }), item(BAR)]);
    expect(result.current.isReviewed(FOO)).toBe(true);
    expect(result.current.isMarked(FOO)).toBe(false);
    expect(result.current.hasMarks).toBe(false);
    rerender({ items: ITEMS });
    expect(result.current.isReviewed(FOO)).toBe(false);
  });

  it("keeps a marked item reviewed after its pick is undone, and counts it once", () => {
    const { result, rerender } = renderAck([item(FOO, { picked: true }), item(BAR)]);
    act(() => result.current.mark(FOO));
    expect(result.current.reviewedCount).toBe(1);
    rerender({ items: ITEMS });
    expect(result.current.isReviewed(FOO)).toBe(true);
  });

  it("keeps saved marks on a page whose view has not loaded yet", () => {
    const first = renderAck();
    act(() => first.result.current.mark(FOO));
    first.unmount();

    const { result, rerender } = renderHook(
      (props: { items?: ActionableVariantItem[] }) =>
        useVariantAck(LABEL, MERGED_AT, props.items),
      { initialProps: {} as { items?: ActionableVariantItem[] } },
    );
    expect(result.current.totalCount).toBe(0);
    rerender({ items: ITEMS });
    expect(result.current.isMarked(FOO)).toBe(true);
    // A mark made after the reload does not lose the saved one.
    act(() => result.current.mark(BAR));
    expect(result.current.reviewedCount).toBe(2);
  });

  it("ignores a mark whose item is gone or whose versions changed", () => {
    const first = renderAck();
    act(() => first.result.current.mark(FOO));
    act(() => first.result.current.mark(BAR));
    first.unmount();

    const { result } = renderAck([item(FOO, { versions: ["aa", "cc"] })]);
    expect(result.current.isMarked(FOO)).toBe(false);
    expect(result.current.reviewedCount).toBe(0);
    expect(result.current.hasMarks).toBe(false);
  });

  it("does not show one fleet's marks on another, or on a later merge", () => {
    const { result } = renderAck();
    act(() => result.current.mark(FOO));
    expect(renderAck(ITEMS, "other").result.current.hasMarks).toBe(false);
    expect(
      renderAck(ITEMS, LABEL, "2026-05-22T12:00:00Z").result.current.hasMarks,
    ).toBe(false);
  });

  it("clears every mark, in storage too", () => {
    const { result } = renderAck();
    act(() => result.current.mark(FOO));
    act(() => result.current.clearMarks());
    expect(result.current.hasMarks).toBe(false);
    expect(renderAck().result.current.hasMarks).toBe(false);
  });

  it("starts with no marks when storage holds something else", () => {
    const key = `aggregate-ack:${LABEL}:${MERGED_AT}`;
    for (const stored of ["not json", "null", "3"]) {
      localStorage.setItem(key, stored);
      expect(renderAck().result.current.hasMarks).toBe(false);
    }
  });
});
