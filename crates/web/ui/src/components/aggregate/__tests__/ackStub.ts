import { vi } from "vitest";
import type { UseVariantAckResult } from "../../../hooks/useVariantAck";

/** A review state in which every item is one to review and none is reviewed. */
export function makeAck(
  overrides: Partial<UseVariantAckResult> = {},
): UseVariantAckResult {
  return {
    canReview: () => true,
    isMarked: () => false,
    isReviewed: () => false,
    mark: vi.fn(),
    unmark: vi.fn(),
    clearMarks: vi.fn(),
    hasMarks: false,
    reviewedCount: 0,
    totalCount: 0,
    ...overrides,
  };
}
