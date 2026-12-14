/**
 * A refused change on a fleet with no row of its own to show it on (an
 * Undo or Redo here) is shown on the page. It used to set the page's load
 * error, which renders only while no view has loaded, so with the view on
 * screen nothing appeared. The views are the `repo-disagree` recordings.
 */
import { beforeEach, describe, it, expect, vi } from "vitest";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { AggregateApp } from "../../AggregateApp";
import type {
  AggregateViewResponse,
  HealthResponse,
  RefinementOp,
} from "../../../api/types";
import { ApiError } from "../../../api/types";
import healthJson from "../../../../e2e/fixtures/aggregate/health.json";
import {
  OP_FAILURE_TITLE,
  ORIGIN_REFUSED_TEXT,
} from "../../OpFailureAlert";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: (...args: unknown[]) =>
    mockFetchAggregateView(...(args as [])),
  fetchAggregateDiff: vi.fn(),
}));

const mockApplyOp = vi.fn();
const mockUndo = vi.fn();
const mockRedo = vi.fn();
vi.mock("../../../api/client", () => ({
  applyOp: (...args: unknown[]) => mockApplyOp(...(args as [RefinementOp])),
  undo: () => mockUndo(),
  redo: () => mockRedo(),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

const HEALTH = healthJson as unknown as HealthResponse;

const SEQUENCE = import.meta.glob<{ default: AggregateViewResponse }>(
  "../../../../e2e/fixtures/sequences/repo-disagree/00-enabled-all-excluded.json",
  { eager: true },
);
const VIEW = Object.values(SEQUENCE)[0].default;

async function renderLoaded() {
  mockFetchAggregateView.mockImplementation(() =>
    Promise.resolve(structuredClone(VIEW)),
  );
  render(<AggregateApp aggregate={HEALTH.aggregate!} health={HEALTH} />);
  await waitFor(() =>
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument(),
  );
}

describe("a refused change on a fleet", () => {
  beforeEach(() => {
    for (const mock of [mockFetchAggregateView, mockApplyOp, mockUndo, mockRedo]) {
      mock.mockReset();
    }
  });

  it("names the cause when the server refuses the page's origin", async () => {
    await renderLoaded();
    expect(screen.getByTestId("op-failure-region")).toBeInTheDocument();
    mockUndo.mockRejectedValueOnce(
      new ApiError(403, { error: "origin not allowed" }),
    );
    fireEvent.keyDown(document, { key: "z", ctrlKey: true });
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent(OP_FAILURE_TITLE);
    expect(alert).toHaveTextContent(ORIGIN_REFUSED_TEXT);
    // The page stays up: a refused change is not a load failure.
    expect(screen.getByTestId("aggregate-content")).toBeInTheDocument();
  });

  it("shows the server's reason, and the operator can dismiss it", async () => {
    await renderLoaded();
    mockRedo.mockRejectedValueOnce(
      new ApiError(500, { error: "internal error" }),
    );
    fireEvent.keyDown(document, { key: "z", ctrlKey: true, shiftKey: true });
    const alert = await screen.findByTestId("op-failure");
    expect(alert).toHaveTextContent("internal error");
    fireEvent.click(
      within(alert).getByRole("button", { name: "Dismiss the failure" }),
    );
    expect(screen.queryByTestId("op-failure")).toBeNull();
  });
});
