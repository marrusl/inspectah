// The fleet's read-only lists beside its sections (convergence spec
// § 9.2): the kernel arguments, shown with System Tuning, and the SELinux
// file-context rules, shown with SELinux. Each value is listed with the
// server's hosts for it. No op names either kind yet: a kernel argument
// is not a row (§ 6.6), and the file-context switch is a later task's.

import { useId } from "react";
import { Label } from "@patternfly/react-core";
import type {
  AggregateFcontextRow,
  AggregateKernelArgument,
  CarryAdvisory,
  FcontextValue,
} from "../../api/types";
import { catalogLabel, catalogSentence, isCatalogKey } from "../../catalog/catalog";
import { ADVISORIES_HEADING, DispositionControl } from "../DispositionControl";
import { KEPT_MARKER, hostsText } from "./PayloadDetail";

/** A no-op change handler: the file-context rows are read-only here. */
const READ_ONLY_CHANGE = () => {};

/** One occurrence of an argument as the command line writes it. */
function occurrenceText(name: string, value: string | null): string {
  return value === null ? name : `${name}=${value}`;
}

/** A catalog key's label, with the wire name when the catalog lacks it. */
function keyLabel(key: string, set: "advisory" | "reason"): string {
  const label = catalogLabel(key, set);
  return isCatalogKey(key) ? label : `${label} (${key})`;
}

function AdvisoryList({ advisories }: { advisories: readonly CarryAdvisory[] }) {
  const headingId = useId();
  if (advisories.length === 0) return null;
  return (
    <div className="aggregate-fleet-list__advisories">
      <span id={headingId} className="aggregate-fleet-list__advisories-heading">
        {ADVISORIES_HEADING}
      </span>
      <ul aria-labelledby={headingId}>
        {advisories.map((a, i) => (
          <li key={`${a.key}-${i}`} data-testid="fleet-advisory" data-key={a.key}>
            <Label color="blue" isCompact>
              {keyLabel(a.key, "advisory")}
            </Label>{" "}
            {catalogSentence(a)}
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * The fleet's kernel arguments, one per name: whether the image carries
 * it (and why not), each value with its hosts, the winner first.
 */
export function KernelArgumentList({ args }: { args: readonly AggregateKernelArgument[] }) {
  const headingId = useId();
  if (args.length === 0) return null;
  return (
    <section
      className="aggregate-fleet-list"
      data-testid="fleet-kernel-arguments"
      aria-labelledby={headingId}
    >
      <h3 id={headingId} className="aggregate-fleet-list__heading">
        Kernel arguments
      </h3>
      <ul className="aggregate-fleet-list__items">
        {args.map((arg) => (
          <li
            key={arg.name}
            className="aggregate-fleet-list__item"
            data-testid={`kernel-argument-${arg.name}`}
          >
            <div className="aggregate-fleet-list__title">
              <code>{arg.name}</code>{" "}
              <span className="aggregate-fleet-list__state">
                {arg.carried ? "Carried" : "Not carried"}
              </span>
              {arg.reason && (
                <>
                  {" "}
                  <Label color="grey" isCompact>
                    {keyLabel(arg.reason.kind, "reason")}
                  </Label>{" "}
                  <span>{catalogSentence(arg.reason)}</span>
                </>
              )}
            </div>
            <ul className="aggregate-fleet-list__values">
              {arg.values.map((v) => (
                <li key={JSON.stringify(v.value)} data-testid="kernel-argument-value">
                  <code>{v.value.map((o) => occurrenceText(arg.name, o)).join(" ")}</code>
                  {v.winner && <span> ({KEPT_MARKER})</span>}
                  {" on "}
                  {hostsText(v.hosts)}
                </li>
              ))}
            </ul>
            <AdvisoryList advisories={arg.advisories} />
          </li>
        ))}
      </ul>
    </section>
  );
}

/** A file-context value as `semanage fcontext` states it. */
function fcontextValueText(value: FcontextValue): string {
  switch (value.kind) {
    case "label": {
      const c = value.context;
      return [c.user, c.role, c.type_, ...(c.level === null ? [] : [c.level])].join(":");
    }
    case "unlabel":
      return "<<None>> (not relabeled)";
    case "equivalence":
      return `labeled like ${value.labeled_like}`;
  }
}

/**
 * The fleet's file-context rules: each rule key's decision, counts and
 * advisories, read-only, and each value with its hosts; a line the parser
 * could not place, as written.
 */
export function FcontextRuleList({ rows }: { rows: readonly AggregateFcontextRow[] }) {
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
              <code>{row.raw}</code> <span>(not parsed; listed as written)</span>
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
                  label={row.subject}
                  pending={false}
                  onChange={READ_ONLY_CHANGE}
                  readOnly
                />
              </div>
              <ul className="aggregate-fleet-list__values">
                {row.values.map((v, j) => (
                  <li key={j} data-testid="fcontext-value">
                    <code>{fcontextValueText(v.value)}</code>
                    {j === 0 && <span> ({KEPT_MARKER})</span>}
                    {" on "}
                    {hostsText(v.hosts)}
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
