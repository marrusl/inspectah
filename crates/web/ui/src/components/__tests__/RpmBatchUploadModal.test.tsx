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
import type { BatchUploadOutcome } from "../../hooks/useRpmUpload";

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

const rpm = (name: string) =>
  new File(["rpm"], name, { type: "application/x-rpm" });

function fileInput() {
  return document.getElementById("rpm-batch-file-input") as HTMLInputElement;
}

/** Every file sent answered as matched to `matched(file)`. */
function answerMatched(matched: (file: File) => string) {
  return vi.fn(async (files: File[]): Promise<BatchUploadOutcome[]> =>
    files.map((file) => ({ file, status: "matched", matched: matched(file) })),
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

  it("renders all package labels in the checklist container", () => {
    renderModal();
    const checklist = screen.getByLabelText("Package checklist");
    expect(checklist).toBeInTheDocument();
    const items = within(checklist).getAllByRole("listitem");
    expect(items).toHaveLength(PACKAGES.length);
  });

  // A filename does not prove what the header says, so choosing a file
  // marks no package before the server has answered.
  it("marks no package matched when a file is chosen", async () => {
    const user = userEvent.setup();
    renderModal();
    await user.upload(fileInput(), rpm("httpd-2.4.57-1.el9.x86_64.rpm"));
    const checklist = screen.getByLabelText("Package checklist");
    expect(within(checklist).queryByText(/matched/i)).toBeNull();
    expect(screen.queryByText(/packages matched/)).toBeNull();
  });

  it("toggles the expandable section", async () => {
    const user = userEvent.setup();
    renderModal();

    const checklist = screen.getByLabelText("Package checklist");
    expect(checklist).toBeVisible();

    // PF6 ExpandableSection toggle button has accessible name from toggleContent
    const toggle = screen.getByRole("button", {
      name: /packages needing rpms/i,
    });
    await user.click(toggle);
    expect(checklist).not.toBeVisible();

    await user.click(toggle);
    expect(checklist).toBeVisible();
  });

  it("renders nothing when modal is not open", () => {
    const { container } = renderModal({ isOpen: false });
    expect(container).toBeEmptyDOMElement();
  });
});

// The server identifies each file by its RPM header (match_uploaded_rpm in
// crates/refine). The dialog sends every .rpm and takes each file's outcome
// from the server's answer, never from a filename guess.
describe("RpmBatchUploadModal — sends every RPM", () => {
  it.each([
    ["a name with no version or arch", "download.rpm"],
    ["a package name containing -<digit>", "foo-2-1-1.x86_64.rpm"],
    ["a vendor underscore name", "foo_current_x86_64.rpm"],
    ["a noarch file", "httpd-2.4.57-1.el9.noarch.rpm"],
    ["an upper-case .RPM suffix", "httpd-2.4.57-1.el9.x86_64.RPM"],
  ])("sends %s", async (_label, filename) => {
    const user = userEvent.setup();
    const onBatchUpload = answerMatched(() => "httpd.x86_64");
    renderModal({ onBatchUpload });
    await user.upload(fileInput(), rpm(filename));

    const listed = screen.getByRole("list", { name: "RPMs to upload" });
    expect(listed).toHaveTextContent(filename);
    expect(screen.queryByText(/No match/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "Confirm upload" }));

    await waitFor(() => expect(onBatchUpload).toHaveBeenCalledTimes(1));
    expect(onBatchUpload.mock.calls[0][0].map((f) => f.name)).toEqual([
      filename,
    ]);
  });

  it("sends two files a filename guess would put on one package", async () => {
    const user = userEvent.setup();
    const onBatchUpload = answerMatched((f) =>
      f.name.startsWith("foo_") ? "bar.x86_64" : "foo.x86_64",
    );
    renderModal({
      needsUploadPackages: ["foo.x86_64", "bar.x86_64"],
      onBatchUpload,
    });
    await user.upload(fileInput(), [
      rpm("foo_current_x86_64.rpm"),
      rpm("foo-1-1.x86_64.rpm"),
    ]);
    expect(screen.queryByText(/Conflicting uploads/)).toBeNull();
    // Nothing is keyed to foo, or to any package, before the server answers.
    expect(screen.queryByRole("list", { name: "Matched RPMs" })).toBeNull();
    const confirm = screen.getByRole("button", { name: "Confirm upload" });
    expect(confirm).toBeEnabled();
    await user.click(confirm);
    await waitFor(() => expect(onBatchUpload).toHaveBeenCalledTimes(1));
    expect(onBatchUpload.mock.calls[0][0]).toHaveLength(2);
  });

  it("does not send a file that is not an .rpm, as the server would refuse it", async () => {
    const user = userEvent.setup();
    const onBatchUpload = answerMatched(() => "httpd.x86_64");
    renderModal({ onBatchUpload });
    fireEvent.drop(screen.getByTestId("rpm-batch-dropzone"), {
      dataTransfer: {
        files: [rpm("httpd-2.4.57-1.el9.x86_64.rpm"), rpm("notes.txt")],
      },
    });
    const listed = screen.getByRole("list", { name: "RPMs to upload" });
    expect(listed).toHaveTextContent("notes.txt");
    expect(listed).toHaveTextContent("Not an .rpm file");
    const confirm = screen.getByRole("button", { name: "Confirm upload" });
    expect(confirm).toHaveTextContent("Upload (1)");
    await user.click(confirm);
    await waitFor(() => expect(onBatchUpload).toHaveBeenCalledTimes(1));
    expect(onBatchUpload.mock.calls[0][0].map((f) => f.name)).toEqual([
      "httpd-2.4.57-1.el9.x86_64.rpm",
    ]);
  });
});

describe("RpmBatchUploadModal — upload results", () => {
  const httpd = () => rpm("httpd-2.4.57-1.el9.x86_64.rpm");
  const apr = () => rpm("apr-1.7.0-1.el9.x86_64.rpm");

  async function chooseAndUpload(
    user: ReturnType<typeof userEvent.setup>,
    files: File[],
  ) {
    await user.upload(fileInput(), files);
    await user.click(screen.getByRole("button", { name: "Confirm upload" }));
  }

  it("closes once every file matched a package", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onBatchUpload = answerMatched((f) =>
      f.name.startsWith("httpd") ? "httpd.x86_64" : "apr.x86_64",
    );
    renderModal({ onBatchUpload, onClose });

    await chooseAndUpload(user, [httpd(), apr()]);

    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(onBatchUpload).toHaveBeenCalledTimes(1);
    expect(onBatchUpload.mock.calls[0][0]).toHaveLength(2);
  });

  it("stays open and names what the server made of each file", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const download = rpm("download.rpm");
    const onBatchUpload = vi.fn(
      async (files: File[]): Promise<BatchUploadOutcome[]> => [
        { file: files[0], status: "matched", matched: "mod_ssl.x86_64" },
        {
          file: files[1],
          status: "refused",
          message: "Upload failed (413): failed to read stream",
        },
        { file: files[2], status: "unmatched" },
      ],
    );
    renderModal({ onBatchUpload, onClose });

    await chooseAndUpload(user, [httpd(), apr(), download]);

    const alert = await screen.findByTestId("rpm-batch-upload-results");
    const summary =
      "1 of 3 RPMs matched a package; 1 staged without a match; 1 failed";
    expect(alert).toHaveTextContent(summary);
    // The package is the one the server names, not the filename's.
    expect(alert).toHaveTextContent(
      "httpd-2.4.57-1.el9.x86_64.rpm: matched mod_ssl.x86_64",
    );
    expect(alert).toHaveTextContent(
      "apr-1.7.0-1.el9.x86_64.rpm: Upload failed (413): failed to read stream",
    );
    expect(alert).toHaveTextContent(
      "download.rpm: staged, but its RPM header matches no package that needs an RPM",
    );
    expect(onClose).not.toHaveBeenCalled();
    // The refused file stays listed to retry or remove; the others go.
    const listed = screen.getByRole("list", { name: "RPMs to upload" });
    expect(listed).toHaveTextContent("apr-1.7.0-1.el9.x86_64.rpm");
    expect(listed).not.toHaveTextContent("httpd-2.4.57-1.el9.x86_64.rpm");
    expect(listed).not.toHaveTextContent("download.rpm");
    expect(screen.getByRole("status")).toHaveTextContent(summary);
  });

  it("reports a batch where nothing failed but a file matched no package", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onBatchUpload = vi.fn(
      async (files: File[]): Promise<BatchUploadOutcome[]> => [
        { file: files[0], status: "unmatched" },
      ],
    );
    renderModal({ onBatchUpload, onClose });

    await chooseAndUpload(user, [rpm("download.rpm")]);

    const alert = await screen.findByTestId("rpm-batch-upload-results");
    expect(alert).toHaveTextContent(
      "0 of 1 RPMs matched a package; 1 staged without a match",
    );
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.queryByRole("list", { name: "RPMs to upload" })).toBeNull();
  });

  it("disables Upload and Cancel while the uploads run", async () => {
    const user = userEvent.setup();
    let finish: (outcomes: BatchUploadOutcome[]) => void = () => {};
    const onBatchUpload = vi.fn(
      () => new Promise<BatchUploadOutcome[]>((resolve) => (finish = resolve)),
    );
    renderModal({ onBatchUpload });

    const file = httpd();
    await chooseAndUpload(user, [file]);

    // Marked, not disabled, so it keeps the focus.
    const upload = screen.getByRole("button", { name: "Confirm upload" });
    expect(upload).toHaveAttribute("aria-disabled", "true");
    expect(upload).toHaveFocus();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent("Uploading 1 RPM");
    finish([{ file, status: "matched", matched: "httpd.x86_64" }]);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Cancel" }),
      ).not.toBeDisabled(),
    );
  });

  /** An upload whose result the test decides, after the dialog shows it running. */
  function heldUpload() {
    let finish: (outcomes: BatchUploadOutcome[]) => void = () => {};
    const onBatchUpload = vi.fn(
      (_files: File[]) =>
        new Promise<BatchUploadOutcome[]>((resolve) => {
          finish = resolve;
        }),
    );
    return { onBatchUpload, finish: (o: BatchUploadOutcome[]) => finish(o) };
  }

  it("refuses new files while uploading, by picker or by drop", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const held = heldUpload();
    renderModal({ onBatchUpload: held.onBatchUpload, onClose });

    const file = httpd();
    await chooseAndUpload(user, [file]);

    expect(fileInput()).toBeDisabled();
    expect(screen.getByRole("button", { name: "browse" })).toBeDisabled();
    await user.upload(fileInput(), apr());
    fireEvent.drop(screen.getByTestId("rpm-batch-dropzone"), {
      dataTransfer: { files: [apr()] },
    });
    expect(screen.queryByText("apr-1.7.0-1.el9.x86_64.rpm")).toBeNull();

    held.finish([{ file, status: "matched", matched: "httpd.x86_64" }]);
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(held.onBatchUpload).toHaveBeenCalledTimes(1);
    expect(held.onBatchUpload.mock.calls[0][0].map((f) => f.name)).toEqual([
      "httpd-2.4.57-1.el9.x86_64.rpm",
    ]);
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

    const [sent] = held.onBatchUpload.mock.calls[0];
    held.finish([
      { file: sent[0], status: "refused", message: "Upload failed (500): boom" },
    ]);
    await screen.findByTestId("rpm-batch-upload-results");
    const listed = screen.getByRole("list", { name: "RPMs to upload" });
    expect(listed).toHaveTextContent("httpd-2.4.57-1.el9.x86_64.rpm");
    // The retry path is open again.
    expect(
      screen.getByRole("button", { name: "Remove httpd-2.4.57-1.el9.x86_64.rpm" }),
    ).not.toBeDisabled();
    expect(screen.getByRole("button", { name: "browse" })).not.toBeDisabled();
    expect(screen.getByRole("button", { name: "Confirm upload" })).not.toBeDisabled();
  });
});
