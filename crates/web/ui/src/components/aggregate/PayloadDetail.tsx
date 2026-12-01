// What a fleet row's hosts hold where the row has no picker, or beside
// it (convergence spec § 9.2, "Each kind that has variants or payloads"):
// the values of a row that keeps one value, a unit's states, the payloads
// of a row merged to one, and an unmanaged path's entries that are not
// offered. Each count and host list is the server's, for that value or
// entry (§ 9.3's count-source table); nothing here counts rows.

import { useId } from "react";
import type {
  PayloadHosts,
  UnitStateName,
  UnshippedFileObservation,
  ValueEntry,
} from "../../api/types";
import { formatFileType } from "./AggregateItemRow";

/** The marker on the value or entry the fleet keeps. */
export const KEPT_MARKER = "kept";

/** "1 host" or "N hosts". */
export function hostCountText(count: number): string {
  return count === 1 ? "1 host" : `${count} hosts`;
}

/** "N hosts: a, b, c", every host named. */
export function hostsText(hosts: readonly string[]): string {
  return `${hostCountText(hosts.length)}: ${hosts.join(", ")}`;
}

/**
 * Each value a row that keeps one value holds on the fleet's hosts (the
 * default target, the tuned profile), in the server's rank order, the
 * kept value first. Read-only: the choice is the value rows' own control.
 */
export function ValuesDetail({ values }: { values: readonly ValueEntry<string>[] }) {
  return (
    <table className="item-detail-pane__values" data-testid="detail-values">
      <caption className="item-detail-pane__caption">Values on the fleet's hosts</caption>
      <thead>
        <tr>
          <th scope="col">Value</th>
          <th scope="col">Hosts</th>
        </tr>
      </thead>
      <tbody>
        {values.map((entry, i) => (
          <tr key={entry.value}>
            <td className="item-detail-pane__mono">
              {entry.value}
              {i === 0 && <span className="item-detail-pane__kept"> ({KEPT_MARKER})</span>}
            </td>
            <td>{hostsText(entry.hosts)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** The other payloads' line: how many, on how many hosts, which hosts. */
function otherPayloadsText(noun: string, payload: PayloadHosts): string {
  const n = payload.other_counts.length;
  const what = n === 1 ? `1 other ${noun}` : `${n} other ${noun}s`;
  return `${what} on ${hostsText(payload.other_hosts)}`;
}

/**
 * A unit's state row: the state the fleet keeps with its hosts, and the
 * hosts that hold another state. The server keeps no host list per other
 * state, so those hosts are one list.
 */
export function UnitStateDetail({
  state,
  payload,
}: {
  state: UnitStateName;
  payload: PayloadHosts;
}) {
  return (
    <div className="item-detail-pane__field" data-testid="detail-unit-state">
      <dt>State</dt>
      <dd>
        <div>
          {state} on {hostsText(payload.kept_hosts)}
        </div>
        {payload.other_hosts.length > 0 && (
          <div>Another state on {hostsText(payload.other_hosts)}</div>
        )}
      </dd>
    </div>
  );
}

/** A row merged to one payload whose hosts hold more than one. */
export function PayloadsDetail({ payload }: { payload: PayloadHosts }) {
  return (
    <div className="item-detail-pane__field" data-testid="detail-payloads">
      <dt>Versions</dt>
      <dd>
        <div>Kept version on {hostsText(payload.kept_hosts)}</div>
        <div>{otherPayloadsText("version", payload)}</div>
      </dd>
    </div>
  );
}

/**
 * An unmanaged path's entries that are not offered as a version (a link,
 * a withheld payload, bytes no input held), each with its hosts. The one
 * the path keeps, on a path where no entry is offered, is marked.
 */
export function UnshippedList({
  entries,
}: {
  entries: readonly UnshippedFileObservation[];
}) {
  const headingId = useId();
  if (entries.length === 0) return null;
  return (
    <div className="variant-view__unshipped" data-testid="variant-unshipped">
      <h4 className="variant-view__comparison-heading" id={headingId}>
        Not offered as a version
      </h4>
      <ul aria-labelledby={headingId}>
        {entries.map((entry, i) => (
          <li key={`${entry.file_type}-${i}`} data-testid="variant-unshipped-entry">
            {formatFileType(entry.file_type)}
            {entry.selected && <span className="variant-view__kept"> ({KEPT_MARKER})</span>}
            {" on "}
            {hostsText(entry.hosts)}
          </li>
        ))}
      </ul>
    </div>
  );
}
