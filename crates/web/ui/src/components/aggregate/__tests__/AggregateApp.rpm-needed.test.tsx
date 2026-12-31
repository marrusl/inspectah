/**
 * A fleet package no repository provides says whether the export has its
 * RPM, and keeps its switch: a fleet has no upload. On the recorded
 * three-host fleet (`e2e_fixtures_test::aggregate_rpm_needed_preset`) and
 * the one that excluded a repo and included one of its two packages.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import excludedRepoJson from "../../../../e2e/fixtures/sequences/repo-disagree/20-disabled-one-included.json";
import repoFilesOffJson from "../../../../e2e/fixtures/sequences/rpm-needed-fleet/02-after-repo-exclude.json";
import { AggregateApp } from "../../AggregateApp";
import { applyOp } from "../../../api/client";
import { catalogSentence } from "../../../catalog/catalog";
import { rowsOf, rpmNeededIncludedView, rpmNeededView } from "./recordedRows";
import type {
  AggregateViewResponse,
  HealthResponse,
  ViewResponse,
} from "../../../api/types";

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
  host_count: 3,
  hostnames: ["rn-a.example.com", "rn-b.example.com", "rn-c.example.com"],
  zones_active: true,
  variant_count: 0,
  label: "rpm-needed",
  merged_at: "2026-01-01T00:00:00Z",
};
const NOTE = catalogSentence({ kind: "rpm_needed_in_fleet" });

async function open(view: AggregateViewResponse) {
  window.location.hash = "#packages";
  mockFetchAggregateView.mockResolvedValue(structuredClone(view));
  render(<AggregateApp aggregate={AGGREGATE} health={{} as HealthResponse} />);
  await screen.findByTestId("package-list");
}

function row(name: string): HTMLElement {
  return screen.getByTestId(`package-row-${name}.x86_64`);
}

beforeEach(() => {
  mockFetchAggregateView.mockReset();
  vi.mocked(applyOp).mockReset();
  vi.mocked(applyOp).mockResolvedValue({} as ViewResponse);
});

describe("a fleet package row's RPM", () => {
  it.each([
    ["excluded", rpmNeededView],
    ["included", rpmNeededIncludedView],
  ])("is named on an %s row, with a switch and no upload", async (state, view) => {
    await open(view);
    const needed = within(row("vendor-tool"));
    expect(needed.getByText("RPM needed")).toBeVisible();
    expect(needed.getByText(NOTE)).toBeVisible();
    const toggle = needed.getByRole("checkbox", { name: "vendor-tool.x86_64" });
    expect((toggle as HTMLInputElement).checked).toBe(state === "included");
    expect(toggle).toBeEnabled();
    expect(toggle).toHaveAccessibleDescription(expect.stringContaining(`RPM needed ${NOTE}`));

    const cached = within(row("vendor-agent"));
    expect(cached.getByText("RPM from host cache")).toBeVisible();
    expect(cached.queryByText(NOTE)).toBeNull();
    expect(cached.getByRole("checkbox")).toHaveAccessibleDescription(
      expect.stringContaining("RPM from host cache"),
    );
    expect(screen.queryByRole("button", { name: /upload/i })).toBeNull();
  });

  it("is not named for a package a repository provides, a disabled one included", async () => {
    await open(rpmNeededView);
    for (const name of ["httpd", "openh264"]) {
      expect(row(name)).not.toHaveTextContent("RPM");
    }
  });

  it("keeps the switch working on a row that needs one", async () => {
    const user = userEvent.setup();
    await open(rpmNeededIncludedView);
    await user.click(screen.getByRole("checkbox", { name: "vendor-tool.x86_64" }));
    expect(vi.mocked(applyOp).mock.calls).toEqual([
      [
        {
          op: "SetInclude",
          target: {
            item_id: { kind: "Package", key: { name: "vendor-tool", arch: "x86_64" } },
            include: false,
            acknowledged: false,
          },
        },
      ],
    ]);
  });

  it("is provided, not needed, once uploaded, with no remove control, and leaves focus alone", async () => {
    const user = userEvent.setup();
    await open(rpmNeededIncludedView);
    // An upload through the API, which the next view brings: the server's
    // fields are held by `a_fleet_row_carries_its_upload`.
    const uploaded = structuredClone(rpmNeededIncludedView);
    uploaded.generation += 1;
    const tool = rowsOf(uploaded.sections.find((s) => s.id === "packages")!).find(
      (r) => r.item_id.kind === "Package" && r.item_id.key.name === "vendor-tool",
    )!;
    Object.assign(tool, { repoless_cached: true, uploaded: true, uploaded_version: "2.0-1.el9" });
    mockFetchAggregateView.mockResolvedValue(uploaded);
    await user.click(screen.getByRole("checkbox", { name: "httpd.x86_64" }));

    await waitFor(() => expect(row("vendor-tool")).toHaveTextContent("RPM provided"));
    expect(row("vendor-tool")).not.toHaveTextContent("RPM needed");
    expect(screen.queryByRole("button", { name: /remove uploaded/i })).toBeNull();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    expect(row("vendor-tool")).not.toContainElement(document.activeElement as HTMLElement);
  });

  it("sends the operator to the repository's switch when that is off", async () => {
    await open(repoFilesOffJson as unknown as AggregateViewResponse);
    const note = catalogSentence({ kind: "rpm_needed_repo_off", repo: "epel-cisco-openh264" });
    const openh264 = within(row("openh264"));
    expect(openh264.getByText("RPM needed")).toBeVisible();
    expect(openh264.getByRole("checkbox")).toHaveAccessibleDescription(
      expect.stringContaining(`RPM needed ${note}`),
    );
    expect(openh264.queryByText(NOTE)).toBeNull();
    // A local install has no repository to turn on.
    expect(within(row("vendor-tool")).getByText(NOTE)).toBeVisible();
  });

  it("is named under From excluded repos, before and after the switch, with one note", async () => {
    await open(excludedRepoJson as unknown as AggregateViewResponse);
    const note = catalogSentence({ kind: "rpm_needed_excluded_repos" });
    const zone = within(screen.getByTestId("excluded-zone"));
    expect(zone.getByText(note)).toBeVisible();
    for (const [name, included] of [
      ["vendor-agent", false],
      ["vendor-tools", true],
    ] as const) {
      const pkg = within(zone.getByTestId(`excluded-package-row-${name}.x86_64`));
      expect(pkg.getByText("RPM needed")).toBeVisible();
      const toggle = pkg.getByRole("checkbox", { name: `${name}.x86_64` });
      expect((toggle as HTMLInputElement).checked).toBe(included);
      expect(toggle).toHaveAccessibleDescription(expect.stringContaining(`RPM needed ${note}`));
    }
    expect(zone.queryByRole("button", { name: /upload/i })).toBeNull();
  });
});
