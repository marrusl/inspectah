// TypeScript types mirroring inspectah Rust DTOs.
// Source of truth: inspectah-refine/src/types.rs, inspectah-core/src/types/,
// inspectah-web/src/handlers.rs

import type { ExportWarning } from "./exportWarnings";
import { catalogSentence, isCatalogKey } from "../catalog/catalog";

// --- Finding disposition (inspectah-core/src/types/finding.rs) ---

/** Rust: AdvisoryType — #[serde(rename_all = "snake_case")] */
export type AdvisoryType =
  | "cross_tree_symlink"
  | "modernization"
  | "content_not_captured"
  | "user_unit_enablement";

/** Rust: ReportAdvisory. The advisory an informational row carries. */
export interface ReportAdvisory {
  advisory_type: AdvisoryType;
  rationale: string;
}

/**
 * Rust: DefaultReason and LockReason, each `#[serde(tag = "kind")]`. A wire
 * key plus typed fields; the sentence for a key is the catalog's, never
 * the wire's. A machine-state reason (`machine_state`,
 * `machine_state_varies`) and the `machine_identity` lock carry `member`.
 */
export interface DispositionReason {
  kind: string;
  member?: CarriableMember;
  [field: string]: unknown;
}

/**
 * Rust: Disposition — #[serde(tag = "kind", rename_all = "snake_case")]
 *
 * Three dispositions, not a boolean. Only `decided` carries an `include`
 * key, so reading `include` off the others yields `undefined`, which is
 * why this is a discriminated union and not
 * `{ kind: string; include?: boolean }`. Use the helpers in
 * `api/disposition.ts` rather than reading fields directly.
 */
export type Disposition =
  /**
   * A decision is offered. `reason` says why the default is what it is,
   * and is kept when an operator edits the row; `edited` says an operator
   * action set `include`. A machine-state row is decided with a
   * `machine_state` reason, and is never in `config_files`: the view lists
   * these rows in `machine_state`.
   */
  | { kind: "decided"; include: boolean; reason?: DispositionReason; edited: boolean }
  /** On the host, never shipped. No decision is offered. */
  | { kind: "locked"; reason: DispositionReason }
  /** No decision is offered on this row. */
  | { kind: "informational"; advisory?: ReportAdvisory };

/**
 * Rust: CarryAdvisory, tagged on `key` (snake_case) with its typed
 * fields. A warning about a row that has a decision; the label and the
 * sentence are the catalog's (`catalogSentence`).
 */
export interface CarryAdvisory {
  key: string;
  [field: string]: unknown;
}

// --- Machine-state class (inspectah-core/src/types/machine_state.rs) ---

/** Rust: CarriableMember, snake_case. A member whose content may be held. */
export type CarriableMember =
  | "hostname"
  | "syspurpose"
  | "nvme_host_id"
  | "iscsi_initiator_name"
  | "ipa_default_conf"
  | "salt_minion_id"
  | "authselect_switchable"
  | "grub_tuned";

/**
 * Rust: MachineStateMember, a flat snake_case string whichever enum holds
 * it. Display only: the UI never derives a row's treatment or text
 * from it.
 */
export type MachineStateMember =
  | "machine_id"
  | "insights_state"
  | "rhsm_consumer"
  | "rhsm_entitlement"
  | "lvm_system_devices"
  | "kerberos_keytab"
  | "ssh_host_key"
  | "ssh_host_certificate"
  | "private_key_file"
  | "config_agent_key"
  | "pkcs12_archive"
  | "java_keystore"
  | CarriableMember;

/** Rust: MachineStateReason. */
export type MachineStateReason = "host_identity" | "host_credential" | "generated";

/** Rust: OverrideLevel. How refine offers to carry the row anyway. */
export type OverrideLevel = "never" | "warn" | "plain" | "locked";

/** Rust: ProvisioningStep. `command` beside it holds the display text. */
export type ProvisioningStep =
  | "realm_join"
  | "subscription_register"
  | "insights_register"
  | "resign_ssh_host_certs"
  | "deliver_private_key"
  | "supply_pkcs12_archive"
  | "supply_java_keystore"
  | "rebootstrap_config_agent"
  | "regenerate_nvme_host_id";

/** Rust: RecreatedBy. */
export type RecreatedBy =
  | "first_boot"
  | "provisioning"
  | "carried_setting"
  | "firmware_uuid";

/** Rust: ProvisioningNoticeDto, tagged on `kind`. */
export type ProvisioningNoticeDto =
  | { kind: "owed"; step: ProvisioningStep; command: string }
  | { kind: "automatic"; by: RecreatedBy }
  | { kind: "none" };

/**
 * One machine-state row (Rust: `MachineStateRowDto`). The control comes
 * from `override`, the notice line from `notice`, the metadata line from
 * `content_captured`, `mode` and `size`.
 */
export interface MachineStateRowDto {
  path: string;
  member: MachineStateMember;
  reason: MachineStateReason;
  /**
   * Whether the member names the machine (spec § 6.9): one host's copy
   * stands for that host alone. False for a member that is not carriable.
   */
  names_machine: boolean;
  override: OverrideLevel;
  /**
   * The row's decision, on a row that holds content. Absent on a withheld
   * row, whose `override` is `never`.
   */
  disposition?: Disposition;
  /** The row's carry advisories; absent on a withheld row. */
  advisories?: CarryAdvisory[];
  /** False for every withheld row. */
  content_captured: boolean;
  /** Permission bits as four octal digits ("0600"), withheld rows only. */
  mode: string | null;
  /** Withheld rows only. */
  size: number | null;
  notice: ProvisioningNoticeDto;
  /** The `SetInclude` target. Present exactly when `override` is `plain` or `warn`. */
  item_id?: ItemIdConfig;
  /**
   * On a fleet row whose hosts hold more than one version of the file
   * (`machine_state_varies`), each version with its hosts.
   */
  variants?: AggregateVariants;
  /**
   * On a fleet `Locked { machine_identity }` row only: each value its
   * hosts hold, with those hosts, shown read-only (spec § 9.2).
   */
  values?: MachineStateValue[];
  /**
   * On a fleet row that holds content: the hosts that hold the file.
   * Presence, so a host whose copy could not be read is here too.
   */
  hosts?: string[];
  /** On a fleet row that holds content: the hosts whose copy was not read. */
  unread_hosts?: string[];
  /** On a fleet row that holds content: the hosts that never held the file. */
  absent_hosts?: string[];
  /** On a fleet row that holds content: the prevalence contract (spec § 9.2). */
  prevalence?: AggregateItemPrevalence;
}

/** One value a fleet's hosts hold for a locked machine-identity file. */
export interface MachineStateValue {
  hosts: string[];
  content: string;
}

/** One owed provisioning step and the paths it covers (Rust: `ProvisioningStepDto`). */
export interface ProvisioningStepDto {
  step: ProvisioningStep;
  command: string;
  paths: string[];
}

// --- Package types (inspectah-core/src/types/rpm.rs) ---

/** Rust: #[serde(rename_all = "snake_case")] */
export type PackageState =
  "added" | "base_image_only" | "modified" | "local_install" | "no_repo";

export interface AggregatePrevalence {
  count: number;
  total: number;
  hosts: string[];
}

export interface PackageEntry {
  name: string;
  epoch: string;
  version: string;
  release: string;
  arch: string;
  state: PackageState;
  disposition: Disposition;
  acknowledged?: boolean;
  source_repo: string;
  aggregate: AggregatePrevalence | null;
  /** Triage annotation for repo-less packages (from Plan 2 backend). */
  repoless_annotation?: string;
  /** True if cached RPM was found in /var/cache/dnf/ (from Plan 2 backend). */
  repoless_cached?: boolean;
  /**
   * True if the refine session staged an upload for this package. The
   * server sets `repoless_cached` for an upload too; this is what tells
   * the two apart. A matched upload settles `unknown_provenance` while
   * its staged file still matches: the server then sends `disposition`
   * without that reason, at `plain`.
   */
  uploaded?: boolean;
  /** Version of the uploaded RPM when it differs from the installed version. */
  uploaded_version?: string;
}

// --- Config types (inspectah-core/src/types/config.rs) ---

/** Rust: #[serde(rename_all = "snake_case")] */
export type ConfigFileKind =
  "rpm_owned_default" | "rpm_owned_modified" | "unowned" | "orphaned";

/** Rust: #[serde(rename_all = "snake_case")] */
export type ConfigCategory =
  | "tmpfiles"
  | "environment"
  | "audit"
  | "library_path"
  | "journal"
  | "logrotate"
  | "automount"
  | "sysctl"
  | "crypto_policy"
  | "identity"
  | "limits"
  | "other";

/**
 * Rust: ConfigShadow — #[serde(rename_all = "snake_case")]
 * Which other section's decision carries this file's content.
 */
export type ConfigShadow = "units" | "repositories";

export interface ConfigFileEntry {
  path: string;
  kind: ConfigFileKind;
  category: ConfigCategory;
  content: string;
  rpm_va_flags: string | null;
  package: string | null;
  diff_against_rpm: string | null;
  disposition: Disposition;
  aggregate: AggregatePrevalence | null;
  /**
   * Set when another section's decision carries this file. `disposition`
   * is `{ kind: "informational" }` whenever this is present, and the key is
   * omitted entirely (not null) when the file owns its own decision.
   */
  shadowed_by?: ConfigShadow;
}

// --- Refine types (inspectah-refine/src/types.rs) ---

export interface PackageTarget {
  name: string;
  arch: string;
}

/** Rust: #[serde(rename_all = "snake_case")] */
export type AttentionLevel = "needs_review" | "informational" | "routine";

// --- Triage types (inspectah-refine/src/types.rs) ---

/** Rust: #[serde(rename_all = "snake_case")] */
export type TriageBucket = "baseline" | "site" | "investigate";

/** Rust: #[serde(rename_all = "snake_case")] */
export type AggregateBucket =
  "investigate" | "divergent" | "partial" | "universal";

export interface Prevalence {
  count: number;
  total: number;
}

export interface AggregateTriage {
  bucket: AggregateBucket;
  prevalence: Prevalence;
}

/**
 * Rust: #[serde(tag = "mode")] with internally-tagged enum.
 * SingleHost(TriageBucket) serializes as {"mode":"single_host","<bucket>":null}
 * Aggregate(AggregateTriage) serializes as {"mode":"aggregate","bucket":"...","prevalence":{...}}
 */
export type Triage =
  | { mode: "single_host"; baseline?: null; site?: null; investigate?: null }
  | ({ mode: "aggregate" } & AggregateTriage);

/**
 * Rust: #[serde(rename_all = "snake_case")]
 * Unit variants serialize as strings; RequiresProjectedPackage has content.
 */
export type TriageAnnotation =
  | "sensitive_path"
  | "first_boot_provisioned"
  | { requires_projected_package: { name: string } };

/**
 * Rust: #[serde(rename_all = "snake_case")]
 * Typed classification reason.
 */
export type TriageReason =
  | "package_baseline_match"
  | "package_user_added"
  | "package_version_changed"
  | "package_local_install"
  | "package_no_repo_source"
  | "package_source_repo_unknown"
  | "package_dnf_unavailable"
  | "package_config_captured"
  | "config_default"
  | "config_baseline_match"
  | "config_modified"
  | "config_unowned"
  | "config_orphaned"
  | "service_baseline_match"
  | "service_non_default_state"
  | "service_unknown_origin"
  | "service_drop_in_present"
  | "quadlet_user_deployed"
  | "quadlet_present_in_base_image"
  | "flatpak_provisioned_on_first_boot"
  | "flatpak_incomplete_provenance"
  | "tuned_baseline_match"
  | "tuned_non_default_profile"
  | "tuned_custom_profile"
  | "tuned_unusual_state"
  | "sensitive_path"
  | "package_platform_plumbing"
  | "package_installer_default"
  | "package_installer_promoted_service"
  | "package_installer_promoted_config"
  | "package_installer_ambiguous"
  | "package_installer_evidence_unavailable"
  | "unresolved_redaction_hint";

export interface TriageTag {
  triage: Triage;
  primary_reason: TriageReason;
  annotations: TriageAnnotation[];
}

export interface RefinedPackage {
  entry: PackageEntry;
  triage: TriageTag;
  /**
   * `entry.disposition`'s level (Rust: `PackageRowDto`): `plain` with no
   * reason while a matched upload settles `unknown_provenance`.
   */
  level: OverrideLevel;
  /** The row's carry advisories. */
  advisories: CarryAdvisory[];
}

export interface RefinedConfig {
  entry: ConfigFileEntry;
  triage: TriageTag;
  /**
   * Present when the export does not write the file this row offers
   * (spec § 11.1). Only `/api/view` sets it.
   */
  withheld?: WithheldView;
  /** The scan's host record at the row's path; absent when none. */
  ownership?: PathRecord;
  /** `entry.disposition`'s level (Rust: `ConfigFileDto`). */
  level: OverrideLevel;
  /** The row's carry advisories. */
  advisories: CarryAdvisory[];
}

// --- Carried-file ownership (crates/core/src/types/ownership.rs) ---
//
// What the scan recorded on the source host at a carried row's path,
// read-only: no op writes it, and it is not what the image will have.

/** Rust: AccountRef, tagged on `kind`. */
export type AccountRef =
  | { kind: "named"; name: string; id: number }
  | { kind: "unnamed"; id: number; host_name?: string };

/** Rust: Ownership, tagged on `state`. `mode` is four octal digits. */
export type Ownership =
  | { state: "recorded"; owner: AccountRef; group: AccountRef; mode: string }
  | { state: "unknown"; reason: string };

/** Rust: ClampReason. */
export type ClampReason = "world_writable_under_etc";

/** Rust: ModeClamp. The image gets `mode`; the host record keeps its own. */
export interface ModeClamp {
  mode: string;
  reason: ClampReason;
}

/** Rust: PathRecord, tagged on `kind`. */
export type PathRecord =
  | { kind: "file"; host: Ownership; clamp?: ModeClamp }
  | { kind: "directory"; host: Ownership; clamp?: ModeClamp }
  | { kind: "symlink" };

export interface BaselineSummary {
  image_ref: string;
  image_digest: string;
  strategy: string;
  baseline_count: number;
  user_added_count: number;
  review_count: number;
}

export interface SectionStats {
  kind: string;
  total: number;
  /** Rows in the image. */
  included: number;
  /** Rows left out of the image, by a default, an edit or a lock. */
  excluded: number;
  /**
   * Rows never a candidate for the image, or that another row decides.
   * The three buckets partition the section:
   * `included + excluded + informational === total`.
   */
  informational: number;
}

export interface RefineStats {
  sections: SectionStats[];
  needs_review_count: number;
  ops_applied: number;
  can_undo: boolean;
  can_redo: boolean;
}

export interface RefinedView {
  packages: RefinedPackage[];
  config_files: RefinedConfig[];
  containerfile_preview: string;
  stats: RefineStats;
  generation: number;
  baseline_summary: BaselineSummary;
}

/**
 * Rust: #[serde(tag = "op", content = "target")]
 * JSON: {"op": "SetInclude", "target": {"item_id": {...}, "include": true}}
 *
 * `acknowledged` (default false) says the operator confirmed an include of
 * a `warn` row. The server refuses, with 422 `warn_unacknowledged`, an op
 * that starts a `warn` row shipping or changes what an included one ships
 * without it. Only a confirmation dialog sets it. A package whose matched
 * upload settles its warning is sent at `plain`, and the server accepts
 * its include unacknowledged; that include holds only while the upload
 * does.
 */
export type RefinementOp =
  | {
      op: "SetInclude";
      target: { item_id: ItemId; include: boolean; acknowledged?: boolean };
    }
  | { op: "UserStrategy"; target: { username: string; strategy: string } }
  | { op: "UserPassword"; target: UserPasswordOp }
  | {
      op: "SelectVariant";
      target: { item_id: ItemId; target: string; acknowledged?: boolean };
    }
  | {
      op: "EditVariant";
      target: {
        item_id: ItemId;
        content: string;
        based_on: string | null;
        acknowledged?: boolean;
      };
    }
  | {
      op: "DiscardVariant";
      target: { item_id: ItemId; variant: string; acknowledged?: boolean };
    }
  // Legacy ops kept for backward compat during migration
  | { op: "ExcludePackage"; target: PackageTarget }
  | { op: "IncludePackage"; target: PackageTarget }
  | { op: "ExcludeConfig"; target: { path: string } }
  | { op: "IncludeConfig"; target: { path: string } }
  | { op: "ExcludeRepo"; target: { section_id: string } }
  | { op: "IncludeRepo"; target: { section_id: string } };

/** Rust: #[serde(tag = "directive")] */
export type ViewDirective = {
  directive: "UngroupGroup";
  group_name: string;
};

/**
 * Rust: #[serde(tag = "kind")]
 * A single timeline entry sent to /api/op — either a refinement op or a view directive.
 */
export type TimelineEntry =
  ({ kind: "Op" } & RefinementOp) | ({ kind: "View" } & ViewDirective);

/**
 * Flat shape returned by /api/ops history (Rust uses #[serde(flatten)]).
 * Each entry carries an `active` flag indicating whether it is ahead of the cursor.
 */
export type AnnotatedTimelineEntry =
  | ({ kind: "Op"; active: boolean } & RefinementOp)
  | ({ kind: "View"; active: boolean } & ViewDirective);

/** Rust: #[serde(tag = "choice")] */
export type UserPasswordOp =
  | { choice: "New"; username: string; hash?: string | null }
  | { choice: "None"; username: string }
  | { choice: "Preserve"; username: string };

export interface ChangesSummary {
  packages_included: PackageTarget[];
  packages_excluded: PackageTarget[];
  configs_included: string[];
  configs_excluded: string[];
  repos_excluded: string[];
  variants_changed: number;
  is_dirty: boolean;
}

/**
 * Rust: #[serde(flatten)] on op field merges RefinementOp fields
 * into the top-level object alongside `active`.
 * JSON: {"op": "ExcludePackage", "target": {"name": "httpd", "arch": "x86_64"}, "active": true}
 */
export interface AnnotatedOp {
  op: string;
  target: unknown;
  active: boolean;
}

// --- Web handler types (inspectah-web/src/handlers.rs) ---

/**
 * The decision a reference row carries (Rust: `ContextDecision`), keyed by
 * the `ItemId` an op names: the disposition and level of the row it
 * governs.
 */
export interface ContextDecision {
  item_id: ItemId;
  disposition: Disposition;
  level: OverrideLevel;
}

export interface ContextItem {
  id: string;
  title: string;
  subtitle: string | null;
  detail: string | null;
  searchable_text: string;
  /** Present when the row is the place its decision is made. */
  decision?: ContextDecision;
  /**
   * On a scheduled timer row only: the unit the timer is (`<name>.timer`).
   * The row has no include flag; the timer's state is its unit row's.
   */
  unit?: string;
  /** With `unit`: whether `unit_states` holds a row for that unit. */
  unit_row?: boolean;
  /**
   * On a cron row only: the file's jobs. Empty for a script directory's
   * file, and for a file whose text the snapshot does not hold.
   */
  jobs?: CronLine[];
  /** On a script in `/etc/cron.hourly` and the like: its period. */
  period?: CronPeriod;
  /**
   * On a cron row with a Configuration Files row: that row's path, which
   * is a config file's or a machine-state row's.
   */
  config_path?: string;
  /** On an at job's row only. */
  at_job?: AtJobDto;
  /**
   * On a firewall zone row only: the scan's host record at the zone's
   * path, or `null` when the scan recorded none. Absent on every other row.
   */
  ownership?: PathRecord | null;
}

/** One job of a cron file (Rust: `crontab::CronLine`). */
export interface CronLine {
  /** Five fields, or a word such as `@daily`. */
  schedule: string;
  /** The user the line names. Absent in a personal crontab. */
  user?: string;
  command: string;
}

/** Rust: `CronPeriod`. */
export type CronPeriod = "hourly" | "daily" | "weekly" | "monthly";

/** An at job as the scan recorded it (Rust: `ContextAtJob`). */
export interface AtJobDto {
  /** The user who queued it, or empty when the scan recorded none. */
  user: string;
  /** The command, or empty when the scan recorded none. */
  command: string;
  outcome: AtJobOutcome;
}

/**
 * What the image does with an at job. A catalog key: `catalogLabel`
 * and `catalogSentence` render it, here and for the two outcomes below.
 */
export type AtJobOutcome =
  | { kind: "at_job_not_carried" }
  | { kind: "at_job_command_not_recorded" };

/** Why the export cannot carry a personal crontab. */
export type CrontabNotCarriedReason =
  | { kind: "unreadable" }
  | { kind: "not_accepted" }
  | { kind: "name_refused"; user: string }
  | { kind: "hosts_differ"; user: string };

/** What the image does with a cron file or a personal crontab. */
export type CronFileOutcome =
  | { kind: "cron_file_left_out"; package_owned: boolean }
  | { kind: "cron_file_not_collected" }
  | { kind: "crontab_not_carried"; reason: CrontabNotCarriedReason }
  | { kind: "crontab_switched_off" }
  | { kind: "cron_not_installed" }
  | { kind: "cron_service_not_enabled" }
  | { kind: "cron_file_copied" }
  | { kind: "crontab_copied"; user: string }
  | { kind: "crontab_user_not_local"; user: string };

/** What the image does with a timer from `/etc/systemd/system`. */
export type LocalTimerOutcome =
  | { kind: "local_timer_left_out"; replaces_packaged: boolean }
  | { kind: "local_timer_unit_excluded" }
  | { kind: "local_timer_enable_declined" }
  | { kind: "local_timer_not_enabled_on_host" }
  | { kind: "local_timer_enabled" };

/**
 * A user a cron file's jobs run as, created when the machine is
 * provisioned. Its sentence is `cron_user_provisioned`, or
 * `cron_user_provisioned_with_reboot_job` with `has_reboot_job`.
 */
export interface ProvisionedCronUser {
  name: string;
  has_reboot_job: boolean;
}

/** One row of the Local timers group (Rust: `LocalTimerView`). */
export interface LocalTimerView {
  /** The timer's Scheduled Tasks row id. */
  id: string;
  outcome: LocalTimerOutcome;
  /**
   * The row that decides the timer's file: its drop-in row in Systemd
   * units when the file replaces a package's timer, its Configuration
   * Files row otherwise. Absent when it has neither.
   */
  file_row?: ItemIdDropIn | ItemIdConfig;
}

export interface ContextSubsection {
  id: string;
  /**
   * Absent when the group's name is a key the UI catalog resolves from
   * `<section id>.<id>` (`catalog/sectionText.ts`).
   */
  display_name?: string;
  items: ContextItem[];
}

export interface ReferenceSection {
  id: string;
  /**
   * Absent when the section's name is a key the UI catalog resolves from
   * `id` (`catalog/sectionText.ts`).
   */
  display_name?: string;
  items: ContextItem[];
  subsections?: ContextSubsection[];
  empty_reason?: string;
  /** True when the network section has ifcfg-format connections. */
  has_ifcfg?: boolean;
  /** Deprecation note text when ifcfg connections are present. */
  ifcfg_note?: string;
}

/** Rust: #[serde(rename_all = "snake_case")] */
export type RepoProvenance =
  | "verified"
  | "incomplete"
  | "disabled"
  | "stale"
  | "unknown";

/** Rust: #[serde(rename_all = "snake_case")] */
/** `none`: an empty or `@commandline` repo id, a repo with no identity. */
export type RepoTier = "distro" | "official_optional" | "third_party" | "none";

export interface RepoSourceEntry {
  repo: string;
  host_count: number;
}

export interface VersionChangeEntry {
  name: string;
  arch: string;
  host_version: string;
  base_version: string;
  host_epoch: string;
  base_epoch: string;
  direction: "upgrade" | "downgrade";
}

export interface RepoGroupInfo {
  section_id: string;
  provenance: RepoProvenance;
  is_distro: boolean;
  tier: RepoTier;
  package_count: number;
  /** The listed packages the switch decides: actionable and not locked. */
  listed_count: number;
  /** Of those, the ones currently included. */
  listed_included: number;
  /** The dependencies from this repo the list leaves out, which dnf
   *  installs with what needs them. */
  dependency_count: number;
  /** What the switch decides; `none` renders no switch. */
  control: RepoControl;
  /**
   * The repo's decision: no repo op excluded it, or the last one included
   * it. Says nothing about what its files do; the carriage counts do.
   */
  kept: boolean;
  /** The carriable files and keys this repo owns. */
  carriage_count: number;
  /** Of those, how many the export currently carries. */
  carriage_included: number;
  /**
   * The destination of every file and key this repo owns, carriable or
   * not, sorted; each is the `destination` of one `repo_owned` entry.
   */
  owns: string[];
}

/**
 * Rust: RepoControl, snake_case. `full` cascades to the repo's packages and
 * moves its files and keys; `carriage_only` moves only its files and keys;
 * `none` has no switch.
 */
export type RepoControl = "full" | "carriage_only" | "none";

/** Rust: RepoOwnedKind, snake_case. */
export type RepoOwnedKind = "repo_file" | "gpg_key";

/** Rust: KeyRejection, snake_case. */
export type KeyRejection = "not_pgp" | "private_key_material";

/** Rust: RepoOwner. One section that owns a repo file or key. */
export interface RepoOwner {
  section_id: string;
  /** The owner's row control; `none` when it has no row or no switch. */
  control: RepoControl;
  kept: boolean;
}

/** Rust: RepoKeeper. A section keeping an entry for an excluded owner. */
export interface RepoKeeper {
  section_id: string;
  /** Set when the keeper is host-disabled and keeps the entry for this
   *  included package's `--enablerepo` install. */
  enablerepo_package?: string;
}

/** Rust: NoOwnerCause, tagged on `kind`. */
export type NoOwnerCause =
  | { kind: "redacted"; repo_files: string[] }
  | { kind: "fleet"; hosts: string[]; redacted_repo_files: string[] };

/** Rust: RepoOwnedExport, tagged on `state`: what the export does with it. */
export type RepoOwnedExport =
  | { state: "ships"; kept_by: RepoKeeper[] }
  | { state: "not_shipped" }
  | { state: "base_image"; package: string }
  | { state: "default_repo_file" }
  | { state: "rejected"; reason: KeyRejection }
  | { state: "no_owner"; cause: NoOwnerCause }
  | { state: "withheld"; reason: string };

/**
 * Rust: RepoOwnedEntry. One destination of `rpm.repo_files` or
 * `rpm.gpg_keys`. A config row with `shadowed_by: "repositories"` joins
 * the entry whose `recorded_paths` holds its own `path`.
 */
export interface RepoOwnedEntry {
  destination: string;
  recorded_paths: string[];
  kind: RepoOwnedKind;
  /** Sorted by section id; empty only for `no_owner`. */
  owners: RepoOwner[];
  export: RepoOwnedExport;
  /** The scan's host record at `destination`; absent when none. */
  ownership?: PathRecord;
}

export interface AggregateHealthInfo {
  host_count: number;
  hostnames: string[];
  zones_active: boolean;
  variant_count: number;
  label: string;
  merged_at: string;
}

export interface HealthResponse {
  status: string;
  host: {
    hostname: string;
    os_name: string;
    os_version: string;
    os_id: string;
    system_type: string;
    schema_version: number;
  };
  completeness: string;
  policy: { distro_repos: string[] };
  aggregate: AggregateHealthInfo | null;
  session_is_sensitive: boolean;
}

// --- Unit decision types (crates/web/src/web_types.rs) ---

/** Where a unit's file is on the source host (Rust: `FragmentView`). */
export type UnitFragment = "vendor" | "local" | "shadowed" | "absent" | "unrecorded";

/** What the source host's record asks of a unit (Rust: `DeclinedAction`). */
export type DeclinedAction = "enable" | "disable" | "mask" | "set_default";

/** What to do about a file the export lacks (Rust: `IncludeFile`). */
export type IncludeFile =
  | "on_this_page"
  | "under_configuration_files"
  | "row_here_says_why"
  | "configuration_row_says_why"
  | "copy_file"
  | "copy_settings";

/** Where the row of a file to leave out is (Rust: `ExcludeFile`). */
export type ExcludeFile = "on_this_page" | "under_configuration_files";

/**
 * Why the export writes no command for a unit (Rust: `DeclinedReason`).
 * `catalogSentence` gives its sentence.
 */
export type DeclinedReason =
  | { kind: "tmp_mount_needed" }
  | { kind: "unit_needed_by_image"; action: DeclinedAction }
  | { kind: "unit_package_excluded"; action: DeclinedAction; package: string }
  | { kind: "unit_package_not_needed"; action: DeclinedAction; package: string }
  | { kind: "unit_package_not_in_image"; action: DeclinedAction; package: string; install_line: boolean }
  | { kind: "unit_package_absent"; action: DeclinedAction; package: string }
  | { kind: "unit_file_not_in_export"; action: DeclinedAction; path: string; include: IncludeFile }
  | { kind: "unit_file_not_recorded"; action: DeclinedAction }
  | { kind: "other_unit_file_in_export"; action: DeclinedAction; path: string; exclude: ExcludeFile }
  | { kind: "mask_blocked_by_file"; path: string; exclude: ExcludeFile }
  | { kind: "install_file_not_in_export"; action: DeclinedAction; path: string; include: IncludeFile }
  | { kind: "install_file_not_used"; action: DeclinedAction; path: string; exclude: ExcludeFile }
  | { kind: "unit_file_varies"; action: DeclinedAction; path: string }
  | { kind: "instance_drop_in_not_in_export"; action: DeclinedAction; path: string; include: IncludeFile }
  | { kind: "timer_drop_in_not_in_export"; path: string; include: IncludeFile }
  | { kind: "timer_unit_not_known" }
  | { kind: "timer_unit_file_not_in_export"; trigger: string; path: string; include: IncludeFile }
  | { kind: "instance_config_not_in_export"; path: string; include: IncludeFile }
  | { kind: "instance_config_redacted"; path: string }
  | { kind: "instance_config_not_in_scan"; path: string }
  | { kind: "instance_config_path_not_followed"; path: string }
  | { kind: "instance_setting_not_understood"; setting: string; path: string; line: number }
  | { kind: "instance_drop_in_not_read"; path: string }
  | { kind: "also_enables"; members: string[] }
  | { kind: "also_disables"; members: string[] }
  | { kind: "also_partly_matched"; switch: "enable" | "disable"; members: string[] }
  | { kind: "also_not_matched"; switch: "enable" | "disable"; members: string[] }
  | { kind: "also_switch_together"; switch: "enable" | "disable"; members: string[] }
  | { kind: "also_row_disagrees"; switch: "enable" | "disable"; members: string[] }
  | { kind: "also_instance_not_checked"; members: string[] }
  | { kind: "also_needed_by_image"; members: string[]; can_mask: boolean }
  | { kind: "also_set_by_file"; action: DeclinedAction; path: string }
  | { kind: "also_on_fleet"; switch: "enable" | "disable"; members: string[] }
  | { kind: "flatpak_unit_name_taken"; unit: string; has_row: boolean }
  | { kind: "flatpak_unit_file_blocked"; path: string };

/**
 * What to know before running a declined row's commands (Rust:
 * `DeclinedWarning`). `catalogSentence` gives its sentence.
 */
export type DeclinedWarning =
  | { kind: "also_switched"; switch: "enable" | "disable"; members: string[] }
  | { kind: "also_not_listed" }
  | { kind: "mount_merged_from_hosts" };

/**
 * A command the export does not write (Rust: `DeclinedView`): why, and the
 * commands that go with the reason's sentence, in order, often none.
 * `renders` selects only how the row looks.
 */
export interface DeclinedView {
  renders: "omitted" | "fixme" | "advisory";
  reason: DeclinedReason;
  /** Shown between the sentence and the commands. Absent when there is nothing to say. */
  warning?: DeclinedWarning;
  commands: string[];
}

/**
 * The row a generated unit's request came from (Rust: `GeneratedRowView`,
 * tagged on `row`): the flatpak applications, which share one
 * provisioning service.
 */
export type GeneratedRowView = { row: "flatpak" };

/** Where a kernel argument value comes from when no host holds it: the operator typed it (Rust: `ValueOrigin`). A catalog label. */
export interface ValueOrigin {
  kind: "typed_value";
}

/** Why a kernel argument value cannot be shipped (Rust: `ValueUnavailable`). A catalog label and sentence. */
export interface ValueUnavailable {
  kind: "unwritable_kernel_argument";
}

/** One value of a single host's kernel argument row (Rust: `ArgumentValueDto`). */
export interface ArgumentValueDto {
  /** The value's hash: what `DiscardVariant` names. */
  hash: string;
  /** The argument as written, every occurrence. */
  text: string;
  typed?: ValueOrigin;
  unavailable?: ValueUnavailable;
}

/** One operator kernel argument row on a single host (Rust: `KernelArgumentDto`). */
export interface KernelArgumentDto {
  /** The `ItemId::KernelArgument` key. */
  name: string;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The host's own value. */
  observed: ArgumentValueDto;
  /** The value the row ships when included: `observed`, unless a typed value is selected. */
  selected: ArgumentValueDto;
}

/** A generated unit's request the export declined, and its row. */
export interface DeclinedGeneratedView {
  row: GeneratedRowView;
  /** The unit the request would have enabled. */
  unit: string;
  declined: DeclinedView;
}

/**
 * Why the export does not write a file a row offered (Rust:
 * `WithheldView`, tagged on `outcome`). `text` is shown as given.
 */
export type WithheldView =
  | { outcome: "withheld"; why: string; text: string }
  | { outcome: "refused"; rule: string; text: string };

/** Why a link is not in the image (Rust: `LinkCause`). */
export type LinkCause =
  | "static_unit"
  | "not_in_install"
  | "partial_install"
  | "host_install_only"
  | InstallUnknown;

/** What is left to do for a renamed mount unit (Rust: `RenamedMountStep`). */
export type RenamedMountStep = "nothing" | "add_nofail" | "move_drop_ins";

/**
 * What a row with no toggle says (Rust: `FindingReason`). Its sentence is
 * `catalogSentence`'s.
 */
export type FindingReason =
  | { kind: "link_not_in_image"; cause: LinkCause }
  | { kind: "alias_not_in_image"; cause: LinkCause }
  | { kind: "upholds_link_not_in_image"; cause: LinkCause; unit: string; parent: string }
  | { kind: "upholds_link_ignored" }
  | { kind: "link_unit_file_not_in_export"; path: string; include: IncludeFile }
  | { kind: "link_tied_to_device" }
  | { kind: "link_only_from_package" }
  | { kind: "link_replaced_by_file" }
  | { kind: "paired_only_on_host"; parent: string }
  | { kind: "paired_only_by_package"; parent: string }
  | { kind: "link_file_not_in_export"; path: string; include: IncludeFile }
  | { kind: "install_settings_unknown"; trouble: InstallUnknown | "upheld_by_ignored" }
  | { kind: "mount_enabled_renamed"; unit: string; link: string; step: RenamedMountStep }
  | { kind: "mount_renamed_not_enabled"; unit: string; link: string; step: RenamedMountStep }
  | { kind: "mount_renamed_off"; unit: string; link: string }
  | { kind: "mount_name_taken"; unit: string; link: string }
  | { kind: "mount_needs_rename"; link: string; pair: boolean; enabled: boolean }
  | { kind: "mount_file_conflict"; unit: string; other?: string }
  | { kind: "mount_point_managed"; mount_point: string; in_export: boolean }
  | { kind: "mount_over_image"; mount_point: string; lacks_nofail: boolean }
  | { kind: "mount_not_enabled"; lacks_nofail: boolean }
  | { kind: "mount_file_not_in_export"; path: string; include: IncludeFile }
  | { kind: "mount_off"; copied: boolean }
  | { kind: "mount_not_masked" }
  | { kind: "mount_mask_blocked" }
  | { kind: "managed_mount_not_masked"; mount_point: string }
  | { kind: "tmp_mount_not_masked" }
  | { kind: "tmp_mount_replaced" };

/** What a row with no toggle says, and what to add by hand (Rust: `FindingNoteView`). */
export interface FindingNoteView {
  reason: FindingReason;
  /** What to know before following the sentence; absent when there is nothing to say. */
  warnings?: DeclinedWarning[];
  /** The commands the sentence introduces, one line each; empty when it introduces none. */
  commands: string[];
}

/**
 * An administrator's mount, automount or swap unit (Rust:
 * `MountFindingView`). No `include`: the row has no toggle.
 */
export interface MountFindingDto {
  unit: string;
  /** `mount`, `automount` or `swap`, lowercase as served. */
  kind: string;
  state: string | null;
  mount_point: string | null;
  fragment: UnitFragment;
  /** The config row that holds the unit file and its toggle. */
  unit_file_path: string | null;
  /** What the image does with the unit, and what to add by hand. */
  note: FindingNoteView;
}

/** What the links on the source host say about an `Also=` member. */
export type MemberLinks = "installed" | "unlinked" | "inert" | "other";

/** One `Also=` member of a unit row (Rust: `AlsoView`). */
export interface AlsoView {
  unit: string;
  links: MemberLinks;
}

/** A link's relation (Rust: `LinkRelation`); `also` is a name in `Also=`. */
export type LinkRelation = "wants" | "requires" | "upholds" | "alias" | "also";

/** Why an `[Install]` section cannot be relied on (Rust: `InstallUnknown`). */
export type InstallUnknown =
  | "specifier"
  | "foreign_name"
  | "upheld_by"
  | "unreadable";

/**
 * Why a link is not carried (Rust: `ManualLinkCause`, externally tagged).
 * Every cause is a bare string except `undetermined`, which is an object
 * carrying its reason: `{"undetermined": {"reason": "upheld_by"}}`.
 */
export type ManualLinkCause =
  | "static_unit"
  | "not_in_install"
  | "partial_install"
  | "host_device"
  | "host_install_only"
  | "vendor_install_only"
  | { undetermined: { reason: InstallUnknown } };

/**
 * A link inspectah reports and does not carry (Rust: `ManualLinkView`).
 * No `include`: the row has no toggle.
 */
export interface ManualLinkView {
  relation: LinkRelation;
  /** The unit whose dependency directory holds the link, or the alias. */
  parent: string;
  unit: string;
  cause: ManualLinkCause;
  /** What the image has instead, and what to add by hand. */
  note: FindingNoteView;
  /**
   * The unit's install files the export does not stage. While present,
   * `note` says that the first of them is left out.
   */
  not_applied?: string[];
}

/**
 * A unit whose `[Install]` cannot be relied on (Rust:
 * `UndeterminedInstallView`). No `include`: the row has no toggle.
 */
export interface UndeterminedInstallView {
  unit: string;
  reason: InstallUnknown;
  /** The unit's install files under `/etc/systemd/system`. */
  install_files: string[];
  /** What the image can have instead, and what to add by hand. */
  note: FindingNoteView;
  /** As on `ManualLinkView`. */
  not_applied?: string[];
}

/**
 * The default target the export sets (Rust: `DefaultTargetView`), decided
 * by `SetInclude` on `ItemId::DefaultTarget`.
 */
export interface DefaultTargetView {
  target: string;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];

  /** Present when the export writes no `set-default`. */
  declined: DeclinedView | null;
}

/** A classified unit state change, projected for the view response. */
export interface ServiceDecisionDto {
  unit: string;
  /** The type suffix, lowercase as served (`service`, `socket`, ...). */
  kind: string;
  /** The template, when the unit is an instance. */
  instance_of?: string;
  fragment: UnitFragment;
  /** The `/etc` unit file, for a local or shadowed fragment. */
  unit_file_path?: string;
  /** Present when the export writes no command for the row. */
  declined?: DeclinedView;
  triage: TriageTag;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];
  owning_package?: string | null;
  default_state?: string | null;
  current_state: string;
  /** Every unit `Also=` reaches from this one. Absent when none. */
  also?: AlsoView[];
  /** The unit's install drop-ins under `/etc/systemd/system`. Absent when none. */
  install_drop_ins?: string[];
  /**
   * The paths under `/etc` a template instance's enable needs in the
   * export. Always present; empty for a unit that is not an instance.
   */
  required_config: string[];
  /**
   * The paths under `/var` that hold a template instance's data, which the
   * image does not carry. Always present; empty when none.
   */
  data_paths: string[];
}

/** A classified service drop-in override, projected for the view response. */
export interface DropInDecisionDto {
  unit: string;
  path: string;
  triage: TriageTag;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: `full_shadow` on a full shadow. */
  advisories: CarryAdvisory[];
  /** Shadow type (e.g. "full_shadow", "drop_in"). */
  shadow_type?: string | null;
  /** The parent unit's kind, lowercase as served. */
  kind?: string;
  /** Present when the export does not write the file this row offers. */
  withheld?: WithheldView;
  /**
   * The paths of the config rows this drop-in's destination shadows: a
   * `"units"` config row joins on its own `path`, a `//` spelling of the
   * destination included.
   */
  config_paths: string[];
  /** The scan's host record at the row's path; absent when none. */
  ownership?: PathRecord;
}

// --- Sysctl panel types (crates/web/src/web_types.rs) ---
//
// The read-only sysctl panel. Nothing here is a decision: no disposition,
// no item id, nothing an op can target. Each `/etc` sysctl file is decided
// by its Configuration Files row, which `config_path` names. Values are raw
// host strings.

/** Rust: SysctlViewDto, tagged on `state`. */
export type SysctlViewDto =
  | ({ state: "host" } & SysctlHostView)
  | { state: "aggregate" }
  | { state: "unavailable"; reason: string };

/** Rust: SysctlHostView. */
export interface SysctlHostView {
  explanation: SysctlExplanationDto;
  vendor_replacements: VendorReplacementDto[];
  not_carried: NotCarriedDto[];
  as_written: AsWrittenLineDto[];
  /** Every collected file, sorted by (name, dir). */
  files: SysctlFileDto[];
  tuned_active: string | null;
}

/** Rust: SysctlExplanationDto, tagged on `state`. */
export type SysctlExplanationDto =
  | {
      state: "resolved";
      settings: SysctlSettingDto[];
      /** The `differs` rows of `settings`, in key order. */
      drift: SysctlDriftDto[];
    }
  | { state: "unknown"; inputs: UnknownInputDto[] };

/** Rust: SysctlLineRefDto. `path` is the directory joined with the name. */
export interface SysctlLineRefDto {
  path: string;
  line: number;
  /** Set when the file was read through a link. */
  link_target: string | null;
}

/** Rust: SysctlSettingDto. */
export interface SysctlSettingDto {
  key: string;
  outcome: SysctlOutcomeDto;
  /** Earlier entries for this key, in apply order. */
  overwritten: SysctlLineRefDto[];
}

/** Rust: SysctlOutcomeDto, tagged on `kind`. */
export type SysctlOutcomeDto =
  | {
      kind: "writes";
      value: string;
      from: SysctlLineRefDto;
      runtime: RuntimeDto;
    }
  | {
      kind: "cancelled";
      by: SysctlLineRefDto;
      /** Null when the kernel did not list the key. */
      runtime: string | null;
    };

/** Rust: RuntimeDto, tagged on `kind`. */
export type RuntimeDto =
  | { kind: "matches" }
  | { kind: "differs"; runtime: string }
  | { kind: "not_exposed" };

/** Rust: SysctlDriftDto. */
export interface SysctlDriftDto {
  key: string;
  file_value: string;
  runtime: string;
  from: SysctlLineRefDto;
}

/** Rust: UnknownInputDto, tagged on `kind`. */
export type UnknownInputDto =
  | { kind: "outside_link"; path: string; target: string }
  | { kind: "redacted_file"; path: string }
  /** A machine-state file the scan did not read. */
  | { kind: "withheld_file"; path: string }
  | { kind: "redacted_runtime"; key: string };

/** Rust: VendorReplacementDto. */
export interface VendorReplacementDto {
  action: ReplacementAction;
  /** `/etc/sysctl.d/<name>`. */
  path: string;
  /** `/usr/lib/sysctl.d/<name>`. */
  vendor_path: string;
  carriage: CarriageDto;
}

/** Rust: ReplacementAction. */
export type ReplacementAction = "shadows" | "masks";

/** Rust: CarriageDto, tagged on `kind`. */
export type CarriageDto =
  | { kind: "carried"; config_path: string }
  | { kind: "excluded"; config_path: string }
  | { kind: "advisory"; config_path: string }
  | { kind: "refused"; config_path: string; reason: string }
  | { kind: "no_config_entry" };

/** Rust: NotCarriedDto. */
export interface NotCarriedDto {
  path: string;
  reason: NotCarriedReason;
}

/** Rust: NotCarriedReason, tagged on `kind`. */
export type NotCarriedReason =
  | { kind: "runtime_dir" }
  | { kind: "usr_local_lib" }
  | { kind: "excluded"; config_path: string }
  | { kind: "advisory"; config_path: string }
  | { kind: "refused"; config_path: string; reason: string }
  | { kind: "no_config_entry" };

/** Rust: AsWrittenLineDto, tagged on `kind`. */
export type AsWrittenLineDto =
  | {
      kind: "glob_assign";
      at: SysctlLineRefDto;
      pattern: string;
      value: string;
    }
  | { kind: "glob_exclude"; at: SysctlLineRefDto; pattern: string }
  | { kind: "unparsed"; at: SysctlLineRefDto; text: string };

/** Rust: inspectah_core SysctlDir. */
export type SysctlDir = "etc" | "run" | "usr_local_lib" | "usr_lib";

/** Rust: SysctlFileDto. */
export interface SysctlFileDto {
  path: string;
  dir: SysctlDir;
  body: SysctlFileBodyDto;
  /** Set when `carriage()` names a config entry. */
  config_path: string | null;
}

/** Rust: SysctlFileBodyDto, tagged on `kind`. */
export type SysctlFileBodyDto =
  | { kind: "read"; link_target: string | null }
  | { kind: "mask" }
  | { kind: "outside_link"; target: string }
  /** A machine-state file the scan did not read. */
  | { kind: "withheld" };

/** A classified tuned profile selection, projected for the view response. */
export interface TunedDecisionDto {
  active_profile: string;
  custom_profiles: string[];
  triage: TriageTag;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];
}

/** The switch of a personal crontab the export can carry (Rust: `CrontabSwitchDto`). */
export interface CrontabSwitchDto {
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];
}

/**
 * A cron file or a personal crontab, without its text (Rust:
 * `CronFileDto`). The switch's fields are on the row itself, and all
 * absent on a cron file under `/etc` and on a personal crontab the export
 * cannot carry.
 */
export type CronFileDto = {
  /** The path as recorded: the `CronJob` item id's key. */
  path: string;
  /** The path on the host, for display. */
  host_path: string;
  /**
   * What the image does with the file. Absent on a file that comes with
   * its package and has no Configuration Files row, which the export does
   * not touch.
   */
  outcome?: CronFileOutcome;
  /**
   * The row that can make cron run a copied file nothing runs: the
   * `cronie` package's with `cron_not_installed`, `crond.service`'s with
   * `cron_service_not_enabled`. Absent when there is no such row.
   */
  runner_row?: ItemIdPackage | ItemIdUnit;
  /** Empty unless cron runs the file. */
  provisioned_users: ProvisionedCronUser[];
} & (CrontabSwitchDto | { [K in keyof CrontabSwitchDto]?: undefined });

// --- Container decision types (inspectah-web/src/handlers.rs) ---

/** A classified quadlet unit, projected for the view response. */
export interface QuadletDecisionDto {
  path: string;
  name: string;
  image: string;
  triage: TriageTag;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];
  content?: string | null;
  /**
   * Why the export does not copy this included unit: it sits under a
   * base image directory link, or its path was refused. Absent when the
   * unit is copied or the row is excluded. `text` is shown as given.
   */
  withheld?: WithheldView;
}

/** A classified flatpak app, projected for the view response. */
export interface FlatpakDecisionDto {
  app_id: string;
  remote: string;
  branch: string;
  triage: TriageTag;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];
  lifecycle: string;
}

// --- Package group types (inspectah-web/src/web_types.rs) ---

/** A single member of an installed DNF group. */
export interface GroupMemberInfo {
  name: string;
  locked: boolean;
  overlap_groups: string[];
  in_base_image: boolean;
}

/** Summary of an installed DNF group and its rendering state. */
export interface GroupInfo {
  name: string;
  member_count: number;
  /** In `packages_added`, actionable, and not locked (§ 3.7). */
  effective_member_count: number;
  /** Of the effective members, those currently included. */
  effective_included: number;
  added_count: number;
  locked_count: number;
  optional_spillover_count: number;
  render_state: "renderable" | "excluded" | "ungrouped" | "degraded" | "inert";
  degradation_reason: string | null;
  members: GroupMemberInfo[];
}

/** Provenance of a package in the individual zone due to group rendering. */
export interface PackageProvenance {
  kind: "optional_spillover" | "ungrouped_member" | "degraded_member";
  group_name: string;
}

/**
 * The outcome of the session's last save, as of the view that carries it
 * (`inspectah_refine::autosave::AutosaveState`, autosave spec § 2.3):
 * `none` before any write, `saved` after one that succeeded, `failed`
 * after the launch probe or a write failed. `retrying` is false once no
 * later save will run, true when the next change tries again.
 */
export type AutosaveState =
  | { state: "none" }
  | { state: "saved" }
  | { state: "failed"; path: string; error: string; retrying: boolean };

/**
 * View endpoint response: RefinedView's wire fields, listed by the server
 * with a `withheld` on each config row, and the decision lists beside them.
 */
export interface ViewResponse extends RefinedView {
  /** The session file's save state as of this view. */
  autosave: AutosaveState;
  /**
   * On an `/api/op` response: the `warn` rows a repo cascade or a group
   * switch would have included and left unchanged, since a cascade never
   * acknowledges. Empty for every other op; absent on other responses.
   */
  left_unchanged?: ItemId[];
  repo_groups: RepoGroupInfo[];
  /**
   * One entry per repo-owned file or key, whether or not any owner has a
   * row. Single host only: the aggregate view has none.
   */
  repo_owned: RepoOwnedEntry[];
  version_changes: VersionChangeEntry[];
  unit_states: ServiceDecisionDto[];
  unit_dropins: DropInDecisionDto[];
  /** The administrator's mount, automount and swap units. Always present. */
  mount_findings: MountFindingDto[];
  /** The links inspectah reports and does not carry. Always present. */
  manual_links: ManualLinkView[];
  /** The units whose `[Install]` cannot be relied on. Always present. */
  undetermined_installs: UndeterminedInstallView[];
  /** The default target and its toggle. Absent when the host records none. */
  default_target?: DefaultTargetView;
  quadlets: QuadletDecisionDto[];
  flatpaks: FlatpakDecisionDto[];
  /**
   * Each request for a unit inspectah generates that the export does not
   * write, with the row it is shown on. Always present.
   */
  declined_generated: DeclinedGeneratedView[];
  /** The read-only sysctl panel. Always present. */
  sysctl: SysctlViewDto;
  tuned: TunedDecisionDto[];
  /**
   * Every cron file and personal crontab, in the snapshot's order. Always
   * present. Join a row to its Scheduled Tasks row by `cronRowId`.
   */
  cron_files: CronFileDto[];
  /**
   * What the image does with each timer in the Local timers group, joined
   * to its Scheduled Tasks row by `id`. Always present.
   */
  local_timers: LocalTimerView[];
  /**
   * A single host's operator kernel argument rows, in tally order. Always
   * present; empty when the host has none, and on an aggregate session.
   */
  kernel_arguments: KernelArgumentDto[];
  users_groups_decisions: UserDecision[];
  /**
   * The users section's delivery switch: the kickstart and blueprint
   * always create each local user the base image lacks; `image` also
   * creates them in the Containerfile, for testing, except one a package
   * in the image creates.
   */
  local_user_delivery: LocalUserDelivery;
  /**
   * What the export writes into the image that the scan kept with
   * Preserve, from the users plan the audit reports read: `hashes` when a
   * preserved password hash goes on the `chpasswd` line, `keys` when some
   * user's kept SSH keys go into the image. Always present.
   */
  credentials_in_image: CredentialsInImage;
  /**
   * Users the Image-delivery block creates that get neither a password on
   * the `chpasswd` line nor an `authorized_keys` line, in plan order.
   * Empty under Provisioning. Always present.
   */
  image_users_without_login: string[];
  package_groups: GroupInfo[];
  package_provenances?: Record<string, PackageProvenance>;
  session_is_sensitive: boolean;
  /** Language package environments (Tier 1 non-RPM). */
  language_packages?: LanguagePackageEnv[];
  /** Unmanaged file groups (Tier 2, flag-gated). Present only when --include-unmanaged was used. */
  unmanaged_files?: UnmanagedFileGroup[];
  /** Whether --include-unmanaged was used at scan time. Drives discoverability hint. */
  has_unmanaged_scan?: boolean;
  /**
   * Auto packages the export leaves out, in the `# Not carried` block's
   * order (unit owners first). `[]` both when nothing is listed and when
   * the classifier fell back; the payload does not say which. Contract:
   * process-docs/skills/not-carried-auto-packages.md, Refine projection
   * contract.
   */
  not_carried_packages: NotCarriedRow[];
  /**
   * The notice the next export puts first in `x-export-warnings`, byte for
   * byte, or null when no listed package owns an enabled unit.
   */
  not_carried_notice: ExportWarning | null;
  /**
   * Carried tmpfiles.d lines naming a user or group the image does not
   * create, in the order the export's Containerfile and audit reports name
   * them. Absent when there are none.
   */
  tmpfiles_missing_owners?: TmpfilesMissingOwner[];
  /**
   * The scan left out the certificate at mod_ssl's default path, whose key
   * is never carried. Absent when false.
   */
  default_certificate_left_out?: boolean;
  /**
   * One row per machine-state class row, sorted by path. Class rows are in
   * no other list. Always present.
   */
  machine_state: MachineStateRowDto[];
  /** The owed provisioning steps, in the export's order. Always present. */
  machine_state_steps: ProvisioningStepDto[];
  /**
   * The class entries the next export's `x-export-warnings` carries, byte
   * for byte. Always present.
   */
  machine_state_notices: ExportWarning[];
  /**
   * Every slug `POST /api/batch-toggle/{slug}` accepts, with the number
   * of items its "Exclude all" would exclude. The sidebar offers the action
   * only where it is above zero; the server refuses a slug at zero with
   * 422 (Rust: `ViewResponse::batch_exclude_targets`).
   */
  batch_exclude_targets: Record<string, number>;
}

/**
 * One carried tmpfiles.d line whose user or group the image lacks
 * (Rust: `tmpfiles_accounts::MissingOwner`). At least one of `user` and
 * `group` is set.
 */
export interface TmpfilesMissingOwner {
  /** Where the fragment lands in the image. */
  file: string;
  /** The path the line names. */
  path: string;
  /** The user field, when the image lacks that user. */
  user: string | null;
  /** The group field, when the image lacks that group. */
  group: string | null;
}

/** One row of `not_carried_packages` (Rust: `NotCarriedRow`). */
export interface NotCarriedRow {
  /** The identity `SetInclude` takes. Pass it back verbatim. */
  item_id: ItemIdPackage;
  /** `name`, or `name.arch` when two arches of the name are listed. */
  display_name: string;
  source_repo: string;
  /** Enabled units the package owns, sorted. Display only. */
  enabled_units: string[];
  /** The server's "owns an enabled unit". Never derive it on the client. */
  owns_enabled_unit: boolean;
  /** The scan recorded a changed file of this package on any host. */
  changed_files: boolean;
  /**
   * The `# Not carried` block names this row and counts the rest:
   * `owns_enabled_unit` or `changed_files`. Never derive it on the client.
   */
  notable: boolean;
}

// --- User decision types (inspectah-core/src/types/users.rs) ---

/** Where the export creates the host's local users (spec § 0). */
export type LocalUserDelivery = "provisioning" | "image";

/**
 * What the Image-delivery users block writes into the image that a scan
 * kept with Preserve (inspectah-pipeline/src/render/users.rs).
 */
export interface CredentialsInImage {
  /** A preserved crypt hash goes on the `chpasswd` line. */
  hashes: boolean;
  /** Some user's kept SSH keys go into the image. */
  keys: boolean;
}

/** User decision JSON shape from projected snapshot. */
export interface UserDecision {
  name: string;
  uid: number;
  gid: number;
  shell: string;
  home: string;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];
  classification: "interactive" | "non-interactive";
  password_choice: "none" | "preserve" | "new";
  password_hash?: string;
  /** Enrichment: whether sudoers rules grant this user sudo access. */
  has_sudo?: boolean;
  /** Enrichment: whether this user has subuid allocations. */
  has_subuid?: boolean;
  /** Enrichment: number of SSH authorized keys found. */
  ssh_key_count?: number;
  /** Enrichment: full SSH key lines (only when preserve_ssh_keys is enabled). */
  ssh_keys?: string[];
  /** Enrichment: human-readable rationale for the classification. */
  classification_rationale?: string;
  /** Enrichment: supplementary group memberships (including system groups). */
  supplementary_groups?: string[];
  /** Enrichment: password status from /etc/shadow (locked, disabled, password_set, etc.). */
  password_status?: string;
}

/** Response from /api/user-preview. */
export interface UserPreviewResponse {
  kickstart: string;
  blueprint_toml: string;
  sensitive: boolean;
}

// --- Aggregate types (inspectah-web/src/handlers/aggregate.rs) ---

/** ItemId uses tag/content serde (Rust: #[serde(tag = "kind", content = "key")]) */
export interface ItemIdPackage {
  kind: "Package";
  key: { name: string; arch: string };
}

export interface ItemIdConfig {
  kind: "Config";
  key: { path: string };
}

export interface ItemIdRepo {
  kind: "Repo";
  key: { path: string };
}

/** One repo file: the row its variant picker and diff name. */
export interface ItemIdRepoFile {
  kind: "RepoFile";
  key: { path: string };
}

export interface ItemIdModuleStream {
  kind: "ModuleStream";
  key: { module_stream: string };
}

export interface ItemIdVersionLock {
  kind: "VersionLock";
  key: { name_arch: string };
}

export interface ItemIdUnit {
  kind: "Unit";
  key: { unit: string };
}

/** The recorded default target. It names no target, so it has no `key`. */
export interface ItemIdDefaultTarget {
  kind: "DefaultTarget";
}

export interface ItemIdDropIn {
  kind: "DropIn";
  key: { path: string };
}

export interface ItemIdQuadlet {
  kind: "Quadlet";
  key: { path: string };
}

export interface ItemIdCompose {
  kind: "Compose";
  key: { path: string };
}

export interface ItemIdFlatpak {
  kind: "Flatpak";
  key: { app_id: string; remote: string; branch: string };
}

export interface ItemIdNMConnection {
  kind: "NMConnection";
  key: { path: string };
}

export interface ItemIdFirewallZone {
  kind: "FirewallZone";
  key: { path: string };
}

export interface ItemIdKernelModule {
  kind: "KernelModule";
  key: { name: string };
}

/**
 * The active tuned profile. It names no profile, as the default target
 * names no target, so it has no `key` (decision 53).
 */
export interface ItemIdTunedSelection {
  kind: "TunedSelection";
}

export interface ItemIdKernelArgument {
  kind: "KernelArgument";
  key: { name: string };
}

export interface ItemIdCronJob {
  kind: "CronJob";
  key: { path: string };
}

export interface ItemIdAtJob {
  kind: "AtJob";
  key: { file: string };
}

export interface ItemIdSelinuxPort {
  kind: "SelinuxPort";
  key: { protocol_port: string };
}

/**
 * Rust: `FcontextRuleKey`, the key the fleet merge groups a file-context
 * rule by: a label or unlabel rule's spec and file type, or an
 * equivalence's subject. An unparsed line has none.
 */
export type FcontextRuleKey =
  | { kind: "path"; spec: string; file_type: string }
  | { kind: "equivalence"; subject: string };

/** A `Label`, `Unlabel` or `Equivalence` file-context rule (spec § 9.2). */
export interface ItemIdFcontextRule {
  kind: "FcontextRule";
  key: { key: FcontextRuleKey };
}

export interface ItemIdFstab {
  kind: "Fstab";
  key: { mount_point: string };
}

/**
 * Rust: NonRpmIdentity, the identity the fleet merge groups a non-RPM
 * item by: its ecosystem and path, or the name of an item with no path.
 */
export type NonRpmIdentity =
  | { by: "path"; ecosystem: "pip" | "npm" | "gem" | "other"; path: string }
  | { by: "name"; name: string };

export interface ItemIdNonRpm {
  kind: "NonRpm";
  key: NonRpmIdentity;
}

export interface ItemIdGroup {
  kind: "Group";
  key: { name: string };
}

export interface ItemIdLanguageEnv {
  kind: "LanguageEnv";
  key: { ecosystem: string; path: string };
}

export interface ItemIdUnmanagedFile {
  kind: "UnmanagedFile";
  key: { path: string };
}

/**
 * A language package environment (pip venv, npm project, gem project).
 * Identity contract: matches Plan 1's ItemId::LanguageEnv { ecosystem, path }.
 */
export interface LanguagePackageEnv {
  /** Ecosystem identifier: "pip" | "npm" | "gem". */
  ecosystem: "pip" | "npm" | "gem";
  /** Absolute path to the environment root. */
  path: string;
  /** Method string from Plan 1 contract. */
  method: string;
  /** Structured package entries in this environment. */
  packages: LanguagePackageDto[];
  /** Confidence level from collector. */
  confidence: "high" | "medium" | "low";
  /** How the environment was discovered (e.g., "requirements.txt", "dist-info", "package-lock.json", "Gemfile.lock"). */
  manifest_basis: string;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];

  /** Whether any package in the environment has C extensions. */
  has_c_extensions: boolean;
  /** Whether the environment inherits system site-packages (pip venvs). */
  system_site_packages: boolean;
}

/**
 * Provenance signals for an unmanaged file.
 * Matches Plan 2's ProvenanceSignals struct — carry through for
 * reviewability, don't narrow at the DTO layer.
 */
export interface ProvenanceSignals {
  /** File type classification. */
  file_type:
    | "elf_binary"
    | "jar"
    | "script"
    | "data_file"
    | "config"
    | "symlink"
    | "other";
  /** Last-modified timestamp (seconds since epoch). */
  last_modified: number;
  /** Filesystem UID. */
  uid: number;
  /** Filesystem GID. */
  gid: number;
  /** Octal file permissions (e.g., "0755"). */
  permissions: string;
  /** True when file's mtime is newer than system install date. */
  mutability: boolean;
  /** True when file lives on a read-write mount point. */
  writable_mount: boolean;
  /** True when file is under a systemd service's WorkingDirectory. */
  service_working_dir: boolean;
}

/** A single unmanaged file discovered by --include-unmanaged. */
export interface UnmanagedFileItem {
  /** Absolute file path (matches Plan 1's ItemId::UnmanagedFile { path }). */
  path: string;
  /** File size in bytes. */
  size: number;
  /** Whether path is under /var. */
  is_var_path: boolean;
  /** The row's decision. Read it through `api/disposition.ts`. */
  disposition: Disposition;
  /** How an include is offered on the row, computed by the server. */
  level: OverrideLevel;
  /** The row's carry advisories: wire keys, sentences from the catalog. */
  advisories: CarryAdvisory[];

  /** Provenance signals from Plan 2's backend. */
  provenance: ProvenanceSignals;
  /**
   * Why the export does not write this included file, as a config row's
   * `withheld` says it. `text` is shown as given.
   */
  withheld?: WithheldView;
  /** The scan's host record at the row's path; absent when none. */
  ownership?: PathRecord;
}

/** Directory group for unmanaged files. */
export interface UnmanagedFileGroup {
  /** Parent directory path. */
  directory: string;
  /** Items in this directory. */
  items: UnmanagedFileItem[];
}

// ---------------------------------------------------------------------------
// Aggregate section metadata DTOs (mirrors Rust LanguagePackageMetadata, etc.)
// ---------------------------------------------------------------------------

/** Section-specific metadata for language package aggregate items. */
export interface LanguagePackageMetadata {
  ecosystem: string;
  confidence: string;
  package_count: number;
  /** Absent when the environment has no manifest file. */
  manifest_basis?: string;
  packages: LanguagePackageDto[];
}

export interface LanguagePackageDto {
  name: string;
  detected_version: string;
  pinned: boolean;
}

/** Section-specific metadata for unmanaged file aggregate items. */
export interface UnmanagedFileMetadata {
  file_type: string;
  size: number;
  under_var: boolean;
  provenance: UnmanagedFileProvenanceDto;
}

export interface UnmanagedFileProvenanceDto {
  last_modified: number;
  uid: number;
  gid: number;
  permissions: string;
  writable_mount: boolean;
  mutability: boolean;
  service_working_dir: boolean;
}

// ---------------------------------------------------------------------------
// Aggregate variant payload DTOs (mirrors Rust variant payload structs)
// ---------------------------------------------------------------------------

/** Variant payload for language packages — package-list diff inputs. */
export interface LanguagePackageVariantPayload {
  variant_packages: VariantPackageList[];
}

export interface VariantPackageList {
  content_hash: string;
  hosts: string[];
  host_count: number;
  selected: boolean;
  packages: LanguagePackageDto[];
}

/** Variant payload for unmanaged files — metadata comparison inputs. */
export interface UnmanagedFileVariantPayload {
  variant_metadata: VariantFileMetadata[];
  /** The observations at the path whose export ships no bytes. */
  unshipped?: UnshippedFileObservation[];
}

/** An unmanaged file observation that ships no bytes, with its hosts. */
export interface UnshippedFileObservation {
  file_type: string;
  hosts: string[];
  host_count: number;
  /** The observation the path keeps, on a path where no entry is offered. */
  selected: boolean;
  /** What the entry holds: a link's target, a withholding cause, or no bytes. */
  entry: Extract<VariantDetailMessage, { kind: "link_to" | "payload_withheld" | "payload_not_in_inputs" }>;
}

/** Rust: WithheldCause. */
export type WithheldCause =
  | "not_utf8"
  | "too_large"
  | "changed_since_scan"
  | "link_target_credential"
  | "not_written";

/**
 * Rust: `VariantDetail` (core `types::aggregate`), the catalog messages
 * for a fleet row's versions and values. The server sends the unmanaged
 * entry messages; the UI builds the rest from the counts it sends.
 */
export type VariantDetailMessage =
  | { kind: "no_version_selected" }
  | { kind: "selected_version_not_listed"; hash: string }
  | { kind: "version_hosts"; hosts: number }
  | { kind: "other_version_hosts"; hosts: number }
  | { kind: "unit_state_hosts"; state: UnitStateName; hosts: number }
  | { kind: "other_state_hosts"; state: UnitStateName; hosts: number }
  | { kind: "link_to"; target: string }
  | { kind: "payload_withheld"; cause: WithheldCause }
  | { kind: "payload_not_in_inputs" }
  | { kind: "value_shared_hosts"; hosts: number }
  | { kind: "copy_not_read_hosts"; hosts: number }
  | { kind: "file_never_held_hosts"; hosts: number }
  | { kind: "version_change_ships" }
  | { kind: "image_default_while_excluded" }
  | { kind: "fcontext_include_ships" }
  | { kind: "rows_with_note"; count: number };

/**
 * Rust: `ComparisonNote` (core `types::aggregate`), the catalog message on
 * a fleet row whose hosts may differ although no difference is known.
 */
export type ComparisonNote =
  | { kind: "redacted_values_may_differ" }
  | { kind: "not_fully_compared" };

/**
 * Rust: `VersionNote` (core `types::aggregate`), the catalog message on a
 * fleet row whose versions another row decides between.
 */
export type VersionNote = { kind: "version_chosen_in_configuration" };

/**
 * The hosts of a row merged to one representative payload: those that
 * hold the kept payload, those that hold another, and each other
 * payload's host count in rank order.
 */
export interface PayloadHosts {
  kept_hosts: string[];
  other_hosts: string[];
  other_counts: number[];
}

/** Rust: UnitState, a unit's durable state. */
export type UnitStateName = "enabled" | "disabled" | "masked";

/** Rust: UnitStateHosts, one state a fleet's hosts hold, with those hosts. */
export interface UnitStateHosts {
  state: UnitStateName;
  hosts: string[];
}

/**
 * Rust: UnitStatePayload. A fleet unit state row: the kept state and its
 * hosts, and each other state with its own hosts, in rank order.
 */
export interface UnitStatePayload {
  state: UnitStateName;
  kept_hosts: string[];
  other_states: UnitStateHosts[];
}

/** One value a fleet's hosts hold for a row that keeps one value. */
export interface ValueEntry<V> {
  value: V;
  hosts: string[];
}

/**
 * Rust: SectionMetadata, tagged on `kind`. A row's section-specific
 * metadata.
 */
export type SectionMetadata =
  | ({ kind: "language_env" } & LanguagePackageMetadata)
  | ({ kind: "unmanaged_file" } & UnmanagedFileMetadata);

/**
 * Rust: VariantPayload, tagged on `kind`. What a row's variants are
 * compared by. A row that keeps one value (the default target, the tuned
 * profile) sends its values as `variants` options instead.
 */
export type VariantPayload =
  | ({ kind: "language_env" } & LanguagePackageVariantPayload)
  | ({ kind: "unmanaged_file" } & UnmanagedFileVariantPayload)
  | ({ kind: "unit_state" } & UnitStatePayload)
  | ({ kind: "payloads" } & PayloadHosts);

export interface VariantFileMetadata {
  content_hash: string;
  hosts: string[];
  host_count: number;
  selected: boolean;
  size: number;
  last_modified: number;
}

/**
 * Row state for repo-less RPM packages.
 * Derived from Plan 2's backend fields (repoless_annotation, repoless_cached)
 * combined with local upload state. See spec "RPM Upload Row Contract".
 */
export type RpmUploadRowState =
  | "cached_excluded" // Cached RPM found, pre-excluded (no GPG)
  | "cached_included" // Cached RPM found, user-included
  | "needs_upload" // No RPM anywhere, needs user upload
  | "uploaded_excluded" // RPM uploaded via POST /api/upload-rpm, pre-excluded
  | "uploaded_included"; // RPM uploaded, user-included

export type ItemId =
  | ItemIdPackage
  | ItemIdConfig
  | ItemIdRepo
  | ItemIdRepoFile
  | ItemIdModuleStream
  | ItemIdVersionLock
  | ItemIdUnit
  | ItemIdDropIn
  | ItemIdDefaultTarget
  | ItemIdQuadlet
  | ItemIdCompose
  | ItemIdFlatpak
  | ItemIdNMConnection
  | ItemIdFirewallZone
  | ItemIdKernelModule
  | ItemIdTunedSelection
  | ItemIdKernelArgument
  | ItemIdCronJob
  | ItemIdAtJob
  | ItemIdSelinuxPort
  | ItemIdFcontextRule
  | ItemIdFstab
  | ItemIdNonRpm
  | ItemIdGroup
  | ItemIdLanguageEnv
  | ItemIdUnmanagedFile;

export interface ActionableVariantItem {
  item_id: ItemId;
  section_id: string;
  /** The hashes of the versions the hosts hold, sorted. */
  versions: string[];
  /** The operator picked or edited this item's version; an undo takes it back. */
  picked: boolean;
}

export interface AggregateSummary {
  host_count: number;
  /** Every item with versions and a picker: the ones the operator reviews. */
  actionable_variant_items: ActionableVariantItem[];
  /** Rows with variants and no variant picker, by section id; a section
   *  with none is absent. */
  variants_without_picker: Record<string, number>;
  leaf_authority_hosts: number | null;
  leaf_total_hosts: number | null;
}

/** @deprecated Use AggregateTriageDto instead. */
export interface AggregateAttention {
  level: string;
  reason: string;
  zone?: string;
  prevalence: number;
}

/** Rust: PrevalenceZone, by variant name. */
export type PrevalenceZone = "Consensus" | "NearConsensus" | "Divergent";

/**
 * Aggregate triage classification from the backend: a triage key, not the
 * row's exclusion reason, which is `disposition.reason`.
 */
export interface AggregateTriageDto {
  bucket: TriageBucket;
  reason: string;
  zone?: PrevalenceZone;
}

export interface AggregateVariantOption {
  hash: string;
  /**
   * A value option's display text: the default target's name, the tuned
   * profile's, or a kernel argument as written. Absent on a content
   * option, which shows its hash.
   */
  value?: string;
  hosts: string[];
  host_count: number;
  selected: boolean;
  /** On a kernel argument value the operator typed, which no host holds. */
  typed?: { kind: "typed_value" };
  /** On a kernel argument value that cannot be selected, with why. */
  unavailable?: { kind: "unwritable_kernel_argument" };
}

export interface AggregateVariants {
  count: number;
  selected: string; // content hash
  options: AggregateVariantOption[];
}

/** The hosts that excluded a fleet item for one reason. */
export interface ReasonHosts {
  reason: DispositionReason;
  hosts: string[];
}

/**
 * The prevalence contract (spec § 9.2): `count` hosts of `total` have the
 * item; how many included it, how many of those by an edit, how many made
 * no decision; for a package, how many hold it explicitly; and the hosts
 * per exclusion reason.
 */
export interface AggregateItemPrevalence {
  count: number;
  total: number;
  included_on: number;
  edited_on: number;
  no_decision: number;
  explicit_on?: number;
  reasons: ReasonHosts[];
}

/**
 * Rust: `FleetCounts` (core `types::aggregate`), a catalog message the UI
 * builds from a fleet row's prevalence, as host counts or as percents of
 * the fleet; `edited_on` is absent when no host edited the row.
 */
export type FleetHostCountsMessage =
  | {
      kind: "fleet_host_counts";
      count: number;
      total: number;
      included_on: number;
      edited_on?: number;
    }
  | {
      kind: "fleet_host_shares";
      /** Whole percents of the fleet's hosts. */
      present: number;
      included: number;
      edited_on?: number;
    };

export interface AggregateItem {
  item_id: ItemId;
  /** The row's decision, as the server sends it (spec § 9.2). */
  disposition: Disposition;
  /** How an include is offered, read for a fleet. */
  level: OverrideLevel;
  /** The row's carry advisories, rendered by catalog key. */
  advisories: CarryAdvisory[];
  triage: AggregateTriageDto;
  /** The one home for the row's host counts. */
  prevalence: AggregateItemPrevalence;
  /**
   * Why the hosts may still differ: set only on a row more than one host
   * has and no difference is known of.
   */
  comparison_note?: ComparisonNote;
  variants?: AggregateVariants;
  /**
   * Set on a compose file whose version its Configuration Files row
   * decides. The server refuses a choice here, so the row offers none.
   */
  version_note?: VersionNote;
  source_repo: string;
  repo_conflict?: RepoSourceEntry[];
  /** Section-specific per-item metadata, tagged by its kind. */
  section_metadata?: SectionMetadata;
  /** What the row's variants or values are compared by, tagged. */
  variant_payload?: VariantPayload;
  /**
   * Set on a Configuration row another section decides, as the single-host
   * config row carries it; absent on every other row. The server refuses
   * an include, variant or edit op on such a row, so it offers none.
   */
  shadowed_by?: ConfigShadow;
  /**
   * Why the export does not copy this included row's file, as the
   * single-host row carries it. Only quadlet rows set it. `text` is shown
   * as given.
   */
  withheld?: WithheldView;
  /**
   * A Packages row's RPM, as the single-host `PackageEntry` names it: set
   * only when the export cannot install the package from a repository.
   */
  repoless_annotation?: string;
  /** The export carries an RPM from a host's dnf cache. */
  repoless_cached?: boolean;
  /** The session staged an upload; `repoless_cached` is set for one too. */
  uploaded?: boolean;
  /** Version of the uploaded RPM when it differs from `scanned_version`. */
  uploaded_version?: string;
  /** The version in the fleet's one record of the package, with `uploaded_version`. */
  scanned_version?: string;
}

export interface AggregateZoneGroup {
  items: AggregateItem[];
  count: number;
}

export interface AggregateZones {
  consensus: AggregateZoneGroup;
  near_consensus: AggregateZoneGroup;
  divergent: AggregateZoneGroup;
}

export interface AggregateSection {
  id: string;
  display_name: string;
  zones?: AggregateZones;
  items?: AggregateItem[];
}

/** One section's rows by bucket, counted by the server. */
export interface AggregateSectionStats {
  total: number;
  included: number;
  excluded: number;
  informational: number;
}

/** Rust: FcontextValue, tagged on `kind`. */
export type FcontextValue =
  | { kind: "label"; context: { user: string; role: string; type_: string; level: string | null } }
  | { kind: "unlabel" }
  | { kind: "equivalence"; labeled_like: string };

/**
 * A fleet's SELinux file-context row: a keyed rule, which its `item_id`
 * switches at its level, or an unparsed line, read-only with its hosts.
 */
export type AggregateFcontextRow =
  | {
      kind: "rule";
      item_id: ItemIdFcontextRule;
      subject: string;
      file_type?: string;
      values: ValueEntry<FcontextValue>[];
      disposition: Disposition;
      level: OverrideLevel;
      advisories: CarryAdvisory[];
      prevalence: AggregateItemPrevalence;
    }
  | { kind: "unparsed"; raw: string; hosts: string[] };

/** A repo file whose hosts hold more than one version, and its versions. */
export interface AggregateRepoFile {
  item_id: ItemIdRepoFile;
  variants: AggregateVariants;
}

export interface AggregateViewResponse {
  generation: number;
  /** The session file's save state as of this view. */
  autosave: AutosaveState;
  can_undo: boolean;
  can_redo: boolean;
  containerfile_preview: string;
  session_is_sensitive: boolean;
  summary: AggregateSummary;
  sections: AggregateSection[];
  /** Each section's rows by bucket, keyed by section id. */
  stats: Record<string, AggregateSectionStats>;
  /** As `ViewResponse.batch_exclude_targets`. */
  batch_exclude_targets: Record<string, number>;
  fcontext_rules: AggregateFcontextRow[];
  repo_groups: RepoGroupInfo[];
  /** Each repo file whose hosts hold more than one version. */
  repo_files: AggregateRepoFile[];
  repo_conflict_count: number;
  /** The read-only sysctl panel; always `aggregate` on a fleet. */
  sysctl: SysctlViewDto;
  /** One row per class path. */
  machine_state: MachineStateRowDto[];
  machine_state_steps: ProvisioningStepDto[];
  machine_state_notices: ExportWarning[];
  /**
   * The accounts whose ids differ across the hosts (spec § 9.2,
   * "Accounts"); empty when there is none.
   */
  users_groups: FleetAccount[];
  /**
   * Packages the export leaves out as not carried, as the single-host view
   * sends them (spec § 10).
   */
  not_carried_packages: NotCarriedRow[];
  /** The pre-export notice for the rows with `owns_enabled_unit`, or null. */
  not_carried_notice: ExportWarning | null;
  /** As the single-host view sends them. Absent when there are none. */
  tmpfiles_missing_owners?: TmpfilesMissingOwner[];
  /** As the single-host view sends it, when any host's scan left it out. */
  default_certificate_left_out?: boolean;
}

/** Rust: `FleetAccountDto`, an account whose ids differ across a fleet. */
export interface FleetAccount {
  namespace: "user" | "group";
  name: string;
  /** The id the image creates it with; null when none was left to pin. */
  pinned_id: number | null;
  other_ids: { id: number; hosts: string[] }[];
  directories: string[];
  source: "local_files" | "directory";
}

export interface LineRange {
  start: number;
  count: number;
}

export interface DiffChange {
  kind: string; // "equal" | "delete" | "insert"
  content: string;
}

export interface DiffHunk {
  base_range: LineRange;
  target_range: LineRange;
  changes: DiffChange[];
}

export interface DiffStats {
  total_changes: number;
  insertions: number;
  deletions: number;
}

export interface AggregateDiffRequest {
  item_id: ItemId;
  base: string;
  target: string;
}

export interface AggregateDiffResponse {
  base_hash: string;
  target_hash: string;
  base_hosts: string[];
  target_hosts: string[];
  hunks: DiffHunk[];
  stats: DiffStats;
}

// --- Group metadata types (from GET /api/groups) ---

/** Metadata for a single section within a group. */
export interface SectionMetaDto {
  id: string;
  /**
   * Absent when the section's name is a key the UI catalog resolves from
   * `id` (`catalog/sectionText.ts`).
   */
  label?: string;
  is_triage: boolean;
}

/** Metadata for a section group, consumed by the sidebar. */
export interface SectionGroupMeta {
  slug: string;
  label: string;
  sections: SectionMetaDto[];
  has_actionable_sections: boolean;
}

// --- Error type ---

/**
 * The text an error body shows. A refusal whose `error` is a catalog key
 * (`row_locked`, `kernel_argument_names_differ`) carries no display text:
 * its sentence comes from the catalog, filled from the body's typed
 * fields (`name`, `value`). Any other `error` is the server's own message
 * and shows as sent.
 */
export function errorText(body: { error: string }): string {
  if (!isCatalogKey(body.error)) return body.error;
  const { error, ...fields } = body as { error: string } & Record<string, unknown>;
  return catalogSentence({ ...fields, kind: error });
}

export class ApiError extends Error {
  status: number;
  body: { error: string };

  constructor(status: number, body: { error: string }) {
    super(errorText(body));
    this.name = "ApiError";
    this.status = status;
    this.body = body;
  }
}
