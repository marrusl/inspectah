// The one control for a row's disposition (convergence spec § 9.3 item 2):
// the switch, the lock with its reason, the default's reason, and the
// advisory list. The disposition alone decides whether a switch shows: a
// decided row has one, a locked row shows its lock, an informational row
// has neither. A `warn` row's include waits on a confirmation, and only
// the confirmation passes the acknowledgement (§ 9.1).
//
// The root is `display: contents`, so its two parts are laid out by the
// row it sits in: the decision line (switch or lock, the reason's label,
// the fleet count) and the notes (the reason's sentence and the advisory
// list). Place it in a wrapping flex line; the notes take a line of their
// own after the row's other cells.

import {
  forwardRef,
  useEffect,
  useId,
  useImperativeHandle,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  Button,
  Label,
  Modal,
  ModalBody,
  ModalFooter,
  ModalHeader,
} from "@patternfly/react-core";
import { LockIcon } from "@patternfly/react-icons";
import type {
  AggregateItemPrevalence,
  CarryAdvisory,
  Disposition,
  DispositionReason,
  FleetHostCountsMessage,
  ItemId,
  OverrideLevel,
} from "../api/types";
import { advisoryOf, isIncluded } from "../api/disposition";
import { catalogLabel, catalogSentence, isCatalogKey } from "../catalog/catalog";
import {
  usePrevalenceDisplay,
  type PrevalenceDisplayMode,
} from "../hooks/usePrevalenceDisplay";

/** The heading of the advisory list, the same on every surface (§ 3.4 item 6). */
export const ADVISORIES_HEADING = "Advisories";

/** The confirmation's default title, when the row gives none. */
const DEFAULT_CONFIRM_TITLE = "Include in the image?";

/** A read-only decided row's state, in place of its switch. */
const READ_ONLY_INCLUDED = "Included";
const READ_ONLY_EXCLUDED = "Excluded";

/** The confirming button's text. */
const CONFIRM_LABEL = "Include in image";

/** A fleet row's host counts, as the server sends them (spec § 9.2). */
export type FleetCounts = Pick<
  AggregateItemPrevalence,
  "count" | "total" | "included_on" | "edited_on"
>;

/** A whole percent of the fleet's hosts. */
function percentOf(hosts: number, total: number): number {
  return Math.round((hosts / total) * 100);
}

/**
 * The catalog message for a fleet row's counts (core `FleetCounts`), in
 * the display the operator chose: host counts, or percents of the fleet.
 * A fleet of no hosts has no percents, so it keeps the counts.
 */
export function fleetCountsMessage(
  fleet: FleetCounts,
  mode: PrevalenceDisplayMode = "fraction",
): FleetHostCountsMessage {
  const edits = fleet.edited_on > 0 ? { edited_on: fleet.edited_on } : {};
  if (mode === "percent" && fleet.total > 0) {
    return {
      kind: "fleet_host_shares",
      present: percentOf(fleet.count, fleet.total),
      included: percentOf(fleet.included_on, fleet.total),
      ...edits,
    };
  }
  return {
    kind: "fleet_host_counts",
    count: fleet.count,
    total: fleet.total,
    included_on: fleet.included_on,
    ...edits,
  };
}

/**
 * A fleet row's counts as the control shows them (spec § 9.3, "On an
 * aggregate row"): the catalog's `fleet_host_counts` or `fleet_host_shares`
 * sentence, whose `without` form leaves the edit clause out when no host
 * edited the row.
 */
export function fleetCountText(
  fleet: FleetCounts,
  mode: PrevalenceDisplayMode = "fraction",
): string {
  return catalogSentence(fleetCountsMessage(fleet, mode));
}

/** The counts' colour band: every host, most hosts, or fewer. */
function prevalenceLevel(count: number, total: number): "full" | "partial" | "low" {
  if (total === 0) return "full";
  const ratio = count / total;
  if (ratio >= 1) return "full";
  if (ratio >= 0.6) return "partial";
  return "low";
}

/** The hint on the counts, which switch the display when clicked. */
const DISPLAY_TOGGLE_HINT = "Click to toggle display format";

/** A `warn` row's confirmation text, when the row words it itself. */
export interface DispositionConfirmation {
  title: string;
  body: ReactNode;
}

export interface DispositionControlProps {
  disposition: Disposition;
  /** The server's level for the row; the UI never derives it (§ 9.2). */
  level: OverrideLevel;
  /** The row's carry advisories, in the order sent. */
  advisories: readonly CarryAdvisory[];
  /** The fleet counts, on a fleet row only. */
  fleet?: FleetCounts;
  /** The row's id; absent on a row no op names. */
  itemId?: ItemId;
  /** The switch's accessible name. */
  label: string;
  /** A request for this row is in flight: the switch is disabled. */
  pending: boolean;
  /**
   * The operator's change. `acknowledged` is true only from the `warn`
   * confirmation.
   */
  onChange: (include: boolean, acknowledged: boolean) => void;
  /** The `warn` confirmation's wording; by default the reason's sentence. */
  confirmation?: DispositionConfirmation;
  /** The switch's DOM id. */
  switchId?: string;
  /** The notes' DOM id, for a row that names them in its own description. */
  notesId?: string;
  /** More ids the switch is described by: the row's own notes. */
  describedBy?: string;
  /**
   * A row no op names yet: a decided row shows its state in words, with
   * no switch, and nothing calls `onChange`.
   */
  readOnly?: boolean;
}

/** What a row can ask of its control: the change its switch would make. */
export interface DispositionControlHandle {
  /**
   * Toggles the row as its switch does, the `warn` confirmation included.
   * Does nothing on a row with no switch, or while pending.
   */
  requestChange(): void;
  /** Focuses the switch, on a row that has one. */
  focus(): void;
}

/** The reason a row shows: a decided row's default reason, or its lock. */
function reasonOf(disposition: Disposition): DispositionReason | null {
  switch (disposition.kind) {
    case "decided":
      return disposition.reason ?? null;
    case "locked":
      return disposition.reason;
    case "informational":
      return null;
  }
}

/** One entry of the advisory list: its key, its label and its text. */
interface AdvisoryEntry {
  key: string;
  text: string;
}

/**
 * The advisory list: an informational row's stored advisory, with its
 * stored rationale, then the carry advisories, each with its sentence.
 */
function advisoryEntries(
  disposition: Disposition,
  advisories: readonly CarryAdvisory[],
): AdvisoryEntry[] {
  const report = advisoryOf(disposition);
  return [
    ...(report === null ? [] : [{ key: report.advisory_type, text: report.rationale }]),
    ...advisories.map((a) => ({ key: a.key, text: catalogSentence(a) })),
  ];
}

/** True when the control draws notes: a reason or an advisory. */
export function hasDispositionNotes(
  disposition: Disposition,
  advisories: readonly CarryAdvisory[],
): boolean {
  return reasonOf(disposition) !== null || advisoryEntries(disposition, advisories).length > 0;
}

/** A key's catalog label, and the wire name in code style when it is unknown. */
function KeyLabel({ wireKey, set }: { wireKey: string; set: "advisory" | "reason" }) {
  const label = catalogLabel(wireKey, set);
  return isCatalogKey(wireKey) ? (
    <>{label}</>
  ) : (
    <>
      {label} <code>{wireKey}</code>
    </>
  );
}

function describedByList(...ids: (string | false | null | undefined)[]): string | undefined {
  const list = ids.filter((id): id is string => typeof id === "string" && id.length > 0);
  return list.length > 0 ? list.join(" ") : undefined;
}

export const DispositionControl = forwardRef<DispositionControlHandle, DispositionControlProps>(
  function DispositionControl(
    {
      disposition,
      level,
      advisories,
      fleet,
      itemId,
      label,
      pending,
      onChange,
      confirmation,
      switchId,
      notesId,
      describedBy,
      readOnly = false,
    },
    ref,
  ) {
    const generated = useId().replace(/:/g, "");
    const display = usePrevalenceDisplay();
    const ownNotesId = notesId ?? `${generated}-notes`;
    const cancelId = `${generated}-cancel`;
    const switchRef = useRef<HTMLInputElement>(null);
    const [confirming, setConfirming] = useState(false);
    const [returnFocus, setReturnFocus] = useState(false);

    const reason = reasonOf(disposition);
    const entries = advisoryEntries(disposition, advisories);
    const hasNotes = reason !== null || entries.length > 0;
    const included = isIncluded(disposition);

    const requestChange = () => {
      if (disposition.kind !== "decided" || pending || readOnly) return;
      const include = !disposition.include;
      if (include && level === "warn") {
        setConfirming(true);
        return;
      }
      onChange(include, false);
    };
    useImperativeHandle(ref, () => ({
      requestChange,
      focus: () => switchRef.current?.focus(),
    }));

    // Focus goes back to the switch once the dialog is closed and the
    // request it sent has settled: a disabled switch cannot take it.
    useEffect(() => {
      if (!returnFocus || confirming || pending) return;
      switchRef.current?.focus();
      setReturnFocus(false);
    }, [returnFocus, confirming, pending]);

    const closeDialog = () => {
      setConfirming(false);
      setReturnFocus(true);
    };

    return (
      <div
        className="inspectah-disposition-control"
        data-testid="disposition-control"
        data-disposition={disposition.kind}
        data-level={level}
        data-item-id={itemId === undefined ? undefined : JSON.stringify(itemId)}
      >
        {(disposition.kind !== "informational" || fleet !== undefined) && (
          <span className="inspectah-disposition-control__decision">
            {disposition.kind === "decided" && readOnly && (
              <span className="inspectah-disposition-control__state" data-testid="disposition-state">
                {included ? READ_ONLY_INCLUDED : READ_ONLY_EXCLUDED}
              </span>
            )}
            {disposition.kind === "decided" && !readOnly && (
              <input
                ref={switchRef}
                type="checkbox"
                role="checkbox"
                id={switchId}
                data-testid="disposition-switch"
                checked={included}
                disabled={pending}
                aria-label={label}
                aria-describedby={describedByList(hasNotes && ownNotesId, describedBy)}
                onClick={(e) => e.stopPropagation()}
                onChange={requestChange}
                style={{ minWidth: 20, minHeight: 20 }}
              />
            )}
            {disposition.kind === "locked" && (
              <Label color="grey" isCompact icon={<LockIcon />} data-testid="disposition-lock">
                <KeyLabel wireKey={disposition.reason.kind} set="reason" />
              </Label>
            )}
            {disposition.kind === "decided" && reason !== null && (
              <Label color="grey" isCompact data-testid="disposition-reason-label">
                <KeyLabel wireKey={reason.kind} set="reason" />
              </Label>
            )}
            {fleet !== undefined && (
              // One click switches every fleet row between host counts
              // and percents (the fleet-wide display choice).
              <button
                type="button"
                className={`inspectah-disposition-control__fleet prevalence-badge prevalence-badge--${prevalenceLevel(fleet.count, fleet.total)}`}
                data-testid="disposition-fleet"
                title={DISPLAY_TOGGLE_HINT}
                onClick={(e) => {
                  e.stopPropagation();
                  display.cycle();
                }}
              >
                {fleetCountText(fleet, display.mode)}
              </button>
            )}
          </span>
        )}
        {hasNotes && (
          <div id={ownNotesId} className="inspectah-disposition-control__notes">
            {reason !== null && (
              <p className="inspectah-disposition-control__reason" data-testid="disposition-reason">
                {catalogSentence(reason)}
              </p>
            )}
            {entries.length > 0 && (
              <div
                className="inspectah-disposition-control__advisories"
                data-testid="disposition-advisories"
              >
                <span
                  id={`${ownNotesId}-advisories`}
                  className="inspectah-disposition-control__advisories-heading"
                >
                  {ADVISORIES_HEADING}
                </span>
                <ul aria-labelledby={`${ownNotesId}-advisories`}>
                  {entries.map((entry, i) => (
                    <li key={`${entry.key}-${i}`} data-testid="disposition-advisory" data-key={entry.key}>
                      <Label color="blue" isCompact>
                        <KeyLabel wireKey={entry.key} set="advisory" />
                      </Label>{" "}
                      {entry.text}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        )}
        {/* The dialog is portalled out of the row, but React still bubbles
            its events through the row: a click here must not expand it. */}
        {confirming && (
          <span
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => e.stopPropagation()}
          >
            <Modal
              isOpen
              variant="small"
              onClose={closeDialog}
              aria-labelledby={`${generated}-confirm-title`}
              elementToFocus={`#${cancelId}`}
              data-testid="disposition-confirm"
            >
              <ModalHeader
                title={confirmation?.title ?? DEFAULT_CONFIRM_TITLE}
                labelId={`${generated}-confirm-title`}
              />
              <ModalBody>
                {confirmation?.body ?? (reason !== null && <p>{catalogSentence(reason)}</p>)}
              </ModalBody>
              <ModalFooter>
                <Button
                  variant="primary"
                  isDanger
                  onClick={() => {
                    closeDialog();
                    onChange(true, true);
                  }}
                >
                  {CONFIRM_LABEL}
                </Button>
                <Button id={cancelId} variant="link" onClick={closeDialog}>
                  Cancel
                </Button>
              </ModalFooter>
            </Modal>
          </span>
        )}
      </div>
    );
  },
);
