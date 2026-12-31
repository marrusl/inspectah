/**
 * A fleet package no repository provides says whether the export has its
 * RPM, and keeps its switch beside the upload. On the recorded
 * three-host fleet (`e2e_fixtures_test::aggregate_rpm_needed_preset`) and
 * the one that excluded a repo and included one of its two packages.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import excludedRepoJson from "../../../../e2e/fixtures/sequences/repo-disagree/20-disabled-one-included.json";
import repoFilesOffJson from "../../../../e2e/fixtures/sequences/rpm-needed-fleet/02-after-repo-exclude.json";
import uploadedJson from "../../../../e2e/fixtures/sequences/rpm-needed-fleet/03-after-upload.json";
import removedJson from "../../../../e2e/fixtures/sequences/rpm-needed-fleet/04-after-remove.json";
import matchedJson from "../../../../e2e/fixtures/post-responses/upload-rpm/fleet-matched.json";
import { AggregateApp, REFRESH_FAILED_TEXT } from "../../AggregateApp";
import { applyOp } from "../../../api/client";
import { catalogSentence } from "../../../catalog/catalog";
import { sectionRows } from "../AggregateSection";
import { rpmNeededIncludedView, rpmNeededView } from "./recordedRows";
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
  ])("is named on an %s row, with a switch and an upload", async (state, view) => {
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
    expect(needed.getByRole("button", { name: "Upload RPM for vendor-tool.x86_64" })).toBeVisible();
    expect(cached.queryByRole("button", { name: /RPM/ })).toBeNull();
    expect(screen.getByRole("button", { name: "Upload RPMs (1)" })).toBeVisible();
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

  it("sends the operator to the repository's switch when that is off", async () => {
    await open(repoFilesOffJson as unknown as AggregateViewResponse);
    const note = catalogSentence({ kind: "rpm_needed_repo_off", repo: "epel-cisco-openh264" });
    const openh264 = within(row("openh264"));
    expect(openh264.getByText("RPM needed")).toBeVisible();
    expect(openh264.getByRole("checkbox")).toHaveAccessibleDescription(
      expect.stringContaining(`RPM needed ${note}`),
    );
    expect(openh264.queryByText(NOTE)).toBeNull();
    // Included, it takes an upload as on a single host.
    expect(openh264.getByRole("button", { name: /^Upload RPM for/ })).toBeVisible();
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
    // The excluded one is an include away from an upload, or its repository's
    // switch is; it is not among those the toolbar counts either.
    expect(zone.getAllByRole("button", { name: /upload/i })).toEqual([
      zone.getByRole("button", { name: "Upload RPM for vendor-tools.x86_64" }),
    ]);
    expect(screen.getByRole("button", { name: "Upload RPMs (1)" })).toBeVisible();
    // Its name is not the Upload button's label.
    expect(zone.getByRole("button", { name: /upload/i }).closest("label")).toBeNull();
  });
});

describe("a fleet package row's upload", () => {
  const uploadedView = uploadedJson as unknown as AggregateViewResponse;
  const removedView = removedJson as unknown as AggregateViewResponse;
  const UPLOAD = "Upload RPM for vendor-tool.x86_64";
  const REMOVE = "Remove uploaded RPM for vendor-tool.x86_64";
  const fetchMock = vi.fn<(url: string, init?: RequestInit) => Promise<unknown>>();
  const answer = (status: number, body: unknown) => ({
    ok: status === 200,
    status,
    json: async () => body,
  });

  beforeEach(() => {
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => vi.unstubAllGlobals());

  /** Opens the row's dialog and sends a file; resolves with both. */
  async function send(upload = UPLOAD) {
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: upload }));
    const dialog = await screen.findByRole("dialog", { name: upload });
    await user.upload(
      dialog.querySelector<HTMLInputElement>("input[type=file]")!,
      new File(["rpm"], "vendor-tool-2.0-1.el9.x86_64.rpm"),
    );
    const confirm = within(dialog).getByRole("button", { name: "Confirm upload" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await user.click(confirm);
    return { user, dialog: within(dialog) };
  }

  it("says one RPM serves the fleet, shows both versions, and returns focus to the row", async () => {
    await open(rpmNeededIncludedView);
    fetchMock.mockImplementation(async () => {
      mockFetchAggregateView.mockResolvedValue(structuredClone(uploadedView));
      return answer(200, matchedJson);
    });
    const { user, dialog } = await send();
    expect(
      dialog.getByText(catalogSentence({ kind: "rpm_upload_serves_fleet" })),
    ).toBeVisible();
    expect(await dialog.findByText("Matched to vendor-tool.x86_64")).toBeVisible();
    await user.click(dialog.getByRole("button", { name: "Done" }));
    await waitFor(() => expect(row("vendor-tool")).toHaveFocus());
    const tool = row("vendor-tool");
    expect(tool).toHaveTextContent("RPM provided");
    expect(tool).toHaveTextContent("Uploaded: 2.0-1.el9 (scanned: 1.0-1.el9)");
    expect(within(tool).queryByRole("button", { name: UPLOAD })).toBeNull();
    expect(within(tool).getByRole("checkbox")).toBeEnabled();
    expect(screen.queryByRole("button", { name: /^Upload RPMs/ })).toBeNull();
  });

  it.each([
    [
      "shows both versions when they differ",
      { uploaded_version: "2.0-1.el9", scanned_version: "1.0-1.el9" },
      "Uploaded: 2.0-1.el9 (scanned: 1.0-1.el9)",
    ],
    // The server sends neither field when the versions are the same.
    ["shows no version when they are the same", {}, null],
  ])("%s, under From excluded repos", async (_, versions, comparison) => {
    const excluded = excludedRepoJson as unknown as AggregateViewResponse;
    const uploaded = structuredClone(excluded);
    uploaded.generation += 1;
    const item = uploaded.sections
      .flatMap(sectionRows)
      .find((i) => JSON.stringify(i.item_id).includes('"vendor-tools"'))!;
    Object.assign(item, { uploaded: true, ...versions });
    await open(excluded);
    fetchMock.mockImplementation(async () => {
      mockFetchAggregateView.mockResolvedValue(uploaded);
      return answer(200, {
        ...matchedJson,
        matched: "vendor-tools.x86_64",
        matched_name: "vendor-tools",
        generation: uploaded.generation,
      });
    });
    const { user, dialog } = await send("Upload RPM for vendor-tools.x86_64");
    await user.click(await dialog.findByRole("button", { name: "Done" }));
    const pkg = screen.getByTestId("excluded-package-row-vendor-tools.x86_64");
    await waitFor(() => expect(pkg).toHaveTextContent("RPM provided"));
    if (comparison) expect(pkg).toHaveTextContent(comparison);
    else expect(pkg).not.toHaveTextContent("Uploaded:");
    expect(within(pkg).getByRole("checkbox")).toHaveAccessibleName("vendor-tools.x86_64");
  });

  it("waits for the change ahead of it, and holds the dialog open meanwhile", async () => {
    let applied: () => void = () => {};
    vi.mocked(applyOp).mockReturnValue(
      new Promise((resolve) => (applied = () => resolve({} as ViewResponse))),
    );
    await open(rpmNeededIncludedView);
    fetchMock.mockResolvedValue(answer(200, matchedJson));
    await userEvent.click(screen.getByRole("checkbox", { name: "httpd.x86_64" }));
    const { user, dialog } = await send();
    expect(fetchMock).not.toHaveBeenCalled();
    await user.keyboard("{Escape}");
    expect(dialog.getByRole("button", { name: "Cancel" })).toBeDisabled();
    mockFetchAggregateView.mockResolvedValue(structuredClone(uploadedView));
    await act(async () => applied());
    expect(await dialog.findByText("Matched to vendor-tool.x86_64")).toBeVisible();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("keeps a refused file in the dialog, not on the page, and gives the button the focus", async () => {
    await open(rpmNeededIncludedView);
    fetchMock.mockResolvedValue(answer(422, { error: "the RPM is other-tool" }));
    const { user, dialog } = await send();
    expect(await dialog.findByText("Upload failed (422): the RPM is other-tool")).toBeVisible();
    expect(screen.queryByTestId("op-failure")).toBeNull();
    await user.click(dialog.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.getByRole("button", { name: UPLOAD })).toHaveFocus());
    expect(row("vendor-tool")).toHaveTextContent("RPM needed");
  });

  it("is not a failed upload when only the refresh after it failed", async () => {
    await open(rpmNeededIncludedView);
    fetchMock.mockImplementation(async () => {
      mockFetchAggregateView.mockRejectedValue(new Error("down"));
      return answer(200, matchedJson);
    });
    const { user, dialog } = await send();
    expect(await dialog.findByText("Matched to vendor-tool.x86_64")).toBeVisible();
    await user.click(dialog.getByRole("button", { name: "Done" }));
    expect(screen.getByTestId("refetch-error")).toHaveTextContent(REFRESH_FAILED_TEXT);
    expect(row("vendor-tool")).toHaveTextContent("RPM provided");
  });

  it.each([
    ["works", true],
    ["fails", false],
  ])("is removed once, with focus on the row, when the refresh %s", async (_, works) => {
    await open(uploadedView);
    let removed: () => void = () => {};
    fetchMock.mockReturnValue(
      new Promise((resolve) => {
        removed = () => {
          if (works) mockFetchAggregateView.mockResolvedValue(structuredClone(removedView));
          else mockFetchAggregateView.mockRejectedValue(new Error("down"));
          resolve(answer(200, { removed: "x", status: "removed", generation: 4 }));
        };
      }),
    );
    const user = userEvent.setup();
    const remove = screen.getByRole("button", { name: REMOVE });
    await user.click(remove);
    await user.click(remove);
    expect(remove).toHaveFocus();
    expect(within(row("vendor-tool")).getByRole("checkbox")).toBeDisabled();
    await act(async () => removed());
    await waitFor(() => expect(row("vendor-tool")).toHaveFocus());
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
      "/api/upload-rpm/vendor-tool/x86_64",
    ]);
    expect(screen.getByRole("button", { name: UPLOAD })).toBeVisible();
    expect(screen.getByTestId("page-announcement")).toHaveTextContent(
      "RPM removed for vendor-tool.x86_64",
    );
  });

  it("gives an excluded row's switch the focus once a removal enables it again", async () => {
    const excluded = excludedRepoJson as unknown as AggregateViewResponse;
    const uploaded = structuredClone(excluded);
    const item = uploaded.sections
      .flatMap(sectionRows)
      .find((i) => JSON.stringify(i.item_id).includes('"vendor-tools"'))!;
    Object.assign(item, { uploaded: true });
    await open(uploaded);
    fetchMock.mockImplementation(async () => {
      mockFetchAggregateView.mockResolvedValue({
        ...structuredClone(excluded),
        generation: excluded.generation + 1,
      });
      return answer(200, { status: "removed", generation: excluded.generation + 1 });
    });
    await userEvent.click(
      screen.getByRole("button", { name: "Remove uploaded RPM for vendor-tools.x86_64" }),
    );
    await waitFor(() =>
      expect(screen.getByRole("checkbox", { name: "vendor-tools.x86_64" })).toHaveFocus(),
    );
  });

  it("keeps its Remove button, with the focus, when the removal is refused", async () => {
    await open(uploadedView);
    fetchMock.mockResolvedValue(answer(409, { error: "still staged" }));
    await userEvent.click(screen.getByRole("button", { name: REMOVE }));
    expect(await screen.findByText(/Remove upload failed \(409\): still staged/)).toBeVisible();
    expect(screen.getByRole("button", { name: REMOVE })).toHaveFocus();
    expect(screen.getByTestId("page-announcement")).toHaveTextContent("");
  });

  it("warns in the Export dialog of a file no package takes", async () => {
    await open(rpmNeededIncludedView);
    fetchMock.mockResolvedValue(
      answer(200, {
        ...matchedJson,
        matched: null,
        matched_name: null,
        matched_arch: null,
        status: "unmatched",
      }),
    );
    const { user, dialog } = await send();
    expect(await dialog.findByText(/matches no package that needs an RPM/)).toBeVisible();
    await user.click(dialog.getByRole("button", { name: "Done" }));
    await user.click(screen.getByRole("button", { name: /^export$/i }));
    expect(await screen.findByText(/1 uploaded RPM has no matching/)).toBeVisible();
  });
});
