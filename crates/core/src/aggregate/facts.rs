//! What the fleet merge records: [`MergedFacts`].
//!
//! The merge groups each host's rows and keeps one representative per
//! item, with its prevalence and what each host decided on it. It decides
//! no default. `inspectah_pipeline::defaults::decide_fleet` takes the facts
//! by value and is the one conversion to an [`InspectionSnapshot`] (spec
//! § 4.2).

use std::collections::{BTreeMap, BTreeSet};

use crate::types::aggregate::RepoSourceEntry;
use crate::types::completeness::Completeness;
use crate::types::config::ConfigSection;
use crate::types::containers::ContainerSection;
use crate::types::kernelboot::KernelBootSection;
use crate::types::network::NetworkSection;
use crate::types::nonrpm::{NonRpmSoftwareSection, UnmanagedFileSection};
use crate::types::os::{OsRelease, SystemType};
use crate::types::ownership::OwnershipSection;
use crate::types::preflight::PreflightResult;
use crate::types::redaction::{RedactionFinding, RedactionHint, RedactionState};
use crate::types::rpm::RpmSection;
use crate::types::scheduled::ScheduledTaskSection;
use crate::types::selinux::SelinuxSection;
use crate::types::storage::StorageSection;
use crate::types::units::UnitSection;
use crate::types::users::UserGroupSection;
use crate::types::warnings::Warning;
use std::collections::HashMap;

use super::merge::{AggregateMergeable, ClassPaths, fcontext_rule_key, preset_votes};
use crate::defaults::leaves::{LeafFacts, leaf_facts};
use crate::defaults::reasons::DefaultReason;
use crate::snapshot::InspectionSnapshot;
use crate::types::Disposition;
use crate::types::aggregate::{AggregatePrevalence, ReasonHosts};
use crate::types::selinux::FcontextRule;

/// The merged rows, as the fleet pass receives them: every field of the
/// aggregate snapshot, with no fleet default decided on any row. A row
/// keeps the disposition its representative host gave it.
///
/// It has no `Serialize` and is no render input. Only the fleet pass
/// builds an [`InspectionSnapshot`] from it, field by field, after which
/// it decides every default.
#[derive(Debug, Clone)]
pub struct MergedRows {
    pub schema_version: u32,
    pub meta: HashMap<String, serde_json::Value>,
    pub os_release: Option<OsRelease>,
    pub system_type: SystemType,
    pub rpm: Option<RpmSection>,
    pub config: Option<ConfigSection>,
    pub units: Option<UnitSection>,
    pub network: Option<NetworkSection>,
    pub storage: Option<StorageSection>,
    pub scheduled_tasks: Option<ScheduledTaskSection>,
    pub containers: Option<ContainerSection>,
    pub non_rpm_software: Option<NonRpmSoftwareSection>,
    pub unmanaged_files: Option<UnmanagedFileSection>,
    pub kernel_boot: Option<KernelBootSection>,
    pub selinux: Option<SelinuxSection>,
    pub users_groups: Option<UserGroupSection>,
    pub ownership: Option<OwnershipSection>,
    pub preflight: PreflightResult,
    pub warnings: Vec<Warning>,
    pub redactions: Vec<RedactionFinding>,
    pub redaction_hints: Vec<RedactionHint>,
    pub redaction_state: Option<RedactionState>,
    pub completeness: Completeness,
    pub target_image: Option<crate::baseline::TargetImageIdentity>,
    pub baseline: Option<crate::baseline::BaselineData>,
    pub sensitive_snapshot: bool,
    pub preserved_credentials: bool,
    pub preserved_ssh_keys: bool,
    pub subscription: Option<crate::types::subscription::SubscriptionSection>,
    pub preserved_subscription: bool,
    pub redaction_skipped: bool,
    pub aggregate_meta: Option<crate::types::aggregate::AggregateSnapshotMeta>,
    pub rpm_repo_conflicts: HashMap<String, Vec<RepoSourceEntry>>,
}

impl MergedRows {
    /// Every field of `merged`, moved. The destructuring names each field,
    /// so a field added to the snapshot does not compile here until it is
    /// carried.
    fn from_merged(merged: InspectionSnapshot) -> Self {
        let InspectionSnapshot {
            schema_version,
            meta,
            os_release,
            system_type,
            rpm,
            config,
            units,
            network,
            storage,
            scheduled_tasks,
            containers,
            non_rpm_software,
            unmanaged_files,
            kernel_boot,
            selinux,
            users_groups,
            ownership,
            preflight,
            warnings,
            redactions,
            redaction_hints,
            redaction_state,
            completeness,
            target_image,
            baseline,
            sensitive_snapshot,
            preserved_credentials,
            preserved_ssh_keys,
            subscription,
            preserved_subscription,
            redaction_skipped,
            aggregate_meta,
            rpm_repo_conflicts,
        } = merged;
        Self {
            schema_version,
            meta,
            os_release,
            system_type,
            rpm,
            config,
            units,
            network,
            storage,
            scheduled_tasks,
            containers,
            non_rpm_software,
            unmanaged_files,
            kernel_boot,
            selinux,
            users_groups,
            ownership,
            preflight,
            warnings,
            redactions,
            redaction_hints,
            redaction_state,
            completeness,
            target_image,
            baseline,
            sensitive_snapshot,
            preserved_credentials,
            preserved_ssh_keys,
            subscription,
            preserved_subscription,
            redaction_skipped,
            aggregate_meta,
            rpm_repo_conflicts,
        }
    }
}

/// The merge's output: the merged rows, with no fleet default decided on
/// them, and the per-host facts the fleet pass reads.
///
/// It has no `Serialize` and is no render input, so it cannot be written
/// or rendered before the fleet pass decides it. Its fields are private;
/// the accessors read them.
#[derive(Debug)]
pub struct MergedFacts {
    rows: MergedRows,
    host_tuned_profiles: Vec<(String, String)>,
    contributions: BTreeMap<ItemKey, Vec<HostContribution>>,
}

impl MergedFacts {
    pub(super) fn new(
        rows: InspectionSnapshot,
        hosts: &[InspectionSnapshot],
        hostnames: &[String],
        contributions: BTreeMap<ItemKey, Vec<HostContribution>>,
    ) -> Self {
        let per_host = |value: fn(&crate::types::kernelboot::KernelBootSection) -> &String| {
            hosts
                .iter()
                .zip(hostnames)
                .filter_map(|(host, name)| {
                    host.kernel_boot
                        .as_ref()
                        .map(|k| (name.clone(), value(k).clone()))
                })
                .collect::<Vec<_>>()
        };
        Self {
            host_tuned_profiles: per_host(|k| &k.tuned_active),
            rows: MergedRows::from_merged(rows),
            contributions,
        }
    }

    /// The merged rows. No fleet default is decided on them: a row keeps
    /// the disposition its representative host gave it. Read only.
    pub fn rows(&self) -> &MergedRows {
        &self.rows
    }

    /// Each host's active tuned profile, `(hostname, profile)`, in the
    /// merge's host order, empty where none is active. A host with no
    /// kernel and boot section has no entry.
    pub fn host_tuned_profiles(&self) -> &[(String, String)] {
        &self.host_tuned_profiles
    }

    /// What each host that has `item` decided on it, in the merge's host
    /// order. Empty for an item no host decided on (a finding, a timer
    /// description) and for one the merge does not know.
    pub fn contributions(&self, item: &ItemKey) -> &[HostContribution] {
        self.contributions.get(item).map_or(&[], Vec::as_slice)
    }

    /// The merged rows, given up to the fleet pass, which builds the
    /// aggregate snapshot from them and decides it.
    pub fn into_rows(self) -> MergedRows {
        self.rows
    }

    /// The merged rows and what each host decided on every item, given up
    /// together to the fleet pass, which reads the contributions while it
    /// decides the rows (spec § 4.4).
    pub fn into_parts(self) -> (MergedRows, Contributions) {
        (
            self.rows,
            Contributions {
                items: self.contributions,
            },
        )
    }
}

/// What each host decided on every fleet item, by [`ItemKey`]: the
/// contributions [`MergedFacts::contributions`] reads, owned.
#[derive(Debug, Default)]
pub struct Contributions {
    items: BTreeMap<ItemKey, Vec<HostContribution>>,
}

impl Contributions {
    /// What each host that has `item` decided on it, in the merge's host
    /// order; empty for an item no host decided on.
    pub fn of(&self, item: &ItemKey) -> &[HostContribution] {
        self.items.get(item).map_or(&[], Vec::as_slice)
    }
}

/// The list a merged row is in. One per list the generic merge
/// (`merge_items`) builds, and one each for the default target and the
/// file-context rules, which have mergers of their own; a type kept in two
/// lists (a package in `packages_added` and `base_image_only`) is two
/// kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RowKind {
    Package,
    BaseImageOnlyPackage,
    RepoFile,
    GpgKey,
    ModuleStream,
    VersionLock,
    ConfigFile,
    UnitState,
    DropIn,
    MountFinding,
    Quadlet,
    ComposeFile,
    Flatpak,
    NmConnection,
    FirewallZone,
    Fstab,
    CronJob,
    SystemdTimer,
    AtJob,
    GeneratedTimer,
    PortLabel,
    KernelModule,
    NonRpmItem,
    NonRpmEnvFile,
    UnmanagedFile,
    /// `units.default_target`, merged by its own merger.
    DefaultTarget,
    /// `selinux.fcontext_rules`, merged by its own merger.
    FcontextRule,
    /// `kernel_boot.tuned_active`, the active tuned profile: one item per
    /// fleet, which every host with a profile holds a value of.
    TunedProfile,
    /// One `kernel_boot.argument_tallies` row, by argument name: one item
    /// per name, which every host with the argument holds a value of.
    KernelArgument,
}

/// One merged item: its list and its identity key
/// ([`AggregateMergeable::identity_key`]). Every content variant of an item
/// shares it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemKey {
    pub kind: RowKind,
    pub key: String,
}

/// What one host's row contributes to a fleet item (spec § 4.4, the
/// contributions table, read in its order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contribution {
    /// `Locked`, or a machine-state reason, whatever its edit: decided
    /// before host agreement, and final. It changes no default; the row's
    /// include and edit are only counted on the fleet row (spec § 6.9:
    /// "the edited count is shown on the row"). `reason` is the
    /// untouched exclusion's machine-state reason, counted with its hosts
    /// on the fleet row as any exclusion reason is (§ 9.2); `None` on a
    /// lock, an include or an edit.
    Final {
        included: bool,
        edited: bool,
        reason: Option<DefaultReason>,
    },
    /// An informational row: the host made no decision.
    NoDecision,
    /// An operator's edit: its include.
    Edited { include: bool },
    /// Untouched, with a host-fact reason or `runtime_updater`: excluded
    /// with that reason.
    Excluded { reason: DefaultReason },
    /// Untouched with any other reason, or none: no host-fact rule
    /// excluded it.
    Included,
}

impl Contribution {
    /// What a host's row with `disposition` contributes.
    pub fn of(disposition: &Disposition) -> Self {
        if disposition.is_machine_state() {
            return Self::Final {
                included: disposition.is_included(),
                edited: matches!(disposition, Disposition::Decided { edited: true, .. }),
                reason: match disposition {
                    Disposition::Decided {
                        include: false,
                        edited: false,
                        reason,
                    } => reason.clone(),
                    _ => None,
                },
            };
        }
        match disposition {
            Disposition::Locked { .. } => Self::Final {
                included: false,
                edited: false,
                reason: None,
            },
            Disposition::Informational { .. } => Self::NoDecision,
            Disposition::Decided {
                include,
                edited: true,
                ..
            } => Self::Edited { include: *include },
            Disposition::Decided {
                reason: Some(reason),
                ..
            } if is_host_fact(reason) => Self::Excluded {
                reason: reason.clone(),
            },
            Disposition::Decided { .. } => Self::Included,
        }
    }
}

/// The reasons § 4.4 carries from a host into the fleet: the host-fact
/// rules' (§ 4.3) and `runtime_updater`.
fn is_host_fact(reason: &DefaultReason) -> bool {
    matches!(
        reason,
        DefaultReason::RemovedPackageLeftover { .. }
            | DefaultReason::LowConfidence
            | DefaultReason::InstallerDefault
            | DefaultReason::NeedsReview { .. }
            | DefaultReason::RuntimeUpdater
    )
}

impl RowKind {
    /// Whether § 6.2's per-host content rule decides this kind's default
    /// (§ 4.6 step 5): a kind with content variants (§ 6.2: configs,
    /// drop-ins, quadlets, compose files, repo files, unmanaged files,
    /// language environments and their env files), a kind with one
    /// payload and no picker (§ 6.8), a unit's state (§ 6.4), or a value
    /// list. A package's payload (its version, its repo) differing between
    /// hosts says nothing about whether it is per-host, and the other
    /// kinds are inventory, informational or follow another row.
    pub fn takes_per_host_rule(self) -> bool {
        match self {
            Self::RepoFile
            | Self::ConfigFile
            | Self::DropIn
            | Self::Quadlet
            | Self::ComposeFile
            | Self::UnmanagedFile
            | Self::NonRpmItem
            | Self::NonRpmEnvFile
            | Self::CronJob
            | Self::SystemdTimer
            | Self::ModuleStream
            | Self::VersionLock
            | Self::Flatpak
            | Self::PortLabel
            | Self::UnitState
            | Self::DefaultTarget
            | Self::TunedProfile
            | Self::KernelArgument
            | Self::FcontextRule => true,
            Self::Package
            | Self::BaseImageOnlyPackage
            | Self::GpgKey
            | Self::MountFinding
            | Self::NmConnection
            | Self::FirewallZone
            | Self::Fstab
            | Self::AtJob
            | Self::GeneratedTimer
            | Self::KernelModule => false,
        }
    }

    /// Whether the fleet shows this kind's winner advisories
    /// (`tied_winner`, `minority_winner`, `payload_differs`): every kind
    /// [`Self::takes_per_host_rule`] names, and the informational
    /// NetworkManager, firewall and kernel-module rows, for which § 6.8
    /// makes them display only. A package keeps none, as above.
    pub fn shows_winner_advisories(self) -> bool {
        match self {
            Self::NmConnection | Self::FirewallZone | Self::KernelModule => true,
            kind => kind.takes_per_host_rule(),
        }
    }
}

impl ItemKey {
    /// The default target's item. A fleet has one, whichever target each
    /// host sets: its merger keeps every target as a value of it (spec
    /// § 6.8), so its key is empty.
    pub fn default_target() -> Self {
        Self {
            kind: RowKind::DefaultTarget,
            key: String::new(),
        }
    }

    /// The active tuned profile's item: one per fleet, as for the default
    /// target.
    pub fn tuned_profile() -> Self {
        Self {
            kind: RowKind::TunedProfile,
            key: String::new(),
        }
    }

    /// A kernel argument row's item: keyed by its name with every `-` read
    /// as `_`, so names the kernel compares as one are one item (kernel
    /// argument rows spec § 4.1).
    pub fn kernel_argument(name: &str) -> Self {
        Self {
            kind: RowKind::KernelArgument,
            key: name.replace('-', "_"),
        }
    }

    /// A file-context rule's item: keyed by its merger's semantic key, so
    /// a `Label` and an `Unlabel` of one spec and file type are one item.
    pub fn fcontext(rule: &FcontextRule) -> Self {
        let (kind, a, b) = fcontext_rule_key(rule);
        Self {
            kind: RowKind::FcontextRule,
            key: format!("{kind}\u{0}{a}\u{0}{b}"),
        }
    }
}

/// One host's contribution to an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostContribution {
    pub host: String,
    pub contribution: Contribution,
}

/// Visits each list of rows the generic merge builds, by kind.
pub trait RowVisitor {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &[T]);
}

/// Visits each list of rows the generic merge builds, by kind, mutably.
pub trait RowVisitorMut {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &mut [T]);
}

/// Every list [`RowKind`] names, in one place for both visitors.
macro_rules! visit_lists {
    ($snapshot:expr, $visitor:expr, $section:ident, $slice:ident) => {{
        if let Some(s) = $snapshot.rpm.$section() {
            $visitor.rows(RowKind::Package, s.packages_added.$slice());
            $visitor.rows(RowKind::BaseImageOnlyPackage, s.base_image_only.$slice());
            $visitor.rows(RowKind::RepoFile, s.repo_files.$slice());
            $visitor.rows(RowKind::GpgKey, s.gpg_keys.$slice());
            $visitor.rows(RowKind::ModuleStream, s.module_streams.$slice());
            $visitor.rows(RowKind::VersionLock, s.version_locks.$slice());
        }
        if let Some(s) = $snapshot.config.$section() {
            $visitor.rows(RowKind::ConfigFile, s.files.$slice());
        }
        if let Some(s) = $snapshot.units.$section() {
            $visitor.rows(RowKind::UnitState, s.state_changes.$slice());
            $visitor.rows(RowKind::DropIn, s.drop_ins.$slice());
            $visitor.rows(RowKind::MountFinding, s.mount_findings.$slice());
        }
        if let Some(s) = $snapshot.containers.$section() {
            $visitor.rows(RowKind::Quadlet, s.quadlet_units.$slice());
            $visitor.rows(RowKind::ComposeFile, s.compose_files.$slice());
            $visitor.rows(RowKind::Flatpak, s.flatpak_apps.$slice());
        }
        if let Some(s) = $snapshot.network.$section() {
            $visitor.rows(RowKind::NmConnection, s.connections.$slice());
            $visitor.rows(RowKind::FirewallZone, s.firewall_zones.$slice());
        }
        if let Some(s) = $snapshot.storage.$section() {
            $visitor.rows(RowKind::Fstab, s.fstab_entries.$slice());
        }
        if let Some(s) = $snapshot.scheduled_tasks.$section() {
            $visitor.rows(RowKind::CronJob, s.cron_jobs.$slice());
            $visitor.rows(RowKind::SystemdTimer, s.systemd_timers.$slice());
            $visitor.rows(RowKind::AtJob, s.at_jobs.$slice());
            $visitor.rows(RowKind::GeneratedTimer, s.generated_timer_units.$slice());
        }
        if let Some(s) = $snapshot.selinux.$section() {
            $visitor.rows(RowKind::PortLabel, s.port_labels.$slice());
        }
        if let Some(s) = $snapshot.kernel_boot.$section() {
            $visitor.rows(RowKind::KernelModule, s.loaded_modules.$slice());
        }
        if let Some(s) = $snapshot.non_rpm_software.$section() {
            $visitor.rows(RowKind::NonRpmItem, s.items.$slice());
            $visitor.rows(RowKind::NonRpmEnvFile, s.env_files.$slice());
        }
        if let Some(s) = $snapshot.unmanaged_files.$section() {
            $visitor.rows(RowKind::UnmanagedFile, s.items.$slice());
        }
    }};
}

/// Visit every list of rows the generic merge builds.
pub fn visit_rows(snapshot: &InspectionSnapshot, visitor: &mut impl RowVisitor) {
    visit_lists!(snapshot, visitor, as_ref, as_slice);
}

/// Visit every list of rows the generic merge builds, mutably.
pub fn visit_rows_mut(snapshot: &mut InspectionSnapshot, visitor: &mut impl RowVisitorMut) {
    visit_lists!(snapshot, visitor, as_mut, as_mut_slice);
}

/// Records each host's contribution to every item, skipping the rows the
/// generic merge drops (a row at a machine-state class path) and rows
/// that hold no disposition. A host counts once per item, by its first
/// row.
struct Recorder<'a> {
    host: &'a str,
    class: &'a ClassPaths,
    /// The host's leaf facts; `None` when its scan has no leaf data.
    leaves: Option<LeafFacts<'a>>,
    /// The host's pullers beyond its leaves ([`super::HostPullers`]).
    pullers: HashMap<String, BTreeSet<String>>,
    contributions: BTreeMap<ItemKey, Vec<HostContribution>>,
    /// Each package's pullers beyond its leaves on every host so far that
    /// carries it, whatever that host contributes for it.
    package_pullers: BTreeMap<String, BTreeSet<String>>,
    /// Each item and host whose row is missing the fact its decision
    /// rests on (`AggregateMergeable::fact_unknown`).
    unknown: BTreeSet<(ItemKey, String)>,
}

impl Recorder<'_> {
    fn record(&mut self, item: ItemKey, disposition: &Disposition) {
        if item.kind == RowKind::Package
            && let Some(pullers) = self.pullers.get(&item.key)
        {
            self.package_pullers
                .entry(item.key.clone())
                .or_default()
                .extend(pullers.iter().cloned());
        }
        let contribution = self.contribution(&item, disposition);
        self.push(item, contribution);
    }

    fn push(&mut self, item: ItemKey, contribution: Contribution) {
        let hosts = self.contributions.entry(item).or_default();
        if hosts.last().is_some_and(|c| c.host == self.host) {
            return;
        }
        hosts.push(HostContribution {
            host: self.host.to_string(),
            contribution,
        });
    }

    /// What the host's row contributes (spec § 4.4). A package that is not
    /// explicit on a host with leaf data contributes "excluded,
    /// `installed_with`" in place of an include, read from the fact the
    /// host recorded, not from its own `installed_with` exclusion, and
    /// naming the leaves that pull it in. The pullers beyond the leaves
    /// are joined in afterwards from every host that carries the package
    /// ([`join_installed_with_parents`]). An edit, a final row, an
    /// informational row and a host-fact exclusion come first, as the
    /// contributions table orders them.
    fn contribution(&self, item: &ItemKey, disposition: &Disposition) -> Contribution {
        let contribution = Contribution::of(disposition);
        match (&self.leaves, &contribution) {
            (Some(leaves), Contribution::Included)
                if item.kind == RowKind::Package && !leaves.is_explicit(&item.key) =>
            {
                Contribution::Excluded {
                    reason: DefaultReason::InstalledWith {
                        parents: leaves.parents_of(&item.key),
                    },
                }
            }
            _ => contribution,
        }
    }

    /// A host at its preset for a unit has no state row and is present on
    /// the unit's merged row (spec § 6.4): it contributes no decision
    /// (§ 4.4). The merge counts the same hosts ([`preset_votes`]).
    fn record_preset_votes(&mut self, host: &InspectionSnapshot) {
        for entry in host.units.iter().flat_map(preset_votes) {
            let item = ItemKey {
                kind: RowKind::UnitState,
                key: entry.unit.as_str().to_string(),
            };
            self.push(item, Contribution::NoDecision);
        }
    }

    /// A failed read at a carriable path § 6.9's carve-out merges lives in
    /// `config.withheld`, which [`visit_rows`] does not walk. The merge
    /// counts its host present and unread on the path's row
    /// (`unread_hosts`), so it contributes no decision there (§ 4.4), as an
    /// unread copy at any other path does through its informational row.
    fn record_failed_carriable_reads(&mut self, host: &InspectionSnapshot) {
        let withheld = host.config.iter().flat_map(|c| &c.withheld);
        for row in withheld.filter(|w| self.class.carried(&w.path)) {
            let item = ItemKey {
                kind: RowKind::ConfigFile,
                key: row.path.clone(),
            };
            self.push(item, Contribution::NoDecision);
        }
    }

    /// The rows merged outside the generic engine: the default target,
    /// the active tuned profile and each SELinux file-context rule.
    fn record_own_mergers(&mut self, host: &InspectionSnapshot) {
        if let Some(target) = host.units.as_ref().and_then(|u| u.default_target.as_ref()) {
            self.record(ItemKey::default_target(), &target.disposition);
        }
        if let Some(kernel) = host.kernel_boot.as_ref()
            && !kernel.tuned_active.is_empty()
        {
            self.record(ItemKey::tuned_profile(), &kernel.tuned_disposition);
        }
        for rule in host.selinux.iter().flat_map(|s| &s.fcontext_rules) {
            if let Some(disposition) = fcontext_disposition(rule) {
                self.record(ItemKey::fcontext(rule), disposition);
            }
        }
        // A row the host left excluded because its own value cannot be
        // written makes no decision: the fleet judges writability on its
        // own selection (kernel argument rows spec § 4.4).
        for row in host.kernel_boot.iter().flat_map(|k| &k.argument_tallies) {
            let item = ItemKey::kernel_argument(&row.name);
            let unwritable =
                Disposition::decided(false, Some(DefaultReason::UnwritableKernelArgument));
            if row.disposition == unwritable {
                self.push(item, Contribution::NoDecision);
            } else {
                self.record(item, &row.disposition);
            }
        }
    }
}

impl RowVisitor for Recorder<'_> {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &[T]) {
        for row in rows {
            if row.destination().is_some_and(|d| self.class.contains(d)) {
                continue;
            }
            let Some(disposition) = row.disposition() else {
                continue;
            };
            let item = ItemKey {
                kind,
                key: row.identity_key().into_owned(),
            };
            if row.fact_unknown() {
                self.unknown.insert((item.clone(), self.host.to_string()));
            }
            self.record(item, disposition);
        }
    }
}

/// A file-context rule's disposition; an unparsed rule has none.
fn fcontext_disposition(rule: &FcontextRule) -> Option<&Disposition> {
    match rule {
        FcontextRule::Label { disposition, .. }
        | FcontextRule::Unlabel { disposition, .. }
        | FcontextRule::Equivalence { disposition, .. } => Some(disposition),
        FcontextRule::Unparsed { .. } => None,
    }
}

/// Each host's contribution to every item, in host order. `hosts` and
/// `hostnames` are in the merge's host order.
pub(super) fn record_contributions(
    hosts: &[InspectionSnapshot],
    hostnames: &[String],
    class: &ClassPaths,
    pullers: super::HostPullers<'_>,
) -> BTreeMap<ItemKey, Vec<HostContribution>> {
    let mut contributions = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    let mut package_pullers = BTreeMap::new();
    for (host, name) in hosts.iter().zip(hostnames) {
        let mut recorder = Recorder {
            host: name,
            class,
            leaves: host.rpm.as_ref().and_then(leaf_facts),
            pullers: pullers(host),
            contributions,
            package_pullers,
            unknown,
        };
        visit_rows(host, &mut recorder);
        recorder.record_own_mergers(host);
        recorder.record_preset_votes(host);
        recorder.record_failed_carriable_reads(host);
        contributions = recorder.contributions;
        package_pullers = recorder.package_pullers;
        unknown = recorder.unknown;
    }
    silence_unknown_beside_known(&mut contributions, &unknown);
    join_installed_with_parents(&mut contributions, &package_pullers);
    contributions
}

/// A host whose row is missing the fact its decision rests on (a package
/// whose source-repo lookup failed) carries no information beside a host
/// that has it: its untouched include or exclusion becomes no decision
/// whenever another host of the item knows the fact, so the known hosts'
/// decisions are the fleet's. Its edits stand, and when every host's fact
/// is unknown, every host's decision counts as it is.
fn silence_unknown_beside_known(
    contributions: &mut BTreeMap<ItemKey, Vec<HostContribution>>,
    unknown: &BTreeSet<(ItemKey, String)>,
) {
    for (item, hosts) in contributions.iter_mut() {
        let is_unknown = |host: &str| unknown.contains(&(item.clone(), host.to_string()));
        if hosts.iter().all(|c| is_unknown(&c.host)) {
            continue;
        }
        for c in hosts.iter_mut().filter(|c| is_unknown(&c.host)) {
            if matches!(
                c.contribution,
                Contribution::Included | Contribution::Excluded { .. }
            ) {
                c.contribution = Contribution::NoDecision;
            }
        }
    }
}

/// Gives every host's `installed_with` contribution to a package the
/// leaves that pull it in on any host, and its `package_pullers` (the
/// pullers beyond the leaves on every host that carries it, explicit
/// there or not), sorted and deduplicated, so the hosts give one reason
/// and the fleet row names every parent (spec § 6.3: "installed with P").
fn join_installed_with_parents(
    contributions: &mut BTreeMap<ItemKey, Vec<HostContribution>>,
    package_pullers: &BTreeMap<String, BTreeSet<String>>,
) {
    fn installed_with(c: &mut HostContribution) -> Option<&mut Vec<String>> {
        match &mut c.contribution {
            Contribution::Excluded {
                reason: DefaultReason::InstalledWith { parents },
            } => Some(parents),
            _ => None,
        }
    }
    for (item, hosts) in contributions.iter_mut() {
        if item.kind != RowKind::Package {
            continue;
        }
        let joined: Vec<String> = hosts
            .iter_mut()
            .filter_map(installed_with)
            .flat_map(|parents| parents.iter().cloned())
            .chain(
                package_pullers
                    .get(&item.key)
                    .into_iter()
                    .flatten()
                    .cloned(),
            )
            .collect::<BTreeSet<String>>()
            .into_iter()
            .collect();
        for parents in hosts.iter_mut().filter_map(installed_with) {
            parents.clone_from(&joined);
        }
    }
}

/// Writes an item's tallies (spec § 4.4, § 6.13): included-on, edited-on,
/// no-decision, and the hosts per exclusion reason.
fn write_tally(prevalence: &mut AggregatePrevalence, contributions: &[HostContribution]) {
    let (mut included_on, mut edited_on, mut no_decision) = (0, 0, 0);
    let mut reasons: Vec<ReasonHosts> = Vec::new();
    for c in contributions {
        match &c.contribution {
            Contribution::Included => included_on += 1,
            Contribution::Edited { include: true }
            | Contribution::Final {
                included: true,
                edited: true,
                ..
            } => {
                included_on += 1;
                edited_on += 1;
            }
            Contribution::Final {
                included: true,
                edited: false,
                ..
            } => included_on += 1,
            Contribution::NoDecision => no_decision += 1,
            Contribution::Excluded { reason }
            | Contribution::Final {
                included: false,
                reason: Some(reason),
                ..
            } => match reasons.iter_mut().find(|r| &r.reason == reason) {
                Some(r) => r.hosts.push(c.host.clone()),
                None => reasons.push(ReasonHosts {
                    reason: reason.clone(),
                    hosts: vec![c.host.clone()],
                }),
            },
            Contribution::Edited { include: false }
            | Contribution::Final {
                included: false,
                reason: None,
                ..
            } => {}
        }
    }
    prevalence.included_on = included_on;
    prevalence.edited_on = edited_on;
    prevalence.no_decision = no_decision;
    prevalence.reasons = reasons;
}

/// Writes each item's tallies on every merged row of it.
struct Tallier<'a> {
    contributions: &'a BTreeMap<ItemKey, Vec<HostContribution>>,
}

impl Tallier<'_> {
    fn tally(&self, item: &ItemKey, prevalence: Option<&mut AggregatePrevalence>) {
        if let (Some(contributions), Some(prevalence)) = (self.contributions.get(item), prevalence)
        {
            write_tally(prevalence, contributions);
        }
    }
}

impl RowVisitorMut for Tallier<'_> {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &mut [T]) {
        for row in rows {
            let item = ItemKey {
                kind,
                key: row.identity_key().into_owned(),
            };
            self.tally(&item, row.aggregate_mut().as_mut());
        }
    }
}

/// Write every merged row's tallies from `contributions`.
pub(super) fn write_tallies(
    merged: &mut InspectionSnapshot,
    contributions: &BTreeMap<ItemKey, Vec<HostContribution>>,
) {
    let mut tallier = Tallier { contributions };
    visit_rows_mut(merged, &mut tallier);
    if let Some(target) = merged
        .units
        .as_mut()
        .and_then(|u| u.default_target.as_mut())
    {
        tallier.tally(&ItemKey::default_target(), target.aggregate.as_mut());
    }
    if let Some(kernel) = merged.kernel_boot.as_mut() {
        tallier.tally(&ItemKey::tuned_profile(), kernel.tuned_aggregate.as_mut());
        for row in &mut kernel.argument_tallies {
            tallier.tally(&ItemKey::kernel_argument(&row.name), row.aggregate.as_mut());
        }
    }
    for rule in merged
        .selinux
        .iter_mut()
        .flat_map(|s| s.fcontext_rules.iter_mut())
    {
        let item = ItemKey::fcontext(rule);
        match rule {
            FcontextRule::Label { aggregate, .. }
            | FcontextRule::Unlabel { aggregate, .. }
            | FcontextRule::Equivalence { aggregate, .. } => {
                tallier.tally(&item, aggregate.as_mut());
            }
            FcontextRule::Unparsed { .. } => {}
        }
    }
}
