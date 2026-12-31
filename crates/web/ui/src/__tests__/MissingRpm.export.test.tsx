/**
 * The Export dialog names the included packages the image will not have,
 * on a single host and on a fleet, through the whole application against
 * recorded views (`e2e/fixtures/sequences/rpm-needed-*`). `fetch` is the
 * only thing replaced.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "../App";
import type { AggregateViewResponse } from "../api/types";
import { catalogSentence } from "../catalog/catalog";
import { sectionRows } from "../components/aggregate/AggregateSection";
import singleHealth from "./fixtures/system-tuning/repos.health.json";
import groups from "./fixtures/system-tuning/repos.groups.json";
import hostScanned from "../../e2e/fixtures/sequences/rpm-needed-single-host/00-scanned.json";
import hostRepoOff from "../../e2e/fixtures/sequences/rpm-needed-single-host/01-after-repo-exclude.json";
import fleetHealth from "../../e2e/fixtures/aggregate/health.json";
import fleetScanned from "../../e2e/fixtures/aggregate/rpm-needed-aggregate-view.json";
import fleetIncluded from "../../e2e/fixtures/sequences/rpm-needed-fleet/01-after-include.json";
import fleetRepoOff from "../../e2e/fixtures/sequences/rpm-needed-fleet/02-after-repo-exclude.json";

const REPO_OFF = catalogSentence({ kind: "selected_packages_repo_off" });
const HOST_NEEDS_RPM = catalogSentence({ kind: "selected_packages_need_rpm" });
const FLEET_NEEDS_RPM = catalogSentence({ kind: "selected_packages_need_rpm_in_fleet" });

function title(count: number): string {
  return catalogSentence({ key: "selected_packages_not_installed", count });
}

async function openExport(page: "host" | "fleet", view: unknown) {
  const routes: Record<string, unknown> = {
    "/api/health": page === "host" ? singleHealth : fleetHealth,
    "/api/groups": groups,
    [page === "host" ? "/api/view" : "/api/aggregate/view"]: structuredClone(view),
    "/api/snapshot/sections": [],
    "/api/viewed": { ids: [] },
    "/api/ops": [],
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) =>
      url in routes
        ? { ok: true, status: 200, json: async () => routes[url] }
        : { ok: false, status: 404, json: async () => ({ error: url }) },
    ),
  );
  const user = userEvent.setup();
  render(<App />);
  await user.click(await screen.findByRole("button", { name: "Export" }));
  return { user, dialog: within(await screen.findByRole("dialog")) };
}

beforeEach(() => {
  // jsdom has no layout; the reveal scrolls before it focuses.
  Element.prototype.scrollIntoView = vi.fn();
  window.location.hash = "#system_tuning";
});
afterEach(() => {
  vi.unstubAllGlobals();
  window.location.hash = "";
});

describe("the Export dialog's missing packages", () => {
  it("names a fleet's included package with no RPM, and does not block the export", async () => {
    const { user, dialog } = await openExport("fleet", fleetIncluded);
    const notice = within(dialog.getByTestId("missing-rpm-notice"));
    expect(notice.getByRole("heading", { level: 2 })).toHaveTextContent(
      "1 selected package will not be installed",
    );
    expect(notice.getByText(FLEET_NEEDS_RPM)).toBeVisible();
    expect(notice.queryByText(REPO_OFF)).toBeNull();
    // vendor-agent is included too, and the export copies its RPM.
    expect(notice.getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "vendor-tool.x86_64",
    ]);
    // The counts stay those of what the operator selected.
    expect(dialog.getByText(/^0 packages excluded/)).toBeVisible();
    expect(dialog.getByRole("button", { name: "Export" })).toBeEnabled();

    await user.click(notice.getByRole("button", { name: "See vendor-tool.x86_64 in Packages" }));
    await waitFor(() =>
      expect(screen.getByTestId("package-row-vendor-tool.x86_64")).toHaveFocus(),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("says apart which packages only need their repository on", async () => {
    const { dialog } = await openExport("fleet", fleetRepoOff);
    const notice = within(dialog.getByTestId("missing-rpm-notice"));
    expect(notice.getByRole("heading", { level: 2 })).toHaveTextContent(title(2));
    expect(notice.getByText(REPO_OFF)).toBeVisible();
    expect(notice.getByText(FLEET_NEEDS_RPM)).toBeVisible();
    expect(notice.getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "openh264.x86_64 from epel-cisco-openh264",
      "vendor-tool.x86_64",
    ]);
  });

  it("names a single host's, and leads to its Upload button", async () => {
    const { user, dialog } = await openExport("host", hostRepoOff);
    const notice = within(dialog.getByTestId("missing-rpm-notice"));
    expect(notice.getByRole("heading", { level: 2 })).toHaveTextContent(title(1));
    expect(notice.getByText(REPO_OFF)).toBeVisible();
    expect(notice.queryByText(HOST_NEEDS_RPM)).toBeNull();
    expect(dialog.getByRole("button", { name: "Export" })).toBeEnabled();

    await user.click(notice.getByRole("button", { name: "See openh264.x86_64 in Packages" }));
    const row = await screen.findByTestId("package-row-openh264.x86_64");
    await waitFor(() => expect(row).toContainElement(document.activeElement as HTMLElement));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("tells a single host to upload the RPM of one no repository has", async () => {
    const view = structuredClone(hostScanned);
    const tool = view.packages.find((p) => p.entry.name === "vendor-tool")!;
    tool.entry.disposition.include = true;
    const { dialog } = await openExport("host", view);
    const notice = within(dialog.getByTestId("missing-rpm-notice"));
    expect(notice.getByText(HOST_NEEDS_RPM)).toBeVisible();
    expect(notice.getAllByRole("listitem")).toHaveLength(1);
  });

  it("starts a long list cut, and shows the rest in place", async () => {
    const view = structuredClone(fleetIncluded) as unknown as AggregateViewResponse;
    const section = view.sections.find((s) => s.id === "packages")!;
    const tool = sectionRows(section).find(
      (r) => r.item_id.kind === "Package" && r.item_id.key.name === "vendor-tool",
    )!;
    for (let i = 0; i < 6; i++) {
      const copy = structuredClone(tool);
      if (copy.item_id.kind === "Package") copy.item_id.key.name = `filler-${i}`;
      section.zones!.consensus.items.push(copy);
    }
    const { user, dialog } = await openExport("fleet", view);
    const notice = within(dialog.getByTestId("missing-rpm-notice"));
    expect(notice.getByRole("heading", { level: 2 })).toHaveTextContent(title(7));
    expect(notice.getAllByRole("listitem")).toHaveLength(5);
    await user.click(notice.getByRole("button", { name: "Show all 7 packages" }));
    expect(notice.getAllByRole("listitem")).toHaveLength(7);
    expect(notice.getByRole("button", { name: "Show fewer" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
  });

  it.each([
    ["host", hostScanned],
    ["fleet", fleetScanned],
  ] as const)("says nothing on a %s with none included", async (page, view) => {
    const { dialog } = await openExport(page, view);
    expect(dialog.queryByTestId("missing-rpm-notice")).toBeNull();
  });
});
