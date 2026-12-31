import type { ReactNode } from "react";
import { Label } from "@patternfly/react-core";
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

/**
 * The same label on a fleet row, which keeps its switch and has no upload:
 * a needed RPM also says what the build does without it. `id` holds both,
 * for the switch's description.
 */
export function FleetRpmState({
  id,
  rowState,
}: {
  id: string;
  rowState: RpmUploadRowState;
}) {
  return (
    <span id={id} data-testid="fleet-rpm-state" style={{ display: "contents" }}>
      <RpmStateLabel rowState={rowState} />
      {rowState === "needs_upload" && (
        <>
          {" "}
          <span className="inspectah-disposition-control__notes">
            {catalogSentence({ kind: "rpm_needed_in_fleet" })}
          </span>
        </>
      )}
    </span>
  );
}
