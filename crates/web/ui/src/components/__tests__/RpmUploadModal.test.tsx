import { Fragment, StrictMode } from "react";
import { describe, it, expect, vi } from "vitest";
import {
  act,
  render,
  screen,
  fireEvent,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { RpmUploadModal, validateRpmFile } from "../RpmUploadModal";
import type { UploadMatchResult } from "../../hooks/useRpmUpload";

describe("RpmUploadModal", () => {
  const defaultProps = {
    isOpen: true,
    packageName: "custom-agent",
    packageArch: "x86_64",
    onUpload: vi.fn(),
    onClose: vi.fn(),
    triggerRef: { current: null } as React.RefObject<HTMLElement | null>,
  };

  it("renders modal with package name in title", () => {
    render(<RpmUploadModal {...defaultProps} />);
    expect(screen.getByText(/Upload RPM for custom-agent/)).toBeInTheDocument();
  });

  it("shows expected NEVRA pattern", () => {
    render(<RpmUploadModal {...defaultProps} />);
    expect(screen.getByText(/custom-agent.*x86_64\.rpm/)).toBeInTheDocument();
  });

  it("confirm button is disabled when no file is selected", () => {
    render(<RpmUploadModal {...defaultProps} />);
    const confirmBtn = screen.getByRole("button", { name: /confirm|upload/i });
    expect(confirmBtn).toBeDisabled();
  });

  it("does not render when isOpen is false", () => {
    render(<RpmUploadModal {...defaultProps} isOpen={false} />);
    expect(screen.queryByText(/Upload RPM/)).not.toBeInTheDocument();
  });

  it("has accessible modal label", () => {
    render(<RpmUploadModal {...defaultProps} />);
    expect(
      screen.getByRole("dialog", { name: /Upload RPM for custom-agent/ }),
    ).toBeInTheDocument();
  });

  it("announces the outcome once, and moves focus from Upload to Done", async () => {
    const user = userEvent.setup();
    let answer: (result: UploadMatchResult) => void = () => {};
    const onUpload = vi
      .fn()
      .mockRejectedValueOnce(new Error("Upload failed (422): another package"))
      .mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
    render(<RpmUploadModal {...defaultProps} note="One RPM for all." onUpload={onUpload} />);
    expect(screen.getByText("One RPM for all.")).toBeVisible();
    const status = screen.getByRole("status");
    expect(status).toBeEmptyDOMElement();
    await user.upload(
      document.querySelector<HTMLInputElement>("input[type=file]")!,
      new File(["x"], "custom-agent-1-1.x86_64.rpm"),
    );
    const upload = await screen.findByRole("button", { name: "Confirm upload" });
    await waitFor(() => expect(upload).toBeEnabled());
    await user.click(upload);
    await waitFor(() => expect(status).toHaveTextContent("Upload failed (422): another package"));
    expect(upload).toHaveFocus();

    await user.click(upload);
    expect(upload).toHaveAttribute("aria-disabled", "true");
    expect(upload).toHaveFocus();
    await act(async () =>
      answer({
        uploaded: 1,
        matched: "custom-agent.x86_64",
        matched_name: "custom-agent",
        matched_arch: "x86_64",
        status: "matched",
        generation: 1,
      }),
    );
    expect(status).toHaveTextContent("Matched to custom-agent.x86_64");
    expect(screen.getByRole("button", { name: "Done" })).toHaveFocus();
  });

  // The dev server renders in StrictMode, a release without it.
  it.each([
    ["a release", Fragment],
    ["StrictMode", StrictMode],
  ])("has the focus as it opens, and leaves it where the operator moves it, in %s", (_, wrapper) => {
    vi.useFakeTimers();
    try {
      const { rerender } = render(<RpmUploadModal {...defaultProps} isOpen={false} />, { wrapper });
      rerender(<RpmUploadModal {...defaultProps} />);
      const dialog = screen.getByRole("dialog");
      expect(dialog).toContainElement(document.activeElement as HTMLElement);
      expect(document.activeElement).toContainElement(
        dialog.querySelector<HTMLElement>("input[type=file]"),
      );

      const cancel = screen.getByRole("button", { name: "Cancel" });
      cancel.focus();
      // A render, as a page refresh causes, and everything the opening left
      // to run later.
      rerender(<RpmUploadModal {...defaultProps} note="One RPM for all." />);
      act(() => vi.runAllTimers());
      expect(cancel).toHaveFocus();
    } finally {
      vi.useRealTimers();
    }
  });

  it("returns focus to its trigger, or to the fallback when that is gone", () => {
    const trigger = document.body.appendChild(document.createElement("button"));
    const row = document.body.appendChild(document.createElement("button"));
    const props = {
      ...defaultProps,
      triggerRef: { current: trigger },
      findFallbackFocus: () => row,
    };
    const { rerender } = render(<RpmUploadModal {...props} />);
    rerender(<RpmUploadModal {...props} isOpen={false} />);
    expect(trigger).toHaveFocus();
    rerender(<RpmUploadModal {...props} />);
    trigger.remove();
    rerender(<RpmUploadModal {...props} isOpen={false} />);
    expect(row).toHaveFocus();
    row.remove();
  });

  it("validates RPM filename against bare package name (not canonical key)", () => {
    // Simulate what App.tsx does: split canonical "nginx.x86_64" into
    // packageName="nginx" and packageArch="x86_64"
    const onUpload = vi.fn();
    render(
      <RpmUploadModal
        {...defaultProps}
        packageName="nginx"
        packageArch="x86_64"
        onUpload={onUpload}
      />,
    );
    // The modal should show the bare name, not the canonical key
    expect(screen.getByText(/Upload RPM for nginx/)).toBeInTheDocument();
    expect(screen.getByText(/nginx-\*-\*\.x86_64\.rpm/)).toBeInTheDocument();
  });

  /**
   * Select an RPM for custom-agent. PatternFly's dropzone hands the file
   * over on a microtask, so the validation HelperText is not on screen
   * when this returns and callers must await it before the Upload button
   * is live.
   */
  function chooseRpm(filename: string) {
    const input = document.querySelector('input[type="file"]')!;
    fireEvent.change(input, {
      target: {
        files: [new File(["rpm"], filename, { type: "application/x-rpm" })],
      },
    });
  }

  it("shows matched feedback after successful upload", async () => {
    const user = userEvent.setup();
    const onUpload = vi.fn().mockResolvedValue({
      uploaded: 1,
      matched: "custom-agent.x86_64",
      matched_name: "custom-agent",
      matched_arch: "x86_64",
      status: "matched",
    });
    render(<RpmUploadModal {...defaultProps} onUpload={onUpload} />);
    // Simulate file selection by finding the file input
    const input = document.querySelector('input[type="file"]')!;
    const file = new File(
      ["rpm"],
      "custom-agent-1.0-1.el9.x86_64.rpm",
      { type: "application/x-rpm" },
    );
    fireEvent.change(input, { target: { files: [file] } });
    // Click upload using userEvent for proper async handling
    const uploadBtn = screen.getByRole("button", { name: /confirm|upload/i });
    await user.click(uploadBtn);
    await waitFor(() => {
      expect(
        screen.getByTestId("upload-match-result"),
      ).toBeInTheDocument();
      expect(
        screen.getByText(/Matched to custom-agent\.x86_64/),
      ).toBeInTheDocument();
    });
    // The failure cases below assert this is absent; a success has to
    // prove it can be absent for that assertion to mean anything.
    expect(screen.queryByTestId("upload-error")).not.toBeInTheDocument();
  });

  it("shows warning for unmatched upload", async () => {
    const user = userEvent.setup();
    const onUpload = vi.fn().mockResolvedValue({
      uploaded: 1,
      matched: null,
      status: "unmatched",
    });
    render(<RpmUploadModal {...defaultProps} onUpload={onUpload} />);
    const input = document.querySelector('input[type="file"]')!;
    const file = new File(
      ["rpm"],
      "custom-agent-1.0-1.el9.x86_64.rpm",
      { type: "application/x-rpm" },
    );
    fireEvent.change(input, { target: { files: [file] } });
    const uploadBtn = screen.getByRole("button", { name: /confirm|upload/i });
    await user.click(uploadBtn);
    await waitFor(() => {
      expect(
        screen.getByTestId("upload-unmatched-warning"),
      ).toBeInTheDocument();
      expect(
        screen.getByText(/its RPM header matches no package that needs an RPM/),
      ).toBeInTheDocument();
    });
    expect(screen.queryByTestId("upload-match-result")).not.toBeInTheDocument();
    // Under the dialog's h1, so the outline does not skip a level.
    expect(
      screen.getByRole("heading", { level: 2, name: /No matching package/ }),
    ).toBeInTheDocument();
  });

  it("says so when the server matched another package than this one", async () => {
    const user = userEvent.setup();
    const onUpload = vi.fn().mockResolvedValue({
      uploaded: 1,
      matched: "other-agent.x86_64",
      matched_name: "other-agent",
      matched_arch: "x86_64",
      status: "matched",
    });
    render(<RpmUploadModal {...defaultProps} onUpload={onUpload} />);
    chooseRpm("custom-agent-1.0-1.el9.x86_64.rpm");
    await screen.findByText(/Ready to upload/);
    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));
    const result = await screen.findByTestId("upload-match-result");
    expect(result).toHaveTextContent(
      "Matched to other-agent.x86_64, not custom-agent.x86_64",
    );
  });

  // Two packages can join to one `name.arch`: `custom-agent.x86` for
  // `noarch` and `custom-agent` for `x86.noarch`. The display string
  // cannot tell them apart; the name and arch the server sends can.
  it("says so when the server matched another package spelled alike", async () => {
    const user = userEvent.setup();
    const onUpload = vi.fn().mockResolvedValue({
      uploaded: 1,
      matched: "custom-agent.x86.noarch",
      matched_name: "custom-agent",
      matched_arch: "x86.noarch",
      status: "matched",
    });
    render(
      <RpmUploadModal
        {...defaultProps}
        packageName="custom-agent.x86"
        packageArch="noarch"
        onUpload={onUpload}
      />,
    );
    chooseRpm("custom-agent.x86-1.0-1.el9.noarch.rpm");
    await screen.findByText(/Ready to upload/);
    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));
    const result = await screen.findByTestId("upload-match-result");
    expect(result).toHaveTextContent(
      "Matched to custom-agent.x86.noarch, not custom-agent.x86.noarch",
    );
  });

  // The server's refusal of a file whose header contradicts its name.
  it("shows the server's 422 for a header that is another package", async () => {
    const user = userEvent.setup();
    const reason =
      "Upload failed (422): custom-agent-1.0-1.el9.x86_64.rpm: the filename " +
      "names custom-agent.x86_64, but the file is vendor-1-1.x86_64; " +
      "nothing was staged";
    const onUpload = vi.fn().mockRejectedValue(new Error(reason));
    render(<RpmUploadModal {...defaultProps} onUpload={onUpload} />);
    chooseRpm("custom-agent-1.0-1.el9.x86_64.rpm");
    await screen.findByText(/Ready to upload/);
    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));
    expect(await screen.findByTestId("upload-error")).toHaveTextContent(reason);
    expect(screen.queryByTestId("upload-match-result")).not.toBeInTheDocument();
    expect(screen.queryByText(/Ready to upload/)).not.toBeInTheDocument();
  });

  it("replaces the success checkmark with the server's refusal", async () => {
    const user = userEvent.setup();
    const onUpload = vi
      .fn()
      .mockRejectedValue(
        new Error(
          "Upload failed (409): custom-agent-1.0-1.el9.x86_64.rpm is " +
            "already staged for custom-agent.x86_64",
        ),
      );
    render(<RpmUploadModal {...defaultProps} onUpload={onUpload} />);
    chooseRpm("custom-agent-1.0-1.el9.x86_64.rpm");

    // Picking a valid file puts the green checkmark on screen. Proving it
    // is here first is what stops the assertion after the upload from
    // passing against an element that was never rendered.
    await screen.findByText(
      /Ready to upload custom-agent-1\.0-1\.el9\.x86_64\.rpm/,
    );

    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));

    await waitFor(() => {
      expect(screen.getByTestId("upload-error")).toBeInTheDocument();
    });
    expect(
      screen.getByText(/already staged for custom-agent\.x86_64/),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(/Ready to upload custom-agent/),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /retry/i }),
    ).not.toBeInTheDocument();
  });

  it("clears the refusal when a different file is chosen", async () => {
    const user = userEvent.setup();
    const onUpload = vi
      .fn()
      .mockRejectedValue(
        new Error("Upload failed (413): failed to read stream"),
      );
    render(<RpmUploadModal {...defaultProps} onUpload={onUpload} />);
    chooseRpm("custom-agent-1.0-1.el9.x86_64.rpm");
    await screen.findByText(
      /Ready to upload custom-agent-1\.0-1\.el9\.x86_64\.rpm/,
    );
    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));
    await waitFor(() => {
      expect(screen.getByTestId("upload-error")).toBeInTheDocument();
    });

    chooseRpm("custom-agent-2.0-1.el9.x86_64.rpm");

    await screen.findByText(
      /Ready to upload custom-agent-2\.0-1\.el9\.x86_64\.rpm/,
    );
    expect(screen.queryByTestId("upload-error")).not.toBeInTheDocument();
  });

  /**
   * The modal stays mounted in App while closed, so closing it mid-upload
   * left the request running: reopening allowed a second upload, and the
   * first one's result landed in the modal opened for the next package.
   * Closing is blocked until the upload settles instead.
   */
  describe("while an upload is in flight", () => {
    async function startHeldUpload(onClose: () => void) {
      let finish: (result: UploadMatchResult) => void = () => {};
      let refuse: (err: Error) => void = () => {};
      const onUpload = vi.fn(
        () =>
          new Promise<UploadMatchResult>((resolve, reject) => {
            finish = resolve;
            refuse = reject;
          }),
      );
      render(
        <RpmUploadModal
          {...defaultProps}
          onUpload={onUpload}
          onClose={onClose}
        />,
      );
      chooseRpm("custom-agent-1.0-1.el9.x86_64.rpm");
      await screen.findByText(
        /Ready to upload custom-agent-1\.0-1\.el9\.x86_64\.rpm/,
      );
      return {
        onUpload,
        upload: screen.getByRole("button", { name: /confirm|upload/i }),
        finish: () =>
          finish({
            uploaded: 1,
            matched: "custom-agent.x86_64",
            matched_name: "custom-agent",
            matched_arch: "x86_64",
            status: "matched",
            generation: 1,
          }),
        refuse: () => refuse(new Error("Upload failed (500): disk full")),
      };
    }

    it("cannot be closed by the header, Escape, Cancel or the backdrop", async () => {
      const onClose = vi.fn();
      const held = await startHeldUpload(onClose);
      await act(async () => held.upload.click());

      expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
      fireEvent.keyDown(document.body, { key: "Escape" });
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      const backdrop = document.querySelector(".pf-v6-c-backdrop");
      expect(backdrop).not.toBeNull();
      fireEvent.click(backdrop!);

      expect(onClose).not.toHaveBeenCalled();
      expect(
        screen.getByRole("dialog", { name: /Upload RPM for custom-agent/ }),
      ).toBeInTheDocument();

      await act(async () => held.finish());
      await screen.findByTestId("upload-match-result");
      expect(screen.getByRole("button", { name: "Close" })).toBeEnabled();
      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    it("recovers when the upload is refused: shows the error, sends a retry, and closes", async () => {
      const onClose = vi.fn();
      const held = await startHeldUpload(onClose);
      await act(async () => held.upload.click());
      expect(screen.queryByRole("button", { name: "Close" })).toBeNull();

      await act(async () => held.refuse());

      expect(screen.getByTestId("upload-error")).toHaveTextContent(
        "Upload failed (500): disk full",
      );
      expect(screen.getByRole("button", { name: "Close" })).toBeEnabled();
      expect(screen.getByRole("button", { name: "Cancel" })).toBeEnabled();

      await act(async () => held.upload.click());
      expect(held.onUpload).toHaveBeenCalledTimes(2);
      expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
      await act(async () => held.finish());
      await screen.findByTestId("upload-match-result");
      expect(screen.queryByTestId("upload-error")).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    it("sends one upload when confirmed twice", async () => {
      const held = await startHeldUpload(vi.fn());

      await act(async () => {
        held.upload.click();
        held.upload.click();
      });

      expect(held.onUpload).toHaveBeenCalledTimes(1);
    });
  });
});

// The server identifies an upload by its RPM header (match_uploaded_rpm in
// crates/refine): exact NEVRA filename, then a filename-picked package
// checked against the header, then the header's own name.arch. A filename
// proves nothing about the header, so the dialog refuses only what the
// server refuses whatever the content, a name not ending in .rpm, and
// leaves every identity verdict to the server.
describe("the single-file dialog leaves identity to the server", () => {
  it.each([
    ["a vendor name whose header is the package", "units", "aarch64", "vendor-1-1.aarch64.rpm"],
    ["a noarch filename whose header may be aarch64", "units", "aarch64", "units-1-1.noarch.rpm"],
    ["a package name containing -<digit>", "foo-2", "x86_64", "foo-2-1-1.x86_64.rpm"],
    ["another arch in the filename", "units", "aarch64", "units-2.21-4.el9.x86_64.rpm"],
    ["an upper-case .RPM suffix", "units", "aarch64", "units-2.21-4.el9.aarch64.RPM"],
    ["a name with no arch at all", "units", "aarch64", "download.rpm"],
  ])("offers %s for upload", async (_label, name, arch, filename) => {
    const onUpload = vi.fn().mockResolvedValue({
      uploaded: 1,
      matched: `${name}.${arch}`,
      matched_name: name,
      matched_arch: arch,
      status: "matched",
    });
    render(
      <RpmUploadModal
        isOpen={true}
        packageName={name}
        packageArch={arch}
        onUpload={onUpload}
        onClose={vi.fn()}
        triggerRef={{ current: null }}
      />,
    );
    const input = document.querySelector('input[type="file"]')!;
    fireEvent.change(input, {
      target: { files: [new File(["rpm"], filename, { type: "application/x-rpm" })] },
    });
    await screen.findByText(`Ready to upload ${filename}`, { exact: false });
    const upload = screen.getByRole("button", { name: /confirm|upload/i });
    expect(upload).toBeEnabled();
    await userEvent.click(upload);
    expect(onUpload).toHaveBeenCalledTimes(1);
    await screen.findByTestId("upload-match-result");
  });

  it("refuses a file that is not an .rpm, as the server always does", () => {
    expect(validateRpmFile("units-2.21-4.el9.aarch64.tar.gz")).toEqual({
      valid: false,
      error: "File must be an .rpm package",
    });
  });

  it("accepts any .rpm name, in any case", () => {
    expect(validateRpmFile("x.RPM")).toEqual({ valid: true });
  });
});
