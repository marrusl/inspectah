import {
  useState,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  type ReactNode,
} from "react";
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
  ExclamationTriangleIcon,
} from "@patternfly/react-icons";
import type { UploadMatchResult } from "../hooks/useRpmUpload";

const RPM_SUFFIX = ".rpm";

export interface RpmUploadModalProps {
  isOpen: boolean;
  packageName: string;
  packageArch: string;
  /** What the page adds to the instructions. */
  note?: string;
  onUpload: (
    packageName: string,
    file: File,
  ) => Promise<UploadMatchResult | void>;
  onClose: () => void;
  /** Ref to the trigger element for focus return on close. */
  triggerRef: React.RefObject<HTMLElement | null>;
  /** What takes focus on close when the upload removed the trigger. */
  findFallbackFocus?: () => HTMLElement | null;
}

/**
 * Pre-check a chosen file before it is sent.
 *
 * The server identifies an upload by its RPM header: an exact NEVRA
 * filename, then a package the filename picks checked against the header,
 * then the header's own `name.arch`. The filename proves nothing about the
 * header, so this refuses only what the server refuses whatever the
 * content, a name not ending in `.rpm` in any case. Which package the file
 * is, or that it is none, comes from the server's answer.
 */
export function validateRpmFile(filename: string): {
  valid: boolean;
  error?: string;
} {
  if (!filename.toLowerCase().endsWith(RPM_SUFFIX)) {
    return { valid: false, error: "File must be an .rpm package" };
  }
  return { valid: true };
}

/**
 * The dialog's upload area, which takes the focus in the commit that puts
 * it in the page, before the operator can move to anything in the dialog.
 * A component of its own: the Modal draws its content after the effects of
 * the component that holds it ran. An effect, not a ref: StrictMode runs
 * effects twice, and the Modal's own gives the focus back in between.
 */
function UploadArea({ children }: { children: ReactNode }) {
  const areaRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => areaRef.current?.focus(), []);
  return (
    <div ref={areaRef} tabIndex={-1}>
      {children}
    </div>
  );
}

export function RpmUploadModal({
  isOpen,
  packageName,
  packageArch,
  note,
  onUpload,
  onClose,
  triggerRef,
  findFallbackFocus,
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
  const doneRef = useRef<HTMLButtonElement>(null);
  const expectedKey = `${packageName}.${packageArch}`;

  // Return focus once the dialog has left the page: its focus trap would
  // pull it back before. A matched upload replaces the row's Upload button.
  useEffect(() => {
    if (!isOpen) return;
    return () => {
      const trigger = triggerRef.current;
      (trigger?.isConnected ? trigger : findFallbackFocus?.())?.focus();
    };
  }, [isOpen]); // eslint-disable-line react-hooks/exhaustive-deps

  // Done takes the place of the button the operator pressed.
  useEffect(() => {
    if (matchResult) doneRef.current?.focus();
  }, [matchResult]);

  const handleFileChange = useCallback(
    (_event: unknown, selectedFile: File) => {
      setFile(selectedFile);
      setFilename(selectedFile.name);
      setUploadError(null);
      setValidation(validateRpmFile(selectedFile.name));
    },
    [],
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
        }
      } catch (err: unknown) {
        setMatchResult(null);
        setUploadError(err instanceof Error ? err.message : String(err));
      } finally {
        uploadingRef.current = false;
        setUploading(false);
      }
    }
  }, [file, validation, packageName, onUpload, onClose, handleClear]);

  // No close while an upload is in flight. This component stays mounted
  // while closed, so a close here left the request running: reopening
  // allowed a second upload, and the first one's result landed in the
  // modal opened for the next package.
  const handleClose = useCallback(() => {
    if (uploadingRef.current) return;
    handleClear();
    onClose();
  }, [onClose, handleClear]);

  if (!isOpen) return null;

  return (
    <Modal
      variant={ModalVariant.medium}
      isOpen={isOpen}
      // Without onClose the Modal drops its close button and ignores Escape.
      onClose={uploading ? undefined : handleClose}
      aria-label={`Upload RPM for ${expectedKey}`}
    >
      <ModalHeader title={`Upload RPM for ${expectedKey}`} />
      <ModalBody>
        <Content component="p">
          Usually named{" "}
          <code>
            {packageName}-*-*.{packageArch}.rpm
          </code>
          . inspectah identifies the package from the RPM header when it is
          uploaded.
        </Content>
        {note && <Content component="p">{note}</Content>}
        <UploadArea>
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
        </UploadArea>
        {/* In the page before its text, so the text is announced. */}
        <div role="status" data-testid="upload-status">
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
                  ? `Ready to upload ${filename}`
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
          {matchResult?.matched && (
            <HelperText data-testid="upload-match-result">
              {matchResult.matched_name === packageName &&
              matchResult.matched_arch === packageArch ? (
                <HelperTextItem variant="success" icon={<CheckCircleIcon />}>
                  Matched to {matchResult.matched}
                </HelperTextItem>
              ) : (
                // The header named another package that needs an RPM: that
                // row is the one now uploaded, and this one still needs one.
                <HelperTextItem
                  variant="warning"
                  icon={<ExclamationTriangleIcon />}
                >
                  Matched to {matchResult.matched}, not {expectedKey}
                </HelperTextItem>
              )}
            </HelperText>
          )}
          {matchResult && !matchResult.matched && (
            <Alert
              variant="warning"
              isInline
              isPlain
              // PatternFly's default h4 skips levels under the dialog's h1.
              component="h2"
              title="No matching package"
              data-testid="upload-unmatched-warning"
            >
              The RPM is staged, but its RPM header matches no package that
              needs an RPM.
            </Alert>
          )}
        </div>
      </ModalBody>
      <ModalFooter>
        {matchResult ? (
          <Button ref={doneRef} variant="primary" onClick={handleClose}>
            Done
          </Button>
        ) : (
          <>
            <Button
              variant="primary"
              onClick={handleConfirm}
              isDisabled={!file || !validation?.valid}
              // Keeps the focus, which a disabled button would drop.
              isAriaDisabled={uploading}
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
