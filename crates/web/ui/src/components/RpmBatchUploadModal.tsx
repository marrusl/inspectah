import { useState, useCallback, useRef } from "react";
import {
  Modal,
  ModalVariant,
  ModalHeader,
  ModalBody,
  ModalFooter,
  Button,
  Alert,
  Content,
  List,
  ListItem,
  Label,
  ExpandableSection,
} from "@patternfly/react-core";
import { ExclamationCircleIcon } from "@patternfly/react-icons";
import type { BatchUploadOutcome } from "../hooks/useRpmUpload";

const RPM_SUFFIX = ".rpm";

/** Whether the server could take this file: its name ends in `.rpm`, any case. */
function isRpmName(file: File): boolean {
  return file.name.toLowerCase().endsWith(RPM_SUFFIX);
}

/** What one result row says, after the file's name. */
function outcomeText(outcome: BatchUploadOutcome): string {
  switch (outcome.status) {
    case "matched":
      return `matched ${outcome.matched}`;
    case "unmatched":
      return "staged, but its RPM header matches no package that needs an RPM";
    case "refused":
      return outcome.message;
  }
}

/** The result alert's title, counting each kind of outcome. */
function resultSummary(outcomes: BatchUploadOutcome[]): string {
  const count = (status: BatchUploadOutcome["status"]) =>
    outcomes.filter((o) => o.status === status).length;
  const parts = [
    `${count("matched")} of ${outcomes.length} RPMs matched a package`,
  ];
  if (count("unmatched") > 0) {
    parts.push(`${count("unmatched")} staged without a match`);
  }
  if (count("refused") > 0) parts.push(`${count("refused")} failed`);
  return parts.join("; ");
}

export interface RpmBatchUploadModalProps {
  isOpen: boolean;
  needsUploadPackages: string[];
  /** What the page adds to the instructions. */
  note?: string;
  /** Uploads the files; resolves with what the server made of each. */
  onBatchUpload: (files: File[]) => Promise<BatchUploadOutcome[]>;
  onClose: () => void;
}

/**
 * Upload many RPMs at once. The server identifies each file by its RPM
 * header, so the dialog sends every `.rpm` and shows each file's outcome
 * from the server's answer; it keys no file to a package from its name.
 */
export function RpmBatchUploadModal({
  isOpen,
  needsUploadPackages,
  note,
  onBatchUpload,
  onClose,
}: RpmBatchUploadModalProps) {
  const [files, setFiles] = useState<File[]>([]);
  const [isDragActive, setIsDragActive] = useState(false);
  const [isChecklistExpanded, setIsChecklistExpanded] = useState(true);
  const [uploadingCount, setUploadingCount] = useState(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  // The file list is fixed while uploads run: the result is matched back to
  // the list as it was sent, so a file added or removed meanwhile would be
  // cleared unposted or lose its failure row.
  const isUploading = uploadingCount > 0;
  const [outcomes, setOutcomes] = useState<BatchUploadOutcome[] | null>(null);

  const rpmFiles = files.filter(isRpmName);

  const handleDragEnter = useCallback(
    (e: React.DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (!isUploading) setIsDragActive(true);
    },
    [isUploading],
  );

  const handleDragLeave = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setIsDragActive(false);
  }, []);

  const handleDragOver = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    e.stopPropagation();
  }, []);

  const handleDrop = useCallback(
    (e: React.DragEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setIsDragActive(false);
      if (isUploading) return;

      const droppedFiles = Array.from(e.dataTransfer.files);
      setFiles((prev) => [...prev, ...droppedFiles]);
    },
    [isUploading],
  );

  const handleFileInputChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => {
      if (e.target.files) {
        const selectedFiles = Array.from(e.target.files);
        setFiles((prev) => [...prev, ...selectedFiles]);
      }
    },
    [],
  );

  const handleRemoveFile = useCallback((removedFile: File) => {
    setFiles((prev) => prev.filter((f) => f !== removedFile));
  }, []);

  const handleConfirm = useCallback(async () => {
    const sent = files.filter(isRpmName);
    if (sent.length === 0) return;
    setOutcomes(null);
    setUploadingCount(sent.length);
    const result = await onBatchUpload(sent);
    setUploadingCount(0);
    if (result.every((o) => o.status === "matched")) {
      setFiles([]);
      onClose();
      return;
    }
    // Keep the refused files listed, to retry or remove. A matched or
    // unmatched file is staged, so it leaves the list either way.
    const staged = new Set(
      result.filter((o) => o.status !== "refused").map((o) => o.file),
    );
    setFiles((prev) => prev.filter((f) => !staged.has(f)));
    setOutcomes(result);
  }, [files, onBatchUpload, onClose]);

  const handleClose = useCallback(() => {
    setFiles([]);
    setOutcomes(null);
    onClose();
  }, [onClose]);

  if (!isOpen) return null;

  const canConfirm = !isUploading && rpmFiles.length > 0;
  const summary = outcomes ? resultSummary(outcomes) : "";
  const statusText = isUploading
    ? `Uploading ${uploadingCount} ${uploadingCount === 1 ? "RPM" : "RPMs"}`
    : summary;

  return (
    <Modal
      variant={ModalVariant.large}
      isOpen={isOpen}
      // No closing mid-upload: the results would have nowhere to show.
      onClose={isUploading ? undefined : handleClose}
      aria-label={`Upload RPMs for ${needsUploadPackages.length} packages`}
    >
      <ModalHeader
        title={`Upload RPMs (${needsUploadPackages.length} packages need RPMs)`}
      />
      <ModalBody>
        <div role="status" aria-live="polite" className="inspectah-sr-only">
          {statusText}
        </div>
        {outcomes && (
          <Alert
            variant={
              outcomes.some((o) => o.status === "refused") ? "danger" : "warning"
            }
            isInline
            // PatternFly's default h4 skips levels under the dialog's h1.
            component="h2"
            title={summary}
            className="inspectah-rpm-batch__alert"
            data-testid="rpm-batch-upload-results"
          >
            <List isPlain aria-label="Upload results">
              {outcomes.map((outcome, idx) => (
                <ListItem key={idx}>
                  {outcome.file.name}: {outcomeText(outcome)}
                </ListItem>
              ))}
            </List>
          </Alert>
        )}
        <ExpandableSection
          toggleContent={
            <span className="inspectah-rpm-batch__checklist-toggle">
              Packages needing RPMs ({needsUploadPackages.length})
            </span>
          }
          isExpanded={isChecklistExpanded}
          onToggle={(_event, expanded) => setIsChecklistExpanded(expanded)}
          aria-label="Packages needing RPMs"
          className="inspectah-rpm-batch__checklist"
        >
          <Content
            component="p"
            className="inspectah-rpm-batch__checklist-summary"
          >
            inspectah identifies each RPM from its header when it is uploaded.
            {note && ` ${note}`}
          </Content>
          <div
            className="inspectah-rpm-batch__checklist-labels"
            role="list"
            aria-label="Package checklist"
          >
            {needsUploadPackages.map((pkg) => (
              <span key={pkg} role="listitem">
                <Label
                  color="grey"
                  isCompact
                  className="inspectah-rpm-batch__checklist-label"
                >
                  {pkg}
                </Label>
              </span>
            ))}
          </div>
        </ExpandableSection>

        <div
          onDragEnter={handleDragEnter}
          onDragLeave={handleDragLeave}
          onDragOver={handleDragOver}
          onDrop={handleDrop}
          data-testid="rpm-batch-dropzone"
          className={`inspectah-rpm-batch__dropzone${isDragActive ? " inspectah-rpm-batch__dropzone--active" : ""}${isUploading ? " inspectah-rpm-batch__dropzone--disabled" : ""}`}
        >
          <Content component="p">
            Drag and drop RPM files here or{" "}
            {/* A button, not a label for the hidden input: a label is not
                focusable, so the keyboard had no way to the picker. */}
            <Button
              variant="link"
              isInline
              isDisabled={isUploading}
              onClick={() => fileInputRef.current?.click()}
            >
              browse
            </Button>
          </Content>
          <input
            ref={fileInputRef}
            id="rpm-batch-file-input"
            type="file"
            multiple
            accept=".rpm"
            disabled={isUploading}
            onChange={handleFileInputChange}
            className="inspectah-rpm-batch__file-input"
          />
          <Content component="small">Accepted file types: .rpm</Content>
        </div>

        {files.length > 0 && (
          <div className="inspectah-rpm-batch__section">
            <Content
              // Under the dialog's h1, so the outline does not skip a level.
              component="h2"
              className="inspectah-rpm-batch__section-title"
            >
              RPMs to upload ({rpmFiles.length})
            </Content>
            <List isPlain aria-label="RPMs to upload">
              {files.map((file, idx) => (
                <ListItem key={idx}>
                  {!isRpmName(file) && (
                    <Label
                      color="red"
                      isCompact
                      icon={<ExclamationCircleIcon />}
                    >
                      Not an .rpm file
                    </Label>
                  )}
                  <span className="inspectah-rpm-batch__file-name">
                    {file.name}
                  </span>
                  <Button
                    variant="plain"
                    onClick={() => handleRemoveFile(file)}
                    isDisabled={isUploading}
                    aria-label={`Remove ${file.name}`}
                    className="inspectah-rpm-batch__remove-btn"
                  >
                    ×
                  </Button>
                </ListItem>
              ))}
            </List>
          </div>
        )}
      </ModalBody>
      <ModalFooter>
        <Button
          variant="primary"
          onClick={handleConfirm}
          // Aria-disabled once pressed: a disabled button drops the focus.
          isDisabled={!canConfirm && !isUploading && outcomes === null}
          isAriaDisabled={!canConfirm}
          isLoading={isUploading}
          aria-label="Confirm upload"
        >
          Upload {rpmFiles.length > 0 ? `(${rpmFiles.length})` : ""}
        </Button>
        <Button variant="link" onClick={handleClose} isDisabled={isUploading}>
          Cancel
        </Button>
      </ModalFooter>
    </Modal>
  );
}
