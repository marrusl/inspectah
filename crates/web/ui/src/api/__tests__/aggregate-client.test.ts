import { describe, it, expect, vi, beforeEach } from "vitest";
import type {
  AggregateViewResponse,
  AggregateDiffRequest,
  AggregateDiffResponse,
} from "../types";
import { ApiError } from "../types";
import { fetchAggregateView, fetchAggregateDiff } from "../aggregate-client";

// --- Test fixtures ---

const mockAggregateView: AggregateViewResponse = {
  generation: 1,
  can_undo: false,
  can_redo: false,
  containerfile_preview:
    "FROM registry.access.redhat.com/ubi9/ubi:latest\nRUN dnf install -y httpd",
  session_is_sensitive: false,
  stats: {},
  fcontext_rules: [],
  kernel_arguments: [],
  repo_files: [],
  summary: {
    host_count: 5,
    actionable_variant_items: [
      {
        item_id: { kind: "Package", key: { name: "httpd", arch: "x86_64" } },
        section_id: "packages",
        variant_count: 2,
        max_host_spread: 3,
      },
    ],
    variants_without_picker: { config: 10 },
    leaf_authority_hosts: null,
    leaf_total_hosts: null,
  },
  sections: [
    {
      id: "packages",
      display_name: "Packages",
      zones: {
        consensus: {
          items: [
            {
              item_id: {
                kind: "Package",
                key: { name: "httpd", arch: "x86_64" },
              },
              disposition: { kind: "decided" as const, include: true, edited: false },
              level: "plain" as const,
              advisories: [],
              triage: { bucket: "investigate" as const, reason: "context_item" },
              source_repo: "appstream",
              prevalence: { count: 4, total: 5, included_on: 0, edited_on: 0, no_decision: 0, reasons: [] },
              variants: {
                count: 2,
                selected: "abc123",
                options: [
                  {
                    hash: "abc123",
                    hosts: ["host1", "host2", "host3"],
                    host_count: 3,
                    selected: true,
                  },
                  {
                    hash: "def456",
                    hosts: ["host4", "host5"],
                    host_count: 2,
                    selected: false,
                  },
                ],
              },
            },
          ],
          count: 1,
        },
        near_consensus: {
          items: [],
          count: 0,
        },
        divergent: {
          items: [],
          count: 0,
        },
      },
    },
  ],
  repo_groups: [],
  repo_conflict_count: 0,
  machine_state: [],
  machine_state_steps: [],
  machine_state_notices: [],
  users_groups: [],
  sysctl: { state: "aggregate" },
};

const mockDiffRequest: AggregateDiffRequest = {
  item_id: { kind: "Package", key: { name: "httpd", arch: "x86_64" } },
  base: "abc123",
  target: "def456",
};

const mockDiffResponse: AggregateDiffResponse = {
  base_hash: "abc123",
  target_hash: "def456",
  base_hosts: ["host1", "host2", "host3"],
  target_hosts: ["host4", "host5"],
  hunks: [
    {
      base_range: { start: 1, count: 3 },
      target_range: { start: 1, count: 3 },
      changes: [
        { kind: "equal", content: "Name        : httpd" },
        { kind: "delete", content: "Version     : 2.4.51" },
        { kind: "insert", content: "Version     : 2.4.52" },
      ],
    },
  ],
  stats: {
    total_changes: 2,
    insertions: 1,
    deletions: 1,
  },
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
