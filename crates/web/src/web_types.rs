// inspectah-web/src/web_types.rs
//
// Presentation-layer DTOs returned by the web API. Extracted from handlers.rs
// so that contract snapshot tests and future consumers can reference them
// without pulling in handler internals.

use std::collections::HashMap;

use inspectah_core::crontab::CronLine;
use inspectah_core::types::Disposition;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::machine_state::{
    MachineStateMember, MachineStateReason, OverrideLevel, ProvisioningNotice, ProvisioningStep,
    RecreatedBy,
};
use inspectah_core::types::ownership::PathRecord;
use inspectah_core::types::scheduled::CronPeriod;
use inspectah_core::types::sysctl::SysctlDir;
use inspectah_core::types::task_outcome::{AtJobOutcome, CronFileOutcome};
use inspectah_core::types::units::UnitName;
use inspectah_core::types::users::{LocalUserDelivery, UserGroupDecision};
use inspectah_pipeline::classify::TriageTag;
use inspectah_pipeline::export_warning::ExportWarning;
use inspectah_pipeline::render::tmpfiles_accounts::MissingOwner;
use inspectah_pipeline::render::users::CredentialsInImage;
use inspectah_refine::baseline_summary::BaselineSummary;
use inspectah_refine::projection::{
    AlsoView, DeclinedGeneratedView, DeclinedView, FragmentView, LocalTimerView, ManualLinkView,
    MountFindingView, NotCarriedRow, ProvisionedCronUser, UndeterminedInstallView, WithheldView,
};
use inspectah_refine::types::{
    ItemId, RefineStats, RefinedConfig, RefinedPackage, RepoControl, RepoOwnedEntry,
    RepoProvenance, RepoTier,
};
use serde::{Deserialize, Serialize};

// -- Non-RPM DTOs (language packages + unmanaged files for the frontend) ----

/// A single language package within an environment.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LanguagePackageDto {
    pub name: String,
    pub detected_version: String,
    pub pinned: bool,
}

/// A language package environment (pip venv, npm project, gem project)
/// projected for the view response.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LanguagePackageEnvDto {
    pub ecosystem: String,
    pub path: String,
    pub method: String,
    pub packages: Vec<LanguagePackageDto>,
    pub confidence: String,
    pub manifest_basis: String,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
    pub has_c_extensions: bool,
    pub system_site_packages: bool,
}

/// Provenance signals for an unmanaged file.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProvenanceSignalsDto {
    pub file_type: String,
    pub last_modified: u64,
    pub uid: u32,
    pub gid: u32,
    pub permissions: String,
    pub mutability: bool,
    pub writable_mount: bool,
    pub service_working_dir: bool,
}

/// A single unmanaged file discovered by --include-unmanaged.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UnmanagedFileItemDto {
    pub path: String,
    pub size: u64,
    pub is_var_path: bool,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
    pub provenance: ProvenanceSignalsDto,
    /// Why the export does not write this included file, as the config
    /// rows' `withheld` says it (§ 11.1). Absent when the file is written
    /// or the row is excluded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<WithheldView>,
    /// The scan's host ownership record at this row's path (owner,
    /// group, mode and the clamp), read-only: no op writes it. Absent when
    /// the scan recorded none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ownership: Option<PathRecord>,
}

/// Directory group for unmanaged files.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UnmanagedFileGroupDto {
    pub directory: String,
    pub items: Vec<UnmanagedFileItemDto>,
}

// -- Reference section DTOs (presentation layer only) ---------------------

/// Serde helper: skip serializing `false` booleans.
fn is_false(v: &bool) -> bool {
    !*v
}

/// Serde helper for a key that is absent, `null` or a value: a present
/// key, `null` included, is `Some`. Plain `Option<Option<T>>` reads
/// `null` as absent.
fn present_or_null<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReferenceSection {
    pub id: String,
    /// Absent when the section's name is a key the UI catalog resolves
    /// from `id` (`catalog/sectionText.ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub items: Vec<ContextItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subsections: Vec<ContextSubsection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty_reason: Option<String>,
    /// True when the network section has ifcfg-format connections.
    /// Only meaningful for the `network` section; false for all others.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_ifcfg: bool,
    /// Deprecation note text when ifcfg connections are present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ifcfg_note: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContextSubsection {
    pub id: String,
    /// Absent when the group's name is a key the UI catalog resolves
    /// from `<section id>.<id>` (`catalog/sectionText.ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub items: Vec<ContextItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ContextItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub detail: Option<String>,
    pub searchable_text: String,
    /// The decision that governs this row, when the row is the place
    /// the decision is made. Absent on a row that only reports (§ 3.8).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<ContextDecision>,
    /// On a scheduled timer row only: the unit the timer is, serialized
    /// as the row's `unit` and `unit_row` fields (§ 11.1). Absent on every
    /// other row.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub unit_link: Option<ContextUnitLink>,
    /// On a cron row only: what it shows of its file, serialized as the
    /// row's `jobs`, `period` and `config_path` fields.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub cron: Option<ContextCronFile>,
    /// On an at job's row only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_job: Option<ContextAtJob>,
    /// On a firewall zone row only: the scan's host ownership record at
    /// the zone's path (owner, group, mode and the clamp), read-only.
    /// `Some(None)` serializes as `null`, so a zone row the scan recorded
    /// nothing for still says so; `None` (every other row) omits the key.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_or_null"
    )]
    pub ownership: Option<Option<PathRecord>>,
}

/// The unit a scheduled timer row describes, so the row can link to the
/// unit row that holds the timer's state. The timer row itself has no
/// include flag.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContextUnitLink {
    /// `<name>.timer`.
    pub unit: UnitName,
    /// Whether `unit_states` holds a row for `unit`.
    pub unit_row: bool,
}

/// What a cron row shows of its file, from text the snapshot holds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContextCronFile {
    /// The file's jobs. Empty for a script directory, and for a file whose
    /// text the snapshot does not hold.
    pub jobs: Vec<CronLine>,
    /// The period of a script in `/etc/cron.hourly` and the like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<CronPeriod>,
    /// The path of the file's Configuration Files row, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
}

/// An at job as the scan recorded it. No op changes what the image does
/// with one, so its outcome is here and not in the view.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContextAtJob {
    /// The user who queued it, or empty when the scan recorded none.
    pub user: String,
    /// The command, or empty when the scan recorded none.
    pub command: String,
    pub outcome: AtJobOutcome,
}

/// The decision a reference row carries, keyed by the same [`ItemId`]
/// an `/api/op` payload names, so the row that shows a decision and the
/// op that changes it cannot disagree about which entity they mean.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContextDecision {
    pub item_id: ItemId,
    /// The disposition of the row the decision governs.
    pub disposition: Disposition,
    /// `Disposition::level(false)` of that row.
    pub level: OverrideLevel,
}

/// Create a `ReferenceSection` with empty subsections.
pub fn reference_section(
    id: &str,
    display_name: &str,
    items: Vec<ContextItem>,
) -> ReferenceSection {
    ReferenceSection {
        id: id.to_string(),
        display_name: Some(display_name.to_string()),
        items,
        subsections: Vec::new(),
        empty_reason: None,
        has_ifcfg: false,
        ifcfg_note: None,
    }
}

// -- Repo group + view response DTOs --------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RepoGroupInfo {
    pub section_id: String,
    pub provenance: RepoProvenance,
    pub is_distro: bool,
    pub tier: RepoTier,
    /// The visible count over `view.packages` (§ 3.2). Never the
    /// denominator of a control -- see the three fields below for that.
    /// It holds locked packages too.
    pub package_count: usize,
    /// The packages in `view.packages` that this repo's switch decides:
    /// actionable and not locked (§ 3.2).
    pub listed_count: usize,
    /// Of those, the ones currently included.
    pub listed_included: usize,
    /// The dependencies from this repo that `view.packages` leaves out: dnf
    /// installs each with what needs it, so none is named in the export.
    pub dependency_count: usize,
    /// What the switch decides (§ 5.2 of the repo ownership spec). `none`
    /// renders no switch.
    pub control: RepoControl,
    /// The repo's decision: no repo op excluded it, or the last one
    /// included it (§ 5.1). Renamed from `enabled`, which collided with
    /// the host's `enabled=` and read as if it said what the files do.
    pub kept: bool,
    /// The carriable entries this repo owns, and how many of them the
    /// projected snapshot includes.
    pub carriage_count: usize,
    pub carriage_included: usize,
    /// The destination of every entry this repo owns, carriable or not;
    /// each is the `destination` of one `repo_owned` entry. Sorted.
    pub owns: Vec<String>,
}

/// A classified unit state change, projected for the view response
/// (§ 11.1). The name keeps "Service" from before units of every kind.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ServiceDecisionDto {
    pub unit: String,
    /// The type suffix, lowercase (`service`, `socket`, `mount`, ...).
    pub kind: String,
    /// The template, when the unit is an instance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
    pub fragment: FragmentView,
    /// The `/etc` unit file, for a local or shadowed fragment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_file_path: Option<String>,
    /// Present when the export writes no command for the row: how the
    /// Containerfile renders it, the reason's name and its text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined: Option<DeclinedView>,
    pub triage: TriageTag,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories (`unit_row_advisories`).
    pub advisories: Vec<CarryAdvisory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owning_package: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_state: Option<String>,
    pub current_state: String,
    /// Every unit `Also=` reaches from this one, with what its links on
    /// the source host say. Absent when there is none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<AlsoView>,
    /// The unit's install drop-ins under `/etc/systemd/system`. Absent
    /// when there is none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub install_drop_ins: Vec<String>,
    /// The paths under `/etc` a template instance's enable needs in the
    /// export. Always present, empty for a unit that is not an instance.
    pub required_config: Vec<String>,
    /// The paths under `/var` that hold a template instance's data, which
    /// the image does not carry. Always present, empty when none.
    pub data_paths: Vec<String>,
}

/// A classified service drop-in override, projected for the view response.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DropInDecisionDto {
    pub unit: String,
    pub path: String,
    pub triage: TriageTag,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories: `full_shadow` on a full shadow.
    pub advisories: Vec<CarryAdvisory>,
    /// Shadow type (e.g. "full_shadow", "drop_in") when this drop-in
    /// overrides a service unit file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_type: Option<String>,
    /// The parent unit's kind, lowercase; absent when the parent's name is
    /// not a unit name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Present when the export does not write the file this row offers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<WithheldView>,
    /// The paths of the config rows this drop-in's destination shadows,
    /// so a `"units"` config row joins on its own `path`, an ostree
    /// scan's relative spelling included.
    pub config_paths: Vec<String>,
    /// The scan's host ownership record at this row's path (owner,
    /// group, mode and the clamp), read-only: no op writes it. Absent when
    /// the scan recorded none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ownership: Option<PathRecord>,
}

/// A config row for the view response: the refined row as before, and
/// why the export does not write the file it offers, when it does not
/// (§ 11.1).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ConfigFileDto {
    #[serde(flatten)]
    pub row: RefinedConfig,
    /// `Disposition::level(false)` of `entry.disposition`.
    pub level: OverrideLevel,
    /// The row's carry advisories: a carried `nsswitch.conf`'s, which is the
    /// one single-host config row that can have any.
    pub advisories: Vec<CarryAdvisory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<WithheldView>,
}

/// A package row for the view response: the refined row, whose
/// `entry.disposition` is the decision, with its level and advisories.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PackageRowDto {
    #[serde(flatten)]
    pub row: RefinedPackage,
    /// `Disposition::level(false)` of `entry.disposition`, which drops
    /// `unknown_provenance` while a matched upload settles it
    /// (`RefineSession::upload_settles`).
    pub level: OverrideLevel,
    /// The row's carry advisories; a single-host package row has none.
    pub advisories: Vec<CarryAdvisory>,
}

/// An account row: the core row, which carries its `disposition`, with
/// its level and advisories.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UserGroupDecisionDto {
    #[serde(flatten)]
    pub row: UserGroupDecision,
    /// `Disposition::level(false)` of `disposition`.
    pub level: OverrideLevel,
    /// The row's carry advisories; a single-host account has none.
    pub advisories: Vec<CarryAdvisory>,
}

/// The default target's row (§ 11.1): the recorded target, its decision
/// (`ItemId::DefaultTarget`), and the plan's `declined` when the export
/// does not write its `set-default`, `null` when it does.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DefaultTargetDto {
    pub target: UnitName,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
    pub declined: Option<DeclinedView>,
}

/// A classified quadlet unit, projected for the view response.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct QuadletDecisionDto {
    pub path: String,
    pub name: String,
    pub image: String,
    pub triage: TriageTag,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Why the export does not copy this included unit (containerfile
    /// simplification spec § 7.5). Absent when the unit is copied or the
    /// row is excluded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<WithheldView>,
}

/// A classified flatpak app, projected for the view response.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FlatpakDecisionDto {
    pub app_id: String,
    pub remote: String,
    pub branch: String,
    pub triage: TriageTag,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
    pub lifecycle: String,
}

// -- Sysctl panel DTOs (read-only; built by `sysctl_view::project_sysctl`) --
//
// The sysctl panel explains the host's sysctl search path. It holds no
// decision: no disposition, no item id and nothing an op can target. Each
// `/etc` sysctl file is decided by its Configuration Files row, which
// `config_path` names. Values are raw host strings; the frontend renders
// them as text.

/// The sysctl panel for a view.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SysctlViewDto {
    /// Single host with a collected section.
    Host(SysctlHostView),
    /// Fleet aggregate: no explanation is merged.
    Aggregate,
    /// Single host whose `kernel_boot` or `sysctl` is `None`; `reason`
    /// is the kernel/boot degradation.
    Unavailable { reason: String },
}

/// One host's sysctl explanation and the facts derived from it.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysctlHostView {
    pub explanation: SysctlExplanationDto,
    pub vendor_replacements: Vec<VendorReplacementDto>,
    /// The sysctl files the image does not get.
    pub not_carried: Vec<NotCarriedDto>,
    /// Glob lines and unparsed lines, reported as written.
    pub as_written: Vec<AsWrittenLineDto>,
    /// Every collected file, sorted by (name, dir).
    pub files: Vec<SysctlFileDto>,
    pub tuned_active: Option<String>,
}

/// What systemd-sysctl would do on the host, or why it cannot be stated.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SysctlExplanationDto {
    /// `drift` holds the `differs` rows of `settings`, in key order.
    Resolved {
        settings: Vec<SysctlSettingDto>,
        drift: Vec<SysctlDriftDto>,
    },
    Unknown {
        inputs: Vec<UnknownInputDto>,
    },
}

/// A line in a sysctl file. `path` is the directory joined with the name;
/// `link_target` is set when the file was read through a link.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysctlLineRefDto {
    pub path: String,
    pub line: u32,
    pub link_target: Option<String>,
}

/// The outcome for one concrete key.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysctlSettingDto {
    /// The canonical `SysctlKey`.
    pub key: String,
    pub outcome: SysctlOutcomeDto,
    /// Earlier entries for this key, in apply order.
    pub overwritten: Vec<SysctlLineRefDto>,
}

/// What the last entry for a key does.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SysctlOutcomeDto {
    Writes {
        value: String,
        from: SysctlLineRefDto,
        runtime: RuntimeDto,
    },
    /// The last entry is an exclusion; `runtime` is `None` when the kernel
    /// did not list the key.
    Cancelled {
        by: SysctlLineRefDto,
        runtime: Option<String>,
    },
}

/// How the kernel's value compares with the value written.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuntimeDto {
    Matches,
    Differs { runtime: String },
    NotExposed,
}

/// A key the kernel runs at a value other than the one the files request.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysctlDriftDto {
    pub key: String,
    pub file_value: String,
    pub runtime: String,
    pub from: SysctlLineRefDto,
}

/// One input that makes the explanation unknown.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnknownInputDto {
    OutsideLink {
        path: String,
        target: String,
    },
    RedactedFile {
        path: String,
    },
    /// A machine-state file the scan did not read.
    WithheldFile {
        path: String,
    },
    /// `key` is the canonical `SysctlKey`.
    RedactedRuntime {
        key: String,
    },
}

/// An `/etc/sysctl.d` file that replaces the same-named vendor file.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct VendorReplacementDto {
    pub action: ReplacementAction,
    /// `/etc/sysctl.d/<name>`.
    pub path: String,
    /// `/usr/lib/sysctl.d/<name>`.
    pub vendor_path: String,
    pub carriage: CarriageDto,
}

/// Whether the admin file replaces the vendor file or masks it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ReplacementAction {
    Shadows,
    Masks,
}

/// How an `/etc` sysctl file reaches the image. `config_path` is the
/// Configuration Files row the panel links to: the file's own path, or
/// `/etc/sysctl.conf` for the package's `99-sysctl.conf` link.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CarriageDto {
    Carried {
        config_path: String,
    },
    /// Included, but the export refuses `config_path`; `reason` is the
    /// exporter's refusal text.
    Refused {
        config_path: String,
        reason: String,
    },
    Excluded {
        config_path: String,
    },
    Advisory {
        config_path: String,
    },
    NoConfigEntry,
}

/// A sysctl file the image does not get, and why.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NotCarriedDto {
    pub path: String,
    pub reason: NotCarriedReason,
}

/// Why a sysctl file is not carried.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotCarriedReason {
    /// A file in `/run/sysctl.d`.
    RuntimeDir,
    /// A file in `/usr/local/lib/sysctl.d`, carried only on the
    /// unmanaged-file path.
    UsrLocalLib,
    /// Included, but the export refuses `config_path`; `reason` is the
    /// exporter's refusal text.
    Refused {
        config_path: String,
        reason: String,
    },
    Excluded {
        config_path: String,
    },
    Advisory {
        config_path: String,
    },
    NoConfigEntry,
}

/// A line reported as written: a glob, which is not expanded, or a line
/// the parser could not read.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AsWrittenLineDto {
    GlobAssign {
        at: SysctlLineRefDto,
        pattern: String,
        value: String,
    },
    GlobExclude {
        at: SysctlLineRefDto,
        pattern: String,
    },
    Unparsed {
        at: SysctlLineRefDto,
        text: String,
    },
}

/// One collected sysctl file, without its content: the Configuration
/// Files row shows the content.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SysctlFileDto {
    pub path: String,
    pub dir: SysctlDir,
    pub body: SysctlFileBodyDto,
    /// Set when `carriage()` names a config entry.
    pub config_path: Option<String>,
}

/// What a collected file is.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SysctlFileBodyDto {
    Read {
        link_target: Option<String>,
    },
    Mask,
    OutsideLink {
        target: String,
    },
    /// A machine-state file the scan did not read.
    Withheld,
}

/// A classified tuned profile selection, projected for the view response.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TunedDecisionDto {
    pub active_profile: String,
    pub custom_profiles: Vec<String>,
    pub triage: TriageTag,
    /// The row's decision (convergence spec § 9.2).
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
}

/// A cron file or a personal crontab, projected for the view response:
/// what an op can change. Its jobs are on its `scheduled_tasks` row.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CronFileDto {
    /// The path as the snapshot records it: the `ItemId::CronJob` key.
    pub path: String,
    /// The path on the host, for display.
    pub host_path: String,
    /// What the image does with the file. Absent on a file that comes with
    /// its package and has no Configuration Files row, which the export
    /// does not touch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CronFileOutcome>,
    /// The row that can make cron run a copied file nothing runs: the
    /// `cronie` package's, for `cron_not_installed`, or `crond.service`'s,
    /// for `cron_service_not_enabled`. Absent when there is no such row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_row: Option<ItemId>,
    /// The users this file's jobs run as who are created when the machine
    /// is provisioned. Empty unless cron runs the file.
    pub provisioned_users: Vec<ProvisionedCronUser>,
    /// The row's switch. Its fields are on the row itself, and all absent
    /// on a cron file under `/etc` and on a personal crontab the export
    /// cannot carry.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub switch: Option<CrontabSwitchDto>,
}

/// The decision on a personal crontab the export can carry.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CrontabSwitchDto {
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The row's carry advisories, as wire keys and typed fields.
    pub advisories: Vec<CarryAdvisory>,
}

// -- Package group DTOs (group rendering for the web view) ------------------

/// Summary of an installed DNF group and its rendering state.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GroupInfo {
    pub name: String,
    pub member_count: usize,
    /// In `packages_added`, actionable, and not locked (§ 3.7).
    pub effective_member_count: usize,
    /// Of the effective members, those currently included.
    pub effective_included: usize,
    pub added_count: usize,
    pub locked_count: usize,
    pub optional_spillover_count: usize,
    pub render_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degradation_reason: Option<String>,
    pub members: Vec<GroupMemberInfo>,
}

/// A single member of an installed group.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GroupMemberInfo {
    pub name: String,
    pub locked: bool,
    pub overlap_groups: Vec<String>,
    pub in_base_image: bool,
}

/// Provenance of a package that appears in the individual zone due to
/// group rendering decisions (spillover, ungrouped, or degraded).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PackageProvenance {
    pub kind: String,
    pub group_name: String,
}

/// Where a kernel argument value comes from, when no host holds it: a
/// catalog label (kernel argument rows spec § 6.2, § 6.3).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ValueOrigin {
    /// The operator typed it in refine.
    TypedValue,
}

/// Why a kernel argument value cannot be shipped: a catalog label and
/// sentence (kernel argument rows spec § 5.2).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ValueUnavailable {
    /// A `"` no spelling closes.
    UnwritableKernelArgument,
}

/// One value of a single host's kernel argument row (spec § 6.3).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ArgumentValueDto {
    /// `value_option_hash` of the value: what `DiscardVariant` names.
    pub hash: String,
    /// The argument as written (§ 4.3), every occurrence.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<ValueOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<ValueUnavailable>,
}

/// One operator kernel argument row on a single host (spec § 6.3).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KernelArgumentDto {
    /// The row's `ItemId::KernelArgument` key.
    pub name: String,
    /// The row's decision.
    pub disposition: Disposition,
    /// How an include is offered: `Disposition::level(false)`.
    pub level: OverrideLevel,
    /// The host's own value.
    pub observed: ArgumentValueDto,
    /// The value the row ships when included: `observed`, unless a typed
    /// value is selected.
    pub selected: ArgumentValueDto,
}

/// The `/api/view` body. The first five fields are `RefinedView`'s wire
/// fields, listed here so each config row can carry its `withheld`; the
/// adapter destructures `RefinedView` whole, so a field added there does
/// not compile until it is placed here.
#[derive(Serialize, Deserialize)]
pub struct ViewResponse {
    pub packages: Vec<PackageRowDto>,
    pub config_files: Vec<ConfigFileDto>,
    pub containerfile_preview: String,
    pub stats: RefineStats,
    pub generation: u64,
    /// The outcome of the session's last save, as of this view (autosave
    /// spec § 2.3).
    pub autosave: inspectah_refine::autosave::AutosaveState,
    pub repo_groups: Vec<RepoGroupInfo>,
    /// One entry per destination of `rpm.repo_files` and `rpm.gpg_keys`:
    /// who owns it and what the export does with it. A config row with
    /// `shadowed_by: "repositories"` joins the entry whose
    /// `recorded_paths` holds its `path`.
    pub repo_owned: Vec<RepoOwnedEntry>,
    pub baseline_summary: BaselineSummary,
    pub version_changes: Vec<VersionChangeEntry>,
    pub unit_states: Vec<ServiceDecisionDto>,
    pub unit_dropins: Vec<DropInDecisionDto>,
    /// The administrator's mount, automount and swap units. No `include`:
    /// these rows have no toggle.
    pub mount_findings: Vec<MountFindingView>,
    /// The links inspectah reports and does not carry, `Also=` names
    /// included. No `include`: these rows have no toggle.
    pub manual_links: Vec<ManualLinkView>,
    /// The units whose `[Install]` cannot be relied on. No `include`:
    /// these rows have no toggle.
    pub undetermined_installs: Vec<UndeterminedInstallView>,
    /// The default target the export sets, with its toggle
    /// (`ItemId::DefaultTarget`). Absent when the snapshot records none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_target: Option<DefaultTargetDto>,
    pub quadlets: Vec<QuadletDecisionDto>,
    pub flatpaks: Vec<FlatpakDecisionDto>,
    /// Each request for a unit inspectah generates that the export does
    /// not write, with the scheduled or flatpak row it is shown on
    /// (§ 11.1). Always present; empty when nothing is declined.
    pub declined_generated: Vec<DeclinedGeneratedView>,
    /// The read-only sysctl panel. Always present.
    pub sysctl: SysctlViewDto,
    pub tuned: Vec<TunedDecisionDto>,
    /// Every cron file and personal crontab, in the snapshot's order: the
    /// `scheduled_tasks` row of each is `cron:<path>`. Always present.
    pub cron_files: Vec<CronFileDto>,
    /// What the image does with each timer in the Local timers group, by
    /// its `scheduled_tasks` row's id. Always present.
    pub local_timers: Vec<LocalTimerView>,
    /// A single host's operator kernel argument rows, in tally order.
    /// Always present; empty when the host has no operator argument, and
    /// on an aggregate session, whose arguments `/api/aggregate/view`
    /// serves.
    pub kernel_arguments: Vec<KernelArgumentDto>,
    pub users_groups_decisions: Vec<UserGroupDecisionDto>,
    /// The users section's delivery switch. Always present;
    /// `provisioning` when the snapshot has no users section.
    pub local_user_delivery: LocalUserDelivery,
    /// What the export writes into the image that the scan kept with
    /// Preserve, from the users plan the audit reports read: refine's
    /// notice shows one sentence for each flag that is set. Always
    /// present.
    pub credentials_in_image: CredentialsInImage,
    /// Users the Image-delivery block creates that get neither a password on
    /// the `chpasswd` line nor an `authorized_keys` line, in plan order.
    /// Empty under Provisioning. Always present.
    pub image_users_without_login: Vec<String>,
    pub package_groups: Vec<GroupInfo>,
    /// Per-package provenance keyed by `"name.arch"` for packages that appear
    /// in the individual zone due to group rendering decisions.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub package_provenances: HashMap<String, PackageProvenance>,
    /// Packages the export leaves out as not carried, in the order of its
    /// `# Not carried` block: unit owners first, then by name and arch.
    /// Always present; empty when nothing is listed or the snapshot cannot
    /// support the judgement. Contract:
    /// `process-docs/skills/not-carried-auto-packages.md`.
    pub not_carried_packages: Vec<NotCarriedRow>,
    /// The `notice` entry the export's `x-export-warnings` header will
    /// carry for the rows with `owns_enabled_unit`, or `null`.
    pub not_carried_notice: Option<ExportWarning>,
    /// The carried tmpfiles.d lines naming a user or group the image does
    /// not create, as the export's Containerfile and audit reports name
    /// them. Empty when absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tmpfiles_missing_owners: Vec<MissingOwner>,
    pub session_is_sensitive: bool,
    /// Language package environments (Tier 1 non-RPM). Empty when absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_packages: Vec<LanguagePackageEnvDto>,
    /// Unmanaged file groups (Tier 2, flag-gated). Empty when absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmanaged_files: Vec<UnmanagedFileGroupDto>,
    /// Whether --include-unmanaged was used at scan time.
    pub has_unmanaged_scan: bool,
    /// One row per machine-state class row: every `MachineState` config
    /// entry, every `config.withheld` row and every
    /// `unmanaged_files.withheld` row, sorted by path. Class rows are in
    /// no other list.
    pub machine_state: Vec<MachineStateRowDto>,
    /// The owed provisioning steps of the rows not overridden, as the
    /// export lists them.
    pub machine_state_steps: Vec<ProvisioningStepDto>,
    /// The class entries the next export's `x-export-warnings` carries.
    pub machine_state_notices: Vec<ExportWarning>,
    /// The scan left out the certificate at `mod_ssl`'s default path, whose
    /// key is never carried. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default_certificate_left_out: bool,
    /// Every slug `POST /api/batch-toggle/{slug}` accepts (each group with
    /// actionable sections and each triage section of one), with the
    /// number of rows its "Exclude all" would exclude. The sidebar offers
    /// the action only where it is above zero; the handler refuses a slug
    /// at zero with 422.
    pub batch_exclude_targets: std::collections::BTreeMap<String, usize>,
}

/// The `/api/op` answer: the view after the op, and the `warn` rows a
/// repo cascade or a group switch left unchanged (spec § 9.1), empty for
/// every other op.
#[derive(Serialize, Deserialize)]
pub struct OpResponse {
    #[serde(flatten)]
    pub view: ViewResponse,
    pub left_unchanged: Vec<ItemId>,
}

/// One machine-state row. The UI takes the control from `override`, the
/// notice line from `notice`, and the metadata line from
/// `content_captured`, `mode` and `size`; it never derives a member's
/// treatment from its path, member or reason.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MachineStateRowDto {
    pub path: String,
    pub member: MachineStateMember,
    pub reason: MachineStateReason,
    /// Whether the member names the machine (`CarriableMember::names_machine`,
    /// spec § 6.9): one host's copy stands for that host alone. False for
    /// every member that is not carriable.
    pub names_machine: bool,
    #[serde(rename = "override")]
    pub override_level: OverrideLevel,
    /// The row's decision, on a row that holds content. Absent on a
    /// withheld row, which has `never` and no disposition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition: Option<Disposition>,
    /// The row's carry advisories, on a row that holds content; absent on
    /// a withheld row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisories: Option<Vec<CarryAdvisory>>,
    /// False for every withheld row.
    pub content_captured: bool,
    /// Permission bits as four octal digits ("0600"), withheld rows only.
    pub mode: Option<String>,
    /// Withheld rows only.
    pub size: Option<u64>,
    pub notice: ProvisioningNoticeDto,
    /// The `SetInclude` target. Present exactly when `override` is `plain`
    /// or `warn` (spec § 9.2): a withheld or locked row names no op.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ItemId>,
    /// On a fleet row whose hosts hold more than one version of the file
    /// (`machine_state_varies`), each version with its hosts, in the
    /// aggregate row's form (spec § 9.2). Absent everywhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variants: Option<crate::aggregate_handlers::AggregateVariants>,
    /// On a fleet `Locked { machine_identity }` row only, each value its
    /// hosts hold, with those hosts, in the merge's rank order: refine is
    /// the one surface that shows them (spec § 6.9, § 9.2). Never sent on
    /// any other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<MachineStateValueDto>>,
    /// On a fleet row that holds content: the hosts that hold the file,
    /// sorted. Presence (spec § 6.1), so a host whose copy could not be
    /// read is here too, and in `unread_hosts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<String>>,
    /// On a fleet row that holds content: the hosts whose read of the
    /// file failed, sorted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_hosts: Option<Vec<String>>,
    /// On a fleet row that holds content: the fleet's hosts that never
    /// held the file, in the fleet's host order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent_hosts: Option<Vec<String>>,
    /// On a fleet row that holds content: the aggregate row's prevalence
    /// contract, from the same merged facts (spec § 9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prevalence: Option<crate::aggregate_handlers::AggregatePrevalenceDto>,
}

/// One value a fleet's hosts hold for a locked machine-identity file,
/// with those hosts.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MachineStateValueDto {
    pub hosts: Vec<String>,
    pub content: String,
}

/// A row's provisioning notice, with the owed step's display text.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProvisioningNoticeDto {
    Owed {
        step: ProvisioningStep,
        command: String,
    },
    Automatic {
        by: RecreatedBy,
    },
    None,
}

impl From<ProvisioningNotice> for ProvisioningNoticeDto {
    fn from(notice: ProvisioningNotice) -> Self {
        match notice {
            ProvisioningNotice::Owed { step } => Self::Owed {
                step,
                command: step.command().to_string(),
            },
            ProvisioningNotice::Automatic { by } => Self::Automatic { by },
            ProvisioningNotice::None => Self::None,
        }
    }
}

/// One owed provisioning step with the paths it covers.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProvisioningStepDto {
    pub step: ProvisioningStep,
    pub command: String,
    pub paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub struct VersionChangeEntry {
    pub name: String,
    pub arch: String,
    pub host_version: String,
    pub base_version: String,
    pub host_epoch: String,
    pub base_epoch: String,
    pub direction: String,
}

// -- Group metadata DTOs (sidebar section groups for the frontend) --------

/// Metadata for a single section group, consumed by the frontend sidebar.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GroupMetaDto {
    pub slug: String,
    pub label: String,
    pub sections: Vec<SectionMetaDto>,
    pub has_actionable_sections: bool,
}

/// Metadata for a single section within a group.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SectionMetaDto {
    pub id: String,
    /// Absent when the section's name is a key the UI catalog resolves
    /// from `id` (`catalog/sectionText.ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub is_triage: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kernel argument value labels are catalog keys, by their wire
    /// names (`process-docs/skills/catalog.md`).
    #[test]
    fn value_labels_are_catalog_keys() {
        for (label, key) in [
            (
                serde_json::to_value(ValueOrigin::TypedValue).unwrap(),
                "typed_value",
            ),
            (
                serde_json::to_value(ValueUnavailable::UnwritableKernelArgument).unwrap(),
                "unwritable_kernel_argument",
            ),
        ] {
            assert_eq!(label, serde_json::json!({ "kind": key }));
            assert!(
                inspectah_core::catalog::label(key).is_some(),
                "{key} has no catalog entry"
            );
        }
    }
}
