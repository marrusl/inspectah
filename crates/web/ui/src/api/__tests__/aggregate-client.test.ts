import { describe, it, expect, vi, beforeEach } from "vitest";
import type {
  AggregateViewResponse,
  AggregateDiffRequest,
  AggregateDiffResponse,
} from "../types";
import { ApiError } from "../types";
import { fetchAggregateView, fetchAggregateDiff } from "../aggregate-client";
import aggregateViewJson from "../../../e2e/fixtures/aggregate/aggregate-view.json";
import chronyDiffJson from "../../../e2e/fixtures/post-responses/aggregate-diff/success.json";

// --- Test fixtures: server recordings (`e2e_fixtures_test`) ---

/** The aggregate-3 fleet's view as the router answered it. */
const mockAggregateView = aggregateViewJson as unknown as AggregateViewResponse;

/** The chrony diff the router answered, and the request that asked for it. */
const mockDiffResponse = Object.fromEntries(
  Object.entries(chronyDiffJson).filter(([key]) => key !== "_status"),
) as unknown as AggregateDiffResponse;
const mockDiffRequest: AggregateDiffRequest = {
  item_id: { kind: "Config", key: { path: "/etc/chrony.conf" } },
  base: mockDiffResponse.base_hash,
  target: mockDiffResponse.target_hash,
};

describe("aggregate-client", () => {
  let mockFetch: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.resetAllMocks();
    mockFetch = vi.fn();
    vi.stubGlobal("fetch", mockFetch);
  });

  describe("fetchAggregateView", () => {
    it("fetches aggregate view successfully", async () => {
      mockFetch.mockResolvedValue({
        ok: true,
        json: async () => mockAggregateView,
      });

      const result = await fetchAggregateView();

      expect(mockFetch).toHaveBeenCalledWith("/api/aggregate/view", {
        method: "GET",
      });
      expect(result).toEqual(mockAggregateView);
    });

    it("throws ApiError on non-200 response", async () => {
      mockFetch.mockResolvedValue({
        ok: false,
        status: 500,
        json: async () => ({ error: "Internal server error" }),
      });

      await expect(fetchAggregateView()).rejects.toThrow(ApiError);
      await expect(fetchAggregateView()).rejects.toMatchObject({
        status: 500,
        body: { error: "Internal server error" },
      });
    });
  });

  describe("fetchAggregateDiff", () => {
    it("posts diff request and returns response", async () => {
      mockFetch.mockResolvedValue({
        ok: true,
        json: async () => mockDiffResponse,
      });

      const result = await fetchAggregateDiff(mockDiffRequest);

      expect(mockFetch).toHaveBeenCalledWith("/api/aggregate/diff", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(mockDiffRequest),
      });
      expect(result).toEqual(mockDiffResponse);
    });

    it("correctly serializes ItemId in request", async () => {
      mockFetch.mockResolvedValue({
        ok: true,
        json: async () => mockDiffResponse,
      });

      const configItemRequest: AggregateDiffRequest = {
        item_id: {
          kind: "Config",
          key: { path: "/etc/httpd/conf/httpd.conf" },
        },
        base: "xyz789",
        target: "uvw012",
      };

      await fetchAggregateDiff(configItemRequest);

      const callArgs = mockFetch.mock.calls[0];
      const requestBody = JSON.parse(callArgs[1].body);
      expect(requestBody.item_id).toEqual({
        kind: "Config",
        key: { path: "/etc/httpd/conf/httpd.conf" },
      });
    });

    it("throws ApiError on non-200 response", async () => {
      mockFetch.mockResolvedValue({
        ok: false,
        status: 400,
        json: async () => ({ error: "Invalid diff request" }),
      });

      await expect(fetchAggregateDiff(mockDiffRequest)).rejects.toThrow(
        ApiError,
      );
      await expect(fetchAggregateDiff(mockDiffRequest)).rejects.toMatchObject({
        status: 400,
        body: { error: "Invalid diff request" },
      });
    });
  });
});
