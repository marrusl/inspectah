import { rowBucket, rowIncluded } from "./MachineStateGroup";
import { MissingRpmNotice, type MissingRpmPackage } from "./MissingRpmNotice";
import { useState, useCallback, useId, useRef } from "react";
import {
  Modal,
  ModalVariant,
  ModalHeader,
  ModalBody,
  ModalFooter,
  Button,
  Content,
  Alert,
  AlertActionLink,
} from "@patternfly/react-core";
import type {
  MachineStateRowDto,
  NotCarriedRow,
  ProvisioningStepDto,
  RefineStats,
  ViewResponse,
} from "../api/types";
import { exportTarball, fetchView } from "../api/client";
import { catalogSentence } from "../catalog/catalog";
import { ApiError } from "../api/types";
import { withoutShownNotice } from "../api/exportWarnings";
import type { ExportWarning } from "../api/exportWarnings";
import type { PackageIdentity } from "../hooks/useRpmUpload";

const NO_MISSING: MissingRpmPackage[] = [];
const NO_ROWS: NotCarriedRow[] = [];
const NO_MACHINE_STATE: MachineStateRowDto[] = [];
const NO_STEPS: ProvisioningStepDto[] = [];
const NO_NOTICES: ExportWarning[] = [];
/** The download name when the response carries no `Content-Disposition`. */
const FALLBACK_DOWNLOAD_NAME = "inspectah-refine-output.tar.gz";
/** Space between a notice's details toggle and the details it opens. */
const DETAILS_STYLE = { marginTop: "var(--pf-t--global--spacer--sm)" };

/**
 * A notice's labelled details toggle. PatternFly 6.5.1's expandable Alert
 * keeps its expanded state internally and has no controlled API, so the
 * notices are plain inline alerts and this button is the disclosure.
 */
function DetailsToggle({
  expanded,
  onToggle,
  detailsId,
  titleId,
}: {
  expanded: boolean;
  onToggle: () => void;
  detailsId: string;
  titleId: string;
}) {
  return (
    <Button
      variant="link"
      isInline
      onClick={onToggle}
      aria-expanded={expanded}
      aria-controls={expanded ? detailsId : undefined}
      aria-describedby={titleId}
    >
      {expanded ? "Hide details" : "Show details"}
    </Button>
  );
}

export interface ExportDialogProps {
  isOpen: boolean;
  onClose: () => void;
  stats: RefineStats | null;
  generation: number;
  sessionIsSensitive: boolean;
  /**
   * Shows the single-host view loaded after a 409. A page with a view of
   * its own, a fleet's, loads that one instead and answers whether it did.
   */
  onViewUpdate: (view: ViewResponse) => void | Promise<boolean>;
  /** Number of uploaded RPMs that did not match any package. */
  unmatchedUploadCount?: number;
  /** The included packages the image will not have; non-empty shows the notice. */
  packagesMissingRpm?: MissingRpmPackage[];
  /** The page is a fleet's, which has no RPM upload. */
  isFleet?: boolean;
  /** Shows a package's row. */
  onReviewPackage?: (pkg: PackageIdentity) => void;
  /** The view's `not_carried_packages`; the notice counts the unit owners. */
  notCarriedPackages?: NotCarriedRow[];
  /**
   * The view's `not_carried_notice`. Non-null shows the pre-download
   * notice, and the post-download list skips the header entry equal to it.
   */
  notCarriedNotice?: ExportWarning | null;
  /** Shows the Not carried group. Without it the notice has no link. */
  onReviewNotCarried?: () => void;
  /** The view's `machine_state`; non-empty shows the machine-state notice. */
  machineStateRows?: MachineStateRowDto[];
  /** The view's `machine_state_steps`, listed in their order. */
  machineStateSteps?: ProvisioningStepDto[];
  /**
   * The view's `machine_state_notices`: the post-download list skips the
   * header entries equal to them, since the dialog showed what they say.
   */
  machineStateNotices?: ExportWarning[];
  /** Shows the machine-state block. Without it the notice has no link. */
  onReviewMachineState?: () => void;
}

export function ExportDialog({
  isOpen,
  onClose,
  stats,
  generation,
  sessionIsSensitive,
  onViewUpdate,
  unmatchedUploadCount = 0,
  packagesMissingRpm = NO_MISSING,
  isFleet = false,
  onReviewPackage,
  notCarriedPackages = NO_ROWS,
  notCarriedNotice = null,
  onReviewNotCarried,
  machineStateRows = NO_MACHINE_STATE,
  machineStateSteps = NO_STEPS,
  machineStateNotices = NO_NOTICES,
  onReviewMachineState,
}: ExportDialogProps) {
  // This component stays mounted while it is closed, so each close starts
  // a new opening. A request belongs to the one it was sent from: closing
  // cancels an export, and what answers later changes nothing here.
  const openingRef = useRef(0);
  const [exporting, setExporting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Set by a 409, then by how loading the current view after it went.
  const [stale, setStale] = useState<
    "refreshing" | "refreshed" | "refresh-failed" | null
  >(null);
  const [sensitiveAck, setSensitiveAck] = useState(false);
  const [unmatchedAck, setUnmatchedAck] = useState(false);
  // Non-null once a download finished with warnings: the dialog then stays
  // open showing them until the operator closes it.
  const [downloadWarnings, setDownloadWarnings] = useState<
    ExportWarning[] | null
  >(null);
  // Each notice's details. The Modal unmounts its children on close but
  // this component stays mounted, so every close resets them.
  const [notCarriedExpanded, setNotCarriedExpanded] = useState(false);
  const [machineStateExpanded, setMachineStateExpanded] = useState(false);
  const notCarriedTitleId = useId();
  const notCarriedDetailsId = useId();
  const machineStateTitleId = useId();
  const machineStateDetailsId = useId();

  const excludedPackages =
    stats?.sections.find((s) => s.kind === "package")?.excluded ?? 0;
  const excludedConfigs =
    stats?.sections.find((s) => s.kind === "config")?.excluded ?? 0;
  // Informational rows are not exclusions, so they are not inside the two
  // counts above. Summed across the sections the stats carry, which the
  // line names: a single host's stats count packages and configs only, a
  // fleet's every section.
  const informationalRows = (stats?.sections ?? []).reduce(
    (sum, s) => sum + s.informational,
    0,
  );
  // Core `InformationalRows`: the catalog message naming the scope summed.
  const informationalLine = catalogSentence({
    kind: (stats?.sections ?? []).every(
      (s) => s.kind === "package" || s.kind === "config",
    )
      ? "informational_package_and_config_rows"
      : "informational_rows_in_all_sections",
    count: informationalRows,
  });

  const handleExport = useCallback(async () => {
    const opening = openingRef.current;
    const isClosed = () => openingRef.current !== opening;
    setExporting(true);
    setError(null);
    setStale(null);

    try {
      const { blob, warnings, filename } = await exportTarball(
        generation,
        sensitiveAck,
      );
      // Saving the file would lose its warnings with nowhere to show them.
      if (isClosed()) return;
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      // `download` overrides the response's own name, so pass the server's
      // through; the fixed name is only for a response that has none.
      a.download = filename ?? FALLBACK_DOWNLOAD_NAME;
      a.click();
      URL.revokeObjectURL(url);
      // The notices were on screen before download; do not repeat them.
      const shown =
        notCarriedNotice === null
          ? machineStateNotices
          : [notCarriedNotice, ...machineStateNotices];
      const unseen = withoutShownNotice(warnings, shown);
      if (unseen.length > 0) {
        setDownloadWarnings(unseen);
      } else {
        setNotCarriedExpanded(false);
        setMachineStateExpanded(false);
        onClose();
      }
    } catch (err) {
      if (err instanceof ApiError && err.status === 409) {
        // Stay open: the stale alert explains the failed export. The owner
        // shows the re-fetched view before `exporting` clears (both land in
        // one render), so Export comes back at the current generation.
        // Closed or not, the page still needs the current view.
        if (!isClosed()) setStale("refreshing");
        let refreshed = false;
        try {
          const view = await fetchView();
          const update = onViewUpdate(view);
          // Awaited only for a page that loads its own view: a published
          // one must land in the same render as the end of `exporting`.
          refreshed = !(update instanceof Promise) || (await update);
        } catch {
          // `refreshed` stays false, which the stale alert says.
        }
        if (!isClosed()) setStale(refreshed ? "refreshed" : "refresh-failed");
      } else if (isClosed()) {
        return;
      } else if (err instanceof ApiError && err.status === 428) {
        // Server requires sensitive acknowledgment
        setError(
          "This export contains sensitive data (password hashes). " +
            "Check the acknowledgment box and try again.",
        );
      } else {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (!isClosed()) setExporting(false);
    }
  }, [
    generation,
    sensitiveAck,
    notCarriedNotice,
    machineStateNotices,
    onClose,
    onViewUpdate,
  ]);

  const handleClose = useCallback(() => {
    openingRef.current += 1;
    setExporting(false);
    setError(null);
    setStale(null);
    setSensitiveAck(false);
    setUnmatchedAck(false);
    setDownloadWarnings(null);
    setNotCarriedExpanded(false);
    setMachineStateExpanded(false);
    onClose();
  }, [onClose]);

  const handleReviewPackage = useCallback(
    (pkg: PackageIdentity) => {
      handleClose();
      onReviewPackage?.(pkg);
    },
    [handleClose, onReviewPackage],
  );

  const handleReviewNotCarried = useCallback(() => {
    handleClose();
    onReviewNotCarried?.();
  }, [handleClose, onReviewNotCarried]);

  const handleReviewMachineState = useCallback(() => {
    handleClose();
    onReviewMachineState?.();
  }, [handleClose, onReviewMachineState]);

  // The server's flag decides ownership; the rows with it set are exactly
  // the packages the notice counts.
  const unitOwners = notCarriedPackages.filter((r) => r.owns_enabled_unit);

  // Machine state: the rows left out, and the included rows whose member
  // names the machine, which every machine built from the image will
  // share. A configuration member at `warn` is not an identity (spec
  // § 9.2, `names_machine`).
  const machineStateLeftOut = machineStateRows.filter((r) => rowBucket(r) === "excluded").length;
  const identityIncluded = machineStateRows.filter(
    (r) => r.names_machine && rowIncluded(r),
  );
  const machineStateTitle = [
    `${machineStateLeftOut} machine-state ${machineStateLeftOut === 1 ? "file" : "files"} left out`,
    ...(machineStateSteps.length > 0
      ? [
          `${machineStateSteps.length} provisioning ${machineStateSteps.length === 1 ? "step" : "steps"}`,
        ]
      : []),
  ].join(" · ");
  // The counts the target groups show in their own toggles, so the link's
  // number is the one the operator sees on arrival.
  const machineStateLink =
    machineStateRows.length === 1
      ? "See the machine-state file in Configuration Files"
      : `See all ${machineStateRows.length} machine-state files in Configuration Files`;
  const notCarriedLink =
    notCarriedPackages.length === 1
      ? "See the not-carried package in Packages"
      : `See all ${notCarriedPackages.length} not-carried packages in Packages`;

  if (downloadWarnings !== null) {
    return (
      <Modal
        variant={ModalVariant.small}
        isOpen={isOpen}
        onClose={handleClose}
        aria-label="Export warnings"
      >
        <ModalHeader title="Downloaded, with warnings" />
        {/* A long entry (the ownership notice's after-deployment text)
            makes the list scroll, so it takes keyboard focus. */}
        <ModalBody tabIndex={0} role="region" aria-label="Export warnings list">
          {downloadWarnings.map((w, i) => (
            // A failure is something asked for that is not in the export,
            // but the export itself succeeded, so `warning` rather than
            // `danger`, which this dialog keeps for "Export failed".
            <Alert
              key={i}
              variant={w.kind === "failure" ? "warning" : "info"}
              isInline
              title={w.text}
              component="h2"
              data-testid={`export-warning-${i}`}
              style={
                i > 0
                  ? { marginTop: "var(--pf-t--global--spacer--sm)" }
                  : undefined
              }
            />
          ))}
        </ModalBody>
        <ModalFooter>
          <Button variant="primary" onClick={handleClose}>
            Close
          </Button>
        </ModalFooter>
      </Modal>
    );
  }

  return (
    <Modal
      variant={ModalVariant.small}
      isOpen={isOpen}
      onClose={handleClose}
      aria-label="Export tarball"
    >
      <ModalHeader title="Export Tarball" />
      <ModalBody>
        <Content>
          <p>
            {excludedPackages}{" "}
            {excludedPackages === 1 ? "package" : "packages"} excluded,{" "}
            {excludedConfigs} {excludedConfigs === 1 ? "config" : "configs"}{" "}
            excluded
          </p>
          {informationalRows > 0 && (
            <p>{informationalLine}</p>
          )}
          <p>
            <strong>Generation:</strong> {generation}
          </p>
        </Content>

        <MissingRpmNotice
          packages={packagesMissingRpm}
          isFleet={isFleet}
          onReview={handleReviewPackage}
        />

        {notCarriedNotice !== null && (
          // Info, compact and collapsed: a stock host lists unit owners, so
          // this shows on nearly every export.
          <Alert
            variant="info"
            isInline
            data-testid="not-carried-notice"
            // The dialog's title is the h1, so the notice's heading is the
            // next level, not PatternFly's default h4.
            component="h2"
            title={
              <span id={notCarriedTitleId}>
                {unitOwners.length === 0
                  ? notCarriedNotice.text
                  : unitOwners.length === 1
                    ? "1 package that owns an enabled unit will not be carried"
                    : `${unitOwners.length} packages that own enabled units will not be carried`}
              </span>
            }
            actionLinks={
              notCarriedExpanded && onReviewNotCarried ? (
                <AlertActionLink onClick={handleReviewNotCarried}>
                  {notCarriedLink}
                </AlertActionLink>
              ) : undefined
            }
            style={{ marginBottom: "var(--pf-t--global--spacer--sm)" }}
          >
            <DetailsToggle
              expanded={notCarriedExpanded}
              onToggle={() => setNotCarriedExpanded((e) => !e)}
              detailsId={notCarriedDetailsId}
              titleId={notCarriedTitleId}
            />
            {notCarriedExpanded && (
              <Content id={notCarriedDetailsId} style={DETAILS_STYLE}>
                <p>
                  These units are enabled on the source host, but their packages
                  are left out of the image:
                </p>
                <ul>
                  {unitOwners.map((r) => (
                    <li key={`${r.item_id.key.name}.${r.item_id.key.arch}`}>
                      <strong>{r.display_name}</strong>{" "}
                      {r.enabled_units.map((u) => (
                        <code key={u} style={{ marginRight: "0.5em" }}>
                          {u}
                        </code>
                      ))}
                    </li>
                  ))}
                </ul>
                <p>
                  The export lists them in the audit report's Not carried table
                  and the Containerfile's <code># Not carried</code> block.
                </p>
              </Content>
            )}
          </Alert>
        )}

        {machineStateRows.length > 0 && (
          // Built as the not-carried notice is: info, collapsed, with a
          // link to the block once expanded. The steps are the server's, in
          // its order.
          <Alert
            variant="info"
            isInline
            data-testid="machine-state-notice"
            component="h2"
            title={<span id={machineStateTitleId}>{machineStateTitle}</span>}
            actionLinks={
              machineStateExpanded && onReviewMachineState ? (
                <AlertActionLink onClick={handleReviewMachineState}>
                  {machineStateLink}
                </AlertActionLink>
              ) : undefined
            }
            style={{ marginBottom: "var(--pf-t--global--spacer--sm)" }}
          >
            <DetailsToggle
              expanded={machineStateExpanded}
              onToggle={() => setMachineStateExpanded((e) => !e)}
              detailsId={machineStateDetailsId}
              titleId={machineStateTitleId}
            />
            {machineStateExpanded && (
              <Content id={machineStateDetailsId} style={DETAILS_STYLE}>
                {machineStateSteps.length > 0 && (
                  <>
                    <p>At provisioning:</p>
                    <ul>
                      {machineStateSteps.map((s) => (
                        <li key={s.step} data-testid="machine-state-step">
                          <span>{s.command}</span>
                          <br />
                          {s.paths.map((p) => (
                            <code key={p} style={{ marginRight: "0.5em" }}>
                              {p}
                            </code>
                          ))}
                        </li>
                      ))}
                    </ul>
                  </>
                )}
                <p>
                  {machineStateSteps.length > 0
                    ? "The other files are recreated without any step."
                    : "These files are recreated without any step."}
                </p>
              </Content>
            )}
          </Alert>
        )}

        {identityIncluded.length > 0 && (
          <Alert
            variant="warning"
            isInline
            data-testid="machine-state-included-warning"
            title={
              identityIncluded.length === 1
                ? "1 host identity file is included in the image"
                : `${identityIncluded.length} host identity files are included in the image`
            }
            style={{ marginBottom: "var(--pf-t--global--spacer--sm)" }}
          >
            <Content>
              <ul>
                {identityIncluded.map((r) => (
                  <li key={r.path}>
                    <code>{r.path}</code>
                  </li>
                ))}
              </ul>
            </Content>
          </Alert>
        )}

        <Alert
          variant="info"
          isInline
          isPlain
          component="h2"
          title="Reference sections"
        >
          Reference sections (network, storage, scheduled tasks, etc.) are
          included in the export as-is and cannot be toggled.
        </Alert>

        {sessionIsSensitive && (
          <>
            <Alert
              variant="warning"
              isInline
              title="Sensitive data detected"
              style={{ marginTop: "var(--pf-t--global--spacer--sm)" }}
            >
              This export contains password hashes or other sensitive material.
              The tarball should be handled with appropriate care.
            </Alert>
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: "var(--pf-t--global--spacer--xs)",
                marginTop: "var(--pf-t--global--spacer--sm)",
                cursor: "pointer",
              }}
            >
              <input
                type="checkbox"
                checked={sensitiveAck}
                onChange={(e) => setSensitiveAck(e.target.checked)}
              />
              I acknowledge this export contains sensitive data
            </label>
          </>
        )}

        {unmatchedUploadCount > 0 && (
          <>
            <Alert
              variant="warning"
              isInline
              title="Unmatched uploads"
              data-testid="unmatched-upload-warning"
              style={{ marginTop: "var(--pf-t--global--spacer--sm)" }}
            >
              {unmatchedUploadCount} uploaded{" "}
              {unmatchedUploadCount === 1 ? "RPM has" : "RPMs have"} no matching
              package and will not be included in the export.
            </Alert>
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: "var(--pf-t--global--spacer--xs)",
                marginTop: "var(--pf-t--global--spacer--sm)",
                cursor: "pointer",
              }}
            >
              <input
                type="checkbox"
                checked={unmatchedAck}
                onChange={(e) => setUnmatchedAck(e.target.checked)}
                data-testid="unmatched-ack-checkbox"
              />
              Continue with export anyway
            </label>
          </>
        )}

        {error && (
          <Alert variant="danger" isInline title="Export failed">
            {error}
          </Alert>
        )}

        {stale !== null && (
          <Alert variant="warning" isInline title="Stale state">
            The session changed since this view loaded.{" "}
            {stale === "refreshing"
              ? "Loading the current state."
              : stale === "refreshed"
                ? "The view now shows the current state; review it, then " +
                  "export again."
                : "The current state could not be loaded. Reload the page, " +
                  "then export again."}
          </Alert>
        )}
      </ModalBody>
      <ModalFooter>
        <Button
          variant="primary"
          onClick={handleExport}
          isLoading={exporting}
          isDisabled={
            exporting ||
            (sessionIsSensitive && !sensitiveAck) ||
            (unmatchedUploadCount > 0 && !unmatchedAck)
          }
        >
          Export
        </Button>
        <Button variant="link" onClick={handleClose}>
          Cancel
        </Button>
      </ModalFooter>
    </Modal>
  );
}
