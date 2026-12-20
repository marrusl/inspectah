import { describe, it, expect, vi } from "vitest";
import {
  act,
  render,
  screen,
  fireEvent,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { RpmUploadModal, validateRpmFile } from "../RpmUploadModal";
import { RpmBatchUploadModal } from "../RpmBatchUploadModal";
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

  it("shows matched feedback after successful upload", async () => {
    const user = userEvent.setup();
    const onUpload = vi.fn().mockResolvedValue({
      uploaded: 1,
      matched: "custom-agent.x86_64",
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
        screen.getByText(/no matching package found/),
      ).toBeInTheDocument();
    });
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
      /custom-agent-1\.0-1\.el9\.x86_64\.rpm matches custom-agent/,
    );

    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));

    await waitFor(() => {
      expect(screen.getByTestId("upload-error")).toBeInTheDocument();
    });
    expect(
      screen.getByText(/already staged for custom-agent\.x86_64/),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(/custom-agent-1\.0-1\.el9\.x86_64\.rpm matches/),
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
      /custom-agent-1\.0-1\.el9\.x86_64\.rpm matches custom-agent/,
    );
    await user.click(screen.getByRole("button", { name: /confirm|upload/i }));
    await waitFor(() => {
      expect(screen.getByTestId("upload-error")).toBeInTheDocument();
    });

    chooseRpm("custom-agent-2.0-1.el9.x86_64.rpm");

    await screen.findByText(
      /custom-agent-2\.0-1\.el9\.x86_64\.rpm matches custom-agent/,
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
        /custom-agent-1\.0-1\.el9\.x86_64\.rpm matches custom-agent/,
      );
      return {
        onUpload,
        upload: screen.getByRole("button", { name: /confirm|upload/i }),
        finish: () =>
          finish({
            uploaded: 1,
            matched: "custom-agent.x86_64",
            status: "matched",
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

describe("RpmBatchUploadModal", () => {
  const defaultBatchProps = {
    isOpen: true,
    needsUploadPackages: [
      "nginx.x86_64",
      "custom-agent.x86_64",
      "my-tool.x86_64",
    ],
    onBatchUpload: vi.fn(),
    onClose: vi.fn(),
  };

  it("renders modal with package count", () => {
    render(<RpmBatchUploadModal {...defaultBatchProps} />);
    expect(screen.getByText(/Upload RPMs.*3 packages/i)).toBeInTheDocument();
  });

  it("confirm button is disabled when no files are dropped", () => {
    render(<RpmBatchUploadModal {...defaultBatchProps} />);
    const confirmBtn = screen.getByRole("button", { name: /confirm|upload/i });
    expect(confirmBtn).toBeDisabled();
  });

  it("does not render when isOpen is false", () => {
    render(<RpmBatchUploadModal {...defaultBatchProps} isOpen={false} />);
    expect(screen.queryByText(/Upload RPMs/)).not.toBeInTheDocument();
  });

  it("has accessible modal label", () => {
    render(<RpmBatchUploadModal {...defaultBatchProps} />);
    expect(
      screen.getByRole("dialog", { name: /Upload RPMs/i }),
    ).toBeInTheDocument();
  });

  it("matches dropped RPM files against canonical name.arch keys", async () => {
    const onBatchUpload = vi.fn();
    render(
      <RpmBatchUploadModal
        isOpen={true}
        needsUploadPackages={["nginx.x86_64", "custom-agent.x86_64"]}
        onBatchUpload={onBatchUpload}
        onClose={vi.fn()}
      />,
    );
    // Use the file input instead of drag-drop
    const input = document.getElementById("rpm-batch-file-input")!;
    const files = [
      new File(["rpm1"], "nginx-1.24-1.el9.x86_64.rpm", {
        type: "application/x-rpm",
      }),
      new File(["rpm2"], "custom-agent-2.0-1.el9.x86_64.rpm", {
        type: "application/x-rpm",
      }),
    ];
    fireEvent.change(input, { target: { files } });
    // Should show 2 matched
    await waitFor(() => {
      expect(screen.getByText(/2 of 2 RPMs matched/)).toBeInTheDocument();
    });
  });

  it("disambiguates multilib packages with same bare name but different arch", async () => {
    const onBatchUpload = vi.fn();
    render(
      <RpmBatchUploadModal
        isOpen={true}
        needsUploadPackages={["glibc.x86_64", "glibc.i686"]}
        onBatchUpload={onBatchUpload}
        onClose={vi.fn()}
      />,
    );
    const input = document.querySelector('input[type="file"]')!;
    const files = [
      new File(["rpm1"], "glibc-2.34-1.el9.x86_64.rpm", {
        type: "application/x-rpm",
      }),
      new File(["rpm2"], "glibc-2.34-1.el9.i686.rpm", {
        type: "application/x-rpm",
      }),
    ];
    fireEvent.change(input, { target: { files } });
    // Both should match without conflicts
    await waitFor(() => {
      expect(screen.getByText(/2 of 2 RPMs matched/)).toBeInTheDocument();
    });
    // No conflict alerts
    expect(screen.queryByText(/Conflicting uploads/)).not.toBeInTheDocument();
  });

  // The server picks the package from the filename the way
  // RpmFilename::parse_untrusted and filename_target read it, and a noarch
  // build never matches an arch-specific package. The batch keying must
  // agree: key every file the server would match to the package it would
  // match, and leave a file the filename shows is another build unmatched.
  describe("keys files the way the server matches them", () => {
    function dropOne(needsUploadPackages: string[], filename: string) {
      render(
        <RpmBatchUploadModal
          isOpen={true}
          needsUploadPackages={needsUploadPackages}
          onBatchUpload={vi.fn()}
          onClose={vi.fn()}
        />,
      );
      const input = document.getElementById("rpm-batch-file-input")!;
      fireEvent.change(input, {
        target: {
          files: [new File(["rpm"], filename, { type: "application/x-rpm" })],
        },
      });
    }

    it.each([
      ["a filename with no version part", ["units.aarch64"], "units.aarch64.rpm", "units.aarch64"],
      ["a shortened-prefix name", ["epel-release.noarch"], "epel-release-latest-9.noarch.rpm", "epel-release.noarch"],
      ["a vendor underscore name", ["google-chrome-stable.x86_64"], "google-chrome-stable_current_x86_64.rpm", "google-chrome-stable.x86_64"],
      ["an upper-case .RPM suffix", ["units.aarch64"], "units-2.21-4.el9.aarch64.RPM", "units.aarch64"],
    ])("matches %s", async (_label, needs, filename, key) => {
      dropOne(needs, filename);
      const list = await screen.findByRole("list", { name: "Matched RPMs" });
      expect(within(list).getByText(key)).toBeInTheDocument();
      expect(within(list).getByText(filename)).toBeInTheDocument();
    });

    it.each([
      ["a noarch file for an arch-specific package", "units-2.21-4.el9.noarch.rpm"],
      ["a file built for another architecture", "units-2.21-4.el9.x86_64.rpm"],
    ])("leaves %s unmatched", async (_label, filename) => {
      dropOne(["units.aarch64"], filename);
      await screen.findByText(/0 of 1 RPMs matched/);
      expect(screen.getByText("Unmatched Files")).toBeInTheDocument();
      expect(screen.queryByRole("list", { name: "Matched RPMs" })).toBeNull();
    });
  });
});

// The server decides the match from the RPM header; the filename only picks
// which package to check (match_uploaded_rpm in crates/refine). The modal
// must never refuse a file the server would accept, and refuses early only
// what the filename shows can never match this package.
describe("validateRpmFile", () => {
  it.each([
    ["full NEVRA filename", "units", "aarch64", "units-2.21-4.el9.aarch64.rpm"],
    ["noarch package with a noarch file", "epel-release", "noarch", "epel-release-9-7.el9.noarch.rpm"],
    ["filename with no version part", "units", "aarch64", "units.aarch64.rpm"],
    ["no-version filename whose name is not the package's", "units", "aarch64", "units-snapshot.aarch64.rpm"],
    ["vendor underscore arch suffix", "google-chrome-stable", "x86_64", "google-chrome-stable_current_x86_64.rpm"],
    ["shortened-prefix name the server matches", "epel-release", "noarch", "epel-release-latest-9.noarch.rpm"],
    ["uppercase .RPM suffix the server allows", "units", "aarch64", "units-2.21-4.el9.aarch64.RPM"],
    ["filename with no recognised arch, left to the header", "units", "aarch64", "units-latest.rpm"],
  ])("accepts %s", (_label, name, arch, filename) => {
    expect(validateRpmFile(name, arch, filename)).toEqual({ valid: true });
  });

  it("refuses a noarch file for an arch-specific package", () => {
    const result = validateRpmFile("units", "aarch64", "units-2.21-4.el9.noarch.rpm");
    expect(result.valid).toBe(false);
    expect(result.error).toMatch(/Expected architecture "aarch64"/);
    expect(result.error).not.toMatch(/or "noarch"/);
  });

  it("refuses a file built for another architecture", () => {
    const result = validateRpmFile("units", "aarch64", "units-2.21-4.el9.x86_64.rpm");
    expect(result.valid).toBe(false);
    expect(result.error).toMatch(/Expected architecture "aarch64"/);
  });

  it("refuses a file whose name names another package", () => {
    const result = validateRpmFile("units", "aarch64", "gnu-units-2.21-4.el9.aarch64.rpm");
    expect(result).toEqual({
      valid: false,
      error: 'Expected package "units", filename suggests "gnu-units"',
    });
  });

  it("refuses a no-version filename for another architecture", () => {
    expect(validateRpmFile("units", "aarch64", "units.noarch.rpm").valid).toBe(false);
  });

  it("refuses a file that is not an .rpm", () => {
    expect(validateRpmFile("units", "aarch64", "units-2.21-4.el9.aarch64.tar.gz")).toEqual({
      valid: false,
      error: "File must be an .rpm package",
    });
  });
});
