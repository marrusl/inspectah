import { describe, it, expect, vi } from "vitest";
import {
  render,
  screen,
  within,
  waitFor,
  fireEvent,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { RpmBatchUploadModal } from "../RpmBatchUploadModal";
import type { BatchUploadFailure } from "../../hooks/useRpmUpload";

const PACKAGES = ["httpd.x86_64", "mod_ssl.x86_64", "apr.x86_64"];

function renderModal(
  props: Partial<React.ComponentProps<typeof RpmBatchUploadModal>> = {},
) {
  return render(
    <RpmBatchUploadModal
      isOpen={true}
      needsUploadPackages={PACKAGES}
      onBatchUpload={vi.fn()}
      onClose={vi.fn()}
      {...props}
    />,
  );
}

describe("RpmBatchUploadModal — package checklist", () => {
  it("renders all package names in the checklist", () => {
    renderModal();
    for (const pkg of PACKAGES) {
      expect(screen.getByText(pkg)).toBeInTheDocument();
    }
  });

  it("shows the section header with package count", () => {
    renderModal();
    expect(
      screen.getByText(`Packages needing RPMs (${PACKAGES.length})`),
    ).toBeInTheDocument();
  });

  it("shows match progress summary", () => {
    renderModal();
    expect(
      screen.getByText(`0 of ${PACKAGES.length} packages matched`),
    ).toBeInTheDocument();
  });

  it("shows green check labels for matched packages via file input", async () => {
    const user = userEvent.setup();
    renderModal();

    // Use file input instead of drag-and-drop — jsdom doesn't support
    // DataTransfer well enough for React's synthetic event system.
    const file = new File(["rpm-content"], "httpd-2.4.57-1.el9.x86_64.rpm", {
      type: "application/x-rpm",
    });
    const input = document.getElementById(
      "rpm-batch-file-input",
    ) as HTMLInputElement;
    await user.upload(input, file);

    // After upload, httpd.x86_64 should be matched and the summary should update
    expect(
      screen.getByText(`1 of ${PACKAGES.length} packages matched`),
    ).toBeInTheDocument();
  });

  it("renders all package labels in the checklist container", () => {
    renderModal();
    const checklist = screen.getByLabelText("Package checklist");
    expect(checklist).toBeInTheDocument();
    const items = within(checklist).getAllByRole("listitem");
    expect(items).toHaveLength(PACKAGES.length);
  });

  it("toggles the expandable section", async () => {
    const user = userEvent.setup();
    renderModal();

    // Checklist starts expanded
    const summary = screen.getByText(
      `0 of ${PACKAGES.length} packages matched`,
    );
    expect(summary).toBeVisible();

    // PF6 ExpandableSection toggle button has accessible name from toggleContent
    const toggle = screen.getByRole("button", {
      name: /packages needing rpms/i,
    });
    await user.click(toggle);
    expect(summary).not.toBeVisible();

    // Click again to expand
    await user.click(toggle);
    expect(summary).toBeVisible();
  });

  it("renders nothing when modal is not open", () => {
    const { container } = renderModal({ isOpen: false });
    expect(container).toBeEmptyDOMElement();
  });
});

describe("RpmBatchUploadModal — upload results", () => {
  const httpd = () =>
    new File(["rpm"], "httpd-2.4.57-1.el9.x86_64.rpm", {
      type: "application/x-rpm",
    });
  const apr = () =>
    new File(["rpm"], "apr-1.7.0-1.el9.x86_64.rpm", {
      type: "application/x-rpm",
    });

  async function chooseAndUpload(
    user: ReturnType<typeof userEvent.setup>,
    files: File[],
  ) {
    const input = document.getElementById(
      "rpm-batch-file-input",
    ) as HTMLInputElement;
    await user.upload(input, files);
    await user.click(screen.getByRole("button", { name: "Confirm upload" }));
  }

  it("closes once every upload succeeds", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onBatchUpload = vi.fn().mockResolvedValue([]);
    renderModal({ onBatchUpload, onClose });

    await chooseAndUpload(user, [httpd(), apr()]);

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(onBatchUpload).toHaveBeenCalledTimes(1);
    expect(onBatchUpload.mock.calls[0][0]).toHaveLength(2);
  });

  it("stays open and names each failed file and the server's reason", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onBatchUpload = vi.fn(
      async (matched: Array<{ packageName: string; file: File }>) => {
        const failed = matched.find((m) => m.packageName === "apr.x86_64")!;
        return [
          {
            ...failed,
            message: "Upload failed (413): failed to read stream",
          },
        ];
      },
    );
    renderModal({ onBatchUpload, onClose });

    await chooseAndUpload(user, [httpd(), apr()]);

    const alert = await screen.findByTestId("rpm-batch-upload-failures");
    expect(alert).toHaveTextContent("1 of 2 uploads failed");
    expect(alert).toHaveTextContent(
      "apr-1.7.0-1.el9.x86_64.rpm: Upload failed (413): failed to read stream",
    );
    expect(onClose).not.toHaveBeenCalled();
    // The failed file stays listed to retry or remove; the uploaded one goes.
    const matched = screen.getByRole("list", { name: "Matched RPMs" });
    expect(matched).toHaveTextContent("apr-1.7.0-1.el9.x86_64.rpm");
    expect(matched).not.toHaveTextContent("httpd-2.4.57-1.el9.x86_64.rpm");
    expect(screen.getByRole("status")).toHaveTextContent(
      "1 of 2 uploads failed",
    );
  });

  it("disables Upload and Cancel while the uploads run", async () => {
    const user = userEvent.setup();
    let finish: (failures: never[]) => void = () => {};
    const onBatchUpload = vi.fn(
      () => new Promise<never[]>((resolve) => (finish = resolve)),
    );
    renderModal({ onBatchUpload });

    await chooseAndUpload(user, [httpd()]);

    expect(screen.getByRole("button", { name: "Confirm upload" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent("Uploading 1 RPM");
    finish([]);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Cancel" }),
      ).not.toBeDisabled(),
    );
  });

  /** An upload whose result the test decides, after the dialog shows it running. */
  function heldUpload() {
    let finish: (failures: BatchUploadFailure[]) => void = () => {};
    const onBatchUpload = vi.fn(
      (_matched: Array<{ packageName: string; file: File }>) =>
        new Promise<BatchUploadFailure[]>((resolve) => {
          finish = resolve;
        }),
    );
    return { onBatchUpload, finish: (f: BatchUploadFailure[]) => finish(f) };
  }

  it("refuses new files while uploading, by picker or by drop", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const held = heldUpload();
    renderModal({ onBatchUpload: held.onBatchUpload, onClose });

    await chooseAndUpload(user, [httpd()]);

    const input = document.getElementById(
      "rpm-batch-file-input",
    ) as HTMLInputElement;
    expect(input).toBeDisabled();
    expect(screen.getByRole("button", { name: "browse" })).toBeDisabled();
    await user.upload(input, apr());
    fireEvent.drop(screen.getByTestId("rpm-batch-dropzone"), {
      dataTransfer: { files: [apr()] },
    });
    expect(screen.queryByText("apr-1.7.0-1.el9.x86_64.rpm")).toBeNull();

    held.finish([]);
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(held.onBatchUpload).toHaveBeenCalledTimes(1);
    expect(held.onBatchUpload.mock.calls[0][0].map((m) => m.file.name)).toEqual(
      ["httpd-2.4.57-1.el9.x86_64.rpm"],
    );
  });

  it("refuses Remove while uploading, so a failed file stays to retry", async () => {
    const user = userEvent.setup();
    const held = heldUpload();
    renderModal({ onBatchUpload: held.onBatchUpload });

    await chooseAndUpload(user, [httpd()]);

    const remove = screen.getByRole("button", {
      name: "Remove httpd-2.4.57-1.el9.x86_64.rpm",
    });
    expect(remove).toBeDisabled();
    await user.click(remove);

    const [attempted] = held.onBatchUpload.mock.calls[0];
    held.finish([{ ...attempted[0], message: "Upload failed (500): boom" }]);
    await screen.findByTestId("rpm-batch-upload-failures");
    const matched = screen.getByRole("list", { name: "Matched RPMs" });
    expect(matched).toHaveTextContent("httpd-2.4.57-1.el9.x86_64.rpm");
    // The retry path is open again.
    expect(
      screen.getByRole("button", { name: "Remove httpd-2.4.57-1.el9.x86_64.rpm" }),
    ).not.toBeDisabled();
    expect(screen.getByRole("button", { name: "browse" })).not.toBeDisabled();
    expect(screen.getByRole("button", { name: "Confirm upload" })).not.toBeDisabled();
  });
});
