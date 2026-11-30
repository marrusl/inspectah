import { useState } from "react";
import { Button } from "@patternfly/react-core";
import { UploadIcon } from "@patternfly/react-icons";
import type {
  CarryAdvisory,
  Disposition,
  OverrideLevel,
  RpmUploadRowState,
} from "../api/types";
import { isIncluded } from "../api/disposition";
import { DispositionControl } from "./DispositionControl";
import { packageWarnConfirmation } from "./packageConfirmation";

export interface ExcludedPackage {
  /** `name.arch`. */
  name: string;
  repo: string;
  /** The row's decision fields, as the server sends them (spec § 9.2). */
  disposition: Disposition;
  level: OverrideLevel;
  advisories: CarryAdvisory[];
}

export interface ExcludedZoneProps {
  /** A single host's rows get the shared control; the fleet's a plain switch. */
  mode: "single" | "aggregate";
  packages: ExcludedPackage[];
  hasEverToggled: boolean;
  /**
   * A package's include changed. `acknowledged` is true only from the
   * `warn` confirmation.
   */
  onToggle: (name: string, include: boolean, acknowledged: boolean) => void;
  /** Packages (by name) whose toggle request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  /** Per-package RPM upload row state, mirroring PackageRow's upload gate. */
  rpmRowStates?: Record<string, RpmUploadRowState>;
  /** Callback when the upload icon is clicked on a blocked row. */
  onUploadClick?: (packageName: string) => void;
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
}: ExcludedZoneProps) {
  const [expanded, setExpanded] = useState(false);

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
      <div
        id="excluded-zone-content"
        hidden={collapsed}
        style={{
          display: collapsed ? "none" : "flex",
          flexWrap: "wrap",
          gap: "var(--pf-t--global--spacer--xs) var(--pf-t--global--spacer--sm)",
        }}
      >
        {packages.map((pkg) => {
          const isBlocked = rpmRowStates?.[pkg.name] === "needs_upload";
          const included = isIncluded(pkg.disposition);
          const pending = pendingKeys?.has(pkg.name) ?? false;
          // A <label> implicitly associates with a labelable descendant.
          // That's the point for the checkbox branch (clicking the name
          // toggles it), but `button` is also labelable, so wrapping the
          // blocked branch's Upload button in the same <label> would make
          // clicking the package name activate the file picker. Use a plain
          // <span> container there instead.
          const Container = isBlocked ? "span" : "label";
          return (
            <Container
              key={`${pkg.repo}/${pkg.name}`}
              style={{
                display: "inline-flex",
                // The shared control's notes take a line of their own.
                flexWrap: "wrap",
                maxWidth: "100%",
                alignItems: "center",
                gap: "var(--pf-t--global--spacer--xs)",
              }}
            >
              {isBlocked ? (
                <Button
                  variant="plain"
                  aria-label={`Upload RPM for ${pkg.name}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onUploadClick?.(pkg.name);
                  }}
                  icon={<UploadIcon />}
                />
              ) : mode === "single" ? (
                <DispositionControl
                  disposition={pkg.disposition}
                  level={pkg.level}
                  advisories={pkg.advisories}
                  label={pkg.name}
                  pending={pending}
                  onChange={(include, acknowledged) =>
                    onToggle(pkg.name, include, acknowledged)
                  }
                  confirmation={packageWarnConfirmation(pkg.name)}
                />
              ) : (
                // The fleet list keeps its plain switch until the aggregate
                // row sends its own disposition (convergence spec § 9.3).
                <input
                  type="checkbox"
                  role="checkbox"
                  checked={included}
                  aria-label={pkg.name}
                  disabled={pending}
                  onChange={() => onToggle(pkg.name, !included, false)}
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
            </Container>
          );
        })}
      </div>
    </div>
  );
}
