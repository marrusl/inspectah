use std::collections::{BTreeMap, HashMap};

use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::{AggregateSnapshotMeta, PrevalenceZone, RepoSourceEntry};
use inspectah_core::types::config::ConfigFileEntry;
use inspectah_core::types::containers::{FlatpakApp, QuadletUnit};
use inspectah_core::types::finding::{Bucket, bucket};
use inspectah_core::types::nonrpm::NonRpmIdentity;
use inspectah_core::types::ownership::PathRecord;
use inspectah_core::types::rpm::PackageEntry;
use inspectah_core::types::selinux::FcontextRuleKey;
use inspectah_core::types::units::{SystemdDropIn, UnitName, UnitStateChange};
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::classify::TriageTag;
use serde::{Deserialize, Serialize};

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

pub use inspectah_core::types::hash::ContentHash;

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
    /// One repo file, the row its variant picker and diff name (spec
    /// § 9.2). `Repo` names the repo section its switch turns on and off.
    RepoFile {
        path: String,
    },
    ModuleStream {
        module_stream: String,
    },
    /// By its `VersionLockEntry::key`.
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
    /// The active tuned profile. It names no profile, as `DefaultTarget`
    /// names no target: the snapshot holds at most one, and the row keeps
    /// its id when a fleet selects another value (spec § 9.2, decision 53).
    TunedSelection,
    /// One operator kernel argument row, by the tally's name (kernel
    /// argument rows spec § 4.1). An op matches it with `kernel_name_eq`,
    /// so `-` and `_` name one row; the same id names the row on a single
    /// host and in a fleet.
    KernelArgument {
        name: String,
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

    // SELinux section
    SelinuxPort {
        protocol_port: String,
    },
    /// A `Label`, `Unlabel` or `Equivalence` file-context rule, by the key
    /// the fleet merge groups it by (spec § 9.2, decision 43). An
    /// `Unparsed` line has no key, so no id names one.
    FcontextRule {
        key: FcontextRuleKey,
    },

    // Storage section
    Fstab {
        mount_point: String,
    },

    // Non-RPM section
    /// A non-RPM item by the identity the fleet merge groups it by
    /// ([`NonRpmItem::identity`](inspectah_core::types::nonrpm::NonRpmItem::identity)):
    /// ecosystem and path, or the name of an item with no path. A name
    /// alone never names an item that has a path, so two items that share
    /// a name are two ids.
    NonRpm(NonRpmIdentity),

    // Language packages section
    LanguageEnv {
        ecosystem: String,
        path: String,
    },
    /// One package in a language environment, by name and version: an
    /// environment can hold two versions of one name (RubyGems installs
    /// them side by side), so a name alone does not name a package.
    LanguagePackage {
        ecosystem: String,
        env_path: String,
        package: String,
        version: String,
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
        /// The operator confirmed an include of a `warn` row (spec § 9.1,
        /// decision 33). Without it, an op after which a `warn` row is
        /// included and ships something it did not before is refused. A
        /// repo cascade or a group switch never acknowledges: the field is
        /// ignored there.
        #[serde(default)]
        acknowledged: bool,
    },

    /// Set the users section's one delivery switch: whether the
    /// Containerfile also creates each local user the base image lacks,
    /// unless a package in the image creates it.
    SetLocalUserDelivery {
        delivery: LocalUserDelivery,
    },
    UserPassword(UserPasswordOp),
    SelectVariant {
        item_id: ItemId,
        target: ContentHash,
        /// As on [`RefinementOp::SetInclude`]: needed when the op changes
        /// the selected variant of an included `warn` row.
        #[serde(default)]
        acknowledged: bool,
    },
    EditVariant {
        item_id: ItemId,
        content: String,
        based_on: Option<ContentHash>,
        /// As on [`RefinementOp::SetInclude`]: needed when the edit changes
        /// what an included `warn` row ships (decision 47).
        #[serde(default)]
        acknowledged: bool,
    },
    DiscardVariant {
        item_id: ItemId,
        variant: ContentHash,
        /// As on [`RefinementOp::SetInclude`]: needed when the discard
        /// moves the selection of an included `warn` row (decision 47).
        #[serde(default)]
        acknowledged: bool,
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
    /// Multiple ops applied atomically, one cursor step for undo/redo.
    /// Only the server builds one, for "Exclude all" (spec § 9.1): it
    /// holds only `SetInclude { include: false }` on rows that are not
    /// locked. `/api/op` refuses a posted one.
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
    /// `kernel_boot.tuned_disposition`, the selection's one decision.
    pub disposition: Disposition,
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
    /// Rows in the image.
    pub included: usize,
    /// Rows left out of the image, by a default, an edit or a lock.
    pub excluded: usize,
    /// Rows that were never a candidate for the image, or that another
    /// row decides.
    pub informational: usize,
}

impl SectionStats {
    /// Count a section's rows by core's `bucket`, so these counts and
    /// every other count agree on which bucket a disposition is in. The
    /// three buckets partition the section:
    /// `included + excluded + informational == total`.
    pub fn from_dispositions<'a>(
        kind: SectionKind,
        dispositions: impl Iterator<Item = &'a Disposition>,
    ) -> Self {
        let mut stats = SectionStats {
            kind,
            total: 0,
            included: 0,
            excluded: 0,
            informational: 0,
        };
        for disposition in dispositions {
            stats.total += 1;
            match bucket(disposition) {
                Bucket::Included => stats.included += 1,
                Bucket::Excluded => stats.excluded += 1,
                Bucket::Informational => stats.informational += 1,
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
}

/// A repo section's effective member counts (§ 3.2): the projected
/// `packages_added` entries whose `source_repo` resolves to the section
/// (`Exact`/`Resolved` attribution), that are actionable, and that are not
/// locked -- computed before any display filter. `listed` is how many of
/// them the filtered `view.packages` holds, and `dependencies` how many of
/// the others are dependencies that dnf installs with what needs them. A
/// member that is neither, one nothing included needs for example, is in
/// `member_count` only: the view lists it under what is not carried.
/// One definition, computed once per [`RefinedView`] and read through
/// [`crate::session::RefineSession::repo_effective`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoEffective {
    pub member_count: usize,
    pub listed: usize,
    pub listed_included: usize,
    pub dependencies: usize,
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
    /// Of those, how many the export copies: the ones with an included
    /// entry, which on a fleet is the file's chosen version.
    pub carriage_included: usize,
}

impl RepoState {
    /// Whether the repo is in the image, which is what its switch reads:
    /// kept, with every file and key the export can copy for it included.
    /// Its packages play no part.
    pub fn carried(&self) -> bool {
        self.kept && self.carriage_included == self.carriage_count
    }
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
    /// The canonical ids of the packages the preview names in a `dnf
    /// install` list, from the same render
    /// ([`render_containerfile_with_names`](inspectah_pipeline::render::containerfile::render_containerfile_with_names)).
    /// Internal: the web view counts a group's optional members from it.
    #[serde(skip)]
    pub packages_named: std::collections::BTreeSet<String>,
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
            informational: 0,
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
    pub repo_conflicts: BTreeMap<String, Vec<RepoSourceEntry>>,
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
    /// A version chosen on a compose row that ships the one its
    /// configuration row does. Nothing is recorded.
    #[error("{0} ships the version chosen in Configuration Files: choose it there")]
    VersionChosenInConfiguration(String),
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
    /// An op on a locked row, which offers no decision (spec § 9.1).
    /// Nothing is recorded.
    #[error("row is locked: {0:?}")]
    RowLocked(ItemId),
    /// The snapshot's locks contradict the lock rules (spec § 9.1, "The
    /// lock check"): refused at load, at resume and before an export.
    #[error("the snapshot's locks contradict the lock rules: {0}")]
    LocksContradicted(inspectah_pipeline::defaults::LockViolation),
    /// An op after which a `warn` row is included and ships something it
    /// did not before, without `acknowledged: true` (spec § 9.1, decision
    /// 33). Nothing is recorded.
    #[error("including {0:?} needs the acknowledgement")]
    WarnUnacknowledged(ItemId),
    /// A repo or group switch that includes would change nothing but the
    /// `warn` rows it leaves unchanged, which it lists. Refused rather
    /// than recorded as an empty step (spec § 9.1).
    #[error("only rows that need the acknowledgement are left: {0:?}")]
    WarnRowsLeftUnchanged(Vec<ItemId>),
    /// A batch the server did not build: one posted to `/api/op`, or one
    /// holding anything but exclusions (spec § 9.1). Nothing is recorded.
    #[error("a batch is accepted only as the server's \"Exclude all\"")]
    BatchNotAccepted,
    /// A batch toggle asking to include (spec § 9.1, decision 46).
    #[error("a batch toggle accepts only include: false")]
    BulkIncludeNotAccepted,
    /// Replaying a saved timeline stopped at an entry, counted from one,
    /// that the session now refuses, for `cause`.
    #[error("saved timeline entry {entry} is refused: {cause}")]
    ReplayRefused {
        entry: usize,
        cause: Box<RefineError>,
    },
    /// A saved choice or discard of a version of `0` that the loaded
    /// snapshot does not have. The tarball is the one the session was
    /// saved for, so what changed is how a version is named.
    #[error(
        "it names a version of {0} that this tarball does not have; another release of \
         inspectah may have saved the session"
    )]
    SavedVersionMissing(String),
    /// An op on a kernel argument row that the row cannot take (kernel
    /// argument rows spec § 6.4). Nothing is recorded. The refusal is
    /// boxed to keep `RefineError` small.
    #[error("kernel argument {item_id:?} refused: {}", .refusal.key())]
    KernelArgumentRefused {
        item_id: ItemId,
        refusal: Box<KernelArgumentRefusal>,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Why an op on a kernel argument row was refused (kernel argument rows
/// spec § 6.4). Serialized as the refusal body's `error` key and its typed
/// fields; each key is a catalog entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "error")]
pub enum KernelArgumentRefusal {
    /// An edit holding a control character or a Latin-1 no-break space
    /// (§ 4.6 check 2).
    #[serde(rename = "kernel_argument_control_character")]
    ControlCharacter,
    /// An edit with an odd number of `"` (check 3).
    #[serde(rename = "kernel_argument_unclosed_quote")]
    UnclosedQuote,
    /// An edit naming no argument, or another argument than the row's
    /// `name` (check 4).
    #[serde(rename = "kernel_argument_names_differ")]
    NamesDiffer { name: String },
    /// An edit holding a redaction placeholder (check 5).
    #[serde(rename = "kernel_argument_redaction_placeholder")]
    RedactionPlaceholder,
    /// An edit no spelling writes so that the kernel reads it back as
    /// typed (check 6).
    #[serde(rename = "kernel_argument_not_written_as_typed")]
    NotWrittenAsTyped,
    /// An include or a selection that would ship a value with no
    /// canonical spelling (§ 5.2).
    #[serde(rename = "kernel_argument_value_unwritable")]
    ValueUnwritable,
    /// A discard that would return an included row named `name` to its
    /// default `value`, the argument as written, which has no canonical
    /// spelling.
    #[serde(rename = "kernel_argument_discard_unwritable")]
    DiscardUnwritable { name: String, value: String },
}

impl KernelArgumentRefusal {
    /// The refusal's catalog key, the body's `error`.
    pub fn key(&self) -> &'static str {
        match self {
            Self::ControlCharacter => "kernel_argument_control_character",
            Self::UnclosedQuote => "kernel_argument_unclosed_quote",
            Self::NamesDiffer { .. } => "kernel_argument_names_differ",
            Self::RedactionPlaceholder => "kernel_argument_redaction_placeholder",
            Self::NotWrittenAsTyped => "kernel_argument_not_written_as_typed",
            Self::ValueUnwritable => "kernel_argument_value_unwritable",
            Self::DiscardUnwritable { .. } => "kernel_argument_discard_unwritable",
        }
    }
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
            acknowledged: false,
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
            acknowledged: false,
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

    /// The tuned row names no profile, as the default target names no
    /// target (decision 53): its wire form is a kind with no key.
    #[test]
    fn item_id_tuned_selection_is_a_kind_with_no_key() {
        let json = serde_json::to_value(ItemId::TunedSelection).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "TunedSelection"}));
        let back: ItemId = serde_json::from_value(json).unwrap();
        assert_eq!(back, ItemId::TunedSelection);
        // The beta.8 form named the profile; a saved session holding it
        // does not resume.
        let old = serde_json::json!({"kind": "TunedSelection", "key": {"profile": "balanced"}});
        assert!(serde_json::from_value::<ItemId>(old).is_err());
    }

    /// A file-context rule is named by its key; an unparsed line has none,
    /// so no spelling of one deserializes (spec § 9.2).
    #[test]
    fn item_id_fcontext_rule_names_a_keyed_rule_only() {
        use inspectah_core::types::selinux::FcontextFileType;
        for id in [
            ItemId::FcontextRule {
                key: FcontextRuleKey::Path {
                    spec: "/srv/www(/.*)?".into(),
                    file_type: FcontextFileType::All,
                },
            },
            ItemId::FcontextRule {
                key: FcontextRuleKey::Equivalence {
                    subject: "/srv/home".into(),
                },
            },
        ] {
            let json = serde_json::to_string(&id).unwrap();
            let back: ItemId = serde_json::from_str(&json).unwrap();
            assert_eq!(id, back);
        }
        for unparsed in [
            serde_json::json!({"kind": "FcontextRule", "key": {"key": {"kind": "unparsed", "raw": "x"}}}),
            serde_json::json!({"kind": "FcontextRule", "key": {"key": {"kind": "path", "spec": "/x", "file_type": "all", "raw": "x"}}}),
            serde_json::json!({"kind": "FcontextRule", "key": {"raw": "x"}}),
        ] {
            assert!(
                serde_json::from_value::<ItemId>(unparsed.clone()).is_err(),
                "{unparsed}"
            );
        }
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
            version: "5.3.0".into(),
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
                version: "5.3.0".into(),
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
            acknowledged: false,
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
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_core::types::Disposition;

    /// The disposition fixture core's `bucket` and the UI's `bucketOf`
    /// both read; the section counts are held to the same answers.
    const BUCKETS_FIXTURE: &str =
        include_str!("../../web/ui/src/__tests__/fixtures/contract/disposition-buckets.json");

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct BucketCase {
        disposition: Disposition,
        bucket: Bucket,
    }

    fn counts(stats: &SectionStats) -> [usize; 3] {
        [stats.included, stats.excluded, stats.informational]
    }

    /// Each disposition is counted in its bucket, and only there.
    /// Comparing all three counts at once is what makes a swapped arm
    /// fail, since the two zeros have to hold as well.
    #[test]
    fn section_stats_from_bucket() {
        let cases: Vec<BucketCase> =
            serde_json::from_str(BUCKETS_FIXTURE).expect("the bucket fixture loads");
        assert!(!cases.is_empty());
        for case in &cases {
            let stats = SectionStats::from_dispositions(
                SectionKind::Config,
                std::iter::once(&case.disposition),
            );
            let expected = match case.bucket {
                Bucket::Included => [1, 0, 0],
                Bucket::Excluded => [0, 1, 0],
                Bucket::Informational => [0, 0, 1],
            };
            assert_eq!(stats.total, 1, "{:?} must be counted", case.disposition);
            assert_eq!(counts(&stats), expected, "{:?}", case.disposition);
        }

        // A locked row is something left out of the image.
        let locked = Disposition::Locked {
            reason: LockReason::IncompatibleService,
        };
        let stats = SectionStats::from_dispositions(SectionKind::Config, std::iter::once(&locked));
        assert_eq!(counts(&stats), [0, 1, 0]);

        // A machine-state row counts by its include, both ways.
        let machine_state: Vec<&BucketCase> = cases
            .iter()
            .filter(|c| c.disposition.is_machine_state())
            .collect();
        for include in [true, false] {
            let case = machine_state
                .iter()
                .find(|c| c.disposition.is_included() == include)
                .expect("the fixture holds a machine-state row each way");
            let stats = SectionStats::from_dispositions(
                SectionKind::Package,
                std::iter::once(&case.disposition),
            );
            let expected = if include { [1, 0, 0] } else { [0, 1, 0] };
            assert_eq!(counts(&stats), expected, "{:?}", case.disposition);
        }
    }
}

/// An archive refusal (`Malformed`, `Violation`, `Limit`) is
/// [`RefineError::ArchiveSafety`], which the server answers with 400; a
/// failure of the filesystem itself is [`RefineError::TarballError`].
impl From<inspectah_pipeline::archive::ArchiveError> for RefineError {
    fn from(e: inspectah_pipeline::archive::ArchiveError) -> Self {
        let text = inspectah_pipeline::archive::error_text(&e);
        if e.is_refusal() {
            RefineError::ArchiveSafety(text)
        } else {
            RefineError::TarballError(text)
        }
    }
}
