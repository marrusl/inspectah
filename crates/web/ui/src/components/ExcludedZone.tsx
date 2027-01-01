import { Fragment, useId, useState } from "react";
import { Button } from "@patternfly/react-core";
import { UploadIcon } from "@patternfly/react-icons";
import type {
  AggregateItemPrevalence,
  CarryAdvisory,
  Disposition,
  OverrideLevel,
  RpmUploadRowState,
} from "../api/types";
import { isIncluded } from "../api/disposition";
import { DispositionControl } from "./DispositionControl";
import { packageWarnConfirmation } from "./packageConfirmation";
import {
  FleetRpmButton,
  RPM_BUTTON_TESTID,
  RpmStateLabel,
  RpmVersionComparison,
  SingleHostRpmState,
} from "./RpmStateLabel";
import { catalogSentence } from "../catalog/catalog";
import {
  offersRpmUpload,
  packagePendingKey,
  rpmRowState,
  rpmUploadKey,
  type PackageIdentity,
} from "../hooks/useRpmUpload";

/** Prefix of an excluded repository's package row's test id; `name.arch` follows. */
export const EXCLUDED_PACKAGE_ROW_TESTID_PREFIX = "excluded-package-row-";

export interface ExcludedPackage {
  /** `name.arch`. */
  name: string;
  /** The package's name and arch; the row's key, guard and upload state go by it. */
  identity?: PackageIdentity;
  repo: string;
  /** The repo, when turning it on installs the package. */
  repoOff?: string;
  /** The row's decision fields, as the server sends them (spec § 9.2). */
  disposition: Disposition;
  level: OverrideLevel;
  advisories: CarryAdvisory[];
  /** The fleet counts, on a fleet row only (spec § 9.3). */
  prevalence?: AggregateItemPrevalence;
  /** Version of the uploaded RPM when it differs from installed. */
  uploaded_version?: string;
  /** The version the scan found, to show beside `uploaded_version`. */
  installed_version?: string;
}

export interface ExcludedZoneProps {
  /**
   * Every row gets the shared control; a fleet row also shows its counts.
   */
  mode: "single" | "aggregate";
  packages: ExcludedPackage[];
  hasEverToggled: boolean;
  /**
   * A package's include changed. `acknowledged` is true only from the
   * `warn` confirmation. `identity` is the row's own package.
   */
  onToggle: (
    name: string,
    include: boolean,
    acknowledged: boolean,
    identity?: PackageIdentity,
  ) => void;
  /** Packages (by `packagePendingKey`) whose toggle request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  /** Per-package RPM upload row state, by `rpmUploadKey`, mirroring PackageRow's upload gate. */
  rpmRowStates?: Record<string, RpmUploadRowState>;
  /**
   * Callback when the upload icon is clicked on a blocked row, with the
   * button clicked, which gets focus back when the upload dialog closes.
   */
  onUploadClick?: (pkg: PackageIdentity, trigger: HTMLElement) => void;
  /** Callback when an uploaded row's Remove button is clicked. */
  onRemoveRpmUpload?: (pkg: PackageIdentity) => void;
  /** The package (`name.arch`) a navigation reveals; opens the area when it is here. */
  revealPackage?: string;
}

const COLLAPSE_THRESHOLD = 50;

export function ExcludedZone({
  mode,
  packages,
  hasEverToggled,
  onToggle,
  pendingKeys,
  rpmRowStates,
  onUploadClick,
  onRemoveRpmUpload,
  revealPackage,
}: ExcludedZoneProps) {
  const [expanded, setExpanded] = useState(false);
  const rpmStateId = useId();
  // Opened in the render that sets the reveal, so the row is visible when
  // the page looks it up to focus it.
  const revealed = packages.some((pkg) => pkg.name === revealPackage)
    ? revealPackage
    : undefined;
  const [lastRevealed, setLastRevealed] = useState<string>();
  if (revealed !== lastRevealed) {
    setLastRevealed(revealed);
    if (revealed !== undefined) setExpanded(true);
  }

  if (!hasEverToggled) {
    return null;
  }

  if (packages.length === 0) {
    return (
      <div data-testid="excluded-zone">
        <div
          aria-live="polite"
          style={{
            fontSize: "var(--pf-t--global--font--size--body--sm)",
            color: "var(--pf-t--global--text--color--subtle)",
            padding: "var(--pf-t--global--spacer--sm) 0",
            fontWeight: 600,
          }}
        >
          From excluded repos &middot; 0 packages
        </div>
        <p
          style={{
            padding: "0 0 var(--pf-t--global--spacer--md)",
            color: "var(--pf-t--global--text--color--subtle)",
            fontStyle: "italic",
            margin: 0,
          }}
        >
          No packages from excluded repos
        </p>
      </div>
    );
  }

  const collapsed = packages.length >= COLLAPSE_THRESHOLD && !expanded;
  const packageWord = packages.length === 1 ? "package" : "packages";
  // Every package here is from a repo that is off, so a fleet says once
  // what that means for the ones that need an RPM.
  const rpmNoteId =
    mode === "aggregate" &&
    packages.some((pkg) => rpmRowState(rpmRowStates, pkg.identity) === "needs_upload")
      ? `${rpmStateId}-note`
      : undefined;

  return (
    <div data-testid="excluded-zone">
      <div
        aria-live="polite"
        style={{
          fontSize: "var(--pf-t--global--font--size--body--sm)",
          color: "var(--pf-t--global--text--color--subtle)",
          padding: "var(--pf-t--global--spacer--sm) 0",
          fontWeight: 600,
        }}
      >
        From excluded repos &middot; {packages.length} {packageWord}
      </div>

      {packages.length >= COLLAPSE_THRESHOLD && (
        <Button
          variant="link"
          isInline
          aria-expanded={expanded}
          aria-controls="excluded-zone-content"
          onClick={() => setExpanded((prev) => !prev)}
          style={{ fontSize: "var(--pf-t--global--font--size--body--sm)" }}
        >
          {expanded
            ? `Hide ${packages.length} excluded`
            : `Show ${packages.length} excluded`}
        </Button>
      )}
      {rpmNoteId && (
        <p
          id={rpmNoteId}
          hidden={collapsed}
          style={{
            margin: "0 0 var(--pf-t--global--spacer--sm)",
            fontSize: "var(--pf-t--global--font--size--xs)",
            color: "var(--pf-t--global--text--color--subtle)",
          }}
        >
          {catalogSentence({ kind: "rpm_needed_excluded_repos" })}
        </p>
      )}
      <div
        id="excluded-zone-content"
        hidden={collapsed}
        style={{
          display: collapsed ? "none" : "flex",
          flexWrap: "wrap",
          gap: "var(--pf-t--global--spacer--xs) var(--pf-t--global--spacer--sm)",
        }}
      >
        {packages.map((pkg, i) => {
          const rowState = rpmRowState(rpmRowStates, pkg.identity);
          const isBlocked = mode === "single" && rowState === "needs_upload";
          const fleetRpmStateId =
            mode === "aggregate" && rowState ? `${rpmStateId}-${i}` : undefined;
          const included = isIncluded(pkg.disposition);
          const pending = pendingKeys?.has(packagePendingKey(pkg)) ?? false;
          // A <label> implicitly associates with a labelable descendant.
          // That's the point for the control (clicking the name toggles
          // it), but `button` is also labelable, so a <label> around the
          // Upload button would make clicking the package name open the
          // dialog. A row with only that button has no <label>, and the
          // others leave the button for their RPM out of it.
          const Label = isBlocked ? Fragment : "label";
          return (
            <span
              key={
                pkg.identity
                  ? rpmUploadKey(pkg.identity)
                  : `${pkg.repo}/${pkg.name}`
              }
              data-testid={`${EXCLUDED_PACKAGE_ROW_TESTID_PREFIX}${pkg.name}`}
              // Focusable only with no control to take a reveal's focus.
              tabIndex={!isBlocked && pkg.disposition.kind !== "decided" ? -1 : undefined}
              style={{
                display: "inline-flex",
                // The shared control's notes take a line of their own.
                flexWrap: "wrap",
                maxWidth: "100%",
                alignItems: "center",
                gap: "var(--pf-t--global--spacer--xs)",
              }}
            >
              <Label {...(isBlocked ? {} : { style: { display: "contents" } })}>
                {isBlocked ? (
                  <Button
                    variant="plain"
                    data-testid={RPM_BUTTON_TESTID}
                    aria-label={`Upload RPM for ${pkg.name}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (pkg.identity) onUploadClick?.(pkg.identity, e.currentTarget);
                    }}
                    icon={<UploadIcon />}
                  />
                ) : (
                  <DispositionControl
                    disposition={pkg.disposition}
                    level={pkg.level}
                    advisories={pkg.advisories}
                    fleet={mode === "aggregate" ? pkg.prevalence : undefined}
                    label={pkg.name}
                    pending={pending}
                    describedBy={
                      fleetRpmStateId && rowState === "needs_upload"
                        ? `${fleetRpmStateId} ${rpmNoteId}`
                        : fleetRpmStateId
                    }
                    onChange={(include, acknowledged) =>
                      onToggle(pkg.name, include, acknowledged, pkg.identity)
                    }
                    confirmation={packageWarnConfirmation(pkg.name)}
                  />
                )}
                <span
                  style={{
                    textDecoration: included ? "none" : "line-through",
                    color: "var(--pf-t--global--text--color--subtle)",
                    fontSize: "var(--pf-t--global--font--size--body--sm)",
                  }}
                >
                  {pkg.name}
                </span>
                {fleetRpmStateId && rowState && (
                  <span id={fleetRpmStateId} data-testid="fleet-rpm-state">
                    <RpmStateLabel rowState={rowState} />
                  </span>
                )}
              </Label>
              {mode === "single" && rowState && (
                <SingleHostRpmState
                  name={pkg.name}
                  rowState={rowState}
                  onRemove={() => pkg.identity && onRemoveRpmUpload?.(pkg.identity)}
                />
              )}
              {mode === "aggregate" && (
                <FleetRpmButton
                  name={pkg.name}
                  rowState={rowState}
                  offersUpload={offersRpmUpload(pkg.disposition, pkg.repoOff)}
                  isPending={pending}
                  onUpload={(trigger) => pkg.identity && onUploadClick?.(pkg.identity, trigger)}
                  onRemove={() => pkg.identity && onRemoveRpmUpload?.(pkg.identity)}
                />
              )}
              <RpmVersionComparison mode={mode} pkg={pkg} />
            </span>
          );
        })}
      </div>
    </div>
  );
}
