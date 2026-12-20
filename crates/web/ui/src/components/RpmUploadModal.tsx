import { useState, useCallback, useEffect, useRef } from "react";
import {
  Modal,
  ModalVariant,
  ModalHeader,
  ModalBody,
  ModalFooter,
  Button,
  FileUpload,
  HelperText,
  HelperTextItem,
  Alert,
  Content,
} from "@patternfly/react-core";
import {
  CheckCircleIcon,
  ExclamationCircleIcon,
} from "@patternfly/react-icons";
import type { UploadMatchResult } from "../hooks/useRpmUpload";
import {
  hasRpmSuffix,
  namesPackage,
  parseRpmFilename,
} from "../utils/rpmFilename";

export interface RpmUploadModalProps {
  isOpen: boolean;
  packageName: string;
  packageArch: string;
  onUpload: (
    packageName: string,
    file: File,
  ) => Promise<UploadMatchResult | void>;
  onClose: () => void;
  /** Ref to the trigger element for focus return on close. */
  triggerRef: React.RefObject<HTMLElement | null>;
}

/**
 * Pre-check a chosen file against the package the modal uploads for.
 *
 * The server identifies an upload by its RPM header; the filename only
 * picks which package to check. So this refuses only a file whose name
 * shows it is another package or another build: a different arch, which
 * includes a noarch file for an arch-specific package (the server never
 * matches a noarch build to one), or, in a `name-version-release` name, a
 * different name. A name with no version part (`units.aarch64.rpm`,
 * `google-chrome-stable_current_x86_64.rpm`) does not reliably give the
 * package name, and a filename with no arch the server's parser knows
 * gives nothing; the header decides those.
 */
export function validateRpmFile(
  packageName: string,
  arch: string,
  filename: string,
): { valid: boolean; error?: string } {
  if (!hasRpmSuffix(filename)) {
    return { valid: false, error: "File must be an .rpm package" };
  }
  const parsed = parseRpmFilename(filename);
  if (!parsed) {
    return { valid: true };
  }
  if (parsed.hasVersion && !namesPackage(parsed.name, packageName)) {
    return {
      valid: false,
      error: `Expected package "${packageName}", filename suggests "${parsed.name}"`,
    };
  }
  if (parsed.arch !== arch) {
    return {
      valid: false,
      error: `Expected architecture "${arch}", filename says "${parsed.arch}"`,
    };
  }
  return { valid: true };
}

export function RpmUploadModal({
  isOpen,
  packageName,
  packageArch,
  onUpload,
  onClose,
  triggerRef,
}: RpmUploadModalProps) {
  const [file, setFile] = useState<File | null>(null);
  const [filename, setFilename] = useState("");
  const [validation, setValidation] = useState<{
    valid: boolean;
    error?: string;
  } | null>(null);
  const [uploading, setUploading] = useState(false);
  // The synchronous copy of `uploading`. Two clicks in one tick both run
  // before the disabled state renders, so only the ref drops the second.
  const uploadingRef = useRef(false);
  const [matchResult, setMatchResult] = useState<UploadMatchResult | null>(
    null,
  );
  const [uploadError, setUploadError] = useState<string | null>(null);
  const uploadAreaRef = useRef<HTMLDivElement>(null);

  // Focus the upload area on open
  useEffect(() => {
    if (isOpen) {
      // Defer to let modal mount
      const timer = setTimeout(() => {
        uploadAreaRef.current?.focus();
      }, 50);
      return () => clearTimeout(timer);
    }
  }, [isOpen]);

  const handleFileChange = useCallback(
    (_event: unknown, selectedFile: File) => {
      setFile(selectedFile);
      setFilename(selectedFile.name);
      setUploadError(null);
      setValidation(
        validateRpmFile(packageName, packageArch, selectedFile.name),
      );
    },
    [packageName, packageArch],
  );

  const handleClear = useCallback(() => {
    setFile(null);
    setFilename("");
    setValidation(null);
    setMatchResult(null);
    setUploadError(null);
  }, []);

  const handleConfirm = useCallback(async () => {
    if (uploadingRef.current) return;
    if (file && validation?.valid) {
      uploadingRef.current = true;
      setUploading(true);
      setUploadError(null);
      try {
        const result = await onUpload(packageName, file);
        if (result) {
          setMatchResult(result);
        } else {
          // Legacy: onUpload returned void — close immediately
          handleClear();
          onClose();
          triggerRef.current?.focus();
        }
      } catch (err: unknown) {
        setMatchResult(null);
        setUploadError(err instanceof Error ? err.message : String(err));
      } finally {
        uploadingRef.current = false;
        setUploading(false);
      }
    }
  }, [
    file,
    validation,
    packageName,
    onUpload,
    onClose,
    handleClear,
    triggerRef,
  ]);

  // No close while an upload is in flight. This component stays mounted
  // while closed, so a close here left the request running: reopening
  // allowed a second upload, and the first one's result landed in the
  // modal opened for the next package.
  const handleClose = useCallback(() => {
    if (uploadingRef.current) return;
    handleClear();
    onClose();
    // Return focus to trigger element
    triggerRef.current?.focus();
  }, [onClose, handleClear, triggerRef]);

  if (!isOpen) return null;

  return (
    <Modal
      variant={ModalVariant.medium}
      isOpen={isOpen}
      // Without onClose the Modal drops its close button and ignores Escape.
      onClose={uploading ? undefined : handleClose}
      aria-label={`Upload RPM for ${packageName}`}
    >
      <ModalHeader title={`Upload RPM for ${packageName}`} />
      <ModalBody>
        <Content component="p">
          Expected filename pattern:{" "}
          <code>
            {packageName}-*-*.{packageArch}.rpm
          </code>
        </Content>
        <div ref={uploadAreaRef} tabIndex={-1}>
          <FileUpload
            id={`rpm-upload-${packageName}`}
            value={file ?? undefined}
            filename={filename}
            onFileInputChange={handleFileChange}
            onClearClick={handleClear}
            browseButtonText="Choose RPM"
            dropzoneProps={{
              accept: { "application/x-rpm": [".rpm"] },
            }}
            aria-label={`Upload RPM for ${packageName}`}
          />
        </div>
        {validation && !matchResult && !uploadError && (
          <HelperText>
            <HelperTextItem
              variant={validation.valid ? "success" : "error"}
              icon={
                validation.valid ? (
                  <CheckCircleIcon />
                ) : (
                  <ExclamationCircleIcon />
                )
              }
            >
              {validation.valid
                ? `${filename} matches ${packageName}`
                : validation.error}
            </HelperTextItem>
          </HelperText>
        )}
        {uploadError && (
          <HelperText data-testid="upload-error">
            <HelperTextItem variant="error" icon={<ExclamationCircleIcon />}>
              {uploadError}
            </HelperTextItem>
          </HelperText>
        )}
        {matchResult && matchResult.status === "matched" && (
          <HelperText data-testid="upload-match-result">
            <HelperTextItem variant="success" icon={<CheckCircleIcon />}>
              Matched to {matchResult.matched}
            </HelperTextItem>
          </HelperText>
        )}
        {matchResult && matchResult.status === "unmatched" && (
          <Alert
            variant="warning"
            isInline
            isPlain
            title="No matching package"
            data-testid="upload-unmatched-warning"
          >
            RPM uploaded but no matching package found. Check that the filename
            matches a package in the list.
          </Alert>
        )}
      </ModalBody>
      <ModalFooter>
        {matchResult ? (
          <Button variant="primary" onClick={handleClose}>
            Done
          </Button>
        ) : (
          <>
            <Button
              variant="primary"
              onClick={handleConfirm}
              isDisabled={!file || !validation?.valid || uploading}
              isLoading={uploading}
              aria-label="Confirm upload"
            >
              Upload
            </Button>
            <Button
              variant="link"
              onClick={handleClose}
              isDisabled={uploading}
            >
              Cancel
            </Button>
          </>
        )}
      </ModalFooter>
    </Modal>
  );
}
