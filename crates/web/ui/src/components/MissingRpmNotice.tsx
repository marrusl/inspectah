import { useId, useState } from "react";
import { Alert, Button, Content } from "@patternfly/react-core";
import type { Disposition, RepoGroupInfo, RpmUploadRowState } from "../api/types";
import { isIncluded } from "../api/disposition";
import { catalogSentence } from "../catalog/catalog";
import { rpmRowState, rpmUploadKey, type PackageIdentity } from "../hooks/useRpmUpload";
import { repoDisplayName, repoToTurnOn } from "./repoControl";

/** A list longer than this starts cut, with a button for the rest. */
const LISTED_AT_FIRST = 5;

/** A package the operator included that the image will not have. */
export interface MissingRpmPackage {
  identity: PackageIdentity;
  /** The package's repo, when it is off and turning it on installs the package. */
  repoOff?: string;
}

/**
 * The included packages of `rows` that the export neither installs from a
 * repository nor has an RPM for.
 */
export function packagesMissingRpm(
  rows: { identity?: PackageIdentity; source_repo: string; disposition: Disposition }[],
  states: Record<string, RpmUploadRowState> | undefined,
  repos: RepoGroupInfo[],
): MissingRpmPackage[] {
  return rows.flatMap(({ identity, source_repo, disposition }) =>
    identity && isIncluded(disposition) && rpmRowState(states, identity) === "needs_upload"
      ? [{ identity, repoOff: repoToTurnOn(repos, source_repo) }]
      : [],
  );
}

function PackageGroup({
  advice,
  packages,
  onReview,
}: {
  advice: string;
  packages: MissingRpmPackage[];
  onReview: (pkg: PackageIdentity) => void;
}) {
  const [showAll, setShowAll] = useState(false);
  const listId = useId();
  if (packages.length === 0) return null;
  const shown = showAll ? packages : packages.slice(0, LISTED_AT_FIRST);
  return (
    <>
      <p>{advice}</p>
      <ul id={listId}>
        {shown.map(({ identity, repoOff }) => {
          const name = `${identity.name}.${identity.arch}`;
          return (
            <li key={rpmUploadKey(identity)}>
              <Button
                variant="link"
                isInline
                aria-label={`See ${name} in Packages`}
                onClick={() => onReview(identity)}
              >
                {name}
              </Button>
              {repoOff !== undefined && <> from {repoDisplayName(repoOff)}</>}
            </li>
          );
        })}
      </ul>
      {packages.length > LISTED_AT_FIRST && (
        <Button
          variant="link"
          isInline
          aria-expanded={showAll}
          aria-controls={listId}
          onClick={() => setShowAll((s) => !s)}
        >
          {showAll ? "Show fewer" : `Show all ${packages.length} packages`}
        </Button>
      )}
    </>
  );
}

/**
 * The Export dialog's notice of included packages the image will not have,
 * since the dialog's counts are of what the operator selected. It informs
 * and blocks nothing. Each name leads to the package's row.
 */
export function MissingRpmNotice({
  packages,
  isFleet,
  onReview,
}: {
  packages: MissingRpmPackage[];
  /** A fleet has no upload, so its advice is for the downloaded export. */
  isFleet: boolean;
  onReview: (pkg: PackageIdentity) => void;
}) {
  if (packages.length === 0) return null;
  return (
    <Alert
      variant="warning"
      isInline
      data-testid="missing-rpm-notice"
      component="h2"
      title={catalogSentence({
        key: "selected_packages_not_installed",
        count: packages.length,
      })}
      style={{ marginBottom: "var(--pf-t--global--spacer--sm)" }}
    >
      <Content>
        <PackageGroup
          advice={catalogSentence({ kind: "selected_packages_repo_off" })}
          packages={packages.filter((p) => p.repoOff !== undefined)}
          onReview={onReview}
        />
        <PackageGroup
          advice={catalogSentence({
            kind: isFleet ? "selected_packages_need_rpm_in_fleet" : "selected_packages_need_rpm",
          })}
          packages={packages.filter((p) => p.repoOff === undefined)}
          onReview={onReview}
        />
      </Content>
    </Alert>
  );
}
