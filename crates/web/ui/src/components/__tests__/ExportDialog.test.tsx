import { recordedBaselineSummary } from "../../test-utils/recordedRows";
/// <reference types="vite/client" />
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import type { Mock } from "vitest";
import { useState } from "react";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ExportDialog, type ExportDialogProps } from "../ExportDialog";
import type { NotCarriedRow, ViewResponse } from "../../api/types";
import { mockStats } from "../../test-utils/mockStats";
import { catalogSentence } from "../../catalog/catalog";
import { recordedView as recordedSessionView } from "../../__tests__/fixtures/recorded";
import { syspurposeIncludedView } from "../aggregate/__tests__/recordedRows";

/** Views the real handlers return for the machine-state host. */
const MACHINE_STATE_FIXTURES = import.meta.glob<{ default: ViewResponse }>(
  "../../__tests__/fixtures/system-tuning/machine-state*.view.json",
  { eager: true },
);

function recordedView(name: string): ViewResponse {
  const entry =
    MACHINE_STATE_FIXTURES[
      `../../__tests__/fixtures/system-tuning/${name}.view.json`
    ];
  if (!entry) throw new Error(`no recorded fixture ${name}.view.json`);
  return entry.default;
}

/** A held promise's two ends. */
interface Settle {
  resolve: (refreshed: boolean) => void;
  reject: (err: Error) => void;
}

// --- Mock fetch globally ---
const mockFetch = vi.fn();
beforeEach(() => {
  mockFetch.mockReset();
  vi.stubGlobal("fetch", mockFetch);
});
afterEach(() => {
  vi.restoreAllMocks();
});

const MOCK_STATS = mockStats({
  sections: [
    { kind: "package", total: 10, included: 8, excluded: 2, informational: 0 },
    { kind: "config", total: 5, included: 3, excluded: 2, informational: 0 },
  ],
  needs_review_count: 3,
  ops_applied: 1,
  can_undo: true,
  can_redo: false,
});

const MOCK_VIEW: ViewResponse = {
  packages: [],
  config_files: [],
  containerfile_preview: "",
  baseline_summary: recordedBaselineSummary(),
  stats: MOCK_STATS,
  generation: 7,
  autosave: { state: "none" },
  repo_groups: [],
  repo_owned: [],
  version_changes: [],
  unit_states: [],
  unit_dropins: [],
  mount_findings: [],
  manual_links: [],
  undetermined_installs: [],
  quadlets: [],
  flatpaks: [],
  declined_generated: [],
  cron_files: [],
  local_timers: [],
  sysctl: { state: "unavailable", reason: "not collected" },
  tuned: [],
  kernel_arguments: [],
  users_groups_decisions: [],
  local_user_delivery: "provisioning",
  credentials_in_image: { hashes: false, keys: false },
  image_users_without_login: [],
  package_groups: [],
  session_is_sensitive: false,
  not_carried_packages: [],
  not_carried_notice: null,
  machine_state: [],
  machine_state_steps: [],
  machine_state_notices: [],
  batch_exclude_targets: {},
};

function notCarried(name: string, units: string[]): NotCarriedRow {
  return {
    item_id: { kind: "Package", key: { name, arch: "x86_64" } },
    display_name: name,
    source_repo: "baseos",
    enabled_units: units,
    owns_enabled_unit: units.length > 0,
    changed_files: false,
    notable: units.length > 0,
  };
}

const NOT_CARRIED_ROWS: NotCarriedRow[] = [
  notCarried("firewalld", ["firewalld.service"]),
  notCarried("rhc", ["rhcd.service"]),
  notCarried("python3-firewall", []),
];

/** What the server sends as `not_carried_notice` for NOT_CARRIED_ROWS. */
const VIEW_NOTICE = {
  kind: "notice" as const,
  text: "2 packages that own a unit enabled on the source host are not carried: firewalld, rhc. See the Not carried table in audit-report.md and the # Not carried block in the Containerfile.",
};

describe("ExportDialog", () => {
  it("does not render content when closed", () => {
    render(
      <ExportDialog
        isOpen={false}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(screen.queryByText("Export Tarball")).not.toBeInTheDocument();
  });

  it("renders modal with exclusion summary when open", () => {
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(screen.getByText("Export Tarball")).toBeInTheDocument();
    expect(
      screen.getByText(/2 packages excluded, 2 configs excluded/),
    ).toBeInTheDocument();
    expect(screen.getByText(/7/)).toBeInTheDocument();
  });

  it("shows context-sections info warning when open", () => {
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(screen.getByText("Reference sections")).toBeInTheDocument();
    expect(screen.getByText(/cannot be toggled/)).toBeInTheDocument();
  });

  it("renders Export and Cancel buttons", () => {
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: "Export" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
  });

  it("calls onClose when Cancel is clicked", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();

    render(
      <ExportDialog
        isOpen={true}
        onClose={onClose}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("triggers POST /api/tarball with correct generation on Export click", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();

    // Mock successful tarball response
    const mockBlob = new Blob(["fake tarball"], {
      type: "application/gzip",
    });
    mockFetch.mockResolvedValueOnce({
      ok: true,
      headers: new Headers({ "x-export-warnings": "[]" }),
      blob: () => Promise.resolve(mockBlob),
    });

    // Mock URL.createObjectURL/revokeObjectURL for jsdom
    const mockUrl = "blob:http://localhost/fake-url";
    const origCreateObjectURL = URL.createObjectURL;
    const origRevokeObjectURL = URL.revokeObjectURL;
    URL.createObjectURL = vi.fn(() => mockUrl);
    URL.revokeObjectURL = vi.fn();

    render(
      <ExportDialog
        isOpen={true}
        onClose={onClose}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Export" }));

    await waitFor(() => {
      expect(mockFetch).toHaveBeenCalledWith("/api/tarball", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ generation: 7 }),
      });
    });

    // Should close dialog on success
    await waitFor(() => {
      expect(onClose).toHaveBeenCalled();
    });

    // Restore
    URL.createObjectURL = origCreateObjectURL;
    URL.revokeObjectURL = origRevokeObjectURL;
  });

  // The server names the tarball after the host
  // (inspectah-<hostname>-refined.tar.gz); a fixed client name made every
  // host's export look the same.
  for (const [disposition, expected] of [
    ['attachment; filename="inspectah-web01-refined.tar.gz"', "inspectah-web01-refined.tar.gz"],
    [null, "inspectah-refine-output.tar.gz"],
  ] as const) {
    it(`saves the download as ${expected}`, async () => {
      const user = userEvent.setup();
      const headers = new Headers({ "x-export-warnings": "[]" });
      if (disposition) headers.set("Content-Disposition", disposition);
      mockFetch.mockResolvedValueOnce({
        ok: true,
        headers,
        blob: () => Promise.resolve(new Blob(["fake tarball"])),
      });
      vi.stubGlobal("URL", {
        ...URL,
        createObjectURL: vi.fn(() => "blob:http://localhost/fake-url"),
        revokeObjectURL: vi.fn(),
      });
      const anchors: HTMLAnchorElement[] = [];
      const origCreateElement = document.createElement.bind(document);
      vi.spyOn(document, "createElement").mockImplementation((tag: string) => {
        const el = origCreateElement(tag);
        if (tag === "a") {
          el.click = vi.fn();
          anchors.push(el as HTMLAnchorElement);
        }
        return el;
      });

      render(
        <ExportDialog
          isOpen={true}
          onClose={vi.fn()}
          stats={MOCK_STATS}
          generation={7}
          sessionIsSensitive={false}
          onViewUpdate={vi.fn()}
        />,
      );
      await user.click(screen.getByRole("button", { name: "Export" }));

      await waitFor(() => {
        const download = anchors.find((a) => a.href.startsWith("blob:"));
        expect(download?.download).toBe(expected);
      });
    });
  }

  it("triggers browser download on successful export", async () => {
    const user = userEvent.setup();
    const mockBlob = new Blob(["fake tarball"], {
      type: "application/gzip",
    });
    mockFetch.mockResolvedValueOnce({
      ok: true,
      headers: new Headers({ "x-export-warnings": "[]" }),
      blob: () => Promise.resolve(mockBlob),
    });

    // Spy on URL.createObjectURL and revokeObjectURL
    const mockUrl = "blob:http://localhost/fake-url";
    const createObjectURL = vi.fn(() => mockUrl);
    const revokeObjectURL = vi.fn();
    vi.stubGlobal("URL", {
      ...URL,
      createObjectURL,
      revokeObjectURL,
    });

    // Spy on createElement to capture the anchor click
    const clickSpy = vi.fn();
    const origCreateElement = document.createElement.bind(document);
    vi.spyOn(document, "createElement").mockImplementation((tag: string) => {
      const el = origCreateElement(tag);
      if (tag === "a") {
        el.click = clickSpy;
      }
      return el;
    });

    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Export" }));

    await waitFor(() => {
      expect(createObjectURL).toHaveBeenCalledWith(mockBlob);
      expect(clickSpy).toHaveBeenCalled();
      expect(revokeObjectURL).toHaveBeenCalledWith(mockUrl);
    });
  });

  describe("after download", () => {
    let createObjectURL: ReturnType<typeof vi.fn>;
    let revokeObjectURL: ReturnType<typeof vi.fn>;
    let clickSpy: Mock<() => void>;

    beforeEach(() => {
      createObjectURL = vi.fn(() => "blob:http://localhost/fake-url");
      revokeObjectURL = vi.fn();
      vi.stubGlobal("URL", { ...URL, createObjectURL, revokeObjectURL });
      clickSpy = vi.fn();
      const origCreateElement = document.createElement.bind(document);
      vi.spyOn(document, "createElement").mockImplementation((tag: string) => {
        const el = origCreateElement(tag);
        if (tag === "a") {
          el.click = clickSpy;
        }
        return el;
      });
    });

    function mockTarball(headers: Record<string, string>) {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        headers: new Headers(headers),
        blob: () => Promise.resolve(new Blob(["fake tarball"])),
      });
    }

    function renderOpen(onClose = vi.fn()) {
      render(
        <ExportDialog
          isOpen={true}
          onClose={onClose}
          stats={MOCK_STATS}
          generation={7}
          sessionIsSensitive={false}
          onViewUpdate={vi.fn()}
        />,
      );
      return onClose;
    }

    const NOTICE =
      "2 packages that own a unit enabled on the source host are not carried: firewalld, rhc. See the Not carried table in audit-report.md and the # Not carried block in the Containerfile.";
    const FAILURE =
      "epel-release.noarch: staged RPM not verified, not exported";

    it("stays open listing the warnings, a notice as info and a failure as warning", async () => {
      const user = userEvent.setup();
      mockTarball({
        "x-export-warnings": JSON.stringify([
          { kind: "notice", text: NOTICE },
          { kind: "failure", text: FAILURE },
        ]),
      });
      const onClose = renderOpen();

      await user.click(screen.getByRole("button", { name: "Export" }));

      await screen.findByText("Downloaded, with warnings");
      expect(clickSpy).toHaveBeenCalled();
      expect(onClose).not.toHaveBeenCalled();

      const notice = screen.getByTestId("export-warning-0");
      const failure = screen.getByTestId("export-warning-1");
      expect(notice).toHaveTextContent(NOTICE);
      expect(notice).toHaveClass("pf-m-info");
      expect(failure).toHaveTextContent(FAILURE);
      expect(failure).toHaveClass("pf-m-warning");

      // Not individually dismissable: the only way out is closing the dialog.
      expect(
        screen.queryByRole("button", { name: /close .*alert/i }),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole("button", { name: "Export" }),
      ).not.toBeInTheDocument();

      // The footer button; the modal's X is also labelled "Close".
      const footerClose = screen
        .getAllByRole("button", { name: "Close" })
        .find((b) => b.textContent === "Close");
      expect(footerClose).toBeDefined();
      await user.click(footerClose!);
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    // The ownership notice's after-deployment entry is long enough to make
    // the list scroll, so the list must take keyboard focus, and each
    // entry's title sits one level under the dialog's own heading.
    it("lists the warnings in a focusable region under the dialog heading", async () => {
      const user = userEvent.setup();
      mockTarball({
        "x-export-warnings": JSON.stringify([
          { kind: "notice", text: NOTICE },
          { kind: "failure", text: FAILURE },
        ]),
      });
      renderOpen();
      await user.click(screen.getByRole("button", { name: "Export" }));
      await screen.findByText("Downloaded, with warnings");

      const list = screen.getByRole("region", { name: "Export warnings list" });
      expect(list).toHaveAttribute("tabindex", "0");
      expect(within(list).getByTestId("export-warning-0")).toBeInTheDocument();
      const titles = within(list).getAllByRole("heading", { level: 2 });
      expect(titles).toHaveLength(2);
      expect(titles[0]).toHaveTextContent(NOTICE);
    });

    it("names the dialog after its state", async () => {
      const user = userEvent.setup();
      mockTarball({
        "x-export-warnings": JSON.stringify([{ kind: "failure", text: FAILURE }]),
      });
      renderOpen();
      expect(
        screen.getByRole("dialog", { name: "Export tarball" }),
      ).toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: "Export" }));

      expect(
        await screen.findByRole("dialog", { name: "Export warnings" }),
      ).toBeInTheDocument();
    });

    it("starts fresh when reopened after a download with warnings", async () => {
      const user = userEvent.setup();
      const onClose = vi.fn();
      const props = {
        onClose,
        stats: MOCK_STATS,
        generation: 7,
        sessionIsSensitive: false,
        onViewUpdate: vi.fn(),
      };
      const { rerender } = render(<ExportDialog isOpen={true} {...props} />);

      mockTarball({
        "x-export-warnings": JSON.stringify([{ kind: "failure", text: FAILURE }]),
      });
      await user.click(screen.getByRole("button", { name: "Export" }));
      await screen.findByText("Downloaded, with warnings");
      const footerClose = screen
        .getAllByRole("button", { name: "Close" })
        .find((b) => b.textContent === "Close");
      await user.click(footerClose!);
      expect(onClose).toHaveBeenCalledTimes(1);

      rerender(<ExportDialog isOpen={false} {...props} />);
      rerender(<ExportDialog isOpen={true} {...props} />);

      expect(
        screen.queryByText("Downloaded, with warnings"),
      ).not.toBeInTheDocument();
      mockTarball({ "x-export-warnings": "[]" });
      await user.click(screen.getByRole("button", { name: "Export" }));

      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(2));
      expect(
        screen.queryByText("Downloaded, with warnings"),
      ).not.toBeInTheDocument();
    });

    it("closes on success when the header is []", async () => {
      const user = userEvent.setup();
      mockTarball({ "x-export-warnings": "[]" });
      const onClose = renderOpen();

      await user.click(screen.getByRole("button", { name: "Export" }));

      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      expect(clickSpy).toHaveBeenCalled();
      expect(
        screen.queryByText("Downloaded, with warnings"),
      ).not.toBeInTheDocument();
    });

    it("closes on success when the header is missing", async () => {
      const user = userEvent.setup();
      mockTarball({});
      const onClose = renderOpen();

      await user.click(screen.getByRole("button", { name: "Export" }));

      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      expect(clickSpy).toHaveBeenCalled();
    });

    it("still downloads and says so when the header is malformed", async () => {
      const user = userEvent.setup();
      mockTarball({ "x-export-warnings": "[{not json" });
      const onClose = renderOpen();

      await user.click(screen.getByRole("button", { name: "Export" }));

      await screen.findByText("Downloaded, with warnings");
      expect(clickSpy).toHaveBeenCalled();
      expect(onClose).not.toHaveBeenCalled();
      expect(screen.getByTestId("export-warning-0")).toHaveClass(
        "pf-m-warning",
      );
      expect(screen.queryByText("Export failed")).not.toBeInTheDocument();
    });

    it("shows a keyed notice as its catalog sentence", async () => {
      const user = userEvent.setup();
      const keyed = { kind: "notice", key: "image_holds_kept_ssh_keys", users: 2 };
      mockTarball({ "x-export-warnings": JSON.stringify([keyed]) });
      renderOpen();

      await user.click(screen.getByRole("button", { name: "Export" }));

      await screen.findByText("Downloaded, with warnings");
      const entry = screen.getByTestId("export-warning-0");
      expect(entry).toHaveTextContent(catalogSentence(keyed));
      expect(entry).toHaveTextContent(
        "for 2 of its local users: their holders can log in",
      );
      expect(entry).toHaveClass("pf-m-info");
    });

    it("renders warning text as plain text, not markup", async () => {
      const user = userEvent.setup();
      mockTarball({
        "x-export-warnings": JSON.stringify([
          { kind: "failure", text: "<b>bold</b>.noarch: not exported" },
        ]),
      });
      renderOpen();

      await user.click(screen.getByRole("button", { name: "Export" }));

      const entry = await screen.findByTestId("export-warning-0");
      expect(entry).toHaveTextContent("<b>bold</b>.noarch: not exported");
      expect(entry.querySelector("b")).toBeNull();
    });

    describe("with the not-carried notice shown before download", () => {
      function renderWithNotice(onClose = vi.fn()) {
        render(
          <ExportDialog
            isOpen={true}
            onClose={onClose}
            stats={MOCK_STATS}
            generation={7}
            sessionIsSensitive={false}
            onViewUpdate={vi.fn()}
            notCarriedPackages={NOT_CARRIED_ROWS}
            notCarriedNotice={VIEW_NOTICE}
            onReviewNotCarried={vi.fn()}
          />,
        );
        return onClose;
      }

      it("skips the header entry equal to the view's notice", async () => {
        const user = userEvent.setup();
        mockTarball({
          "x-export-warnings": JSON.stringify([
            VIEW_NOTICE,
            { kind: "failure", text: FAILURE },
          ]),
        });
        renderWithNotice();

        await user.click(screen.getByRole("button", { name: "Export" }));

        await screen.findByText("Downloaded, with warnings");
        expect(screen.getByTestId("export-warning-0")).toHaveTextContent(
          FAILURE,
        );
        expect(screen.queryByTestId("export-warning-1")).toBeNull();
        expect(screen.queryByText(VIEW_NOTICE.text)).toBeNull();
      });

      it("closes when the notice was the only entry", async () => {
        const user = userEvent.setup();
        mockTarball({ "x-export-warnings": JSON.stringify([VIEW_NOTICE]) });
        const onClose = renderWithNotice();

        await user.click(screen.getByRole("button", { name: "Export" }));

        await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
        expect(clickSpy).toHaveBeenCalledTimes(1);
        expect(
          screen.queryByText("Downloaded, with warnings"),
        ).not.toBeInTheDocument();
      });

      // After firewalld is included: one owner left, and the notice says so.
      const ROWS_AFTER_INCLUDE = NOT_CARRIED_ROWS.filter(
        (r) => r.display_name !== "firewalld",
      );
      const NOTICE_AFTER_INCLUDE = {
        kind: "notice" as const,
        text: "1 package that owns a unit enabled on the source host is not carried: rhc. See the Not carried table in audit-report.md and the # Not carried block in the Containerfile.",
      };

      it("drops the notice shown at Export, not one that arrives mid-download", async () => {
        const user = userEvent.setup();
        let respond: (headers: Record<string, string>) => void = () => {};
        mockFetch.mockReturnValueOnce(
          new Promise((resolve) => {
            respond = (headers) =>
              resolve({
                ok: true,
                headers: new Headers(headers),
                blob: () => Promise.resolve(new Blob(["fake tarball"])),
              });
          }),
        );
        const props = {
          isOpen: true,
          onClose: vi.fn(),
          stats: MOCK_STATS,
          generation: 7,
          sessionIsSensitive: false,
          onViewUpdate: vi.fn(),
          onReviewNotCarried: vi.fn(),
        };
        const { rerender } = render(
          <ExportDialog
            {...props}
            notCarriedPackages={NOT_CARRIED_ROWS}
            notCarriedNotice={VIEW_NOTICE}
          />,
        );

        await user.click(screen.getByRole("button", { name: "Export" }));
        // The view changes while the tarball is still on its way.
        rerender(
          <ExportDialog
            {...props}
            notCarriedPackages={ROWS_AFTER_INCLUDE}
            notCarriedNotice={NOTICE_AFTER_INCLUDE}
          />,
        );
        respond({
          "x-export-warnings": JSON.stringify([
            VIEW_NOTICE,
            NOTICE_AFTER_INCLUDE,
          ]),
        });

        // The operator saw VIEW_NOTICE when pressing Export; the later one
        // was never on screen before download, so it is shown.
        await screen.findByText("Downloaded, with warnings");
        expect(screen.getByTestId("export-warning-0")).toHaveTextContent(
          NOTICE_AFTER_INCLUDE.text,
        );
        expect(screen.queryByTestId("export-warning-1")).toBeNull();
        expect(screen.queryByText(VIEW_NOTICE.text)).toBeNull();
      });

      it("shows the current notice when reopened after the view changed", async () => {
        const user = userEvent.setup();
        const onClose = vi.fn();
        const props = {
          onClose,
          stats: MOCK_STATS,
          generation: 7,
          sessionIsSensitive: false,
          onViewUpdate: vi.fn(),
          onReviewNotCarried: vi.fn(),
        };
        const { rerender } = render(
          <ExportDialog
            isOpen={true}
            {...props}
            notCarriedPackages={NOT_CARRIED_ROWS}
            notCarriedNotice={VIEW_NOTICE}
          />,
        );
        mockTarball({
          "x-export-warnings": JSON.stringify([
            VIEW_NOTICE,
            { kind: "failure", text: FAILURE },
          ]),
        });
        await user.click(screen.getByRole("button", { name: "Export" }));
        await screen.findByText("Downloaded, with warnings");
        const footerClose = screen
          .getAllByRole("button", { name: "Close" })
          .find((b) => b.textContent === "Close");
        await user.click(footerClose!);

        // An include between the two opens changes the rows and the notice.
        rerender(
          <ExportDialog
            isOpen={false}
            {...props}
            notCarriedPackages={ROWS_AFTER_INCLUDE}
            notCarriedNotice={NOTICE_AFTER_INCLUDE}
          />,
        );
        rerender(
          <ExportDialog
            isOpen={true}
            {...props}
            notCarriedPackages={ROWS_AFTER_INCLUDE}
            notCarriedNotice={NOTICE_AFTER_INCLUDE}
          />,
        );

        expect(
          screen.queryByText("Downloaded, with warnings"),
        ).not.toBeInTheDocument();
        const notice = screen.getByTestId("not-carried-notice");
        expect(notice).toHaveTextContent(
          "1 package that owns an enabled unit will not be carried",
        );
        await user.click(
          within(notice).getByRole("button", { name: "Show details" }),
        );
        expect(within(notice).getByText("rhcd.service")).toBeInTheDocument();
        expect(within(notice).queryByText("firewalld.service")).toBeNull();

        // And the download dedupes against the notice now on screen.
        mockTarball({
          "x-export-warnings": JSON.stringify([NOTICE_AFTER_INCLUDE]),
        });
        await user.click(screen.getByRole("button", { name: "Export" }));

        await waitFor(() => expect(onClose).toHaveBeenCalledTimes(2));
        expect(
          screen.queryByText("Downloaded, with warnings"),
        ).not.toBeInTheDocument();
      });

      it("shows a header notice that differs from the view's", async () => {
        const user = userEvent.setup();
        const drifted = {
          kind: "notice",
          text: VIEW_NOTICE.text.replace("2 packages", "3 packages"),
        };
        mockTarball({ "x-export-warnings": JSON.stringify([drifted]) });
        renderWithNotice();

        await user.click(screen.getByRole("button", { name: "Export" }));

        expect(await screen.findByTestId("export-warning-0")).toHaveTextContent(
          drifted.text,
        );
      });
    });
  });

  it("handles 409 stale generation: stays open with the stale alert and exports at the new generation", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onViewUpdate = vi.fn();

    // POST /api/tarball returns 409, GET /api/view returns the fresh view,
    // and the second POST /api/tarball succeeds.
    mockFetch
      .mockResolvedValueOnce({
        ok: false,
        status: 409,
        json: () => Promise.resolve({ error: "generation mismatch" }),
      })
      .mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ ...MOCK_VIEW, generation: 42 }),
      })
      .mockResolvedValueOnce({
        ok: true,
        headers: new Headers({ "x-export-warnings": "[]" }),
        blob: () => Promise.resolve(new Blob(["tarball"])),
      });

    const props = {
      isOpen: true,
      onClose,
      stats: MOCK_STATS,
      sessionIsSensitive: false,
      onViewUpdate,
    };
    const { rerender } = render(<ExportDialog {...props} generation={7} />);

    await user.click(screen.getByRole("button", { name: "Export" }));

    expect(await screen.findByText("Stale state")).toBeInTheDocument();
    expect(mockFetch).toHaveBeenCalledTimes(2);
    expect(onViewUpdate).toHaveBeenCalledWith(
      expect.objectContaining({ generation: 42 }),
    );
    expect(onClose).not.toHaveBeenCalled();

    // The owner passes the re-fetched generation back in; Export then
    // downloads at it.
    rerender(<ExportDialog {...props} generation={42} />);
    const origCreateObjectURL = URL.createObjectURL;
    const origRevokeObjectURL = URL.revokeObjectURL;
    URL.createObjectURL = vi.fn(() => "blob:http://localhost/fake-url");
    URL.revokeObjectURL = vi.fn();

    await user.click(screen.getByRole("button", { name: "Export" }));

    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(mockFetch).toHaveBeenLastCalledWith("/api/tarball", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ generation: 42 }),
    });

    URL.createObjectURL = origCreateObjectURL;
    URL.revokeObjectURL = origRevokeObjectURL;
  });

  // A fleet's page loads its own view after a 409, which can fail when the
  // single-host view the dialog loads did not.
  it.each([
    [true, /The view now shows the current state/],
    [false, /The current state could not be loaded/],
  ])("says how the page's own refresh after a 409 went (%s)", async (refreshed, text) => {
    const user = userEvent.setup();
    mockFetch
      .mockResolvedValueOnce({
        ok: false,
        status: 409,
        json: () => Promise.resolve({ error: "generation mismatch" }),
      })
      .mockResolvedValueOnce({ ok: true, json: () => Promise.resolve(MOCK_VIEW) });
    let settle!: (refreshed: boolean) => void;
    render(
      <ExportDialog
        isOpen
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={() => new Promise((resolve) => (settle = resolve))}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Export" }));
    expect(await screen.findByText(/Loading the current state/)).toBeInTheDocument();
    await waitFor(() => expect(settle).toBeDefined());
    settle(refreshed);
    expect(await screen.findByText(text)).toBeInTheDocument();
  });

  describe("a request that outlives the opening it was sent from", () => {
    /** The dialog under an owner that closes it, with a button to open it again. */
    function Owner({ onViewUpdate }: Pick<ExportDialogProps, "onViewUpdate">) {
      const [isOpen, setIsOpen] = useState(true);
      return (
        <>
          <button onClick={() => setIsOpen(true)}>Open again</button>
          <ExportDialog
            isOpen={isOpen}
            onClose={() => setIsOpen(false)}
            stats={MOCK_STATS}
            generation={7}
            sessionIsSensitive={false}
            onViewUpdate={onViewUpdate}
          />
        </>
      );
    }
    const exportButton = () => screen.getByRole("button", { name: "Export" });
    /** The dialog is open and as it was before anything was sent. */
    const expectFresh = () => {
      expect(screen.getByRole("dialog", { name: "Export tarball" })).toBeInTheDocument();
      expect(exportButton()).toBeEnabled();
      expect(screen.queryByText("Stale state")).toBeNull();
      expect(screen.queryByText("Export failed")).toBeNull();
    };
    async function reopen(close: string) {
      if (close === "Escape") await userEvent.keyboard("{Escape}");
      else await userEvent.click(screen.getByRole("button", { name: close }));
      expect(screen.queryByRole("dialog")).toBeNull();
      await userEvent.click(screen.getByText("Open again"));
      expectFresh();
    }

    it.each([
      ["Escape", "works", (settle: Settle) => settle.resolve(true)],
      ["Cancel", "fails", (settle: Settle) => settle.resolve(false)],
      ["Close", "is rejected", (settle: Settle) => settle.reject(new Error("late"))],
    ])("closed by %s, ignores a page refresh that later %s", async (close, _how, answer) => {
      let settle!: Settle;
      const onViewUpdate = vi.fn(
        () => new Promise<boolean>((resolve, reject) => (settle = { resolve, reject })),
      );
      mockFetch
        .mockResolvedValueOnce({
          ok: false,
          status: 409,
          json: () => Promise.resolve({ error: "generation mismatch" }),
        })
        .mockResolvedValueOnce({ ok: true, json: () => Promise.resolve(MOCK_VIEW) });
      render(<Owner onViewUpdate={onViewUpdate} />);
      await userEvent.click(exportButton());
      await waitFor(() => expect(onViewUpdate).toHaveBeenCalledTimes(1));
      await reopen(close);
      await act(async () => answer(settle));
      expectFresh();
    });

    it("still hands the page the view that answers after the close", async () => {
      const onViewUpdate = vi.fn();
      let answer!: (response: unknown) => void;
      mockFetch
        .mockResolvedValueOnce({
          ok: false,
          status: 409,
          json: () => Promise.resolve({ error: "generation mismatch" }),
        })
        .mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
      render(<Owner onViewUpdate={onViewUpdate} />);
      await userEvent.click(exportButton());
      expect(await screen.findByText(/Loading the current state/)).toBeInTheDocument();
      await reopen("Escape");
      await act(async () => answer({ ok: true, json: () => Promise.resolve(MOCK_VIEW) }));
      expect(onViewUpdate).toHaveBeenCalledExactlyOnceWith(MOCK_VIEW);
      expectFresh();
    });

    it.each([
      [
        "a tarball with warnings",
        {
          ok: true,
          headers: new Headers({
            "x-export-warnings": JSON.stringify([{ kind: "failure", text: "late" }]),
          }),
          blob: () => Promise.resolve(new Blob(["tarball"])),
        },
      ],
      [
        "a tarball",
        {
          ok: true,
          headers: new Headers({ "x-export-warnings": "[]" }),
          blob: () => Promise.resolve(new Blob(["tarball"])),
        },
      ],
      [
        "a failure",
        { ok: false, status: 500, json: () => Promise.resolve({ error: "disk full" }) },
      ],
    ])("cancels the export: %s that answers later is dropped", async (_what, response) => {
      const createObjectURL = vi.fn(() => "blob:http://localhost/fake-url");
      URL.createObjectURL = createObjectURL;
      let answer!: (response: unknown) => void;
      mockFetch.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
      render(<Owner onViewUpdate={vi.fn()} />);
      await userEvent.click(exportButton());
      await reopen("Cancel");
      await act(async () => answer(response));
      expectFresh();
      expect(createObjectURL).not.toHaveBeenCalled();
    });
  });

  it("shows error alert on non-409 failure", async () => {
    const user = userEvent.setup();

    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 500,
      json: () => Promise.resolve({ error: "internal server error" }),
    });

    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Export" }));

    await waitFor(() => {
      expect(screen.getByText("Export failed")).toBeInTheDocument();
      expect(screen.getByText("internal server error")).toBeInTheDocument();
    });
  });

  it("shows a lock refusal as the catalog's sentence, not its key", async () => {
    const user = userEvent.setup();

    mockFetch.mockResolvedValueOnce({
      ok: false,
      status: 422,
      json: () =>
        Promise.resolve({
          error: "locks_contradicted",
          violation: { kind: "not_locked", item: { kind: "unit", unit: "packagekit.service" } },
        }),
    });

    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Export" }));

    await waitFor(() => {
      expect(screen.getByText("Export failed")).toBeInTheDocument();
      expect(
        screen.getByText(catalogSentence({ kind: "locks_contradicted" })),
      ).toBeInTheDocument();
    });
    expect(screen.queryByText(/locks_contradicted/)).not.toBeInTheDocument();
  });

  it("shows unmatched upload warning and gates export when unmatched uploads exist", async () => {
    const user = userEvent.setup();
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
        unmatchedUploadCount={2}
      />,
    );

    // Warning should be visible
    expect(
      screen.getByTestId("unmatched-upload-warning"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/2 uploaded RPMs have no matching package/),
    ).toBeInTheDocument();

    // Export button should be disabled until acknowledged
    const exportBtn = screen.getByRole("button", { name: "Export" });
    expect(exportBtn).toBeDisabled();

    // Check the acknowledgment box
    const checkbox = screen.getByTestId("unmatched-ack-checkbox");
    await user.click(checkbox);

    // Export button should now be enabled
    expect(exportBtn).not.toBeDisabled();
  });

  it("does not show unmatched warning when unmatchedUploadCount is zero", () => {
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={MOCK_STATS}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
        unmatchedUploadCount={0}
      />,
    );

    expect(
      screen.queryByTestId("unmatched-upload-warning"),
    ).not.toBeInTheDocument();
    // Export should be enabled (no gates)
    expect(screen.getByRole("button", { name: "Export" })).not.toBeDisabled();
  });

  it("shows zero exclusions when stats have no exclusions", () => {
    const zeroStats = mockStats({
      sections: [
        { kind: "package", total: 10, included: 10, excluded: 0, informational: 0 },
        { kind: "config", total: 5, included: 5, excluded: 0, informational: 0 },
      ],
      needs_review_count: 3,
      ops_applied: 1,
      can_undo: true,
      can_redo: false,
    });

    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={zeroStats}
        generation={1}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(
      screen.getByText(/0 packages excluded, 0 configs excluded/),
    ).toBeInTheDocument();
  });

  it("uses the singular for one excluded package or config", () => {
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={mockStats({
          sections: [
            { kind: "package", total: 10, included: 9, excluded: 1, informational: 0 },
            { kind: "config", total: 5, included: 4, excluded: 1, informational: 0 },
          ],
        })}
        generation={1}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(
      screen.getByText(/1 package excluded, 1 config excluded/),
    ).toBeInTheDocument();
  });

  // Informational rows are not exclusions, so they stay out of the two
  // counts above. Their files are not always left out either: another row
  // can carry one, so the line says only where they are listed.
  it("reports informational rows apart from the exclusion counts", () => {
    const stats = recordedSessionView("row-families").stats;
    expect(stats.sections.find((s) => s.kind === "config")?.informational).toBe(2);
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={stats}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(screen.getByText(/1 package excluded, 0 configs excluded/)).toBeInTheDocument();
    expect(
      screen.getByText(
        "2 informational package and configuration rows are listed in the audit report.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/not copied/)).not.toBeInTheDocument();
  });

  it("omits the informational line when there are none", () => {
    const stats = recordedSessionView("files-no-tuned").stats;
    render(
      <ExportDialog
        isOpen={true}
        onClose={vi.fn()}
        stats={stats}
        generation={7}
        sessionIsSensitive={false}
        onViewUpdate={vi.fn()}
      />,
    );

    expect(screen.queryByText(/informational/i)).not.toBeInTheDocument();
  });

  describe("not-carried notice before download", () => {
    function renderNotice(
      props: Partial<React.ComponentProps<typeof ExportDialog>> = {},
    ) {
      const handlers = { onClose: vi.fn(), onReviewNotCarried: vi.fn() };
      render(
        <ExportDialog
          isOpen={true}
          stats={MOCK_STATS}
          generation={7}
          sessionIsSensitive={false}
          onViewUpdate={vi.fn()}
          notCarriedPackages={NOT_CARRIED_ROWS}
          notCarriedNotice={VIEW_NOTICE}
          {...handlers}
          {...props}
        />,
      );
      return handlers;
    }

    it("shows nothing when the view has no notice", () => {
      renderNotice({ notCarriedNotice: null });
      expect(screen.queryByTestId("not-carried-notice")).toBeNull();
    });

    it("is an info alert counting the rows that own an enabled unit", () => {
      renderNotice();
      const alert = screen.getByTestId("not-carried-notice");
      expect(alert).toHaveClass("pf-m-info");
      expect(alert).toHaveTextContent(
        "2 packages that own enabled units will not be carried",
      );
    });

    it("uses the singular for one owner", () => {
      renderNotice({
        notCarriedPackages: [
          notCarried("cronie", ["crond.service"]),
          notCarried("python3-firewall", []),
        ],
      });
      expect(screen.getByTestId("not-carried-notice")).toHaveTextContent(
        "1 package that owns an enabled unit will not be carried",
      );
    });

    it("keeps the names collapsed until expanded", async () => {
      const user = userEvent.setup();
      renderNotice();
      const alert = screen.getByTestId("not-carried-notice");
      expect(within(alert).queryByText("rhc")).toBeNull();

      await user.click(
        within(alert).getByRole("button", { name: "Show details" }),
      );

      expect(within(alert).getByText("firewalld")).toBeInTheDocument();
      expect(within(alert).getByText("rhcd.service")).toBeInTheDocument();
      // Only the owners: the notice is about units, not every listed package.
      expect(within(alert).queryByText("python3-firewall")).toBeNull();
    });

    it("links to the group, closing the dialog", async () => {
      const user = userEvent.setup();
      const { onClose, onReviewNotCarried } = renderNotice();
      const notice = screen.getByTestId("not-carried-notice");

      await user.click(
        within(notice).getByRole("button", { name: "Show details" }),
      );
      await user.click(
        within(notice).getByRole("button", {
          name: "See all 3 not-carried packages in Packages",
        }),
      );

      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onReviewNotCarried).toHaveBeenCalledTimes(1);
    });

    it("offers no link when nothing can show the group", async () => {
      const user = userEvent.setup();
      renderNotice({ onReviewNotCarried: undefined });
      await user.click(screen.getByRole("button", { name: "Show details" }));
      expect(
        screen.queryByRole("button", { name: /^See / }),
      ).toBeNull();
      expect(screen.getByTestId("not-carried-notice")).toBeInTheDocument();
    });
  });

  describe("machine state", () => {
    const LEFT_OUT = recordedView("machine-state");
    const OVERRIDDEN = recordedView("machine-state-included");

    function renderMachineState(
      view: ViewResponse,
      props: Partial<React.ComponentProps<typeof ExportDialog>> = {},
    ) {
      const handlers = { onClose: vi.fn(), onReviewMachineState: vi.fn() };
      render(
        <ExportDialog
          isOpen={true}
          stats={MOCK_STATS}
          generation={7}
          sessionIsSensitive={false}
          onViewUpdate={vi.fn()}
          machineStateRows={view.machine_state}
          machineStateSteps={view.machine_state_steps}
          machineStateNotices={view.machine_state_notices}
          {...handlers}
          {...props}
        />,
      );
      return handlers;
    }

    it("shows nothing when the view has no machine-state rows", () => {
      renderMachineState(MOCK_VIEW);
      expect(screen.queryByTestId("machine-state-notice")).toBeNull();
      expect(screen.queryByTestId("machine-state-included-warning")).toBeNull();
    });

    it("counts the files left out and the steps owed", () => {
      renderMachineState(LEFT_OUT);
      const alert = screen.getByTestId("machine-state-notice");
      expect(alert).toHaveClass("pf-m-info");
      expect(alert).toHaveTextContent(
        "6 machine-state files left out · 2 provisioning steps",
      );
      expect(screen.queryByTestId("machine-state-included-warning")).toBeNull();
    });

    it("lists the steps in the server's order, each with its paths", async () => {
      const user = userEvent.setup();
      renderMachineState(LEFT_OUT);
      const alert = screen.getByTestId("machine-state-notice");
      await user.click(
        within(alert).getByRole("button", { name: "Show details" }),
      );
      const steps = within(alert).getAllByTestId("machine-state-step");
      expect(steps.map((li) => li.firstChild?.textContent)).toEqual(
        LEFT_OUT.machine_state_steps.map((s) => s.command),
      );
      expect(
        within(steps[0]).getByText("/etc/krb5.keytab").tagName,
      ).toBe("CODE");
      expect(alert).toHaveTextContent(
        "The other files are recreated without any step.",
      );
    });

    it("links to the block, closing the dialog", async () => {
      const user = userEvent.setup();
      const { onClose, onReviewMachineState } = renderMachineState(LEFT_OUT);
      const notice = screen.getByTestId("machine-state-notice");
      await user.click(
        within(notice).getByRole("button", { name: "Show details" }),
      );
      await user.click(
        within(notice).getByRole("button", {
          name: "See all 6 machine-state files in Configuration Files",
        }),
      );
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onReviewMachineState).toHaveBeenCalledTimes(1);
    });

    it("warns when a file that names the machine is included, naming each", async () => {
      const user = userEvent.setup();
      renderMachineState(OVERRIDDEN);
      const notice = screen.getByTestId("machine-state-notice");
      expect(notice).toHaveTextContent(
        "4 machine-state files left out · 2 provisioning steps",
      );
      // The title counts the files left out; the link counts every row,
      // the number the Configuration Files group shows on arrival.
      await user.click(
        within(notice).getByRole("button", { name: "Show details" }),
      );
      expect(
        within(notice).getByRole("button", {
          name: "See all 6 machine-state files in Configuration Files",
        }),
      ).toBeInTheDocument();
      expect(notice).toHaveTextContent("4 machine-state files left out");
      const warning = screen.getByTestId("machine-state-included-warning");
      expect(warning).toHaveClass("pf-m-warning");
      expect(warning).toHaveTextContent(
        "2 host identity files are included in the image",
      );
      // `names_machine` decides, not the level: the hostname is at
      // `plain` on a single host and still names it (spec § 9.2).
      expect(warning).toHaveTextContent("/etc/iscsi/initiatorname.iscsi");
      expect(warning).toHaveTextContent("/etc/hostname");
    });

    it("does not call an included configuration member at warn a host identity", () => {
      // The recorded fleet after the acknowledged includes of
      // `initiatorname.iscsi` and of `syspurpose.json`, whose hosts differ.
      const fleet = syspurposeIncludedView;
      const syspurpose = fleet.machine_state.find(
        (r) => r.path === "/etc/rhsm/syspurpose/syspurpose.json",
      )!;
      expect(syspurpose).toMatchObject({ override: "warn", names_machine: false });
      expect(syspurpose.disposition).toMatchObject({ include: true });
      render(
        <ExportDialog
          isOpen={true}
          stats={MOCK_STATS}
          generation={7}
          sessionIsSensitive={false}
          onViewUpdate={vi.fn()}
          onClose={vi.fn()}
          machineStateRows={fleet.machine_state}
          machineStateSteps={fleet.machine_state_steps}
          machineStateNotices={fleet.machine_state_notices}
        />,
      );
      const warning = screen.getByTestId("machine-state-included-warning");
      expect(warning).toHaveTextContent("1 host identity file is included in the image");
      expect(warning).toHaveTextContent("/etc/iscsi/initiatorname.iscsi");
      expect(warning).not.toHaveTextContent("syspurpose.json");
    });

    it("drops the header entries equal to the view's machine-state notices", async () => {
      const user = userEvent.setup();
      const FAILURE = "epel-release.noarch: staged RPM not verified, not exported";
      const drifted = {
        kind: "notice" as const,
        text: "5 machine-state files left out.",
      };
      mockFetch.mockResolvedValueOnce({
        ok: true,
        headers: new Headers({
          "x-export-warnings": JSON.stringify([
            ...OVERRIDDEN.machine_state_notices,
            drifted,
            { kind: "failure", text: FAILURE },
          ]),
        }),
        blob: () => Promise.resolve(new Blob(["fake tarball"])),
      });
      vi.stubGlobal("URL", {
        ...URL,
        createObjectURL: vi.fn(() => "blob:http://localhost/fake-url"),
        revokeObjectURL: vi.fn(),
      });
      renderMachineState(OVERRIDDEN);

      await user.click(screen.getByRole("button", { name: "Export" }));

      await screen.findByText("Downloaded, with warnings");
      expect(screen.getByTestId("export-warning-0")).toHaveTextContent(
        drifted.text,
      );
      expect(screen.getByTestId("export-warning-1")).toHaveTextContent(FAILURE);
      expect(screen.queryByTestId("export-warning-2")).toBeNull();
    });
  });

  describe("notice details in place", () => {
    const LEFT_OUT = recordedView("machine-state");

    function renderBoth(
      props: Partial<React.ComponentProps<typeof ExportDialog>> = {},
    ) {
      const handlers = {
        onClose: vi.fn(),
        onReviewNotCarried: vi.fn(),
        onReviewMachineState: vi.fn(),
      };
      const all = {
        isOpen: true,
        stats: MOCK_STATS,
        generation: 7,
        sessionIsSensitive: false,
        onViewUpdate: vi.fn(),
        notCarriedPackages: NOT_CARRIED_ROWS,
        notCarriedNotice: VIEW_NOTICE,
        machineStateRows: LEFT_OUT.machine_state,
        machineStateSteps: LEFT_OUT.machine_state_steps,
        machineStateNotices: LEFT_OUT.machine_state_notices,
        ...handlers,
        ...props,
      };
      const result = render(<ExportDialog {...all} />);
      return { ...handlers, ...result, all };
    }

    const NOTICES = [
      {
        name: "Not carried",
        testId: "not-carried-notice",
        other: "machine-state-notice",
        detail: "rhcd.service",
        link: "See all 3 not-carried packages in Packages",
        handler: "onReviewNotCarried",
      },
      {
        name: "machine state",
        testId: "machine-state-notice",
        other: "not-carried-notice",
        detail: "At provisioning:",
        link: "See all 6 machine-state files in Configuration Files",
        handler: "onReviewMachineState",
      },
    ] as const;

    const toggleIn = (testId: string) =>
      within(screen.getByTestId(testId)).getByRole("button", {
        name: /^(Show|Hide) details$/,
      });

    for (const n of NOTICES) {
      describe(n.name, () => {
        it("starts collapsed: no details, no link, no aria-controls", () => {
          renderBoth();
          const toggle = toggleIn(n.testId);
          expect(toggle).toHaveTextContent("Show details");
          expect(toggle).toHaveAttribute("aria-expanded", "false");
          expect(toggle).not.toHaveAttribute("aria-controls");
          const notice = screen.getByTestId(n.testId);
          expect(within(notice).queryByText(n.detail)).toBeNull();
          expect(
            within(notice).queryByRole("button", { name: n.link }),
          ).toBeNull();
        });

        for (const how of ["click", "Enter", "Space"] as const) {
          it(`expands and collapses by ${how}, keeping focus on the toggle`, async () => {
            const user = userEvent.setup();
            renderBoth();
            const toggle = toggleIn(n.testId);
            const activate = async () => {
              if (how === "click") {
                await user.click(toggle);
              } else {
                toggle.focus();
                await user.keyboard(how === "Enter" ? "{Enter}" : " ");
              }
            };

            await activate();
            expect(toggle).toHaveTextContent("Hide details");
            expect(toggle).toHaveAttribute("aria-expanded", "true");
            const controlsId = toggle.getAttribute("aria-controls");
            expect(controlsId).toBeTruthy();
            const details = document.getElementById(controlsId!);
            expect(details).not.toBeNull();
            expect(screen.getByTestId(n.testId)).toContainElement(details);
            expect(screen.getByTestId(n.other)).not.toContainElement(details);
            expect(details).toHaveTextContent(n.detail);
            expect(toggle).toHaveFocus();

            await activate();
            expect(toggle).toHaveTextContent("Show details");
            expect(toggle).toHaveAttribute("aria-expanded", "false");
            expect(toggle).not.toHaveAttribute("aria-controls");
            expect(document.getElementById(controlsId!)).toBeNull();
            expect(toggle).toHaveFocus();
          });
        }

        it("shows the link only when expanded, and it leaves the dialog", async () => {
          const user = userEvent.setup();
          const handlers = renderBoth();
          const notice = screen.getByTestId(n.testId);
          await user.click(toggleIn(n.testId));
          const link = within(notice).getByRole("button", { name: n.link });
          // The link follows the details it summarises.
          const details = document.getElementById(
            toggleIn(n.testId).getAttribute("aria-controls")!,
          )!;
          expect(
            details.compareDocumentPosition(link) &
              Node.DOCUMENT_POSITION_FOLLOWING,
          ).toBeTruthy();
          await user.click(link);
          expect(handlers.onClose).toHaveBeenCalledTimes(1);
          expect(handlers[n.handler]).toHaveBeenCalledTimes(1);
        });

        it("has no link when expanded without a handler", async () => {
          const user = userEvent.setup();
          renderBoth({ [n.handler]: undefined });
          await user.click(toggleIn(n.testId));
          const notice = screen.getByTestId(n.testId);
          expect(within(notice).getByText(n.detail)).toBeInTheDocument();
          expect(
            within(notice).queryByRole("button", { name: /^See / }),
          ).toBeNull();
        });

        it("leaves the other notice as it was", async () => {
          const user = userEvent.setup();
          renderBoth();
          await user.click(toggleIn(n.testId));
          expect(toggleIn(n.other)).toHaveAttribute("aria-expanded", "false");
        });
      });
    }

    it("puts every always-shown notice heading at h2, under the dialog's h1", () => {
      renderBoth();
      for (const name of [
        /2 packages that own enabled units will not be carried/,
        /6 machine-state files left out/,
        /Reference sections/,
      ]) {
        expect(screen.getByRole("heading", { name })).toHaveProperty(
          "tagName",
          "H2",
        );
      }
    });

    it("describes each toggle by its own notice's title", () => {
      renderBoth();
      expect(toggleIn("not-carried-notice")).toHaveAccessibleDescription(
        "2 packages that own enabled units will not be carried",
      );
      expect(toggleIn("machine-state-notice")).toHaveAccessibleDescription(
        "6 machine-state files left out · 2 provisioning steps",
      );
    });

    it("tab order runs toggle, link, next notice", async () => {
      const user = userEvent.setup();
      renderBoth();
      await user.click(toggleIn("not-carried-notice"));
      await user.tab();
      expect(
        screen.getByRole("button", {
          name: "See all 3 not-carried packages in Packages",
        }),
      ).toHaveFocus();
      await user.tab();
      expect(toggleIn("machine-state-notice")).toHaveFocus();
    });

    it("uses the singular link wording for one row", async () => {
      const user = userEvent.setup();
      renderBoth({
        notCarriedPackages: [notCarried("cronie", ["crond.service"])],
        machineStateRows: LEFT_OUT.machine_state.slice(0, 1),
      });
      await user.click(toggleIn("not-carried-notice"));
      await user.click(toggleIn("machine-state-notice"));
      expect(
        screen.getByRole("button", {
          name: "See the not-carried package in Packages",
        }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", {
          name: "See the machine-state file in Configuration Files",
        }),
      ).toBeInTheDocument();
    });

    it("counts two rows in the plural link wording", async () => {
      const user = userEvent.setup();
      renderBoth({
        notCarriedPackages: [
          notCarried("cronie", ["crond.service"]),
          notCarried("python3-firewall", []),
        ],
        machineStateRows: LEFT_OUT.machine_state.slice(0, 2),
      });
      await user.click(toggleIn("not-carried-notice"));
      await user.click(toggleIn("machine-state-notice"));
      expect(
        screen.getByRole("button", {
          name: "See all 2 not-carried packages in Packages",
        }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", {
          name: "See all 2 machine-state files in Configuration Files",
        }),
      ).toBeInTheDocument();
    });

    it("says the files are recreated without a step when there are none", async () => {
      const user = userEvent.setup();
      renderBoth({ machineStateSteps: [] });
      await user.click(toggleIn("machine-state-notice"));
      const notice = screen.getByTestId("machine-state-notice");
      expect(notice).toHaveTextContent(
        "These files are recreated without any step.",
      );
      expect(notice).not.toHaveTextContent("The other files");
    });

    it("reopens collapsed after Cancel", async () => {
      const user = userEvent.setup();
      const { rerender, all } = renderBoth();
      await user.click(toggleIn("not-carried-notice"));
      await user.click(toggleIn("machine-state-notice"));
      await user.click(screen.getByRole("button", { name: "Cancel" }));
      rerender(<ExportDialog {...all} isOpen={false} />);
      rerender(<ExportDialog {...all} isOpen={true} />);
      expect(toggleIn("not-carried-notice")).toHaveAttribute(
        "aria-expanded",
        "false",
      );
      expect(toggleIn("machine-state-notice")).toHaveAttribute(
        "aria-expanded",
        "false",
      );
    });

    it("reopens collapsed after a successful export", async () => {
      vi.stubGlobal("URL", {
        ...URL,
        createObjectURL: vi.fn(() => "blob:http://localhost/fake-url"),
        revokeObjectURL: vi.fn(),
      });
      vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(
        () => {},
      );
      mockFetch.mockResolvedValueOnce({
        ok: true,
        headers: new Headers({
          "x-export-warnings": JSON.stringify([
            VIEW_NOTICE,
            ...LEFT_OUT.machine_state_notices,
          ]),
        }),
        blob: () => Promise.resolve(new Blob(["fake tarball"])),
      });
      const user = userEvent.setup();
      const { rerender, all, onClose } = renderBoth();
      await user.click(toggleIn("not-carried-notice"));
      await user.click(toggleIn("machine-state-notice"));
      await user.click(screen.getByRole("button", { name: "Export" }));
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      expect(
        screen.queryByText("Downloaded, with warnings"),
      ).not.toBeInTheDocument();
      rerender(<ExportDialog {...all} isOpen={false} />);
      rerender(<ExportDialog {...all} isOpen={true} />);
      expect(toggleIn("not-carried-notice")).toHaveAttribute(
        "aria-expanded",
        "false",
      );
      expect(toggleIn("machine-state-notice")).toHaveAttribute(
        "aria-expanded",
        "false",
      );
    });
  });
});
