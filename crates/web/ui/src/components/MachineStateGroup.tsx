import { bucketOf, isIncluded, type Bucket } from "../api/disposition";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import {
  Alert,
  AlertActionCloseButton,
  Button,
  ExpandableSection,
  Label,
} from "@patternfly/react-core";
import { KeyIcon } from "@patternfly/react-icons";
import type {
  MachineStateReason,
  MachineStateRowDto,
  VariantDetailMessage,
} from "../api/types";
import { catalogLabel, catalogSentence } from "../catalog/catalog";
import { useFocusReturn } from "../hooks/useFocusReturn";
import {
  DispositionControl,
  type DispositionConfirmation,
} from "./DispositionControl";

/** DOM id of the block, the target of the Export dialog's review link. */
export const MACHINE_STATE_GROUP_ID = "machine-state-group";

/** Prefix of a machine-state row's GlobalSearch and reveal item id. */
export const MACHINE_STATE_ITEM_PREFIX = "machine-state:";

/** Prefix of a row's test id; the rest is the row's path, verbatim. */
export const MACHINE_STATE_ROW_TESTID_PREFIX = "machine-state-row-";

/**
 * The row's item id for GlobalSearch, reveal and links from other
 * sections, and its pending-guard and failure key: `machine-state:<path>`.
 * Paths are unique within `machine_state` and disjoint from `config_files`.
 */
export function machineStateItemId(path: string): string {
  return `${MACHINE_STATE_ITEM_PREFIX}${path}`;
}

/** Why a request on a row failed, shown on the row. */
export interface MachineStateFailure {
  /**
   * `not_carried`: the server refused the op as not carriable (422
   * `not carried:`), a statement about the file, not a fault.
   * `nothing_to_change`: the row already held the decision (422
   * `nothing to change:`); the owner refetches the view.
   * `failed`: anything else; the row keeps the server's current state.
   */
  kind: "not_carried" | "nothing_to_change" | "failed";
  text: string;
}

const REASON_LABELS: Record<MachineStateReason, string> = {
  host_credential: "Host credential",
  host_identity: "Host identity",
  generated: "Generated",
};

/** The reason label's text. An unknown reason reads as identity. */
export function reasonLabel(reason: MachineStateReason): string {
  return REASON_LABELS[reason] ?? REASON_LABELS.host_identity;
}

/** Shown for a notice kind or `by` this client does not know. */
const UNKNOWN_NOTICE = "See the audit report";

const AUTOMATIC_LINES: Record<string, string> = {
  first_boot: "Recreated at first boot",
  provisioning: "Set at provisioning by the installer, cloud-init or DHCP",
  carried_setting: "Rewritten from a setting the image carries",
  firmware_uuid: "Derived from each machine's firmware UUID",
};

/** A row's notice line before any override: what replaces the file. */
function replacementLine(row: MachineStateRowDto): string {
  const notice = row.notice;
  switch (notice.kind) {
    case "owed":
      return `At provisioning: ${notice.command}`;
    case "automatic":
      return AUTOMATIC_LINES[notice.by] ?? UNKNOWN_NOTICE;
    case "none":
      return "Not needed in the image";
    default:
      return UNKNOWN_NOTICE;
  }
}

/**
 * Whether the row is in the image: a row that holds content and whose
 * disposition includes it. A withheld row has no disposition.
 */
export function rowIncluded(row: MachineStateRowDto): boolean {
  return row.disposition !== undefined && isIncluded(row.disposition);
}

/**
 * The bucket a row counts in, by its include. A withheld row has no
 * disposition and never reaches the image, so it counts as left out.
 */
export function rowBucket(row: MachineStateRowDto): Bucket {
  return row.disposition === undefined ? "excluded" : bucketOf(row.disposition);
}

/**
 * The row's notice line. An included row owes nothing, so its line is
 * the consequence of the override instead.
 */
export function noticeLine(row: MachineStateRowDto): string {
  if (rowIncluded(row)) {
    return row.override === "warn"
      ? "In the image: every machine built from it shares this identity"
      : "In the image, copied from this host";
  }
  return replacementLine(row);
}

/** The muted line under a row whose content the scan did not capture. */
export function metadataLine(row: MachineStateRowDto): string | null {
  if (row.content_captured) return null;
  const mode = row.mode === null ? "mode unknown" : `mode ${row.mode}`;
  const size =
    row.size === null
      ? "size unknown"
      : `${row.size} ${row.size === 1 ? "byte" : "bytes"}`;
  return `${mode} · ${size} · contents not captured`;
}

/** What section search matches a row on: path, reason label, notice line. */
export function machineStateSearchText(row: MachineStateRowDto): string {
  return `${row.path} ${reasonLabel(row.reason)} ${noticeLine(row)}`.toLowerCase();
}

/** The rows whose search text holds `query`; every row when it is blank. */
export function filterMachineStateRows(
  rows: MachineStateRowDto[],
  query: string,
): MachineStateRowDto[] {
  const q = query.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter((row) => machineStateSearchText(row).includes(q));
}

/**
 * The sentence for the default `httpd` certificate the scan left out, which
 * is no class row: null when it was not, or when `query` does not match it.
 */
export function defaultCertificateNote(
  leftOut: boolean | undefined,
  query: string,
): string | null {
  if (!leftOut) return null;
  const text = catalogSentence({ kind: "default_certificate_left_out" });
  return text.toLowerCase().includes(query.trim().toLowerCase()) ? text : null;
}

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** The toggle text, which carries the important facts while collapsed. */
export function machineStateToggleText(
  rows: MachineStateRowDto[],
  stepCount: number,
): string {
  const parts = [`Machine state (${rows.length})`];
  const credentials = rows.filter((r) => r.reason === "host_credential").length;
  if (credentials > 0) {
    parts.push(plural(credentials, "host credential", "host credentials"));
  }
  if (stepCount > 0) {
    parts.push(plural(stepCount, "provisioning step", "provisioning steps"));
  }
  const included = rows.filter((r) => rowBucket(r) === "included").length;
  if (included > 0) parts.push(`${included} included by you`);
  return parts.join(" · ");
}

/** The three sub-lists, in risk order. */
const SUBLISTS: {
  reason: MachineStateReason;
  heading: string;
  help: string;
}[] = [
  {
    reason: "host_credential",
    heading: "Host credentials",
    help: "Keys and certificates bound to this host. Their contents are left out of the configuration.",
  },
  {
    reason: "host_identity",
    heading: "Host identity",
    help: "Values that name this host.",
  },
  {
    reason: "generated",
    heading: "Generated",
    help: "Written by a tool from settings the image already carries.",
  },
];

/** The sub-list a row belongs to; an unknown reason joins identity. */
function sublistOf(row: MachineStateRowDto): MachineStateReason {
  return row.reason === "host_credential" || row.reason === "generated"
    ? row.reason
    : "host_identity";
}

/** The `warn` dialog's body: the row's alternative, from its notice. */
function warnAlternative(row: MachineStateRowDto): string {
  if (row.notice.kind === "owed") {
    return `Leave it out and run this at provisioning instead: ${row.notice.command}.`;
  }
  const line = replacementLine(row);
  return `Leave it out and it is ${line.charAt(0).toLowerCase()}${line.slice(1)}.`;
}

/** The `warn` dialog's title and lead sentence, by the row's reason. */
function warnWording(row: MachineStateRowDto): { title: string; lead: string } {
  if (row.reason === "generated") {
    return {
      title: "Include this generated file in the image?",
      lead: "Every machine built from this image will get this host's copy instead of one written for it.",
    };
  }
  return {
    title: "Include this host's identity in the image?",
    lead: "Every machine built from this image will share this identity.",
  };
}

/** The hosts a fleet confirmation names, each list in the server's order. */
export interface ConfirmationHosts {
  /** `hosts` minus `unread_hosts`: the hosts known to hold the value. */
  shared: string[];
  /** Present, but their copy could not be read. */
  unread: string[];
  /** Never held the file. */
  absent: string[];
}

/**
 * The hosts the confirmation of a fleet row that names the machine names
 * (spec § 9.1, decision 53): as sharing the value only the hosts in
 * `hosts` that are not in `unread_hosts`, the unread copies apart, and the
 * hosts that never held the file. Null on any other row: a single host's,
 * or a member that does not name the machine.
 */
export function confirmationHosts(row: MachineStateRowDto): ConfirmationHosts | null {
  if (!row.names_machine || row.hosts === undefined) return null;
  const unread = row.unread_hosts ?? [];
  return {
    shared: row.hosts.filter((host) => !unread.includes(host)),
    unread,
    absent: row.absent_hosts ?? [],
  };
}

/** One host list of the confirmation: the catalog sentence, then the names as data. */
function ConfirmationHostLine({
  kind,
  hosts,
  testId,
}: {
  kind: Extract<
    VariantDetailMessage["kind"],
    "value_shared_hosts" | "copy_not_read_hosts" | "file_never_held_hosts"
  >;
  hosts: string[];
  testId: string;
}) {
  if (hosts.length === 0) return null;
  return (
    <p data-testid={testId}>
      {catalogSentence({ kind, hosts: hosts.length })}{" "}
      <span className="inspectah-machine-state__hosts" data-testid={`${testId}-names`}>
        {hosts.join(", ")}
      </span>
    </p>
  );
}

/**
 * The confirmation a `warn` row's include, or a change to what an
 * included `warn` row ships, waits on. A fleet row that names the machine
 * also names its hosts (`confirmationHosts`).
 */
export function machineStateConfirmation(row: MachineStateRowDto): DispositionConfirmation {
  const { title, lead } = warnWording(row);
  const hosts = confirmationHosts(row);
  return {
    title,
    body: (
      <>
        <p>{lead}</p>
        <p>
          <code className="inspectah-machine-state__path">{row.path}</code>
        </p>
        {hosts !== null && (
          <>
            <ConfirmationHostLine
              kind="value_shared_hosts"
              hosts={hosts.shared}
              testId="confirm-shared-hosts"
            />
            <ConfirmationHostLine
              kind="copy_not_read_hosts"
              hosts={hosts.unread}
              testId="confirm-unread-hosts"
            />
            <ConfirmationHostLine
              kind="file_never_held_hosts"
              hosts={hosts.absent}
              testId="confirm-absent-hosts"
            />
          </>
        )}
        <p>{warnAlternative(row)}</p>
      </>
    ),
  };
}

/**
 * The confirmation a version chosen on an included `warn` row waits on
 * (spec § 9.1). Only a configuration member offers versions (a member
 * that names the machine is locked when its hosts differ), so it says
 * what the choice changes, not that an identity is shared, and names the
 * hosts that hold the chosen version.
 */
export function versionChoiceConfirmation(
  row: MachineStateRowDto,
  hash: string,
): DispositionConfirmation {
  const message: VariantDetailMessage = { kind: "version_change_ships" };
  const hosts = row.variants?.options.find((o) => o.hash === hash)?.hosts ?? [];
  return {
    title: catalogLabel(message.kind, "reason"),
    body: (
      <>
        <p data-testid="confirm-version-change">{catalogSentence(message)}</p>
        <p>
          <code className="inspectah-machine-state__path">{row.path}</code>
        </p>
        {hosts.length > 0 && (
          <p data-testid="confirm-version-hosts">
            {catalogSentence({ kind: "version_hosts", hosts: hosts.length })}{" "}
            <span className="inspectah-machine-state__hosts">{hosts.join(", ")}</span>
          </p>
        )}
      </>
    ),
  };
}

/** The disclosure's text: what it shows, not a sentence. */
const HOST_VALUES_TOGGLE = "Each host's value";

/**
 * A locked machine-identity row's values, one per value with the hosts
 * that hold it, read-only behind a disclosure (spec § 9.3): no picker and
 * no disabled control, since no value can ship.
 */
function HostValues({ row, values }: { row: MachineStateRowDto; values: NonNullable<MachineStateRowDto["values"]> }) {
  const [expanded, setExpanded] = useState(false);
  const panelId = useId();
  return (
    <div
      className="inspectah-machine-state__values"
      data-testid={`machine-state-values-${row.path}`}
    >
      <Button
        variant="link"
        isInline
        aria-expanded={expanded}
        aria-controls={panelId}
        onClick={() => setExpanded((open) => !open)}
      >
        {`${HOST_VALUES_TOGGLE} (${values.length})`}
      </Button>
      {/* Always in the document, so `aria-controls` names an element. */}
      <div id={panelId} hidden={!expanded}>
        {expanded && (
          <table className="inspectah-machine-state__values-table">
            <caption className="pf-v6-screen-reader">{`${HOST_VALUES_TOGGLE}: ${row.path}`}</caption>
            <thead>
              <tr>
                <th scope="col">Hosts</th>
                <th scope="col">Value</th>
              </tr>
            </thead>
            <tbody>
              {values.map((value, i) => (
                <tr key={i} data-testid="machine-state-value">
                  <td>{value.hosts.join(", ")}</td>
                  <td>
                    <pre className="inspectah-machine-state__value">
                      <code>{value.content}</code>
                    </pre>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}

/** A row's switch: the element focus returns to, and a reveal focuses. */
export const MACHINE_STATE_ROW_SWITCH_SELECTOR = 'input[type="checkbox"]';

const NO_PENDING: ReadonlySet<string> = new Set();
const NO_FAILURES: ReadonlyMap<string, MachineStateFailure> = new Map();

export interface MachineStateGroupProps {
  /** `machine_state` from the view, in server order (sorted by path). */
  rows: MachineStateRowDto[];
  /** `machine_state_steps.length`. */
  stepCount: number;
  /** The view's `default_certificate_left_out`, said above the collapsed rows. */
  defaultCertificateLeftOut?: boolean;
  /** The section search query. While set, only matching rows show. */
  filterText?: string;
  /**
   * Sends `SetInclude` with the row's `item_id` verbatim. Called only for
   * a row with an `item_id`, and for a `warn` include only from the
   * dialog, which alone passes `acknowledged: true` (spec § 9.1).
   */
  onSetInclude: (
    row: MachineStateRowDto,
    include: boolean,
    acknowledged: boolean,
  ) => void;
  /** Row item ids whose request is in flight. */
  pendingKeys?: ReadonlySet<string>;
  /** Failures by row item id, held by the owner. */
  failures?: ReadonlyMap<string, MachineStateFailure>;
  /** Clears a row's failure, when the operator dismisses it. */
  onDismissFailure?: (itemId: string) => void;
  /** A GlobalSearch or link reveal; expands the block when it names a row. */
  revealItemId?: string;
  /** When true, expand, scroll into view and focus the toggle, once. */
  reveal?: boolean;
  /** Called after `reveal` was handled, so the caller can clear it. */
  onRevealed?: () => void;
  /** More of a row's detail, under its notice: a fleet row's versions. */
  renderRowDetail?: (row: MachineStateRowDto) => ReactNode;
}

/**
 * Files that belong to this host, not to the image (spec § 8, Refine
 * presentation). Every row says why it is out and what replaces it; the
 * control comes from `override` alone, never from the path, member or
 * reason. Rows never move: an override changes a row's control in place.
 */
export function MachineStateGroup({
  rows,
  stepCount,
  defaultCertificateLeftOut,
  filterText = "",
  onSetInclude,
  pendingKeys = NO_PENDING,
  failures = NO_FAILURES,
  onDismissFailure,
  revealItemId,
  reveal = false,
  onRevealed,
  renderRowDetail,
}: MachineStateGroupProps) {
  const [expanded, setExpanded] = useState(false);
  const sectionRef = useRef<HTMLElement>(null);
  // The row changed last, whose switch gets focus back once its request
  // settles (a disabled switch cannot take focus).
  const changed = useRef<string | null>(null);
  const changeSent = useFocusReturn(
    changed.current !== null && pendingKeys.has(changed.current),
    () => {
      if (changed.current === null) return;
      rowElement(sectionRef.current, changed.current)
        ?.querySelector<HTMLInputElement>(MACHINE_STATE_ROW_SWITCH_SELECTOR)
        ?.focus();
    },
  );
  // Rows the operator changed here, by item id, with the value asked for;
  // announced once the view shows it.
  const requested = useRef(new Map<string, boolean>());
  const [announcement, setAnnouncement] = useState("");

  const searching = filterText.trim().length > 0;

  // A reveal of one of our rows expands the block in the same render, so
  // the App's reveal finds the row visible.
  const revealedRow =
    revealItemId !== undefined &&
    rows.some((r) => machineStateItemId(r.path) === revealItemId)
      ? revealItemId
      : undefined;
  const [lastReveal, setLastReveal] = useState<string | undefined>(undefined);
  if (revealedRow !== lastReveal) {
    setLastReveal(revealedRow);
    if (revealedRow !== undefined && !expanded) setExpanded(true);
  }
  // A search expands the block; clearing it leaves it expanded.
  const [wasSearching, setWasSearching] = useState(false);
  if (searching !== wasSearching) {
    setWasSearching(searching);
    if (searching && !expanded) setExpanded(true);
  }

  useEffect(() => {
    if (!reveal) return;
    setExpanded(true);
    onRevealed?.();
    // Two frames, as NotCarriedGroup: the section change that brought the
    // Configuration view up moves focus in the next frame.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        const section = sectionRef.current;
        if (!section) return;
        section.scrollIntoView({ behavior: "smooth", block: "start" });
        section.querySelector("button")?.focus({ preventScroll: true });
      }),
    );
  }, [reveal, onRevealed]);

  useEffect(() => {
    for (const row of rows) {
      const key = machineStateItemId(row.path);
      const asked = requested.current.get(key);
      if (asked === undefined || asked !== rowIncluded(row)) continue;
      requested.current.delete(key);
      setAnnouncement(
        rowIncluded(row)
          ? `${row.path} included in the image`
          : `${row.path} left out of the image`,
      );
    }
  }, [rows]);

  // A failed request asked for nothing that will arrive.
  useEffect(() => {
    for (const key of failures.keys()) requested.current.delete(key);
  }, [failures]);

  if (rows.length === 0 && !defaultCertificateLeftOut) return null;

  const shown = filterMachineStateRows(rows, filterText);
  const certificateNote = defaultCertificateNote(defaultCertificateLeftOut, filterText);

  const send = (
    row: MachineStateRowDto,
    include: boolean,
    acknowledged = false,
  ) => {
    const key = machineStateItemId(row.path);
    requested.current.set(key, include);
    changed.current = key;
    changeSent();
    onSetInclude(row, include, acknowledged);
  };


  return (
    <section
      id={MACHINE_STATE_GROUP_ID}
      ref={sectionRef}
      data-testid="machine-state-group"
      className="inspectah-machine-state"
    >
      {/* Outside the collapsed part: an operator with their own certificate
          has to see it before the export. */}
      {certificateNote !== null && (
        <p
          className="inspectah-machine-state__help"
          data-testid="default-certificate-note"
        >
          {certificateNote}
        </p>
      )}
      {rows.length > 0 && (
        <ExpandableSection
          toggleText={machineStateToggleText(rows, stepCount)}
          isExpanded={expanded}
          onToggle={(_e, isExpanded) => setExpanded(isExpanded)}
        >
          <p className="inspectah-machine-state__help">
            Files that belong to this host, not to the image. inspectah leaves
            them out; provisioning or first boot recreates them.
          </p>
          {SUBLISTS.map(({ reason, heading, help }) => {
            const members = shown.filter((r) => sublistOf(r) === reason);
            if (members.length === 0) return null;
            return (
              <div
                key={reason}
                className="inspectah-machine-state__sublist"
                data-testid={`machine-state-sublist-${reason}`}
              >
                <h3 className="inspectah-machine-state__heading">{heading}</h3>
                <p className="inspectah-machine-state__help">{help}</p>
                <ul className="inspectah-machine-state__list">
                  {members.map((row) => (
                    <MachineStateRow
                      key={row.path}
                      row={row}
                      isPending={pendingKeys.has(machineStateItemId(row.path))}
                      failure={failures.get(machineStateItemId(row.path))}
                      onChange={send}
                      onDismissFailure={onDismissFailure}
                      detail={renderRowDetail?.(row)}
                    />
                  ))}
                </ul>
              </div>
            );
          })}
        </ExpandableSection>
      )}
      <div className="pf-v6-screen-reader" aria-live="polite" role="status">
        {announcement}
      </div>
    </section>
  );
}

/**
 * Scrolls the row with `itemId` into view and focuses its switch, or the
 * row itself when it has none (a withheld or locked row). False when the row is not
 * in the document, so the caller can try again once it renders.
 */
export function revealMachineStateRow(itemId: string): boolean {
  const li = rowElement(document.body, itemId);
  if (!li) return false;
  li.scrollIntoView({ behavior: "smooth", block: "nearest" });
  const toggle = li.querySelector<HTMLElement>(MACHINE_STATE_ROW_SWITCH_SELECTOR);
  (toggle ?? li).focus();
  return true;
}

/**
 * The `<li>` of the row with `itemId` under `root`, compared by test id as
 * a string, never through a CSS selector built from a host path.
 */
function rowElement(root: HTMLElement | null, itemId: string): HTMLElement | null {
  if (!root) return null;
  const testId = `${MACHINE_STATE_ROW_TESTID_PREFIX}${itemId.slice(MACHINE_STATE_ITEM_PREFIX.length)}`;
  for (const el of root.querySelectorAll<HTMLElement>("[data-testid]")) {
    if (el.getAttribute("data-testid") === testId) return el;
  }
  return null;
}

interface MachineStateRowProps {
  row: MachineStateRowDto;
  isPending: boolean;
  failure: MachineStateFailure | undefined;
  onChange: (row: MachineStateRowDto, include: boolean, acknowledged: boolean) => void;
  onDismissFailure?: (itemId: string) => void;
  detail?: ReactNode;
}

function MachineStateRow({
  row,
  isPending,
  failure,
  onChange,
  onDismissFailure,
  detail,
}: MachineStateRowProps) {
  const itemId = machineStateItemId(row.path);
  const labelId = `${itemId}-label`;
  const noticeId = `${itemId}-notice`;
  const meta = metadataLine(row);

  return (
    <li
      data-testid={`${MACHINE_STATE_ROW_TESTID_PREFIX}${row.path}`}
      className="inspectah-machine-state__row"
      tabIndex={-1}
    >
      <div className="inspectah-machine-state__main">
        <code className="inspectah-machine-state__path">{row.path}</code>
        <span id={labelId}>
          {row.reason === "host_credential" ? (
            <Label color="orange" isCompact icon={<KeyIcon />}>
              {reasonLabel(row.reason)}
            </Label>
          ) : (
            <Label color="grey" isCompact>
              {reasonLabel(row.reason)}
            </Label>
          )}
        </span>
      </div>
      {/* A row that holds content has a disposition, and the control is
          drawn from it alone; a withheld row has neither. */}
      {row.disposition !== undefined && (
        <DispositionControl
          disposition={row.disposition}
          level={row.override}
          advisories={row.advisories ?? []}
          itemId={row.item_id}
          label={`Include ${row.path}`}
          pending={isPending}
          onChange={(include, acknowledged) => {
            // Only a row with an `item_id` is sent (spec § 9.2).
            if (row.item_id !== undefined) onChange(row, include, acknowledged);
          }}
          fleet={row.prevalence}
          confirmation={machineStateConfirmation(row)}
          describedBy={`${labelId} ${noticeId}`}
        />
      )}
      <div className="inspectah-machine-state__action">
        {row.disposition === undefined ? (
          <span className="inspectah-machine-state__outcome">Not carried</span>
        ) : (
          rowIncluded(row) && (
            <Label color="green" isCompact>
              Included by you
            </Label>
          )
        )}
      </div>
      <p
        id={noticeId}
        className={
          row.content_captured
            ? "inspectah-unit-note inspectah-machine-state__note"
            : "inspectah-unit-note inspectah-unit-note--withheld inspectah-machine-state__note"
        }
      >
        {noticeLine(row)}
      </p>
      {meta !== null && (
        <p className="inspectah-machine-state__meta">{meta}</p>
      )}
      {row.values !== undefined && <HostValues row={row} values={row.values} />}
      {detail}
      <div aria-live="polite" className="inspectah-machine-state__failure">
        {failure && (
          <Alert
            variant={failure.kind === "failed" ? "warning" : "info"}
            isInline
            isPlain
            title={failure.text}
            data-testid={`machine-state-failure-${row.path}`}
            actionClose={
              onDismissFailure ? (
                <AlertActionCloseButton
                  aria-label={`Dismiss the message for ${row.path}`}
                  onClose={() => onDismissFailure(itemId)}
                />
              ) : undefined
            }
          />
        )}
      </div>
    </li>
  );
}
