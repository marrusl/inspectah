/**
 * The tmpfiles.d owner notice in a fleet's Configuration Files: the
 * single host's notice, in the same place, from the rows the fleet view
 * sends.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import { AggregateApp } from "../../AggregateApp";
import { catalogSentence } from "../../../catalog/catalog";
import { rowsOf, tmpfilesOwnerView } from "./recordedRows";
import type { AggregateViewResponse, HealthResponse } from "../../../api/types";

const mockFetchAggregateView = vi.fn<() => Promise<AggregateViewResponse>>();
vi.mock("../../../api/aggregate-client", () => ({
  fetchAggregateView: () => mockFetchAggregateView(),
  fetchAggregateDiff: vi.fn(),
}));
vi.mock("../../../api/client", () => ({
  applyOp: vi.fn(),
  undo: vi.fn(),
  redo: vi.fn(),
  fetchGroups: async () => (await import("./recordedRows")).recordedGroups,
}));

const AGGREGATE = {
  host_count: 2,
  hostnames: ["to-a.example.com", "to-b.example.com"],
  zones_active: false,
  variant_count: 0,
  label: "tmpfiles-owner",
  merged_at: "2026-01-01T00:00:00Z",
};

async function openConfiguration(view: AggregateViewResponse) {
  window.location.hash = "#config";
  mockFetchAggregateView.mockResolvedValue(view);
  render(<AggregateApp aggregate={AGGREGATE} health={{} as HealthResponse} />);
  return screen.findByTestId("aggregate-content");
}

beforeEach(() => {
  mockFetchAggregateView.mockReset();
});

describe("a fleet's tmpfiles.d owner notice", () => {
  it("names the line and its missing accounts above the rows, with the catalog's remedy", async () => {
    const content = await openConfiguration(structuredClone(tmpfilesOwnerView));
    const notice = within(content).getByTestId("tmpfiles-owner-notice");
    expect(within(notice).getByTestId("tmpfiles-owner-row")).toHaveTextContent(
      "/etc/tmpfiles.d/appone.conf: /var/lib/appone/cache needs user appuser, group appgroup",
    );
    expect(within(notice).getByTestId("tmpfiles-owner-remedy")).toHaveTextContent(
      catalogSentence({ kind: "tmpfiles_owner_remedy" }),
    );
    const rows = within(content).getByTestId("aggregate-section");
    expect(
      notice.compareDocumentPosition(rows) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // It is there on every refresh, so it must not be announced on each.
    expect(notice.closest("[aria-live], [role='alert'], [role='status']")).toBeNull();
    expect(notice.querySelector("[aria-live], [role='alert'], [role='status']")).toBeNull();
  });

  it("shows when the section has no rows, as for a line in an unmanaged fragment", async () => {
    const view = structuredClone(tmpfilesOwnerView);
    const config = view.sections.find((s) => s.id === "config")!;
    config.items = [];
    expect(rowsOf(config)).toEqual([]);
    const content = await openConfiguration(view);
    expect(within(content).getByTestId("tmpfiles-owner-notice")).toBeInTheDocument();
    expect(within(content).queryByTestId("aggregate-item-row")).toBeNull();
  });

  it("is not shown when the view sends no line", async () => {
    const view = structuredClone(tmpfilesOwnerView);
    delete view.tmpfiles_missing_owners;
    const content = await openConfiguration(view);
    expect(within(content).getByTestId("aggregate-item-row")).toBeInTheDocument();
    expect(within(content).queryByTestId("tmpfiles-owner-notice")).toBeNull();
  });
});
