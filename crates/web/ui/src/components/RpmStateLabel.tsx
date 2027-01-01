import type { ReactNode } from "react";
import { Button, Label } from "@patternfly/react-core";
import { UploadIcon } from "@patternfly/react-icons";
import type { RpmUploadRowState } from "../api/types";
import { catalogSentence } from "../catalog/catalog";

const LABELS: Record<RpmUploadRowState, { text: string; color: "orange" | "green" }> = {
  needs_upload: { text: "RPM needed", color: "orange" },
  uploaded_excluded: { text: "RPM provided", color: "green" },
  uploaded_included: { text: "RPM provided", color: "green" },
  cached_excluded: { text: "RPM from host cache", color: "orange" },
  cached_included: { text: "RPM from host cache", color: "orange" },
};

/** Where the RPM of a package no repository provides comes from. */
export function RpmStateLabel({
  rowState,
  children,
}: {
  rowState: RpmUploadRowState;
  /** A control inside the label, after its text. */
  children?: ReactNode;
}) {
  const { text, color } = LABELS[rowState];
  return (
    <Label color={color} isCompact>
      {text}
      {children}
    </Label>
  );
}

/** Whether the row's RPM is one the operator uploaded, so can remove. */
export function isRpmUploaded(rowState: RpmUploadRowState | undefined): boolean {
  return rowState === "uploaded_excluded" || rowState === "uploaded_included";
}

/** The label on a single host's row, with Remove in it for an uploaded RPM. */
export function SingleHostRpmState({
  name,
  rowState,
  onRemove,
}: {
  /** `name.arch`. */
  name: string;
  rowState: RpmUploadRowState;
  onRemove: () => void;
}) {
  return (
    <RpmStateLabel rowState={rowState}>
      {isRpmUploaded(rowState) && (
        <Button
          variant="plain"
          size="sm"
          aria-label={`Remove uploaded RPM for ${name}`}
          onClick={(e) => {
            e.stopPropagation();
            onRemove();
          }}
        >
          x
        </Button>
      )}
    </RpmStateLabel>
  );
}

/**
 * The version of a package's uploaded RPM beside the one the scan found,
 * when they differ: the image gets the uploaded one.
 */
export function RpmVersionComparison({
  mode,
  pkg,
}: {
  mode: "single" | "aggregate";
  pkg: { uploaded_version?: string; installed_version?: string };
}) {
  if (!pkg.uploaded_version || !pkg.installed_version) return null;
  return (
    <span
      data-testid="version-mismatch-info"
      className="inspectah-package-row__version-mismatch"
      style={{
        color: "var(--pf-t--global--text--color--subtle)",
        fontSize: "var(--pf-t--global--font--size--xs)",
      }}
    >
      Uploaded: {pkg.uploaded_version} ({mode === "single" ? "installed" : "scanned"}:{" "}
      {pkg.installed_version})
    </span>
  );
}

/**
 * The same label on a fleet row, which keeps its switch beside the upload:
 * a needed RPM also says what the build does without it, and what to do.
 * `id` holds both, for the switch's description.
 */
export function FleetRpmState({
  id,
  rowState,
  repoOff,
}: {
  id: string;
  rowState: RpmUploadRowState;
  /** The package's repo, when turning it on is what installs the package. */
  repoOff?: string;
}) {
  return (
    <span id={id} data-testid="fleet-rpm-state" style={{ display: "contents" }}>
      <RpmStateLabel rowState={rowState} />
      {rowState === "needs_upload" && (
        <>
          {" "}
          <span className="inspectah-disposition-control__notes">
            {catalogSentence(
              repoOff === undefined
                ? { kind: "rpm_needed_in_fleet" }
                : { kind: "rpm_needed_repo_off", repo: repoOff },
            )}
          </span>
        </>
      )}
    </span>
  );
}

/** The test id of an excluded package's Upload or Remove button. */
export const RPM_BUTTON_TESTID = "rpm-button";

/**
 * A fleet row's button for its RPM: Upload while it needs one, Remove once
 * one is uploaded, else none. Remove is only marked disabled while the
 * row's change runs, so a refusal leaves the focus on it. The two are
 * keyed apart, so neither inherits the other's focus: a second press of
 * Enter must not undo the first.
 */
export function FleetRpmButton({
  name,
  rowState,
  offersUpload,
  isPending,
  onUpload,
  onRemove,
}: {
  /** `name.arch`. */
  name: string;
  rowState: RpmUploadRowState | undefined;
  /** Whether a row that needs an RPM takes one (`offersRpmUpload`). */
  offersUpload: boolean;
  isPending: boolean;
  /** Gets the button, which takes the focus back when the dialog closes. */
  onUpload: (trigger: HTMLElement) => void;
  onRemove: () => void;
}) {
  if (rowState === "needs_upload" && offersUpload) {
    return (
      <Button
        key="upload"
        variant="link"
        isInline
        data-testid={RPM_BUTTON_TESTID}
        size="sm"
        icon={<UploadIcon />}
        aria-label={`Upload RPM for ${name}`}
        onClick={(e) => onUpload(e.currentTarget)}
      >
        Upload RPM
      </Button>
    );
  }
  if (isRpmUploaded(rowState)) {
    return (
      <Button
        key="remove"
        variant="link"
        isInline
        data-testid={RPM_BUTTON_TESTID}
        size="sm"
        isAriaDisabled={isPending}
        aria-label={`Remove uploaded RPM for ${name}`}
        onClick={onRemove}
      >
        Remove
      </Button>
    );
  }
  return null;
}
