// What a fleet row's hosts hold where the row has no picker, or beside
// it (convergence spec § 9.2, "Each kind that has variants or payloads"):
// the values of a row that keeps one value, a unit's states, the payloads
// of a row merged to one, and an unmanaged path's entries that are not
// offered. Each count and host list is the server's, for that value or
// entry (§ 9.3's count-source table); nothing here counts rows. Every
// sentence is a catalog message (`VariantDetail`); host names are shown
// beside it as data.

import { useId } from "react";
import { Label } from "@patternfly/react-core";
import type {
  PayloadHosts,
  UnitStatePayload,
  UnshippedFileObservation,
  ValueEntry,
  VariantDetailMessage,
} from "../../api/types";
import { catalogSentence } from "../../catalog/catalog";
import { formatFileType } from "./AggregateItemRow";

/** The marker on the value or entry the fleet keeps. */
export const KEPT_MARKER = "Kept";

/** A `VariantDetail` message's sentence from the catalog. */
export function detailText(message: VariantDetailMessage): string {
  return catalogSentence(message);
}

/** The kept marker, a label beside the value it marks. */
export function KeptLabel() {
  return (
    <Label color="green" isCompact className="variant-detail__kept">
      {KEPT_MARKER}
    </Label>
  );
}

/**
 * How many hosts hold a version or value, from the catalog, and the
 * hosts by name. `message` defaults to `version_hosts`.
 */
export function HostsLine({
  hosts,
  message,
}: {
  hosts: readonly string[];
  message?: VariantDetailMessage;
}) {
  return (
    <span className="variant-detail__hosts-line">
      {detailText(message ?? { kind: "version_hosts", hosts: hosts.length })}{" "}
      <span className="variant-detail__hosts" data-testid="variant-detail-hosts">
        {hosts.join(", ")}
      </span>
    </span>
  );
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
              {entry.value} {i === 0 && <KeptLabel />}
            </td>
            <td>
              <HostsLine hosts={entry.hosts} />
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/**
 * The other payloads of a row merged to one: one line per losing payload
 * with its own host count, in the server's rank order, then the hosts
 * that hold any of them. The merge keeps no host list per losing payload,
 * so the hosts are one list.
 */
function OtherPayloads({ payload }: { payload: PayloadHosts }) {
  if (payload.other_counts.length === 0) return null;
  return (
    <>
      <ul className="variant-detail__others">
        {payload.other_counts.map((hosts, i) => (
          <li key={i} data-testid="variant-detail-other">
            {detailText({ kind: "other_version_hosts", hosts })}
          </li>
        ))}
      </ul>
      <div>
        Hosts:{" "}
        <span className="variant-detail__hosts" data-testid="variant-detail-other-hosts">
          {payload.other_hosts.join(", ")}
        </span>
      </div>
    </>
  );
}

/**
 * A unit's state row: the state the fleet keeps with its hosts, then each
 * other state with its own count and hosts, in the server's rank order.
 */
export function UnitStateDetail({ payload }: { payload: UnitStatePayload }) {
  return (
    <div className="item-detail-pane__field" data-testid="detail-unit-state">
      <dt>State</dt>
      <dd>
        <div>
          <HostsLine
            hosts={payload.kept_hosts}
            message={{
              kind: "unit_state_hosts",
              state: payload.state,
              hosts: payload.kept_hosts.length,
            }}
          />
        </div>
        {payload.other_states.length > 0 && (
          <ul className="variant-detail__others">
            {payload.other_states.map((other) => (
              <li key={other.state} data-testid="variant-detail-other">
                <HostsLine
                  hosts={other.hosts}
                  message={{
                    kind: "other_state_hosts",
                    state: other.state,
                    hosts: other.hosts.length,
                  }}
                />
              </li>
            ))}
          </ul>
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
        <div>
          <KeptLabel /> <HostsLine hosts={payload.kept_hosts} />
        </div>
        <OtherPayloads payload={payload} />
      </dd>
    </div>
  );
}

/**
 * An unmanaged path's entries that are not offered as a version (a link,
 * a withheld payload, bytes no input held), each with what it holds and
 * its hosts. The one the path keeps, on a path where no entry is offered,
 * is marked: as a link, it is what ships when the path is included.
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
      <h3 className="variant-view__comparison-heading" id={headingId}>
        Not offered as a version
      </h3>
      <ul aria-labelledby={headingId}>
        {entries.map((entry, i) => (
          <li key={`${entry.file_type}-${i}`} data-testid="variant-unshipped-entry">
            {formatFileType(entry.file_type)} {entry.selected && <KeptLabel />}{" "}
            {detailText(entry.entry)} <HostsLine hosts={entry.hosts} />
          </li>
        ))}
      </ul>
    </div>
  );
}
