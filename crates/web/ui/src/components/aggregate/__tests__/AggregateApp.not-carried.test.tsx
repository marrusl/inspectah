/**
 * The Not carried group in a fleet's Packages section, the Export
 * dialog's link to it, and a search hit for a package it lists, on the
 * recorded two-host fleet that leaves out `rhc`
 * (`e2e_fixtures_test::aggregate_not_carried_preset`).
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AggregateApp } from "../../AggregateApp";
import { applyOp } from "../../../api/client";
import { notCarriedIncludedView, notCarriedView, rowsOf } from "./recordedRows";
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
  host_count: 2,
  hostnames: ["nc-a.example.com", "nc-b.example.com"],
  zones_active: false,
  variant_count: 0,
  label: "not-carried",
  merged_at: "2026-01-01T00:00:00Z",
};
const RHC = { kind: "Package", key: { name: "rhc", arch: "x86_64" } };

function includeRhc(acknowledged: boolean) {
  return { op: "SetInclude", target: { item_id: RHC, include: true, acknowledged } };
}

async function open(view: AggregateViewResponse, section = "packages") {
  window.location.hash = `#${section}`;
  mockFetchAggregateView.mockResolvedValue(structuredClone(view));
  render(<AggregateApp aggregate={AGGREGATE} health={{} as HealthResponse} />);
  return screen.findByTestId("aggregate-content");
}

function groupToggle(): HTMLElement {
  return within(screen.getByTestId("not-carried-group")).getByRole("button", {
    name: "Not carried (1) · 1 own an enabled unit",
  });
}

beforeEach(() => {
  mockFetchAggregateView.mockReset();
  vi.mocked(applyOp).mockReset();
  vi.mocked(applyOp).mockResolvedValue({} as ViewResponse);
});

describe("a fleet's Not carried group", () => {
  it("is collapsed below the package list, whose excluded row stays", async () => {
    const content = await open(notCarriedView);
    expect(groupToggle()).toHaveAttribute("aria-expanded", "false");
    const list = within(content).getByTestId("package-list");
    expect(
      list.compareDocumentPosition(screen.getByTestId("not-carried-group")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // The list row carries the host counts, so it is not hidden.
    expect(within(list).getByTestId("package-row-rhc.x86_64")).toHaveTextContent("on 1/2");
  });

  it("is not shown when nothing is listed", async () => {
    await open(notCarriedIncludedView);
    expect(screen.queryByTestId("not-carried-group")).toBeNull();
  });

  it("includes a package once, and focus goes to the section heading when the group leaves", async () => {
    const user = userEvent.setup();
    await open(notCarriedView);
    await user.click(groupToggle());
    let answer!: (view: ViewResponse) => void;
    vi.mocked(applyOp).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    const include = screen.getByRole("button", { name: "Include rhc" });
    await user.click(include);
    expect(include).toBeDisabled();
    expect(vi.mocked(applyOp).mock.calls).toEqual([[includeRhc(false)]]);

    // jsdom keeps focus on a button it disables; a browser drops it.
    include.removeAttribute("disabled");
    include.blur();
    mockFetchAggregateView.mockResolvedValue(structuredClone(notCarriedIncludedView));
    answer({} as ViewResponse);
    await waitFor(() => expect(screen.queryByTestId("not-carried-group")).toBeNull());
    await waitFor(() =>
      expect(screen.getByTestId("aggregate-section-heading")).toHaveFocus(),
    );
    expect(screen.getByRole("checkbox", { name: "rhc.x86_64" })).toBeChecked();
  });

  it("holds a package the list does not show while its request runs", async () => {
    const user = userEvent.setup();
    const view = structuredClone(notCarriedView);
    const packages = view.sections.find((s) => s.id === "packages")!;
    packages.items = rowsOf(packages).filter(
      (r) => r.item_id.kind === "Package" && r.item_id.key.name !== "rhc",
    );
    await open(view);
    await user.click(groupToggle());
    vi.mocked(applyOp).mockReturnValue(new Promise(() => {}));
    await user.click(screen.getByRole("button", { name: "Include rhc" }));
    expect(screen.getByRole("button", { name: "Include rhc" })).toBeDisabled();
  });

  it("asks before including a package with no repo source, and acknowledges on confirm", async () => {
    const user = userEvent.setup();
    const view = structuredClone(notCarriedView);
    const rhc = rowsOf(view.sections.find((s) => s.id === "packages")!).find(
      (r) => r.item_id.kind === "Package" && r.item_id.key.name === "rhc",
    )!;
    rhc.disposition = {
      kind: "decided",
      include: false,
      reason: { kind: "unknown_provenance" },
      edited: false,
    };
    rhc.level = "warn";
    await open(view);
    await user.click(groupToggle());

    await user.click(screen.getByRole("button", { name: "Include rhc" }));
    let dialog = await screen.findByRole("dialog", {
      name: "Include a package with no repo source?",
    });
    expect(dialog).toHaveTextContent("rhc.x86_64");
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(applyOp).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Include rhc" }));
    dialog = await screen.findByRole("dialog", {
      name: "Include a package with no repo source?",
    });
    await user.click(within(dialog).getByRole("button", { name: "Include in image" }));
    expect(vi.mocked(applyOp).mock.calls).toEqual([[includeRhc(true)]]);
  });
});

describe("the fleet Export dialog's not-carried link", () => {
  it.each(["packages", "system_tuning"])(
    "from %s, closes the dialog and opens the group with focus on it",
    async (section) => {
      const user = userEvent.setup();
      await open(notCarriedView, section);
      await user.click(screen.getByRole("button", { name: /^export$/i }));
      const dialog = await screen.findByRole("dialog", { name: "Export tarball" });
      const notice = within(dialog).getByTestId("not-carried-notice");
      await user.click(within(notice).getByRole("button", { name: "Show details" }));
      await user.click(
        within(notice).getByRole("button", {
          name: "See the not-carried package in Packages",
        }),
      );
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(groupToggle()).toHaveAttribute("aria-expanded", "true");
      await waitFor(() => expect(groupToggle()).toHaveFocus());
    },
  );
});

describe("a fleet search hit for a package that is also not carried", () => {
  it.each(["packages", "system_tuning"])(
    "from %s, opens its row in the list and leaves the group closed",
    async (section) => {
      const user = userEvent.setup();
      await open(notCarriedView, section);
      await user.type(screen.getByLabelText("Search all sections"), "rhc");
      await user.keyboard("{Enter}");
      await waitFor(() =>
        expect(screen.getByTestId("package-row-rhc.x86_64")).toHaveFocus(),
      );
      expect(groupToggle()).toHaveAttribute("aria-expanded", "false");
    },
  );
});
