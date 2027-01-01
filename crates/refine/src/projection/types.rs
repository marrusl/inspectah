use serde::{Deserialize, Serialize};

use crate::baseline_summary::BaselineSummary;
use crate::types::{
    ItemId, RefinedFlatpak, RefinedQuadlet, RefinedTunedSelection, RepoProvenance, RepoTier,
};
use inspectah_core::crontab::CronLine;
use inspectah_core::locale::{LocaleOutcome, LocaleSettings};
use inspectah_core::timezone::TimezoneOutcome;
use inspectah_core::types::Disposition;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::config::{ConfigCategory, ConfigShadow};
use inspectah_core::types::containers::ComposeService;
use inspectah_core::types::declined::{DeclinedReason, DeclinedWarning};
use inspectah_core::types::ownership::PathRecord;
use inspectah_core::types::rpm::{VersionChange, VersionChangeDirection};
use inspectah_core::types::scheduled::CronPeriod;
use inspectah_core::types::task_outcome::{AtJobOutcome, CronFileOutcome, LocalTimerOutcome};
use inspectah_core::types::unit_finding::FindingReason;
use inspectah_core::types::units::{
    InstallUnknown, LinkRelation, ManualLinkCause, MemberLinks, PresetDefault, SystemdDropIn,
    UnitName, UnitState,
};
use inspectah_core::types::users::{LocalUserDelivery, UserGroupDecision};
use inspectah_pipeline::classify::TriageTag;
use inspectah_pipeline::export_warning::ExportWarning;
use inspectah_pipeline::render::tmpfiles_accounts::MissingOwner;
use inspectah_pipeline::render::unit_plan::{AdvisoryReason, OmissionReason};
use inspectah_pipeline::render::users::CredentialsInImage;

// ── Decision projection ──────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionProjection {
    /// One row per unit state change (§ 11.1).
    pub unit_states: Vec<UnitStateView>,
    /// One row per drop-in or full shadow, whether or not its unit has a
    /// state change row.
    pub unit_dropins: Vec<DropInView>,
    /// One row per administrator's mount, automount or swap unit. These
    /// rows have no toggle.
    pub mount_findings: Vec<MountFindingView>,
    /// One row per link inspectah reports and does not carry (§ 11.1).
    /// These rows have no toggle.
    pub manual_links: Vec<ManualLinkView>,
    /// One row per unit whose `[Install]` cannot be relied on (§ 11.1).
    /// These rows have no toggle.
    pub undetermined_installs: Vec<UndeterminedInstallView>,
    /// The default target the host sets, with its toggle (§ 11.1), or
    /// `None` when the snapshot records none.
    pub default_target: Option<DefaultTargetView>,
    /// The included config rows whose file the export does not write, by
    /// the row's own `path`: only an included row offers a file, so the
    /// row is the included config entry at that path.
    pub config_withheld: Vec<ConfigWithheldView>,
    pub quadlets: Vec<RefinedQuadlet>,
    /// The included quadlet rows whose unit the export does not copy, by
    /// the row's own `path` (containerfile simplification spec § 7.5): a
    /// unit under a directory the base holds as a link.
    pub quadlet_withheld: Vec<QuadletWithheldView>,
    pub flatpaks: Vec<RefinedFlatpak>,
    pub tuned: Vec<RefinedTunedSelection>,
    /// One row per cron file and personal crontab, in the snapshot's order.
    pub cron_files: Vec<CronFileView>,
    /// One row per timer in the page's Local timers group, in the
    /// snapshot's order.
    pub local_timers: Vec<LocalTimerView>,
    pub repo_groups: Vec<RepoGroup>,
    pub version_changes: Vec<VersionChange>,
    pub users_groups: Vec<UserGroupDecision>,
    /// The users section's delivery switch, `Provisioning` when the
    /// snapshot has no users section.
    pub local_user_delivery: LocalUserDelivery,
    /// What the export writes into the image that the scan kept with
    /// Preserve, from the users plan the audit reports read.
    pub credentials_in_image: CredentialsInImage,
    /// Users the Image-delivery block creates that get neither a password on
    /// the `chpasswd` line nor an `authorized_keys` line, in plan order.
    /// Empty under Provisioning.
    pub image_users_without_login: Vec<String>,
    pub is_sensitive: bool,
    pub baseline_summary: BaselineSummary,
    /// The packages the export leaves out as not carried, as its
    /// `# Not carried` block lists them and in that order.
    pub not_carried: Vec<NotCarriedRow>,
    /// The notice the export sends for the rows that own an enabled unit.
    pub not_carried_notice: Option<ExportWarning>,
    /// The carried tmpfiles.d lines that name a user or group the image
    /// does not create, which `systemd-tmpfiles` skips at boot: the rows
    /// the export's Containerfile and audit reports name, in that order.
    pub tmpfiles_missing_owners: Vec<MissingOwner>,
    /// Every request for a unit inspectah generates that the plan does not
    /// write, for the scheduled or flatpak row that asked for it (§ 11.1).
    pub declined_generated: Vec<DeclinedGeneratedView>,
    /// The included unmanaged-file rows whose file the export does not
    /// write, by the row's own `path` (§ 10.2, § 11.1): a file under
    /// `/etc/systemd/system`, withheld as `UnmanagedUnitPath`.
    pub unmanaged_withheld: Vec<UnmanagedWithheldView>,
}

/// A cron file or a personal crontab, without its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronFileView {
    /// The path as the snapshot records it: the `ItemId::CronJob` key.
    pub path: String,
    /// The path on the host, with its leading `/`.
    pub host_path: String,
    /// The row's switch, on a personal crontab the export can carry
    /// (`CronJob::has_switch`), and `None` on every other row.
    pub switch: Option<CrontabSwitchView>,
    /// What the image does with the file, or `None` for one that comes
    /// with its package and has no Configuration Files row: the export
    /// does not touch it.
    pub outcome: Option<CronFileOutcome>,
    /// The row that can make cron run a copied file nothing runs: the
    /// `cronie` package's or `crond.service`'s. `None` for any other
    /// outcome, and when the page has no such row.
    pub runner_row: Option<ItemId>,
    /// The users this file's jobs run as who exist only once the machine
    /// is provisioned, in the file's order. Empty unless cron runs it.
    pub provisioned_users: Vec<ProvisionedCronUser>,
}

/// A user a cron file's jobs run as, created when the machine is
/// provisioned: cron skips the user's jobs until then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionedCronUser {
    pub name: String,
    /// One of the user's jobs in the file is `@reboot`.
    pub has_reboot_job: bool,
}

/// What the image does with a timer from `/etc/systemd/system`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalTimerView {
    /// The timer's Scheduled Tasks row, as [`timer_row_id`] names it.
    ///
    /// [`timer_row_id`]: super::timer_row_id
    pub id: String,
    pub outcome: LocalTimerOutcome,
    /// The row that decides the timer's file: its drop-in row in Systemd
    /// units when the file replaces a package's timer, its Configuration
    /// Files row otherwise. `None` when it has neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_row: Option<ItemId>,
}

/// The decision on a personal crontab the export can carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrontabSwitchView {
    pub disposition: Disposition,
    pub advisories: Vec<CarryAdvisory>,
}

/// The default target's row (§ 11.1): the recorded target, its toggle
/// (`ItemId::DefaultTarget`), and the plan's `declined` when the export
/// does not write its `set-default`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultTargetView {
    pub target: UnitName,
    pub disposition: Disposition,
    pub declined: Option<DeclinedView>,
}

/// An unmanaged-file row's `withheld` (§ 11.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmanagedWithheldView {
    /// The unmanaged row's `path`, as the row records it.
    pub path: String,
    pub withheld: WithheldView,
}

/// A quadlet row's `withheld`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuadletWithheldView {
    /// The quadlet row's `path`, as the row records it.
    pub path: String,
    pub withheld: WithheldView,
}

/// The row a generated unit's request came from (§ 11.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "row", rename_all = "snake_case")]
pub enum GeneratedRowView {
    /// The flatpak applications, which share one provisioning service.
    Flatpak,
}

/// A generated unit's request the plan declined, and the row to show it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclinedGeneratedView {
    pub row: GeneratedRowView,
    /// The unit the request would have enabled.
    pub unit: UnitName,
    pub declined: DeclinedView,
}

// ── Unit rows (§ 11.1) ───────────────────────────────────────────

/// Where the unit file behind a row is on the source host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FragmentView {
    /// Under the vendor directory only (for a mount finding: with no
    /// package known to own it).
    Vendor,
    /// Under `/etc/systemd/system` only.
    Local,
    /// A vendor file with a copy in `/etc/systemd/system` that replaces it.
    Shadowed,
    /// No unit file: a mask on a name that has none.
    Absent,
    /// No host recorded the unit's file: a fleet row whose state only
    /// hosts at their preset hold.
    Unrecorded,
}

/// How the Containerfile writes a command the plan declined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeclinedRenders {
    /// An `# Omitted:` line.
    Omitted,
    /// A `# FIXME:` line (§ 10.3).
    Fixme,
    /// An advisory block: how § 10.2 rule 7 renders a declined command.
    Advisory,
}

/// Why the export writes no command for a row, as the plan decided it
/// against the session's current snapshot (§ 11.1), and what to add by
/// hand. Independent of the row's `attention_reason`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclinedView {
    pub renders: DeclinedRenders,
    /// The reason as a wire key and typed fields; its sentence is the
    /// catalog's.
    pub reason: DeclinedReason,
    /// What to know before running the commands, shown between the sentence
    /// and them: the other units the unit's own command also switches.
    /// Absent when there is nothing to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<DeclinedWarning>,
    /// The commands the sentence introduces, one line each. Empty when it
    /// introduces none.
    pub commands: Vec<String>,
}

/// Why the export does not write a file a row offered (§ 11.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WithheldView {
    /// The stager withholds the file: the `WithheldWhy` variant's name and
    /// its text.
    Withheld { why: String, text: String },
    /// The offer's path is not a destination the stager accepts: the
    /// `PathError` variant's name and its text.
    Refused { rule: String, text: String },
}

/// One `Also=` member of a unit state row (§ 11.1): its name and what the
/// links on the source host say about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlsoView {
    pub unit: UnitName,
    pub links: MemberLinks,
}

/// One unit state change as refine shows it (§ 11.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitStateView {
    pub unit: UnitName,
    /// The type suffix, lowercase (`service`, `mount`, ...).
    pub kind: String,
    /// The template, when the unit is an instance (`getty@.service` for
    /// `getty@tty2.service`).
    pub instance_of: Option<UnitName>,
    pub current_state: UnitState,
    pub default_state: Option<PresetDefault>,
    pub fragment: FragmentView,
    /// The `/etc` unit file the row was recorded from, for a local or
    /// shadowed fragment.
    pub unit_file_path: Option<String>,
    pub owning_package: Option<String>,
    /// Every unit `Also=` reaches from this one, with what its links say
    /// (§ 11.1).
    pub also: Vec<AlsoView>,
    /// The row's install drop-ins under `/etc/systemd/system` (§ 11.1),
    /// and a drop-in ranked above `/etc` that hides one. A runtime drop-in
    /// the row records for what an instance reads is left out: it holds no
    /// `[Install]` ([`install_drop_in_role`]).
    ///
    /// [`install_drop_in_role`]: inspectah_pipeline::render::unit_plan::install_drop_in_role
    pub install_drop_ins: Vec<String>,
    /// The paths under `/etc` a template instance's enable needs in the
    /// export (§ 7.5, § 10.8).
    pub required_config: Vec<String>,
    /// The paths under `/var` that hold a template instance's data, which
    /// the image does not carry (§ 7.5, § 10.8).
    pub data_paths: Vec<String>,
    pub disposition: Disposition,
    pub triage: TriageTag,
    /// Every carry advisory of the row (§ 3.4 rule 4 of the aggregate
    /// contract convergence spec), as
    /// [`unit_row_advisories`](inspectah_pipeline::render::unit_plan::unit_row_advisories)
    /// computes them: wire keys and typed fields, never a sentence.
    pub advisories: Vec<CarryAdvisory>,
    /// Present when the plan writes no command for the row.
    pub declined: Option<DeclinedView>,
}

/// One drop-in or full shadow row (§ 11.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DropInView {
    pub entry: SystemdDropIn,
    pub triage: TriageTag,
    /// The parent unit's kind, lowercase; `None` when the parent's name is
    /// not a unit name.
    pub kind: Option<String>,
    /// Present when the export does not write the file this row offers.
    pub withheld: Option<WithheldView>,
    /// The scan's ownership record at the row's path, read-only
    /// ([`row_ownership`](super::row_ownership)).
    pub ownership: Option<PathRecord>,
}

/// An included config row whose file the export does not write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigWithheldView {
    /// The config row's `path`, as the row records it.
    pub path: String,
    pub withheld: WithheldView,
}

/// What a row with no toggle says, and what to add by hand (§ 11.1): a
/// link, install settings, or a mount, automount or swap unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingNoteView {
    /// The reason as a wire key and typed fields; its sentence is the
    /// catalog's.
    pub reason: FindingReason,
    /// What to know before running the commands. Absent when there is
    /// nothing to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<DeclinedWarning>,
    /// The commands the sentence introduces, one line each. Empty when it
    /// introduces none.
    pub commands: Vec<String>,
}

/// One administrator's mount, automount or swap unit (§ 11.1). No
/// `include`: the row has no toggle. No mount source: `unit_file_path`
/// names the config row that holds the scrubbed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountFindingView {
    pub unit: UnitName,
    /// `mount`, `automount` or `swap`.
    pub kind: String,
    /// The recorded state, enabled or masked; `None` when it is neither
    /// (the collector records no other state for these units).
    pub state: Option<UnitState>,
    pub mount_point: Option<String>,
    /// `local`, `shadowed`, `vendor` for an unowned vendor unit, `absent`
    /// for a mask with no unit file.
    pub fragment: FragmentView,
    /// The path of the config row that holds the unit file and its toggle,
    /// when the snapshot has one.
    pub unit_file_path: Option<String>,
    /// What the image does with the unit, and what to add by hand.
    pub note: FindingNoteView,
}

/// A link inspectah reports and does not carry, as refine shows it
/// (§ 11.1). No `include`: the row has no toggle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualLinkView {
    pub relation: LinkRelation,
    /// The unit whose dependency directory holds the link, or the alias
    /// name.
    pub parent: UnitName,
    pub unit: UnitName,
    /// Why the link is not carried; `undetermined` carries its reason.
    pub cause: ManualLinkCause,
    /// What the image has instead, and what to add by hand; while
    /// `not_applied` holds a path, that the export leaves the file out.
    pub note: FindingNoteView,
    /// For an install difference, the unit's install files the export
    /// does not stage, which keep the advisory out of the Containerfile
    /// (§ 7.4). Absent while it applies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_applied: Vec<String>,
}

/// A unit whose `[Install]` cannot be relied on, as refine shows it
/// (§ 11.1). No `include`: the row has no toggle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndeterminedInstallView {
    pub unit: UnitName,
    pub reason: InstallUnknown,
    /// The unit's install files under `/etc/systemd/system`.
    pub install_files: Vec<String>,
    /// What the image can have instead, and what to add by hand; while
    /// `not_applied` holds a path, that the export leaves the file out.
    pub note: FindingNoteView,
    /// The unit's install files the export does not stage, which keep the
    /// block out of the Containerfile (§ 7.4). Absent while it applies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_applied: Vec<String>,
}

/// One package the export leaves out as not carried: an auto package
/// nothing the image installs needs (`not_carried_packages`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotCarriedRow {
    /// The package's identity, as a `SetInclude` op names it. Including
    /// it carries the package; excluding it again lists it here again.
    pub item_id: ItemId,
    /// The name the `# Not carried` block prints: `name`, or `name.arch`
    /// when the list holds more than one arch of that name.
    pub display_name: String,
    /// Repository the package was installed from.
    pub source_repo: String,
    /// Units the package owns that the unit inventory records as
    /// enabled, sorted.
    pub enabled_units: Vec<String>,
    /// The package owns an enabled unit. Exactly these rows are the
    /// packages `not_carried_notice` names, so a client reads this and
    /// never decides it from `enabled_units` or the unit rows.
    pub owns_enabled_unit: bool,
    /// The scan recorded a changed file of this package on the source
    /// host, or on any host of a fleet.
    pub changed_files: bool,
    /// The `# Not carried` block names this row; it counts the rest in one
    /// line. True when the package owns an enabled unit or has changed
    /// files. A client shows these rows and counts the others, and never
    /// decides it itself.
    pub notable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoGroup {
    pub section_id: String,
    pub provenance: RepoProvenance,
    pub is_distro: bool,
    pub tier: RepoTier,
    pub package_count: usize,
    /// What the switch decides (§ 5.2 of the repo ownership spec).
    pub control: crate::types::RepoControl,
    /// The repo's decision: no repo op excluded it, or the last one
    /// included it (§ 5.1).
    pub kept: bool,
    /// The carriable entries this repo owns, and how many the projected
    /// snapshot includes.
    pub carriage_count: usize,
    pub carriage_included: usize,
    /// The destination of every entry this repo owns, carriable or not.
    /// Sorted.
    pub owns: Vec<String>,
}

// ── Reference projection ─────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ReferenceProjection {
    pub services: RefServices,
    pub version_changes: RefVersionChanges,
    pub containers: RefContainers,
    pub kernel_boot: RefKernelBoot,
    pub network: RefNetwork,
    pub storage: RefStorage,
    pub scheduled_tasks: RefScheduledTasks,
    pub non_rpm_software: Vec<GenericRefItem>,
    pub selinux: Vec<GenericRefItem>,
    pub collected: CollectedSections,
}

/// Which snapshot sections the scan collected at all. An empty
/// reference section means one of two different things, and only the
/// snapshot can tell them apart: the inspector collected nothing
/// (`data_unavailable`) or it collected a section that projects to no
/// rows (`zero_drift`) (§ 3.8).
#[derive(Debug, Clone, Copy, Default)]
pub struct CollectedSections {
    pub services: bool,
    pub containers: bool,
    pub network: bool,
    pub storage: bool,
    pub scheduled_tasks: bool,
    pub non_rpm_software: bool,
    pub kernel_boot: bool,
    pub selinux: bool,
}

// ── Services ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RefServices {
    pub divergent: Vec<RefServiceItem>,
    pub preset_matched_with_dropins: Vec<RefServiceItem>,
    pub preset_unknown_enabled: Vec<RefServiceItem>,
    pub preset_unknown_disabled: Vec<RefServiceItem>,
    pub standalone_dropins: Vec<RefDropInItem>,
    pub omitted: Vec<RefOmittedService>,
    pub advisories: Vec<RefServiceAdvisory>,
    pub warnings: Vec<RefServiceWarning>,
}

#[derive(Debug, Clone)]
pub struct RefServiceItem {
    pub unit: String,
    pub current_state: UnitState,
    pub default_state: Option<PresetDefault>,
    pub owning_package: Option<String>,
    pub dropin_contents: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RefDropInItem {
    pub unit: String,
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct RefOmittedService {
    pub unit: String,
    pub package: String,
    pub reason: OmissionReason,
}

#[derive(Debug, Clone)]
pub struct RefServiceAdvisory {
    pub unit: String,
    pub owning_package: String,
    pub reasons: Vec<AdvisoryReason>,
}

#[derive(Debug, Clone)]
pub struct RefServiceWarning {
    pub unit: String,
    pub message: String,
}

// ── Version changes ──────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RefVersionChanges {
    pub downgrades: Vec<RefVersionChangeItem>,
    pub upgrades: Vec<RefVersionChangeItem>,
    pub empty_reason: Option<EmptyReason>,
}

#[derive(Debug, Clone)]
pub struct RefVersionChangeItem {
    pub name: String,
    pub arch: String,
    pub host_version: String,
    pub base_version: String,
    pub host_epoch: String,
    pub base_epoch: String,
    pub direction: VersionChangeDirection,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EmptyReason {
    ZeroDrift,
    DataUnavailable,
}

// ── Containers ───────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RefContainers {
    pub quadlets: Vec<RefQuadletItem>,
    pub compose_files: Vec<RefComposeItem>,
    pub running_containers: Vec<RefRunningContainerItem>,
    pub flatpaks: Vec<RefFlatpakRefItem>,
}

#[derive(Debug, Clone)]
pub struct RefQuadletItem {
    pub name: String,
    pub image: String,
    pub path: String,
    pub content: String,
    pub ports: Vec<String>,
    pub volumes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RefComposeItem {
    pub path: String,
    pub services: Vec<ComposeService>,
    pub include: bool,
}

#[derive(Debug, Clone)]
pub struct RefRunningContainerItem {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub env: Vec<String>,
    pub mounts: Vec<ContainerMount>,
    pub restart_policy: String,
}

#[derive(Debug, Clone)]
pub struct ContainerMount {
    pub mount_type: String,
    pub source: String,
    pub destination: String,
}

#[derive(Debug, Clone)]
pub struct RefFlatpakRefItem {
    pub app_id: String,
    pub origin: String,
    pub branch: String,
    pub remote: String,
    pub remote_url: String,
}

// ── Kernel/boot ──────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RefKernelBoot {
    pub cmdline: Option<String>,
    pub tuned_active: Option<String>,
    /// The decision the active tuned profile travels under, so the row
    /// that shows it is the row that decides it (§ 3.8).
    pub tuned_disposition: Disposition,
    /// The host's locale and what the image gets from it. `None` when
    /// the export leaves the base's locale alone and the host sets none,
    /// or the host's could not be read.
    pub locale: Option<RefLocale>,
    /// The host's timezone and what the image gets from it. `None` when
    /// the scan recorded no zone.
    pub timezone: Option<RefTimezone>,
    /// Pointers at the `config.files` entries this section's subject
    /// matter lives in. The row mirrors the entry's decision rather than
    /// restating its content, so there is one decision per file and this
    /// surface is not a second place to make it.
    pub customizations_from_config: Vec<RefConfigRef>,
    pub alternatives: Vec<RefAlternativeEntry>,
}

/// The host's locale, by what the export does with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefLocale {
    /// The export changes the image's locale: the one outcome the
    /// Containerfile writes from ([`inspectah_core::locale::locale_outcome`]).
    Export(LocaleOutcome),
    /// The base already holds the host's settings, so the export writes
    /// nothing.
    MatchesBase(LocaleSettings),
}

/// The host's timezone, by what the export does with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefTimezone {
    /// The export links or refuses the zone: the one outcome the
    /// Containerfile writes from
    /// ([`inspectah_core::timezone::timezone_outcome`]).
    Export(TimezoneOutcome),
    /// The host runs at the base's zone, so the export writes nothing.
    MatchesBase(String),
}

/// A reference to a `config.files` entry, carried by whichever section
/// the file's subject matter belongs to.
#[derive(Debug, Clone)]
pub struct RefConfigRef {
    pub path: String,
    pub category: ConfigCategory,
    pub disposition: Disposition,
    /// Every op on a locked entry is refused, so a pointer row that
    /// dropped this would render a live control whose activation always
    /// fails.
    pub locked: bool,
    pub shadowed_by: Option<ConfigShadow>,
}

/// What a pointer row says about where the file's decision lives.
/// Every surface that renders one reads this, so they cannot diverge.
pub fn config_ref_summary(entry: &RefConfigRef) -> String {
    match entry.shadowed_by {
        Some(ConfigShadow::Units) => CONTROLLED_IN_SERVICE_DROP_INS.to_string(),
        Some(ConfigShadow::Repositories) => DECIDED_UNDER_REPOSITORIES.to_string(),
        None => DECIDED_UNDER_CONFIG_FILES.to_string(),
    }
}

/// Summary on a row that only points at the Configuration Files row
/// where the file is actually decided.
pub const DECIDED_UNDER_CONFIG_FILES: &str = "decided under Configuration Files";

/// Summary on a row whose file is carried by a `units.drop_ins`
/// entry. The Service Drop-ins row keyed by the same path is the one
/// decision, and the Configuration Files row is inventory.
pub const CONTROLLED_IN_SERVICE_DROP_INS: &str = "controlled in Service Drop-ins";

/// Summary on a row whose file is a `.repo` file or GPG key a repo owns.
/// The repo's switch under Repositories is the one decision, and the
/// Configuration Files row is inventory.
pub const DECIDED_UNDER_REPOSITORIES: &str = "decided under Repositories";

#[derive(Debug, Clone)]
pub struct RefAlternativeEntry {
    pub name: String,
    pub path: String,
    pub status: String,
}

// ── Network ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RefNetwork {
    pub connections: Vec<RefNMConnection>,
    pub firewall_zones: Vec<RefFirewallZone>,
    pub firewall_direct_rules: Vec<RefFirewallDirectRule>,
    pub static_routes: Vec<RefStaticRoute>,
    pub ip_routes: Vec<String>,
    pub ip_rules: Vec<String>,
    pub resolv_provenance: String,
    pub hosts_additions: Vec<String>,
    pub proxy_env: Vec<RefProxyEnv>,
    /// True when any connection was collected from ifcfg format
    /// (`/etc/sysconfig/network-scripts/`).
    pub has_ifcfg: bool,
}

#[derive(Debug, Clone)]
pub struct RefNMConnection {
    pub name: String,
    pub conn_type: String,
    pub method: String,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct RefFirewallZone {
    pub name: String,
    pub path: String,
    pub content: String,
    pub services: Vec<String>,
    pub ports: Vec<String>,
    pub rich_rules: Vec<String>,
    /// The scan's ownership record at `path`, read-only
    /// ([`row_ownership`](super::row_ownership)).
    pub ownership: Option<PathRecord>,
}

#[derive(Debug, Clone)]
pub struct RefFirewallDirectRule {
    pub ipv: String,
    pub table: String,
    pub chain: String,
    pub priority: String,
    pub args: String,
}

#[derive(Debug, Clone)]
pub struct RefStaticRoute {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct RefProxyEnv {
    pub source: String,
    pub line: String,
}

// ── Storage ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RefStorage {
    pub fstab_entries: Vec<RefFstabEntry>,
    pub mount_points: Vec<RefMountPoint>,
    pub lvm_volumes: Vec<RefLvmVolume>,
    pub credential_refs: Vec<RefCredentialRef>,
}

#[derive(Debug, Clone)]
pub struct RefFstabEntry {
    pub device: String,
    pub mount_point: String,
    pub fstype: String,
    pub options: String,
    pub include: bool,
    pub locked: bool,
    pub attention_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RefMountPoint {
    pub target: String,
    pub source: String,
    pub fstype: String,
    pub options: String,
}

#[derive(Debug, Clone)]
pub struct RefLvmVolume {
    pub vg_name: String,
    pub lv_name: String,
    pub lv_size: String,
}

#[derive(Debug, Clone)]
pub struct RefCredentialRef {
    pub credential_path: String,
    pub mount_point: String,
    pub source: String,
}

// ── Scheduled tasks ──────────────────────────────────────────────

/// The Scheduled Tasks rows by the page's groups.
#[derive(Debug, Clone, Default)]
pub struct RefScheduledTasks {
    /// Cron files with a Configuration Files row or no owning package, and
    /// personal crontabs.
    pub cron: Vec<GenericRefItem>,
    pub at: Vec<GenericRefItem>,
    /// Timers from `/etc/systemd/system`.
    pub local_timers: Vec<GenericRefItem>,
    /// Vendor timers, and cron files that come with their package.
    pub from_packages: Vec<GenericRefItem>,
}

/// What a cron row shows of its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronRowDetail {
    /// The file's jobs. Empty for a script directory, and for a file whose
    /// text the snapshot does not hold.
    pub jobs: Vec<CronLine>,
    pub period: Option<CronPeriod>,
    /// The path of the file's Configuration Files row, when it has one.
    pub config_path: Option<String>,
}

// ── Generic ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct GenericRefItem {
    pub id: String,
    pub key: String,
    pub summary: Option<String>,
    pub content: Option<String>,
    pub tags: Vec<String>,
    /// On a scheduled timer row only: the unit the timer is, so the row can
    /// link to its control. `None` on every other row, and on a timer
    /// whose `<name>.timer` is not a unit name.
    pub unit_link: Option<TimerUnitLink>,
    /// On a scheduled row only: which record the row describes, by its
    /// kind and its source. `None` on every other row.
    pub scheduled: Option<ScheduledSource>,
}

/// The record a scheduled row describes (§ 11.1): its kind and what
/// identifies it among records of that kind. Two rows can share a name
/// (a shadowed timer's `/etc` and vendor files), never a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledSource {
    /// A cron file, by its path.
    CronJob { path: String, detail: CronRowDetail },
    /// A collected timer, by its file's path; by its name when the
    /// snapshot records no path.
    Timer { path: String, name: String },
    /// An at job, by its spool file.
    AtJob {
        file: String,
        user: String,
        command: String,
        outcome: AtJobOutcome,
    },
}

/// The unit a scheduled timer row describes (§ 11.1). The row has no
/// include flag: the timer's state is its unit row's, when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerUnitLink {
    /// `<name>.timer`.
    pub unit: UnitName,
    /// Whether `unit_states` holds a row for `unit`: one row per state
    /// change, so this is whether the snapshot records a state change for
    /// the timer.
    pub unit_row: bool,
}
