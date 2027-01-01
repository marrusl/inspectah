/**
 * The units section's rules, decided without React: row keys and
 * occurrence keys (spec § 6.11; nothing else spells a key), outcomes and
 * counts (§ 6.1, § 6.4), groups (§ 6.2, § 6.8), labels (§ 7), and what
 * the filter, search and pins show (§ 6.4, § 6.11, § 6.12).
 */
import type {
  CarryAdvisory,
  DeclinedView,
  DeclinedWarning,
  DefaultTargetView,
  DropInDecisionDto,
  FindingNoteView,
  FindingReason,
  LinkRelation,
  MemberLinks,
  ManualLinkCause,
  ManualLinkView,
  MountFindingDto,
  ServiceDecisionDto,
  TriageTag,
  UndeterminedInstallView,
} from "../api/types";
import { advisorySentences, isIncluded, isLocked, lockLabelOf } from "../api/disposition";
import { catalogSentence } from "../catalog/catalog";
import {
  attentionLabelColor,
  formatTriageReason,
  triageBucketToAttention,
} from "./attentionUtils";

export type RowKind =
  | "unit_state"
  | "dropin"
  | "default_target"
  | "manual_link"
  | "undetermined_install"
  | "mount_finding";

/** `JSON.stringify([kind, ...identity])`, § 6.11's row key. */
export type RowKey = string;
/** `${RowKey}#${ordinal}`, § 6.11's occurrence key. Nothing parses one. */
export type OccurrenceKey = string;

/** The six unit fields of the view response. */
export interface UnitFields {
  unit_states: ServiceDecisionDto[];
  unit_dropins: DropInDecisionDto[];
  default_target?: DefaultTargetView;
  mount_findings: MountFindingDto[];
  manual_links: ManualLinkView[];
  undetermined_installs: UndeterminedInstallView[];
}

export type UnitRecord =
  | { kind: "unit_state"; data: ServiceDecisionDto }
  | { kind: "dropin"; data: DropInDecisionDto }
  | { kind: "default_target"; data: DefaultTargetView }
  | { kind: "manual_link"; data: ManualLinkView }
  | { kind: "undetermined_install"; data: UndeterminedInstallView }
  | { kind: "mount_finding"; data: MountFindingDto };

export type RecordOf<K extends RowKind> = Extract<UnitRecord, { kind: K }>;

export interface Keyed<R extends UnitRecord = UnitRecord> {
  record: R;
  rowKey: RowKey;
  occurrenceKey: OccurrenceKey;
  /** How many records before this one carry its row key: 0 for the first. */
  ordinal: number;
}

export interface KeyedFields {
  unitStates: Keyed<RecordOf<"unit_state">>[];
  dropins: Keyed<RecordOf<"dropin">>[];
  defaultTarget?: Keyed<RecordOf<"default_target">>;
  mountFindings: Keyed<RecordOf<"mount_finding">>[];
  manualLinks: Keyed<RecordOf<"manual_link">>[];
  undeterminedInstalls: Keyed<RecordOf<"undetermined_install">>[];
}

/** How many identity parts follow the kind in each kind's row key. */
const IDENTITY_PARTS: Record<RowKind, number> = {
  unit_state: 1,
  dropin: 1,
  default_target: 0,
  manual_link: 3,
  undetermined_install: 1,
  mount_finding: 1,
};

/** The first character of a row key; a unit name never holds it. */
const ROW_KEY_START = "[";

function identity(record: UnitRecord): string[] {
  switch (record.kind) {
    case "unit_state":
      return [record.data.unit];
    case "dropin":
      return [record.data.path];
    case "default_target":
      return [];
    case "manual_link":
      return [record.data.relation, record.data.parent, record.data.unit];
    case "undetermined_install":
      return [record.data.unit];
    case "mount_finding":
      return [record.data.unit];
  }
}

/** The row's kind and complete identity, JSON-encoded (§ 6.11). */
export function rowKey(record: UnitRecord): RowKey {
  return JSON.stringify([record.kind, ...identity(record)]);
}

function isRowKind(value: string): value is RowKind {
  return Object.prototype.hasOwnProperty.call(IDENTITY_PARTS, value);
}

/**
 * The row key an item id names (§ 6.11, "Which row an item id names"): a
 * bare unit name is a unit row; an id starting with `[` must be a row key
 * as `rowKey` writes it, or it names no row.
 */
export function rowKeyForItemId(itemId: string): RowKey | null {
  if (!itemId.startsWith(ROW_KEY_START)) return JSON.stringify(["unit_state", itemId]);
  let parsed: unknown;
  try {
    parsed = JSON.parse(itemId);
  } catch {
    return null;
  }
  if (!Array.isArray(parsed) || !parsed.every((part) => typeof part === "string")) return null;
  const [kind, ...parts] = parsed as string[];
  if (kind === undefined || !isRowKind(kind) || parts.length !== IDENTITY_PARTS[kind]) return null;
  // Compared as a string: only the bytes rowKey writes name a row.
  const key = JSON.stringify(parsed);
  return key === itemId ? key : null;
}

/** Keys one source list; ordinals count records with the same row key. */
function keyList<R extends UnitRecord>(records: R[]): Keyed<R>[] {
  const seen = new Map<RowKey, number>();
  return records.map((record) => {
    const key = rowKey(record);
    const ordinal = seen.get(key) ?? 0;
    seen.set(key, ordinal + 1);
    return { record, rowKey: key, occurrenceKey: `${key}#${ordinal}`, ordinal };
  });
}

/**
 * Assigns every record its row key and occurrence key, once per view
 * response, before grouping, filter or search sees a record (§ 6.11).
 */
export function keyFields(fields: UnitFields): KeyedFields {
  const wrap = <K extends RowKind>(kind: K, list: RecordOf<K>["data"][]) =>
    keyList(list.map((data) => ({ kind, data }) as RecordOf<K>));
  const target = fields.default_target;
  return {
    unitStates: wrap("unit_state", fields.unit_states),
    dropins: wrap("dropin", fields.unit_dropins),
    defaultTarget: target ? wrap("default_target", [target])[0] : undefined,
    mountFindings: wrap("mount_finding", fields.mount_findings),
    manualLinks: wrap("manual_link", fields.manual_links),
    undeterminedInstalls: wrap("undetermined_install", fields.undetermined_installs),
  };
}

// --- Outcomes and counts (§ 6.1, § 6.4) ---

export type Outcome = "needs_follow_up" | "carried" | "excluded";

/**
 * Whether the image has a mount unit as the source host does: enabled under
 * the name the export gave its file, or off with its file in the export.
 */
function mountMatchesHost(reason: FindingReason): boolean {
  switch (reason.kind) {
    case "mount_enabled_renamed":
    case "mount_renamed_off":
      return true;
    case "mount_off":
      return reason.copied;
    default:
      return false;
  }
}

/** A row's outcome; `null` for a drop-in, which follows its parent. */
export function outcomeOf(record: UnitRecord): Outcome | null {
  switch (record.kind) {
    case "unit_state":
    case "default_target":
      if (record.data.declined) return "needs_follow_up";
      return isIncluded(record.data.disposition) ? "carried" : "excluded";
    case "dropin":
      return null;
    case "manual_link":
    case "undetermined_install":
      return "needs_follow_up";
    case "mount_finding":
      return mountMatchesHost(record.data.note.reason) ? "carried" : "needs_follow_up";
  }
}

export interface OutcomeCounts {
  all: number;
  needs_follow_up: number;
  carried: number;
  excluded: number;
}

/** The filter's counts: every row with an outcome, drop-ins not counted. */
export function outcomeCounts(keyed: KeyedFields): OutcomeCounts {
  const counts: OutcomeCounts = { all: 0, needs_follow_up: 0, carried: 0, excluded: 0 };
  const rows: Keyed[] = [
    ...keyed.unitStates,
    ...(keyed.defaultTarget ? [keyed.defaultTarget] : []),
    ...keyed.mountFindings,
    ...keyed.manualLinks,
    ...keyed.undeterminedInstalls,
  ];
  for (const { record } of rows) {
    const outcome = outcomeOf(record);
    if (outcome === null) continue;
    counts.all += 1;
    counts[outcome] += 1;
  }
  return counts;
}

// --- Groups (§ 6.2, § 6.3, § 6.6 item 11, § 6.8) ---

export type GroupId =
  | "default_target"
  | "services"
  | "sockets"
  | "timers"
  | "paths"
  | "other_units"
  | "reported";

export const GROUP_ORDER: readonly GroupId[] = [
  "default_target",
  "services",
  "sockets",
  "timers",
  "paths",
  "other_units",
  "reported",
];

/** § 7 strings 2 to 5. */
export const GROUP_TITLES: Record<GroupId, string> = {
  default_target: "Default target",
  services: "Services",
  sockets: "Sockets",
  timers: "Timers",
  paths: "Paths",
  other_units: "Other units",
  reported: "Other links and mounts",
};

/** The kinds with a group of their own; every other kind is Other units. */
const KIND_GROUPS: Readonly<Record<string, GroupId>> = {
  service: "services",
  socket: "sockets",
  timer: "timers",
  path: "paths",
};

export interface UnitBranch {
  head: Keyed<RecordOf<"unit_state">>;
  dropins: Keyed<RecordOf<"dropin">>[];
}

export interface OrphanBlock {
  unit: string;
  dropins: Keyed<RecordOf<"dropin">>[];
}

export type ReportedRow = Keyed<RecordOf<"mount_finding" | "manual_link" | "undetermined_install">>;

export interface ReportedBlock {
  unit: string;
  rows: ReportedRow[];
}

export interface UnitGroupModel {
  id: GroupId;
  target?: Keyed<RecordOf<"default_target">>;
  branches: UnitBranch[];
  orphans: OrphanBlock[];
  reported: ReportedBlock[];
  /** § 6.3 item 4's N, kind groups only, else 0. */
  followUpTotal: number;
}

function groupOfKind(kind: string | undefined): GroupId {
  if (kind !== undefined && Object.prototype.hasOwnProperty.call(KIND_GROUPS, kind)) {
    return KIND_GROUPS[kind];
  }
  return "other_units";
}

/** Plain string order (code-point), § 6.2; with a stable sort, ties keep response order. */
function byCodePoint(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function emptyGroup(id: GroupId): UnitGroupModel {
  return { id, branches: [], orphans: [], reported: [], followUpTotal: 0 };
}

/**
 * Places every row by kind and name only (§ 6.2): never by outcome, so a
 * toggle never moves a row. Groups with no row are left out.
 */
export function groupUnits(keyed: KeyedFields): UnitGroupModel[] {
  const groups = new Map<GroupId, UnitGroupModel>(GROUP_ORDER.map((id) => [id, emptyGroup(id)]));
  const at = (id: GroupId) => groups.get(id)!;

  if (keyed.defaultTarget) at("default_target").target = keyed.defaultTarget;

  // Drop-ins nest under the first branch, in response order, of their unit.
  const firstBranch = new Map<string, UnitBranch>();
  for (const head of keyed.unitStates) {
    const branch: UnitBranch = { head, dropins: [] };
    if (!firstBranch.has(head.record.data.unit)) firstBranch.set(head.record.data.unit, branch);
    const g = at(groupOfKind(head.record.data.kind));
    g.branches.push(branch);
    if (outcomeOf(head.record) === "needs_follow_up") g.followUpTotal += 1;
  }

  const orphanBlocks = new Map<string, OrphanBlock>();
  for (const dropin of keyed.dropins) {
    const unit = dropin.record.data.unit;
    const parent = firstBranch.get(unit);
    if (parent) {
      parent.dropins.push(dropin);
      continue;
    }
    let block = orphanBlocks.get(unit);
    if (!block) {
      block = { unit, dropins: [] };
      orphanBlocks.set(unit, block);
      // The block's group is its first drop-in's `kind`: that is the parent's kind, shared by all.
      at(groupOfKind(dropin.record.data.kind)).orphans.push(block);
    }
    block.dropins.push(dropin);
  }

  // Per unit: its mount finding, then its links, then its undetermined install.
  const reportedBlocks = new Map<string, ReportedBlock>();
  const reportedRows: ReportedRow[] = [
    ...keyed.mountFindings,
    ...keyed.manualLinks,
    ...keyed.undeterminedInstalls,
  ];
  for (const row of reportedRows) {
    const unit = row.record.data.unit;
    let block = reportedBlocks.get(unit);
    if (!block) {
      block = { unit, rows: [] };
      reportedBlocks.set(unit, block);
    }
    block.rows.push(row);
  }
  at("reported").reported = [...reportedBlocks.values()].sort((a, b) => byCodePoint(a.unit, b.unit));

  for (const g of groups.values()) {
    g.branches.sort((a, b) => byCodePoint(a.head.record.data.unit, b.head.record.data.unit));
  }

  return GROUP_ORDER.map(at).filter(
    (g) => g.target || g.branches.length > 0 || g.orphans.length > 0 || g.reported.length > 0,
  );
}

// --- Labels (§ 7) ---

/** § 7 string 15: a declined row's outcome, and a reported row's label. */
const NOT_CARRIED = "Not carried";

/** § 7 string 17, shown before a link's parent. */
export const RELATION_LABELS: Record<LinkRelation, string> = {
  wants: "wanted by",
  requires: "required by",
  upholds: "upheld by",
  alias: "also named",
  also: "switched together with",
};

/** Shown before an undetermined install's files. */
const INSTALL_FILES_PHRASE = "install settings in";

/** Whether the export leaves out an install file the row depends on. */
function leavesOutFiles(row: { not_applied?: string[] }): boolean {
  return (row.not_applied ?? []).length > 0;
}

/**
 * § 7 string 18, a link row's label. The row's note gives the cause, so the
 * label gives the outcome. When an install file is left out, the note is
 * about that file, so the label keeps the cause.
 *
 * A link only the vendor unit names always gets its cause: the image can have
 * the link, or an exported file in its place.
 */
export function linkLabel(link: Pick<ManualLinkView, "cause" | "relation" | "not_applied">): string {
  if (link.cause === "vendor_install_only") {
    // Only the parent's own unit was compared, and a host file of the other
    // unit can still name the parent in Also=, so the pair is not "only" here.
    return link.relation === "also"
      ? "Vendor unit pairs them, the host's does not"
      : "Only the vendor unit names it";
  }
  if (link.cause === "host_install_only" && leavesOutFiles(link)) {
    // As above: for a pair, "only this host's files" can be false.
    return link.relation === "also"
      ? `${NOT_CARRIED}: the vendor unit does not pair them`
      : `${NOT_CARRIED}: only this host's files name it`;
  }
  return NOT_CARRIED;
}

/** § 7 string 18, an undetermined-install row's label, by the same rule. */
function undeterminedLabel(row: UndeterminedInstallView): string {
  return leavesOutFiles(row) ? `${NOT_CARRIED}: install settings not understood` : NOT_CARRIED;
}

/** What the source host has for an `Also=` member, by the wire's word. */
const MEMBER_STATES: Record<MemberLinks, string> = {
  installed: "enabled on the host",
  unlinked: "not enabled on the host",
  inert: "nothing to enable",
  other: "check on the host",
};

/** § 7 string 10; `null` when every row of the group is carried or excluded. */
export function followUpFlagText(n: number): string | null {
  return n === 0 ? null : `${n} not carried`;
}

/** What a group header draws and is named by (§ 6.3). */
export interface GroupHeader {
  /** The count badge's number; `null` for no badge, at 0 or with no count. */
  badge: number | null;
  /**
   * The header button's accessible name: the title, then the count after
   * a space when the badge is drawn, then a comma and the flag's text when
   * the flag is drawn ("Services 11, 5 not carried"). The badge and
   * the label render as adjacent text with no separator.
   */
  name: string;
}

/** A group header's badge and accessible name (§ 6.3 items 3 and 4). */
export function groupHeader(title: string, count?: number, followUpText?: string | null): GroupHeader {
  const badge = count !== undefined && count > 0 ? count : null;
  let name = badge === null ? title : `${title} ${badge}`;
  if (followUpText) name += `, ${followUpText}`;
  return { badge, name };
}

/** § 7 string 6, the one line under a group's header; only the last group has one (§ 6.7). */
export const GROUP_DESCRIPTIONS: Partial<Record<GroupId, string>> = {
  reported:
    "These rows have no box. Each one says what to add, if anything.",
};

// --- What a row shows (§ 6.5, § 6.6, § 6.7, § 9.3) ---

/** A compact label as a row draws it: its words and its PatternFly colour. */
export interface RowLabel {
  text: string;
  color: "orange" | "blue" | "grey" | "red" | "green";
}

/**
 * A declined row's outcome label (§ 6.6 item 2, § 7 string 15): one colour,
 * since the same words in three would say something in colour alone.
 */
const OUTCOME_LABEL: RowLabel = { text: NOT_CARRIED, color: "grey" };

/** The triage reason a unit row shows no badge for (§ 6.6 item 3). */
const NON_DEFAULT_STATE_REASON = "service_non_default_state";

/** The triage reason a full shadow shows no badge for: its own badge says more. */
const DROP_IN_REASON = "service_drop_in_present";

/**
 * Advisories that say why the export would not write the row's command. The
 * plan declines every included row that has one, so on an excluded row they
 * would be a new note about a command the row no longer asks for.
 */
const INCLUDED_ONLY_ADVISORIES: ReadonlySet<string> = new Set(["also_member_off", "target_needs_unit"]);

/**
 * The advisories a unit row shows, which are the ones search finds it by:
 * none on a declined or locked row (§ 6.6 item 4), and on an excluded row
 * none about a command it does not get.
 */
function shownAdvisories(row: ServiceDecisionDto): CarryAdvisory[] {
  if (isLocked(row.disposition) || row.declined) return [];
  return row.advisories.filter((a) => isIncluded(row.disposition) || !INCLUDED_ONLY_ADVISORIES.has(a.key));
}

/** The outcome label a unit row or the default target shows: on a declined one only. */
function outcomeLabel(row: ServiceDecisionDto | DefaultTargetView): RowLabel | null {
  return row.declined ? OUTCOME_LABEL : null;
}

/** A row's triage badge as other sections draw it: none at the routine level. */
function triageBadge(triage: TriageTag): RowLabel | null {
  const level = triageBucketToAttention(triage);
  if (level === "routine") return null;
  return { text: formatTriageReason(triage.primary_reason), color: attentionLabelColor(level) };
}

/** A path under a row, and whether it links to its config row. */
export interface RowPath {
  path: string;
  linked: boolean;
}

/** A member on a unit row's `Also=` line, and whether it links to its own row. */
export interface AlsoMember {
  unit: string;
  /** What the source host has for it, in words. */
  state: string;
  linked: boolean;
}

/** What a unit row's choices read beyond the row itself. */
export interface UnitRowContext {
  /** The group the row is drawn in. */
  groupId: GroupId;
  /** `unitRowKeySet` of the view: an `Also=` member links only to one of these. */
  unitRowKeys: ReadonlySet<RowKey>;
  /** The paths `config_files` holds. */
  configPaths: ReadonlySet<string>;
}

/** What a unit row shows, decided from its data (§ 6.6, § 9.3). */
export interface UnitRowPresentation {
  locked: boolean;
  /** Whether Space, `x` or its switch may change it: not while locked. */
  toggleable: boolean;
  /** The switch's accessible name (§ 6.13 Labels); a locked row has no switch. */
  toggleLabel: string;
  /** The triage badge: none for the non-default state or on a locked row (§ 6.6 item 3). */
  triageBadge: RowLabel | null;
  /** The outcome label, on a declined row (§ 6.6 item 2). */
  outcome: RowLabel | null;
  /** The advisories the row's disposition control lists. */
  advisories: CarryAdvisory[];
  /** The word in parentheses: the package, else the fragment word (§ 6.6 item 9). */
  packageWord: string;
  /** The kind chip: only in Other units (§ 6.6 item 10). */
  kindChip: string | null;
  /** The `Also=` members, each linked when it has a unit row (§ 6.6 item 5). */
  alsoMembers: AlsoMember[];
  /** `required_config`, each linked when `config_files` holds it (§ 6.6 item 7). */
  requiredConfig: RowPath[];
  /** `data_paths`, never linked: nothing in the export holds them (§ 6.6 item 7). */
  dataPaths: RowPath[];
}

/** The row keys of the view's unit rows, which an `Also=` member may link to (§ 6.6 item 5). */
export function unitRowKeySet(keyed: KeyedFields): ReadonlySet<RowKey> {
  return new Set(keyed.unitStates.map((k) => k.rowKey));
}

/** What a unit row shows (§ 6.6 items 2 to 5, 7, 9 and 10, § 9.3). */
export function unitRowPresentation(row: ServiceDecisionDto, context: UnitRowContext): UnitRowPresentation {
  const locked = isLocked(row.disposition);
  return {
    locked,
    toggleable: !locked,
    toggleLabel: `Toggle ${row.unit}`,
    triageBadge:
      locked || row.triage.primary_reason === NON_DEFAULT_STATE_REASON ? null : triageBadge(row.triage),
    outcome: outcomeLabel(row),
    advisories: shownAdvisories(row),
    packageWord: row.owning_package ?? row.fragment,
    kindChip: context.groupId === "other_units" ? row.kind : null,
    alsoMembers: (row.also ?? []).map((m) => {
      // A bare member name reveals `["unit_state", member]`, so it links
      // only when that row exists (§ 6.11).
      const key = rowKeyForItemId(m.unit);
      return { unit: m.unit, state: MEMBER_STATES[m.links], linked: key !== null && context.unitRowKeys.has(key) };
    }),
    requiredConfig: row.required_config.map((path) => ({ path, linked: context.configPaths.has(path) })),
    dataPaths: row.data_paths.map((path) => ({ path, linked: false })),
  };
}

/** What a drop-in row shows, decided from it and its parent unit row (§ 6.6 items 3 and 6). */
export interface DropInRowPresentation {
  /** The parent unit row is excluded, so the drop-in cannot apply. */
  parentExcluded: boolean;
  /** Locked by its own lock or its parent's. */
  locked: boolean;
  /** Drawn dimmed: locked, or under an excluded parent. */
  dimmed: boolean;
  /** Not while the parent is excluded or the drop-in is locked. */
  toggleable: boolean;
  /** The checkbox's accessible name; a locked drop-in's reason is prose, as given (§ 9.3). */
  toggleLabel: string;
  /** The locked badge's words; `null` when unlocked. */
  lockedLabel: string | null;
  /** The "Unit excluded" badge (string 23): while the parent is excluded, unless locked. */
  unitExcluded: boolean;
  /**
   * The triage badge: none while the parent is excluded or the drop-in is
   * locked, and no "Drop-in" on a full shadow.
   */
  triageBadge: RowLabel | null;
  /** One of the parent unit's install drop-ins: the "Changes what starts it" badge. */
  installDropIn: boolean;
  /** A full shadow: the "Replaces vendor unit" badge. */
  fullShadow: boolean;
  /** A full shadow's advisory sentence, from the catalog, under the row. */
  shadowRationale: string | null;
}

/** A drop-in locked by its parent unit, with no lock of its own. */
const LOCKED_DROPIN_NO_REASON = "LOCKED";

/**
 * What a drop-in row shows (§ 6.6 items 3 and 6). `parent` is its unit
 * row, or `null` for an orphan drop-in (§ 6.8), which no parent excludes
 * or locks.
 */
export function dropinRowPresentation(
  dropin: DropInDecisionDto,
  parent: ServiceDecisionDto | null,
): DropInRowPresentation {
  const parentExcluded = parent !== null && !isIncluded(parent.disposition);
  const locked = isLocked(dropin.disposition) || (parent !== null && isLocked(parent.disposition));
  const ownLock = lockLabelOf(dropin.disposition);
  const fullShadow = dropin.shadow_type === "full_shadow";
  const shadowAdvisory = dropin.advisories.find((a) => a.key === "full_shadow");
  return {
    parentExcluded,
    locked,
    dimmed: parentExcluded || locked,
    toggleable: !parentExcluded && !locked,
    toggleLabel: locked
      ? `${dropin.path} (locked: ${ownLock ?? "cannot toggle"})`
      : `Toggle ${dropin.path}`,
    lockedLabel: locked ? (ownLock ?? LOCKED_DROPIN_NO_REASON) : null,
    unitExcluded: parentExcluded && !locked,
    triageBadge:
      parentExcluded || locked || (fullShadow && dropin.triage.primary_reason === DROP_IN_REASON)
        ? null
        : triageBadge(dropin.triage),
    installDropIn: parent?.install_drop_ins?.includes(dropin.path) ?? false,
    fullShadow,
    shadowRationale: shadowAdvisory ? advisorySentences([shadowAdvisory])[0] : null,
  };
}

/** What the default target's row shows (§ 6.5). */
export interface DefaultTargetPresentation {
  locked: boolean;
  /** Whether Space, `x` or its checkbox may change it: not while locked. */
  toggleable: boolean;
  /** The checkbox's accessible name. */
  toggleLabel: string;
  /** The outcome label, when the target is declined (§ 6.5, § 6.6 item 2). */
  outcome: RowLabel | null;
}

/** What the default target's row shows (§ 6.5): no kind chip, the group title says what it is. */
export function defaultTargetPresentation(target: DefaultTargetView): DefaultTargetPresentation {
  const locked = isLocked(target.disposition);
  return {
    locked,
    toggleable: !locked,
    toggleLabel: locked ? `${target.target} (locked)` : `Toggle ${target.target}`,
    outcome: outcomeLabel(target),
  };
}

/** The words a reported row shows beside its unit, and its cause label (§ 6.6 item 12). */
export interface ReportedRowLabels {
  /**
   * A link's relation phrase, the words before an undetermined install's
   * files (`null` when it has none), a mount finding's kind.
   */
  detail: string | null;
  /** The label in the badge cell; `null` for a mount unit the image has as the host does. */
  cause: string | null;
}

/** What a reported row shows beside its unit, and its cause label (§ 6.6 item 12, § 6.7). */
export function reportedRowLabels(record: ReportedRow["record"]): ReportedRowLabels {
  switch (record.kind) {
    case "manual_link":
      return { detail: RELATION_LABELS[record.data.relation], cause: linkLabel(record.data) };
    case "undetermined_install":
      return {
        detail: record.data.install_files.length > 0 ? INSTALL_FILES_PHRASE : null,
        cause: undeterminedLabel(record.data),
      };
    case "mount_finding":
      return {
        detail: record.data.kind,
        cause: outcomeOf(record) === "needs_follow_up" ? NOT_CARRIED : null,
      };
  }
}

/** A link's cause by its wire word; `undetermined` is served as an object carrying its reason. */
export function causeName(cause: ManualLinkCause): string {
  return typeof cause === "string" ? cause : "undetermined";
}

// --- Filter, search and pins (§ 6.3 item 3, § 6.4, § 6.11, § 6.12) ---

export type FilterValue = "all" | Outcome;

/** The filter's values in the bar's order (§ 6.4). */
export const FILTER_VALUES: readonly FilterValue[] = ["all", "needs_follow_up", "carried", "excluded"];

/** § 7 string 8, the filter values. */
export const FILTER_LABELS: Record<FilterValue, string> = {
  all: "All",
  needs_follow_up: NOT_CARRIED,
  carried: "Carried",
  excluded: "Excluded",
};

export interface ShowState {
  filter: FilterValue;
  query: string;
  pins: ReadonlySet<OccurrenceKey>;
}

export interface ShownGroup {
  id: GroupId;
  target?: Keyed<RecordOf<"default_target">>;
  branches: UnitBranch[];
  orphans: OrphanBlock[];
  reported: ReportedBlock[];
  /**
   * § 6.3 item 3: shown unit rows and reported rows, and the group's badge
   * when above 0. It is 0, so no badge, for the default target and for a
   * kind group whose shown rows are only orphan drop-ins (§ 2 item 9).
   */
  count: number;
  /** § 6.3 item 4: `null` unless the filter is "All" and N > 0. */
  followUp: number | null;
}

/** Joins a row's search fields; a newline keeps a match inside one field. */
const SEARCH_FIELD_SEPARATOR = "\n";

function searchText(fields: (string | null | undefined)[]): string {
  return fields
    .filter((f): f is string => typeof f === "string")
    .join(SEARCH_FIELD_SEPARATOR)
    .toLowerCase();
}

/** A note's warnings: a unit with a box has one at most, a reported row any number. */
export function noteWarnings(note: DeclinedView | FindingNoteView): DeclinedWarning[] {
  if ("renders" in note) return note.warning ? [note.warning] : [];
  return note.warnings ?? [];
}

/** What a row's note shows: its sentence, its warnings, then each command. */
function noteFields(note: DeclinedView | FindingNoteView | null | undefined): string[] {
  if (!note) return [];
  return [catalogSentence(note.reason), ...noteWarnings(note).map(catalogSentence), ...note.commands];
}

/** A unit row's fields of § 6.12, without its drop-ins' paths. */
function unitStateFields(row: ServiceDecisionDto): (string | null | undefined)[] {
  return [
    row.unit,
    row.kind,
    row.owning_package ?? row.fragment,
    row.current_state,
    row.default_state,
    row.instance_of,
    ...noteFields(row.declined),
    outcomeLabel(row)?.text,
    // The words a locked row's badge shows (§ 6.12: the words it shows).
    lockLabelOf(row.disposition),
    ...advisorySentences(shownAdvisories(row)),
  ];
}

function isBranch(value: UnitBranch | Keyed): value is UnitBranch {
  return "head" in value;
}

/**
 * One record's search fields (§ 6.12), the one list per row kind both
 * search texts are built from: the fields that identify the row and the
 * words it shows.
 */
function recordFields(record: UnitRecord): (string | null | undefined)[] {
  switch (record.kind) {
    case "unit_state":
      return unitStateFields(record.data);
    case "default_target":
      return [
        record.data.target,
        outcomeLabel(record.data)?.text,
        ...noteFields(record.data.declined),
      ];
    case "dropin":
      return [record.data.path, record.data.unit];
    case "manual_link":
      return [
        record.data.unit,
        record.data.parent,
        record.data.relation,
        RELATION_LABELS[record.data.relation],
        linkLabel(record.data),
        ...(record.data.not_applied ?? []),
        ...noteFields(record.data.note),
      ];
    case "undetermined_install":
      return [
        record.data.unit,
        INSTALL_FILES_PHRASE,
        ...record.data.install_files,
        undeterminedLabel(record.data),
        ...(record.data.not_applied ?? []),
        ...noteFields(record.data.note),
      ];
    case "mount_finding":
      return [
        record.data.unit,
        record.data.kind,
        record.data.mount_point,
        reportedRowLabels(record).cause,
        ...noteFields(record.data.note),
      ];
  }
}

/** The words global search adds to the default target's text (§ 6.12 table). */
const DEFAULT_TARGET_SEARCH_WORDS = "default target";

/**
 * Section search text (§ 6.12) of a branch or one row, lowercased: the
 * record's fields, and for a unit row its drop-ins' paths.
 */
export function sectionSearchText(branchOrRow: UnitBranch | Keyed): string {
  if (isBranch(branchOrRow)) {
    const { head, dropins } = branchOrRow;
    return searchText([...recordFields(head.record), ...dropins.map((d) => d.record.data.path)]);
  }
  return searchText(recordFields(branchOrRow.record));
}

/**
 * Global search text of one record (§ 6.12's table), lowercased: the
 * record's fields, and for the default target the words `default target`.
 */
export function globalSearchText(record: UnitRecord): string {
  const extra = record.kind === "default_target" ? [DEFAULT_TARGET_SEARCH_WORDS] : [];
  return searchText([...recordFields(record), ...extra]);
}

/**
 * A global search entry's title: the row's identity, in words its own
 * search text holds, so matching the title never finds what its text
 * would not, and the entries a unit name shares are told apart.
 */
function globalSearchTitle(record: UnitRecord): string {
  switch (record.kind) {
    case "unit_state":
      return record.data.unit;
    case "default_target":
      return `${record.data.target} (default target)`;
    case "dropin":
      return record.data.path;
    case "manual_link":
      return `${record.data.unit} (${record.data.relation} ${record.data.parent})`;
    case "undetermined_install":
      return `${record.data.unit} (install settings)`;
    case "mount_finding":
      return `${record.data.unit} (${record.data.mount_point ?? record.data.kind})`;
  }
}

/** One single-host global search entry for a units row (§ 6.12). */
export interface UnitSearchEntry {
  /** The row key (§ 6.11): never an occurrence key. */
  itemId: RowKey;
  title: string;
  /** `globalSearchText`, carried on the entry. */
  searchText: string;
}

/**
 * Every record of the six unit fields as a global search entry, one per
 * record, a true duplicate included (§ 6.12): the default target, unit
 * rows, drop-ins, then the reported rows.
 */
export function unitSearchEntries(fields: UnitFields): UnitSearchEntry[] {
  const keyed = keyFields(fields);
  const rows: Keyed[] = [
    ...(keyed.defaultTarget ? [keyed.defaultTarget] : []),
    ...keyed.unitStates,
    ...keyed.dropins,
    ...keyed.mountFindings,
    ...keyed.manualLinks,
    ...keyed.undeterminedInstalls,
  ];
  return rows.map(({ record, rowKey: key }) => ({
    itemId: key,
    title: globalSearchTitle(record),
    searchText: globalSearchText(record),
  }));
}

/**
 * One unit of visibility: a unit row with its drop-ins, the default
 * target, one orphan drop-in, or one reported row. `outcome` is `null` for
 * an orphan, which only "All" shows.
 */
interface VisibilityBranch {
  groupId: GroupId;
  head: OccurrenceKey;
  outcome: Outcome | null;
  text: string;
  /** The branch's rows in section order, head first. */
  rows: Keyed[];
}

/** A group's branches in section order: target, unit branches, orphans, reported. */
function visibilityBranches(group: UnitGroupModel): VisibilityBranch[] {
  const out: VisibilityBranch[] = [];
  const single = (row: Keyed, outcome: Outcome | null) =>
    out.push({ groupId: group.id, head: row.occurrenceKey, outcome, text: sectionSearchText(row), rows: [row] });
  if (group.target) single(group.target, outcomeOf(group.target.record));
  for (const branch of group.branches) {
    out.push({
      groupId: group.id,
      head: branch.head.occurrenceKey,
      outcome: outcomeOf(branch.head.record),
      text: sectionSearchText(branch),
      rows: [branch.head, ...branch.dropins],
    });
  }
  for (const block of group.orphans) for (const dropin of block.dropins) single(dropin, null);
  for (const block of group.reported) for (const row of block.rows) single(row, outcomeOf(row.record));
  return out;
}

/** A blank query searches nothing, as in the other sections. */
function queryActive(query: string): boolean {
  return query.trim() !== "";
}

function failsQuery(branch: VisibilityBranch, query: string): boolean {
  if (!queryActive(query)) return false;
  return !branch.text.includes(query.toLowerCase());
}

function failsFilter(branch: VisibilityBranch, filter: FilterValue): boolean {
  if (filter === "all") return false;
  return branch.outcome !== filter;
}

function isShown(branch: VisibilityBranch, state: ShowState): boolean {
  if (state.pins.has(branch.head)) return true;
  return !failsFilter(branch, state.filter) && !failsQuery(branch, state.query);
}

/**
 * The groups drawn under the filter, the query and the pins, each holding
 * only its shown rows, in place (§ 6.2, § 6.4). Undrawn groups are omitted.
 */
export function showGroups(groups: UnitGroupModel[], state: ShowState): ShownGroup[] {
  const out: ShownGroup[] = [];
  for (const group of groups) {
    const shown = new Set(
      visibilityBranches(group)
        .filter((b) => isShown(b, state))
        .map((b) => b.head),
    );
    const target = group.target && shown.has(group.target.occurrenceKey) ? group.target : undefined;
    const branches = group.branches.filter((b) => shown.has(b.head.occurrenceKey));
    const orphans = group.orphans
      .map((block) => ({ unit: block.unit, dropins: block.dropins.filter((d) => shown.has(d.occurrenceKey)) }))
      .filter((block) => block.dropins.length > 0);
    const reported = group.reported
      .map((block) => ({ unit: block.unit, rows: block.rows.filter((r) => shown.has(r.occurrenceKey)) }))
      .filter((block) => block.rows.length > 0);
    if (!target && branches.length === 0 && orphans.length === 0 && reported.length === 0) continue;
    out.push({
      id: group.id,
      ...(target ? { target } : {}),
      branches,
      orphans,
      reported,
      count: branches.length + reported.reduce((n, block) => n + block.rows.length, 0),
      followUp: state.filter === "all" && group.followUpTotal > 0 ? group.followUpTotal : null,
    });
  }
  return out;
}

/**
 * The rows shown (§ 6.12 `resultCount`): unit rows, the target, orphan
 * drop-ins and reported rows; nested drop-ins are not counted. Also the
 * live region's n after a filter change (§ 6.4 Announcement: "the number
 * of rows now shown").
 */
export function shownRowCount(shown: ShownGroup[]): number {
  let n = 0;
  for (const group of shown) {
    if (group.target) n += 1;
    n += group.branches.length;
    for (const block of group.orphans) n += block.dropins.length;
    for (const block of group.reported) n += block.rows.length;
  }
  return n;
}

/** § 6.4 When it is drawn: only while a row needs follow-up or is excluded. */
export function filterBarDrawn(counts: OutcomeCounts): boolean {
  return counts.needs_follow_up + counts.excluded > 0;
}

/** The pin a toggle makes: a nested drop-in pins its parent's branch (§ 6.4). */
export function branchHeadOf(groups: UnitGroupModel[], toggled: OccurrenceKey): OccurrenceKey {
  for (const group of groups) {
    for (const branch of group.branches) {
      if (branch.dropins.some((d) => d.occurrenceKey === toggled)) return branch.head.occurrenceKey;
    }
  }
  return toggled;
}

/**
 * The pins a new view keeps (§ 6.4): a pin whose occurrence key the view
 * no longer holds is dropped. Returns `pins` itself when none is dropped.
 */
export function pinsInView(pins: ReadonlySet<OccurrenceKey>, keyed: KeyedFields): ReadonlySet<OccurrenceKey> {
  const present = new Set<OccurrenceKey>(
    [
      ...keyed.unitStates,
      ...keyed.dropins,
      ...(keyed.defaultTarget ? [keyed.defaultTarget] : []),
      ...keyed.mountFindings,
      ...keyed.manualLinks,
      ...keyed.undeterminedInstalls,
    ].map((k) => k.occurrenceKey),
  );
  const kept = [...pins].filter((pin) => present.has(pin));
  return kept.length === pins.size ? pins : new Set(kept);
}

export interface RowLocation {
  groupId: GroupId;
  branchHead: OccurrenceKey;
  occurrenceKey: OccurrenceKey;
}

/** The first row in section order carrying the row key (§ 6.11's reveal lookup). */
export function locateRow(groups: UnitGroupModel[], key: RowKey): RowLocation | null {
  for (const group of groups) {
    for (const branch of visibilityBranches(group)) {
      const row = branch.rows.find((r) => r.rowKey === key);
      if (row) return { groupId: group.id, branchHead: branch.head, occurrenceKey: row.occurrenceKey };
    }
  }
  return null;
}

function branchAt(groups: UnitGroupModel[], loc: RowLocation): VisibilityBranch | undefined {
  const group = groups.find((g) => g.id === loc.groupId);
  return group ? visibilityBranches(group).find((b) => b.head === loc.branchHead) : undefined;
}

/** Reveal step 1 (§ 6.11): the query hides the row's branch, and it is not pinned. */
export function hiddenByQuery(groups: UnitGroupModel[], loc: RowLocation, state: ShowState): boolean {
  const branch = branchAt(groups, loc);
  if (!branch || state.pins.has(branch.head)) return false;
  return failsQuery(branch, state.query);
}

/** Reveal step 2 (§ 6.11): the filter hides the row's branch, and it is not pinned. */
export function hiddenByFilter(groups: UnitGroupModel[], loc: RowLocation, state: ShowState): boolean {
  const branch = branchAt(groups, loc);
  if (!branch || state.pins.has(branch.head)) return false;
  return failsFilter(branch, state.filter);
}

export interface RevealInput extends ShowState {
  collapsed: Readonly<Record<GroupId, boolean>>;
}

/** What a reveal changes, decided in one place (§ 6.11 The reveal). */
export interface RevealPlan {
  /** Step 1: the query hides the row's branch; the owner of the text clears it. */
  clearQuery: boolean;
  /** Step 2: the filter hides it, once step 1 is applied; the filter becomes "All". */
  filterToAll: boolean;
  /** Step 3: the row's group, when it is collapsed. */
  openGroup: GroupId | null;
  /** Step 1 or step 2 changes the query or the filter, which clears every pin (§ 6.4). */
  clearPins: boolean;
}

/**
 * The reveal of the row a row key names: steps 1 to 3 evaluated in order,
 * each against the state the step before leaves. `null` when no row
 * carries the key.
 */
export function revealPlan(groups: UnitGroupModel[], key: RowKey, input: RevealInput): RevealPlan | null {
  const loc = locateRow(groups, key);
  if (!loc) return null;
  let state: ShowState = input;
  const clearQuery = hiddenByQuery(groups, loc, state);
  if (clearQuery) state = { ...state, query: "", pins: new Set() };
  const filterToAll = hiddenByFilter(groups, loc, state);
  return {
    clearQuery,
    filterToAll,
    openGroup: input.collapsed[loc.groupId] ? loc.groupId : null,
    clearPins: clearQuery || filterToAll,
  };
}

/** § 6.9 rows 4 and 5: what shows under the bar when no row is shown. */
export type EmptyNotice = "search" | "filter";

/** § 6.9 rows 1 and 2: the sentence for a host with no row but, at most, the default target. */
export type QuietHost = "with_target" | "without_target";

/** § 7 strings 12 and 13, by quiet host (§ 6.9 rows 1 and 2). */
export const QUIET_HOST_SENTENCES: Record<QuietHost, string> = {
  with_target: "No other unit differs from its preset, and no drop-in was found.",
  without_target: "No unit differs from its preset, and no drop-in was found.",
};

export interface EmptyStates {
  notice: EmptyNotice | null;
  quietHost: QuietHost | null;
}

/** No unit row, drop-in or reported row: only the default target, if any, is left. */
function noRowButTarget(keyed: KeyedFields): boolean {
  return (
    keyed.unitStates.length === 0 &&
    keyed.dropins.length === 0 &&
    keyed.mountFindings.length === 0 &&
    keyed.manualLinks.length === 0 &&
    keyed.undeterminedInstalls.length === 0
  );
}

/**
 * The section's empty states (§ 6.9), decided in one place. Row 1 or 2:
 * the quiet-host sentence, from the view alone, so it still shows when a
 * value hides the target. Row 3 is `groupUnits` leaving a kind with no row
 * out. Rows 4 and 5, when nothing is shown: section search's empty state
 * when a query is active, which takes precedence over the filter's (row
 * 4), shown when a value other than "All" shows no row.
 */
export function emptyStateFor(
  keyed: KeyedFields,
  filter: FilterValue,
  query: string,
  shown: ShownGroup[],
): EmptyStates {
  let notice: EmptyNotice | null = null;
  if (shown.length === 0) {
    if (queryActive(query)) notice = "search";
    else if (filter !== "all") notice = "filter";
  }
  let quietHost: QuietHost | null = null;
  if (noRowButTarget(keyed)) quietHost = keyed.defaultTarget ? "with_target" : "without_target";
  return { notice, quietHost };
}

/** One value of the outcome filter bar as drawn (§ 6.4). */
export interface FilterBarItem {
  value: FilterValue;
  label: string;
  count: number;
  selected: boolean;
  /** A value with count 0 is disabled, except the selected one. */
  disabled: boolean;
}

export interface FilterBarPresentation {
  /** The values in the bar's order. */
  items: FilterBarItem[];
  /** The hint line under the bar, shown while a row needs follow-up. */
  hint: boolean;
}

/** What the outcome filter bar draws for these counts and this value (§ 6.4). */
export function filterBarPresentation(counts: OutcomeCounts, selected: FilterValue): FilterBarPresentation {
  return {
    items: FILTER_VALUES.map((value) => ({
      value,
      label: FILTER_LABELS[value],
      count: counts[value],
      selected: value === selected,
      disabled: counts[value] === 0 && value !== selected,
    })),
    hint: counts.needs_follow_up > 0,
  };
}

/**
 * The shown rows in section order, skipping collapsed groups (§ 6.13): in
 * each group the target, each unit row followed by its drop-ins, the
 * orphan drop-ins, then the reported rows. One stop per record, so the two
 * occurrences of a true duplicate are two. The tab stop, the movement keys
 * and ArrowDown from the search box all read this order.
 */
export function shownRowOrder(
  shown: ShownGroup[],
  collapsed: Readonly<Record<GroupId, boolean>>,
): OccurrenceKey[] {
  const order: OccurrenceKey[] = [];
  for (const group of shown) {
    if (collapsed[group.id]) continue;
    if (group.target) order.push(group.target.occurrenceKey);
    for (const branch of group.branches) {
      order.push(branch.head.occurrenceKey, ...branch.dropins.map((d) => d.occurrenceKey));
    }
    for (const block of group.orphans) order.push(...block.dropins.map((d) => d.occurrenceKey));
    for (const block of group.reported) order.push(...block.rows.map((r) => r.occurrenceKey));
  }
  return order;
}

/**
 * The row holding the section's one tab stop (§ 6.13): the row that holds
 * it while that row is shown, else the first shown row; `null` when no row
 * is shown.
 */
export function rovingTabStop(order: readonly OccurrenceKey[], held: OccurrenceKey | null): OccurrenceKey | null {
  if (held !== null && order.includes(held)) return held;
  return order[0] ?? null;
}

/** What removed the control that held focus (§ 6.9 rows 4 and 5, § 6.13). */
export type FocusLoss =
  /** "Clear filter", in section search's empty state, removed itself. */
  | "clear_query"
  /** "Show all", in the filter's empty state, removed itself. */
  | "show_all"
  /** A view, or a change of what is shown, removed the focused row or the bar. */
  | "row_or_bar";

/** Where focus goes after a removal. */
export type FocusTarget =
  | { kind: "search" }
  | { kind: "filter_all" }
  | { kind: "row"; key: OccurrenceKey }
  | { kind: "group_header"; groupId: GroupId };

/** A removal, and the section as it is drawn after it. */
export interface FocusRemoval {
  loss: FocusLoss;
  /** Focus was inside what was removed; when it was not, it stays where it is. */
  focusInside: boolean;
  barDrawn: boolean;
  /** `shownRowOrder` after the removal. */
  order: readonly OccurrenceKey[];
  /** `rovingTabStop` after the removal. */
  tabStop: OccurrenceKey | null;
  /** The groups drawn after the removal. */
  shown: readonly ShownGroup[];
}

function firstGroupHeader(shown: readonly ShownGroup[]): FocusTarget | null {
  return shown.length > 0 ? { kind: "group_header", groupId: shown[0].id } : null;
}

/**
 * Where focus goes when the control holding it is removed, so it never
 * falls to the page (§ 6.13): "Clear filter" to the section search box;
 * "Show all" to the bar's "All" button, or with no bar the first shown
 * row; a removed row or bar to the row holding the tab stop. With no row
 * to go to, the first group header; with none, `null`. `null` too when
 * focus was elsewhere: it is left where it is.
 */
export function focusAfterRemoval(removal: FocusRemoval): FocusTarget | null {
  if (!removal.focusInside) return null;
  switch (removal.loss) {
    case "clear_query":
      return { kind: "search" };
    case "show_all":
      if (removal.barDrawn) return { kind: "filter_all" };
      return removal.order.length > 0 ? { kind: "row", key: removal.order[0] } : firstGroupHeader(removal.shown);
    case "row_or_bar":
      return removal.tabStop !== null ? { kind: "row", key: removal.tabStop } : firstGroupHeader(removal.shown);
  }
}

/** The modifier keys of a key press, as a keyboard event carries them. */
export interface KeyModifiers {
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
}

/**
 * Whether a row key press is left alone (§ 6.13): with Ctrl, Cmd or Alt
 * held it belongs to the browser or the app (Ctrl+K opens global search),
 * so no row moves or toggles. Shift is no such modifier: `G` needs it.
 */
export function rowKeyIgnored(e: KeyModifiers): boolean {
  return e.ctrlKey || e.metaKey || e.altKey;
}

/** § 6.13 row movement, `DecisionList`'s keys: a step of one, or an end. */
const ROW_MOVES: Record<string, "next" | "previous" | "first" | "last"> = {
  ArrowDown: "next",
  j: "next",
  ArrowUp: "previous",
  k: "previous",
  g: "first",
  G: "last",
};

/**
 * The row a movement key on the row `from` goes to (§ 6.13), wrapping at
 * either end as `DecisionList` does. `null` for any other key, or with no
 * row shown.
 */
export function rowMoveTarget(
  order: readonly OccurrenceKey[],
  from: OccurrenceKey,
  key: string,
): OccurrenceKey | null {
  if (!Object.prototype.hasOwnProperty.call(ROW_MOVES, key) || order.length === 0) return null;
  const at = order.indexOf(from);
  const n = order.length;
  switch (ROW_MOVES[key]) {
    case "next":
      return order[(at + 1) % n];
    case "previous":
      return order[at < 0 ? n - 1 : (at - 1 + n) % n];
    case "first":
      return order[0];
    case "last":
      return order[n - 1];
  }
}

/** § 7 strings 19 to 22, by filter value: [one row, n rows]. */
const LIVE_REGION_TEMPLATES: Record<FilterValue, [string, (n: number) => string]> = {
  all: ["Showing all 1 row.", (n) => `Showing all ${n} rows.`],
  needs_follow_up: ["Showing 1 row that is not carried.", (n) => `Showing ${n} rows that are not carried.`],
  carried: ["Showing 1 carried row.", (n) => `Showing ${n} carried rows.`],
  excluded: ["Showing 1 excluded row.", (n) => `Showing ${n} excluded rows.`],
};

/** The live region's text after a filter change (§ 6.4). */
export function liveRegionText(filter: FilterValue, n: number): string {
  const [one, many] = LIVE_REGION_TEMPLATES[filter];
  return n === 1 ? one : many(n);
}
