// The fleet's list beside its sections (convergence spec § 9.2): the
// SELinux file-context rules, shown with SELinux. Each value is listed
// with the server's hosts for it. A keyed file-context rule has a switch
// (§ 6.8): including a
// rule the hosts set differently waits on a confirmation that names each
// value with its hosts (§ 9.1, decision 43). An unparsed line stays
// read-only, with its hosts.

import { useId } from "react";
import { Label } from "@patternfly/react-core";
import type {
  AggregateFcontextRow,
  FcontextValue,
  ItemId,
  VariantDetailMessage,
} from "../../api/types";
import { catalogLabel, catalogSentence } from "../../catalog/catalog";
import {
  DispositionControl,
  type DispositionConfirmation,
} from "../DispositionControl";
import { HostsLine, KeptLabel } from "./PayloadDetail";

/** A no-op change handler, for a list rendered with no `onToggle`. */
const READ_ONLY_CHANGE = () => {};

/** A file-context value as `semanage fcontext` writes it. */
function fcontextValueText(value: FcontextValue): string {
  switch (value.kind) {
    case "label": {
      const c = value.context;
      return [c.user, c.role, c.type_, ...(c.level === null ? [] : [c.level])].join(":");
    }
    case "unlabel":
      return "<<None>>";
    case "equivalence":
      return `-e ${value.labeled_like}`;
  }
}

type FcontextRule = Extract<AggregateFcontextRow, { kind: "rule" }>;

/**
 * The confirmation an include of a rule waits on at `warn` (spec § 9.1,
 * decision 43): what including it does, then each value with the hosts
 * that hold it, the kept one marked.
 */
export function fcontextConfirmation(row: FcontextRule): DispositionConfirmation {
  const message: VariantDetailMessage = { kind: "fcontext_include_ships" };
  return {
    title: catalogLabel(message.kind, "reason"),
    body: (
      <>
        <p data-testid="confirm-fcontext-ships">{catalogSentence(message)}</p>
        <p>
          <code>{row.subject}</code>
        </p>
        <ul data-testid="confirm-fcontext-values">
          {row.values.map((v, j) => (
            <li key={j}>
              <code>{fcontextValueText(v.value)}</code>{" "}
              {j === 0 && (
                <>
                  <KeptLabel />{" "}
                </>
              )}
              <HostsLine hosts={v.hosts} />
            </li>
          ))}
        </ul>
      </>
    ),
  };
}

export interface FcontextRuleListProps {
  rows: readonly AggregateFcontextRow[];
  /**
   * A rule's switch change. `acknowledged` is true only from the `warn`
   * confirmation. Without it the list is read-only.
   */
  onToggle?: (itemId: ItemId, include: boolean, acknowledged: boolean) => void;
  /** The rows whose request is in flight, by `JSON.stringify(item_id)`. */
  pendingKeys?: ReadonlySet<string>;
}

/**
 * The fleet's file-context rules: each rule key's switch, counts and
 * advisories, and each value with its hosts; a line the parser could not
 * place, as written, with its hosts.
 */
export function FcontextRuleList({ rows, onToggle, pendingKeys }: FcontextRuleListProps) {
  const headingId = useId();
  if (rows.length === 0) return null;
  return (
    <section
      className="aggregate-fleet-list"
      data-testid="fleet-fcontext-rules"
      aria-labelledby={headingId}
    >
      <h3 id={headingId} className="aggregate-fleet-list__heading">
        File-context rules
      </h3>
      <ul className="aggregate-fleet-list__items">
        {rows.map((row, i) =>
          row.kind === "unparsed" ? (
            <li key={`unparsed-${i}`} className="aggregate-fleet-list__item" data-testid="fcontext-unparsed">
              <code>{row.raw}</code>{" "}
              <Label color="grey" isCompact>
                Not parsed
              </Label>{" "}
              <HostsLine hosts={row.hosts} />
            </li>
          ) : (
            <li
              key={`${row.subject}-${row.file_type ?? ""}`}
              className="aggregate-fleet-list__item"
              data-testid="fcontext-rule"
            >
              <div className="aggregate-fleet-list__title">
                <code>{row.subject}</code>
                {row.file_type !== undefined && row.file_type !== "all" && (
                  <span> ({row.file_type})</span>
                )}{" "}
                <DispositionControl
                  disposition={row.disposition}
                  level={row.level}
                  advisories={row.advisories}
                  fleet={row.prevalence}
                  itemId={row.item_id}
                  label={row.subject}
                  pending={pendingKeys?.has(JSON.stringify(row.item_id)) ?? false}
                  onChange={
                    onToggle === undefined
                      ? READ_ONLY_CHANGE
                      : (include, acknowledged) => onToggle(row.item_id, include, acknowledged)
                  }
                  confirmation={fcontextConfirmation(row)}
                  readOnly={onToggle === undefined}
                />
              </div>
              <ul className="aggregate-fleet-list__values">
                {row.values.map((v, j) => (
                  <li key={j} data-testid="fcontext-value">
                    <code>{fcontextValueText(v.value)}</code>{" "}
                    {j === 0 && <KeptLabel />} <HostsLine hosts={v.hosts} />
                  </li>
                ))}
              </ul>
            </li>
          ),
        )}
      </ul>
    </section>
  );
}
