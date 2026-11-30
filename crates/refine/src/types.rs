use std::collections::{BTreeMap, HashMap};

use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::{AggregateSnapshotMeta, PrevalenceZone, RepoSourceEntry};
use inspectah_core::types::config::ConfigFileEntry;
use inspectah_core::types::containers::{FlatpakApp, QuadletUnit};
use inspectah_core::types::ownership::PathRecord;
use inspectah_core::types::rpm::PackageEntry;
use inspectah_core::types::units::{SystemdDropIn, UnitName, UnitStateChange};
use inspectah_core::types::users::LocalUserDelivery;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PackageTarget {
    pub name: String,
    pub arch: String,
}

impl PackageTarget {
    pub fn matches(&self, entry: &PackageEntry) -> bool {
        self.name == entry.name && self.arch == entry.arch
    }
}

impl std::fmt::Display for PackageTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.name, self.arch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ContentHash(String);

impl ContentHash {
    pub fn new(s: impl Into<String>) -> Result<Self, String> {
        let s = s.into();
        if s.len() != 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "invalid content hash: expected 64 hex chars, got {} chars",
                s.len()
            ));
        }
        Ok(Self(s))
    }

    pub fn from_content(content: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(content)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "key")]
pub enum ItemId {
    // RPM section
    Package {
        name: String,
        arch: String,
    },
    Repo {
        path: String,
    },
    ModuleStream {
        module_stream: String,
    },
    VersionLock {
        name_arch: String,
    },

    // Config section
    Config {
        path: String,
    },

    // Units section
    Unit {
        unit: UnitName,
    },
    DropIn {
        path: String,
    },
    /// The recorded default target (§ 7.6). It names no target of its
    /// own: the snapshot holds at most one.
    DefaultTarget,

    // Containers section
    Quadlet {
        path: String,
    },
    Compose {
        path: String,
    },
    Flatpak {
        app_id: String,
        remote: String,
        branch: String,
    },

    // Network section
    NMConnection {
        path: String,
    },
    FirewallZone {
        path: String,
    },

    // Kernel/boot section
    TunedSelection {
        profile: String,
    },

    // Scheduled section
    CronJob {
        path: String,
    },
    // A collected systemd timer has no item here: its row describes it, its
    // state is a `Unit` row, a local file a `Config` row, and an `/etc` copy
    // of a vendor timer a `DropIn` row (§ 8, § 7.7, § 11.1).
    AtJob {
        file: String,
    },
    GeneratedTimer {
        name: String,
    },

    // SELinux section
    SelinuxPort {
        protocol_port: String,
    },

    // Storage section
    Fstab {
        mount_point: String,
    },

    // Non-RPM section
    NonRpm {
        name: String,
    },

    // Language packages section
    LanguageEnv {
        ecosystem: String,
        path: String,
    },
    LanguagePackage {
        ecosystem: String,
        env_path: String,
        package: String,
    },

    // Unmanaged files section
    UnmanagedFile {
        path: String,
    },

    // Group section (new — group-aware rendering)
    Group {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "target")]
pub enum RefinementOp {
    // Unified include/exclude — canonical form (v2)
    SetInclude {
        item_id: ItemId,
        include: bool,
    },

    /// Set the users section's one delivery switch: whether the
    /// Containerfile also creates every local user.
    SetLocalUserDelivery {
        delivery: LocalUserDelivery,
    },
    UserPassword(UserPasswordOp),
    SelectVariant {
        item_id: ItemId,
        target: ContentHash,
    },
    EditVariant {
        item_id: ItemId,
        content: String,
        based_on: Option<ContentHash>,
    },
    DiscardVariant {
        item_id: ItemId,
        variant: ContentHash,
    },
    SetPackagePin {
        item_id: ItemId,
        pinned: bool,
    },
    SetBulkPackagePin {
        ecosystem: String,
        env_path: String,
        pinned: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "choice")]
pub enum UserPasswordOp {
    New {
        username: String,
        hash: Option<String>,
    },
    None {
        username: String,
    },
    Preserve {
        username: String,
    },
}

/// A single entry in the session timeline — either a refinement operation
/// (mutates the projected snapshot), a view directive (controls display
/// without changing the data plane), or a batch of operations that undo/redo
/// as a single atomic step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum TimelineEntry {
    Op(RefinementOp),
    View(ViewDirective),
    /// Multiple ops applied atomically — one cursor step for undo/redo.
    /// Used by batch-toggle (Include all / Exclude all).
    Batch {
        ops: Vec<RefinementOp>,
    },
}

/// View-plane directives that control how data is displayed without
/// modifying the projected snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "directive")]
pub enum ViewDirective {
    UngroupGroup { group_name: String },
}

/// Timeline entry with active flag for undo/redo UI.
/// The `#[serde(flatten)]` ensures the JSON is flat:
/// `{"kind":"Op","op":"SetInclude",...,"active":true}` instead of nested.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotatedTimelineEntry {
    #[serde(flatten)]
    pub entry: TimelineEntry,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoProvenance {
    /// Section present, enabled, has a source (`baseurl`/`metalink`/
    /// `mirrorlist`), and any `gpgkey=file://` paths it declares were
    /// captured in `rpm.gpg_keys`.
    Verified,
    /// Section present and enabled, but not fetchable as captured: no
    /// source, or a declared `gpgkey=file://` path missing from the
    /// captured GPG keys.
    Incomplete,
    /// Section present with `enabled = 0`.
    Disabled,
    /// Referenced by packages, but no section on the host -- likely
    /// removed or renamed since install.
    Stale,
    /// Pseudo repo (e.g. `@commandline`) or an empty id.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoTier {
    Distro,
    OfficialOptional,
    ThirdParty,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageBucket {
    Baseline,
    Site,
    Investigate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregateBucket {
    Investigate,
    Divergent,
    Partial,
    Universal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prevalence {
    pub count: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregateTriage {
    pub bucket: AggregateBucket,
    pub prevalence: Prevalence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum Triage {
    #[serde(rename = "single_host")]
    SingleHost(TriageBucket),
    #[serde(rename = "aggregate")]
    Aggregate(AggregateTriage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageAnnotation {
    SensitivePath,
    FirstBootProvisioned,
    RequiresProjectedPackage { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageReason {
    PackageBaselineMatch,
    PackageUserAdded,
    PackageVersionChanged,
    PackageProvenanceUnavailable,
    PackageLocalInstall,
    PackageNoRepoSource,
    PackageConfigCaptured,
    ConfigDefault,
    ConfigBaselineMatch,
    ConfigModified,
    ConfigUnowned,
    ConfigOrphaned,
    ServiceBaselineMatch,
    ServiceNonDefaultState,
    ServiceUnknownOrigin,
    ServiceDropInPresent,
    QuadletUserDeployed,
    QuadletPresentInBaseImage,
    FlatpakProvisionedOnFirstBoot,
    FlatpakIncompleteProvenance,
    TunedBaselineMatch,
    TunedNonDefaultProfile,
    TunedCustomProfile,
    TunedUnusualState,
    SensitivePath,
    PackagePlatformPlumbing,
    PackageInstallerDefault,
    PackageInstallerPromotedService,
    PackageInstallerPromotedConfig,
    PackageInstallerAmbiguous,
    PackageInstallerEvidenceUnavailable,
    Custom(String),
}

impl TriageReason {
    pub fn display_string(&self) -> &'static str {
        match self {
            Self::PackageBaselineMatch => "Matches base image",
            Self::PackageUserAdded => "User-added package",
            Self::PackageVersionChanged => "Version changed from base image",
            Self::PackageProvenanceUnavailable => "Unknown origin \u{2014} no baseline available",
            Self::PackageLocalInstall => "Locally installed RPM \u{2014} not from a repository",
            Self::PackageNoRepoSource => "Unknown origin \u{2014} no repository source",
            Self::PackageConfigCaptured => "Contents captured via config files",
            Self::ConfigDefault => "RPM default \u{2014} unmodified",
            Self::ConfigBaselineMatch => "Matches base image",
            Self::ConfigModified => "Modified from RPM default",
            Self::ConfigUnowned => "Not owned by any installed package",
            Self::ConfigOrphaned => "Orphaned \u{2014} owning package removed",
            Self::ServiceBaselineMatch => "Matches base image service state",
            Self::ServiceNonDefaultState => "Non-default service state",
            Self::ServiceUnknownOrigin => "Service not from any installed RPM",
            Self::ServiceDropInPresent => "Drop-in override present",
            Self::QuadletUserDeployed => "User-deployed container workload",
            Self::QuadletPresentInBaseImage => "Quadlet present in base image",
            Self::FlatpakProvisionedOnFirstBoot => "Flatpak provisioned at first boot",
            Self::FlatpakIncompleteProvenance => "Incomplete provenance for manifest",
            Self::TunedBaselineMatch => "Matches base image tuned profile",
            Self::TunedNonDefaultProfile => "Non-default tuned profile",
            Self::TunedCustomProfile => "Custom profile in /etc/tuned/",
            Self::TunedUnusualState => "Tuned in unusual state",
            Self::SensitivePath => "Security-sensitive path \u{2014} verify before including",
            Self::PackagePlatformPlumbing => "Platform plumbing \u{2014} excluded by boot chain",
            Self::PackageInstallerDefault => {
                "Installed by Anaconda, no active customization detected"
            }
            Self::PackageInstallerPromotedService => {
                "Installer package with active service and config"
            }
            Self::PackageInstallerPromotedConfig => "Installer package with modified configuration",
            Self::PackageInstallerAmbiguous => {
                "Installed by Anaconda \u{2014} review for user intent"
            }
            Self::PackageInstallerEvidenceUnavailable => {
                "Installer package \u{2014} evidence unavailable"
            }
            Self::Custom(_) => "See detail",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageTag {
    pub triage: Triage,
    pub primary_reason: TriageReason,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<TriageAnnotation>,
}

impl TriageTag {
    /// Returns the single-host bucket, or maps aggregate buckets to the closest
    /// single-host equivalent for filtering/counting purposes.
    pub fn bucket(&self) -> TriageBucket {
        match &self.triage {
            Triage::SingleHost(b) => *b,
            Triage::Aggregate(ft) => match ft.bucket {
                AggregateBucket::Investigate => TriageBucket::Investigate,
                AggregateBucket::Divergent => TriageBucket::Investigate,
                AggregateBucket::Partial => TriageBucket::Site,
                AggregateBucket::Universal => TriageBucket::Baseline,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedPackage {
    pub entry: PackageEntry,
    pub triage: TriageTag,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedConfig {
    pub entry: ConfigFileEntry,
    pub triage: TriageTag,
    /// The scan's ownership record at the entry's path, read-only
    /// ([`row_ownership`](crate::projection::row_ownership)). Absent when
    /// the scan recorded none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<PathRecord>,
}

/// A classified service state change with triage assignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedServiceState {
    pub entry: UnitStateChange,
    pub triage: TriageTag,
}

/// A classified systemd drop-in with triage assignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedDropIn {
    pub entry: SystemdDropIn,
    pub triage: TriageTag,
}

/// A classified quadlet unit with triage assignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedQuadlet {
    pub entry: QuadletUnit,
    pub triage: TriageTag,
}

/// A classified flatpak app with triage assignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedFlatpak {
    pub entry: FlatpakApp,
    pub triage: TriageTag,
}

/// A classified tuned profile selection with triage assignment.
///
/// One entry per host: bundles active profile + custom profile files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedTunedSelection {
    pub active_profile: String,
    pub custom_profiles: Vec<String>,
    pub triage: TriageTag,
    #[serde(default = "default_include")]
    pub include: bool,
}

fn default_include() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    Package,
    Config,
    Repo,
    User,
    Service,
    Quadlet,
    Flatpak,
    Tuned,
    ComposeContext,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionStats {
    pub kind: SectionKind,
    pub total: usize,
    /// Actionable findings the user is keeping.
    pub included: usize,
    /// Actionable findings the user has excluded. A decision, not a state.
    pub excluded: usize,
    /// Display-only findings the user was never offered a decision on.
    /// Counted apart from `excluded` so that bucket keeps meaning "the
    /// user excluded it", and so surfaces can report advisories directly
    /// instead of inferring them from a remainder.
    pub advisory: usize,
}

impl SectionStats {
    /// Bucket a section's findings into the three counts, which partition
    /// the section: `included + excluded + advisory == total`.
    ///
    /// The match is exhaustive on purpose. Counting both buckets off
    /// `is_included()` filed every advisory under `excluded`, so the stats
    /// bar claimed a decision the user never made and any advisory count
    /// derived as the remainder was structurally zero.
    /// A new `Disposition` variant has to fail to compile here rather than
    /// fall into a bucket by default.
    pub fn from_dispositions<'a>(
        kind: SectionKind,
        dispositions: impl Iterator<Item = &'a Disposition>,
    ) -> Self {
        let mut stats = SectionStats {
            kind,
            total: 0,
            included: 0,
            excluded: 0,
            advisory: 0,
        };
        for disposition in dispositions {
            stats.total += 1;
            match disposition {
                // The Config section's caller partitions machine-state rows
                // out before counting, so they never reach a bucket there;
                // anywhere else they are display-only, like advisories.
                Disposition::Decided { .. } if disposition.is_machine_state() => {
                    stats.advisory += 1
                }
                Disposition::Decided { include: true, .. } => stats.included += 1,
                Disposition::Decided { include: false, .. } | Disposition::Locked { .. } => {
                    stats.excluded += 1
                }
                // Inventory shares the advisory bucket: it is the other
                // display-only disposition, never a decision either. The
                // Config section does reach this arm -- a config file whose
                // path is a service drop-in the services section carries is
                // shadowed to inventory during collection -- so the bucket
                // choice is load-bearing, not theoretical.
                Disposition::Informational { .. } => stats.advisory += 1,
            }
        }
        stats
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionChangeSummary {
    pub kind: SectionKind,
    pub included: Vec<ItemId>,
    pub excluded: Vec<ItemId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefineStats {
    pub sections: Vec<SectionStats>,
    pub needs_review_count: usize,
    pub ops_applied: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub baseline_available: bool,
}

/// A repo section's effective member counts (§ 3.2): the projected
/// `packages_added` entries whose `source_repo` resolves to the section
/// (`Exact`/`Resolved` attribution), that are actionable, and that are not
/// locked -- computed before any display filter. `unlisted` is how many of
/// those effective members are absent from the filtered `view.packages`.
/// One definition, computed once per [`RefinedView`] and read through
/// [`crate::session::RefineSession::repo_effective`] by both the repo
/// no-op rule and `RepoGroupInfo`'s counts, so the two can never diverge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoEffective {
    pub member_count: usize,
    pub included: usize,
    pub unlisted: usize,
}

/// What a repo's switch decides (§ 5.2 of the repo ownership spec).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoControl {
    /// Members and carriage: the switch cascades to its effective members
    /// and moves its carriable files and keys.
    Full,
    /// Carriage only: its carriable files and keys, never its members. A
    /// distro or host-disabled repo that owns a file or key the export can
    /// carry.
    CarriageOnly,
    /// No switch: nothing the op could move.
    #[default]
    None,
}

/// A repo's decision, its carriage and its control, computed once per
/// [`RefinedView`] (§ 5.1). The no-op rule, the row and the switch read
/// this one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoState {
    pub control: RepoControl,
    /// No repo op excluded the repo, or the last one included it.
    pub kept: bool,
    /// The carriable destinations this repo owns.
    pub carriage_count: usize,
    /// Of those, how many the projected snapshot includes.
    pub carriage_included: usize,
}

impl Default for RepoState {
    /// A repo the view has no state for: no control, and kept, since no
    /// op can have excluded it.
    fn default() -> Self {
        Self {
            control: RepoControl::None,
            kept: true,
            carriage_count: 0,
            carriage_included: 0,
        }
    }
}

/// Which inventory a repo-owned entry is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoOwnedKind {
    RepoFile,
    GpgKey,
}

/// One owner of a repo-owned entry, as the view shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoOwner {
    /// The section, by exact spelling.
    pub section_id: String,
    /// The owner's row control; `none` when it has no row or no switch.
    pub control: RepoControl,
    pub kept: bool,
}

/// A section keeping an entry for an excluded owner (§ 6.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoKeeper {
    pub section_id: String,
    /// Set when the keeper is host-disabled and keeps the entry for this
    /// included package's `--enablerepo` install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enablerepo_package: Option<String>,
}

/// Why an owned entry has no owner (§ 3.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoOwnerCause {
    /// A single-host snapshot: redaction rewrote the reference that named
    /// it. `repo_files`: the repo files `snapshot.redactions` names, empty
    /// for a snapshot another version wrote.
    Redacted { repo_files: Vec<String> },
    /// An aggregate: no representative repo file names it. `hosts`: the
    /// hosts that have it. `redacted_repo_files`: as above, since a host's
    /// redaction can be the cause instead.
    Fleet {
        hosts: Vec<String>,
        redacted_repo_files: Vec<String>,
    },
}

/// What the export does with a repo-owned entry, and why (§ 7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RepoOwnedExport {
    /// Included and staged. `kept_by` names the sections keeping it for
    /// an excluded owner; empty when no owner is excluded.
    Ships { kept_by: Vec<RepoKeeper> },
    /// Carriable and excluded: by a repo op, or by the scan or aggregate
    /// default.
    NotShipped,
    /// A key the base image ships, with the package that ships it.
    BaseImage { package: String },
    /// A default repo file: never copied.
    DefaultRepoFile,
    /// A key the scan refused to store.
    Rejected {
        reason: inspectah_core::types::rpm::KeyRejection,
    },
    /// An entry no repo file in the snapshot, as stored, defines or names.
    NoOwner { cause: NoOwnerCause },
    /// Included, and withheld by the stager, with its reason.
    Withheld { reason: String },
}

/// One destination of `rpm.repo_files` or `rpm.gpg_keys`, with who owns
/// it and what the export does with it. The view lists one per
/// destination, whether or not any owner has a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoOwnedEntry {
    /// `Destination::new` of the path: the identity every join uses.
    pub destination: String,
    /// Every spelling the snapshot records at this destination: the
    /// inventory entries' paths and the paths of the config rows shadowed
    /// by it. A config row joins on its own `path` being in this list.
    pub recorded_paths: Vec<String>,
    pub kind: RepoOwnedKind,
    /// Every section that owns it, by exact spelling, sorted. Empty only
    /// for `export: no_owner`.
    pub owners: Vec<RepoOwner>,
    pub export: RepoOwnedExport,
    /// The scan's ownership record at `destination`, read-only
    /// ([`row_ownership`](crate::projection::row_ownership)). Absent when
    /// the scan recorded none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<PathRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedView {
    pub packages: Vec<RefinedPackage>,
    pub config_files: Vec<RefinedConfig>,
    pub containerfile_preview: String,
    pub stats: RefineStats,
    /// Effective-member counts per repo (§ 3.2), keyed by
    /// `RepoIndex::repo_identity`. Not part of the wire
    /// contract: the web `ViewResponse` lists `RefinedView`'s other fields
    /// itself and drops this one, an internal computation the session reads
    /// through `repo_effective`, not a field the client sees -- the client
    /// sees `RepoGroupInfo`'s three counts instead.
    #[serde(skip)]
    pub repo_effective: BTreeMap<String, RepoEffective>,
    /// Each repo's decision, carriage and control (§ 5.1), keyed by
    /// `RepoIndex::repo_identity`. Internal, like `repo_effective`: the
    /// client sees them on `RepoGroupInfo` and `repo_owned`.
    #[serde(skip)]
    pub repo_states: BTreeMap<String, RepoState>,
    /// One entry per repo-owned destination (§ 7.1). Internal: the web
    /// view lists it as `repo_owned`.
    #[serde(skip)]
    pub repo_owned: Vec<RepoOwnedEntry>,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesSummary {
    pub sections: Vec<SectionChangeSummary>,
    pub variants_changed: usize,
    pub is_dirty: bool,
}

impl RefineStats {
    /// Look up a section's stats by kind. Returns zeros if the section is absent.
    pub fn section(&self, kind: SectionKind) -> &SectionStats {
        static EMPTY: SectionStats = SectionStats {
            kind: SectionKind::Package, // placeholder, caller matches on kind
            total: 0,
            included: 0,
            excluded: 0,
            advisory: 0,
        };
        self.sections
            .iter()
            .find(|s| s.kind == kind)
            .unwrap_or(&EMPTY)
    }

    // Convenience accessors for the two sections that existing callers use most.
    pub fn total_packages(&self) -> usize {
        self.section(SectionKind::Package).total
    }
    pub fn included_packages(&self) -> usize {
        self.section(SectionKind::Package).included
    }
    pub fn excluded_packages(&self) -> usize {
        self.section(SectionKind::Package).excluded
    }
    pub fn total_configs(&self) -> usize {
        self.section(SectionKind::Config).total
    }
    pub fn included_configs(&self) -> usize {
        self.section(SectionKind::Config).included
    }
    pub fn excluded_configs(&self) -> usize {
        self.section(SectionKind::Config).excluded
    }
}

impl ChangesSummary {
    /// Look up a section's change summary by kind.
    pub fn section(&self, kind: SectionKind) -> Option<&SectionChangeSummary> {
        self.sections.iter().find(|s| s.kind == kind)
    }

    /// Convenience: collect excluded repo ItemIds as string section IDs.
    pub fn repos_excluded(&self) -> Vec<String> {
        self.section(SectionKind::Repo)
            .map(|s| {
                s.excluded
                    .iter()
                    .filter_map(|id| match id {
                        ItemId::Repo { path } => Some(path.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotatedOp {
    #[serde(flatten)]
    pub op: RefinementOp,
    pub active: bool,
}

/// Runtime context for aggregate-mode refine sessions.
///
/// Not serialized — this is derived from the snapshot at session creation time.
#[derive(Debug)]
pub struct AggregateContext {
    pub aggregate_meta: AggregateSnapshotMeta,
    pub zones: HashMap<ItemId, PrevalenceZone>,
    pub total_hosts: usize,
    /// false for aggregate-of-2 (zones suppressed, variant ops available),
    /// true for aggregate-of-3+ (zones active).
    pub zones_active: bool,
    /// Repo-source conflicts from the aggregate merge. Maps `name.arch` identity
    /// keys to the distinct repos with host counts. Only populated when the
    /// same package was installed from different repos across hosts.
    pub repo_conflicts: HashMap<String, Vec<RepoSourceEntry>>,
}

/// Operating mode of the refine session, determined at construction time
/// from the presence/absence of `AggregateSnapshotMeta` in the snapshot.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum RefineMode {
    SingleHost,
    Aggregate(AggregateContext),
}

#[derive(Debug, thiserror::Error)]
pub enum RefineError {
    #[error("unknown target: {0}")]
    UnknownTarget(String),
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("nothing to redo")]
    NothingToRedo,
    #[error("stale generation: expected {expected}, got {actual}")]
    StaleGeneration { expected: u64, actual: u64 },
    #[error("render failed: {0}")]
    RenderFailed(String),
    #[error("tarball error: {0}")]
    TarballError(String),
    #[error("snapshot load error: {0}")]
    SnapshotLoad(String),
    #[error("stale tarball: saved hash {saved_hash} does not match current hash {current_hash}")]
    StaleTarball {
        saved_hash: String,
        current_hash: String,
    },
    #[error("untrusted snapshot: {0}")]
    UntrustedSnapshot(String),
    #[error("archive safety violation: {0}")]
    ArchiveSafety(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("inventory item is not toggleable: {0}")]
    InventoryNotToggleable(String),
    #[error("advisory item is not toggleable: {0}")]
    AdvisoryNotToggleable(String),
    #[error("nothing to change: {0}")]
    NoopTarget(String),
    /// The op would carry a machine-state file the export cannot: a
    /// withheld member, whose content the snapshot does not hold, or an
    /// edit whose content is a private key or keytab. Never overridable.
    #[error("not carried: {0}")]
    NotCarriable(String),
    /// Removing an upload was refused because the snapshot's record of
    /// the staged file failed a confinement check. Display is the
    /// log-facing text; the HTTP boundary uses
    /// [`StagedFileRefusal::public_message`].
    #[error("refusing to remove a staged file: {}", .0.log_detail())]
    StagedFileRefused(StagedFileRefusal),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Which confinement check refused a staged-file removal.
///
/// Each reason has a fixed public wording that names no path, so what an
/// HTTP response says about a refusal is chosen here and not assembled
/// from whatever the snapshot recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagedFileRefusalReason {
    /// The session has no prepared upload directory to confine to.
    NoUploadDir,
    /// The recorded path has no final component.
    NoFileName,
    /// The recorded basename fails the staged-name allowlist.
    InvalidName,
    /// The recorded path's parent is not the upload directory.
    OutsideUploadDir,
    /// The name exists in the upload directory but is not a regular file.
    NotRegularFile,
}

impl StagedFileRefusalReason {
    fn public_text(self) -> &'static str {
        match self {
            Self::NoUploadDir => "no upload directory has been prepared",
            Self::NoFileName => "the snapshot records a path that names no file",
            Self::InvalidName => "the snapshot records a name that is not a valid staged filename",
            Self::OutsideUploadDir => {
                "the snapshot records it outside this session's upload directory"
            }
            Self::NotRegularFile => "it is not a regular file",
        }
    }
}

/// A refused staged-file removal, with what an HTTP response may say kept
/// apart from what only the server log may say.
///
/// The public half is the reason and, when the recorded name passed the
/// allowlist, the basename: the operator chose that name, and
/// [`StagedName`](inspectah_core::rpm_filename::StagedName) cannot hold a
/// path separator or a control byte. The log half may carry the upload
/// directory and any other host path, and never reaches a response.
#[derive(Debug)]
pub struct StagedFileRefusal {
    reason: StagedFileRefusalReason,
    basename: Option<inspectah_core::rpm_filename::StagedName>,
    log_detail: String,
}

impl StagedFileRefusal {
    /// Build a refusal. `log_detail` is for the server log only.
    pub fn new(
        reason: StagedFileRefusalReason,
        basename: Option<inspectah_core::rpm_filename::StagedName>,
        log_detail: String,
    ) -> Self {
        if let Some(name) = &basename {
            // Guaranteed by `StagedName`'s allowlist; asserted because the
            // public message relies on it.
            debug_assert!(
                !name.as_str().contains('/') && !name.as_str().chars().any(char::is_control),
                "a StagedName is a single printable path component"
            );
        }
        Self {
            reason,
            basename,
            log_detail,
        }
    }

    /// Which check refused the removal.
    pub fn reason(&self) -> StagedFileRefusalReason {
        self.reason
    }

    /// The text an HTTP response may carry: the reason and, when it passed
    /// the allowlist, the basename. Never a directory.
    pub fn public_message(&self) -> String {
        let why = self.reason.public_text();
        match &self.basename {
            Some(name) => format!("refusing to remove {}: {why}", name.as_str()),
            None => format!("refusing to remove a staged file: {why}"),
        }
    }

    /// The full detail for the server log, which may name host paths.
    pub fn log_detail(&self) -> &str {
        &self.log_detail
    }
}

#[cfg(test)]
mod triage_tests {
    use super::*;

    #[test]
    fn triage_bucket_serde_roundtrip() {
        let buckets = vec![
            TriageBucket::Baseline,
            TriageBucket::Site,
            TriageBucket::Investigate,
        ];
        for b in buckets {
            let json = serde_json::to_string(&b).unwrap();
            let back: TriageBucket = serde_json::from_str(&json).unwrap();
            assert_eq!(b, back);
        }
    }

    #[test]
    fn aggregate_triage_serde_roundtrip() {
        let ft = AggregateTriage {
            bucket: AggregateBucket::Divergent,
            prevalence: Prevalence {
                count: 42,
                total: 50,
            },
        };
        let json = serde_json::to_string(&ft).unwrap();
        let back: AggregateTriage = serde_json::from_str(&json).unwrap();
        assert_eq!(ft.bucket, back.bucket);
        assert_eq!(ft.prevalence.count, 42);
        assert_eq!(ft.prevalence.total, 50);
    }

    #[test]
    fn triage_tag_with_annotations() {
        let tag = TriageTag {
            triage: Triage::SingleHost(TriageBucket::Investigate),
            primary_reason: TriageReason::PackageLocalInstall,
            annotations: vec![TriageAnnotation::SensitivePath],
        };
        let json = serde_json::to_string(&tag).unwrap();
        assert!(json.contains("investigate"));
        assert!(json.contains("sensitive_path"));
    }
}

#[cfg(test)]
mod item_id_tests {
    use super::*;

    #[test]
    fn set_include_with_package_serde_roundtrip() {
        let op = RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
        };
        let json = serde_json::to_string(&op).unwrap();
        let back: RefinementOp = serde_json::from_str(&json).unwrap();
        assert_eq!(op, back);
    }

    #[test]
    fn set_include_with_unit_serde_roundtrip() {
        let op = RefinementOp::SetInclude {
            item_id: ItemId::Unit {
                unit: UnitName::try_from("sshd.service".to_string()).unwrap(),
            },
            include: true,
        };
        let json = serde_json::to_string(&op).unwrap();
        let back: RefinementOp = serde_json::from_str(&json).unwrap();
        assert_eq!(op, back);
    }

    #[test]
    fn item_id_package_split_fields_serde_roundtrip() {
        let id = ItemId::Package {
            name: "vim-enhanced".into(),
            arch: "aarch64".into(),
        };
        let json = serde_json::to_string(&id).unwrap();
        assert!(json.contains("vim-enhanced"));
        assert!(json.contains("aarch64"));
        let back: ItemId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn item_id_flatpak_serde_roundtrip() {
        let id = ItemId::Flatpak {
            app_id: "org.mozilla.Firefox".into(),
            remote: "flathub".into(),
            branch: "stable".into(),
        };
        let json = serde_json::to_string(&id).unwrap();
        let back: ItemId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn item_id_tuned_selection_serde_roundtrip() {
        let id = ItemId::TunedSelection {
            profile: "throughput-performance".into(),
        };
        let json = serde_json::to_string(&id).unwrap();
        let back: ItemId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn item_id_group_round_trip() {
        let id = ItemId::Group {
            name: "Development Tools".into(),
        };
        let json = serde_json::to_string(&id).unwrap();
        assert!(json.contains("Group"));
        let back: ItemId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn item_id_language_package_round_trip() {
        let id = ItemId::LanguagePackage {
            ecosystem: "npm".into(),
            env_path: "/usr/lib/node_modules".into(),
            package: "pm2".into(),
        };
        let json = serde_json::to_string(&id).unwrap();
        assert!(json.contains("LanguagePackage"));
        let back: ItemId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn set_package_pin_serde_roundtrip() {
        let op = RefinementOp::SetPackagePin {
            item_id: ItemId::LanguagePackage {
                ecosystem: "npm".into(),
                env_path: "/usr/lib/node_modules".into(),
                package: "pm2".into(),
            },
            pinned: true,
        };
        let json = serde_json::to_string(&op).unwrap();
        let back: RefinementOp = serde_json::from_str(&json).unwrap();
        assert_eq!(op, back);
    }

    #[test]
    fn set_bulk_package_pin_serde_roundtrip() {
        let op = RefinementOp::SetBulkPackagePin {
            ecosystem: "pip".into(),
            env_path: "/opt/venv".into(),
            pinned: false,
        };
        let json = serde_json::to_string(&op).unwrap();
        let back: RefinementOp = serde_json::from_str(&json).unwrap();
        assert_eq!(op, back);
    }

    #[test]
    fn test_anaconda_reason_serialization() {
        let cases = vec![
            (
                TriageReason::PackagePlatformPlumbing,
                "\"package_platform_plumbing\"",
            ),
            (
                TriageReason::PackageInstallerDefault,
                "\"package_installer_default\"",
            ),
            (
                TriageReason::PackageInstallerPromotedService,
                "\"package_installer_promoted_service\"",
            ),
            (
                TriageReason::PackageInstallerPromotedConfig,
                "\"package_installer_promoted_config\"",
            ),
            (
                TriageReason::PackageInstallerAmbiguous,
                "\"package_installer_ambiguous\"",
            ),
            (
                TriageReason::PackageInstallerEvidenceUnavailable,
                "\"package_installer_evidence_unavailable\"",
            ),
        ];
        for (reason, expected_json) in cases {
            let serialized = serde_json::to_string(&reason).unwrap();
            assert_eq!(
                serialized, expected_json,
                "serialization mismatch for {:?}",
                reason
            );
            let deserialized: TriageReason = serde_json::from_str(&serialized).unwrap();
            assert_eq!(
                deserialized, reason,
                "deserialization mismatch for {:?}",
                reason
            );
        }
    }
}

#[cfg(test)]
mod timeline_entry_tests {
    use super::*;

    #[test]
    fn timeline_entry_op_round_trip() {
        let entry = TimelineEntry::Op(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
        });
        let json = serde_json::to_string(&entry).unwrap();
        let back: TimelineEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(entry, back);
    }

    #[test]
    fn timeline_entry_view_round_trip() {
        let entry = TimelineEntry::View(ViewDirective::UngroupGroup {
            group_name: "Container Management".into(),
        });
        let json = serde_json::to_string(&entry).unwrap();
        let back: TimelineEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(entry, back);
    }
}

#[cfg(test)]
mod section_stats_tests {
    use super::*;
    use inspectah_core::types::AdvisoryType;
    use inspectah_core::types::{Disposition, ReportAdvisory};

    /// Which bucket each disposition belongs in, asserted one variant at
    /// a time so a swapped arm names itself.
    ///
    /// The partition invariant cannot prove this and never could: every
    /// item increments `total` once and exactly one bucket once, so the
    /// sum holds whichever bucket receives it. This is the guard for the
    /// assignment, and the one that reaches the `Inventory` arm directly:
    /// a config file shadowed by a service drop-in is counted as inventory
    /// in the Config section.
    #[test]
    fn every_disposition_lands_in_its_designated_bucket() {
        // Expectations are the whole bucket vector, not just the bucket
        // that should be 1: comparing all three at once is what makes a
        // swapped arm fail, since the two zeros have to hold as well.
        let cases: &[(&str, Disposition, [usize; 3])] = &[
            ("a kept finding", Disposition::included(), [1, 0, 0]),
            ("an excluded finding", Disposition::excluded(), [0, 1, 0]),
            (
                "an advisory",
                Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::Modernization,
                        "rationale",
                    )),
                },
                [0, 0, 1],
            ),
            // Display-only like an advisory, and bucketed with it.
            (
                "an inventory finding",
                Disposition::informational(),
                [0, 0, 1],
            ),
        ];

        for (label, disposition, expected) in cases {
            let stats =
                SectionStats::from_dispositions(SectionKind::Config, std::iter::once(disposition));

            assert_eq!(stats.total, 1, "{label} must be counted");
            assert_eq!(
                [stats.included, stats.excluded, stats.advisory],
                *expected,
                "{label}: [included, excluded, advisory] buckets are wrong: {stats:?}"
            );
        }
    }
}
