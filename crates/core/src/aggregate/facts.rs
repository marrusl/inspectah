//! What the fleet merge records: [`MergedFacts`].
//!
//! The merge groups each host's rows and keeps one representative per
//! item, with its prevalence and what each host decided on it. It decides
//! no default. `inspectah_pipeline::defaults::decide_fleet` takes the facts
//! by value and is the one conversion to an [`InspectionSnapshot`] (spec
//! § 4.2).

use std::collections::BTreeMap;

use super::merge::{AggregateMergeable, ClassPaths};
use crate::defaults::reasons::DefaultReason;
use crate::snapshot::InspectionSnapshot;
use crate::types::Disposition;
use crate::types::aggregate::ReasonHosts;

/// The merge's output: the merged rows, with no fleet default decided on
/// them, and the per-host facts the fleet pass reads.
///
/// It has no `Serialize` and is no render input, so it cannot be written
/// or rendered before the fleet pass decides it. Its fields are private;
/// the accessors read them.
#[derive(Debug)]
pub struct MergedFacts {
    rows: InspectionSnapshot,
    host_cmdlines: Vec<(String, String)>,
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
            host_cmdlines: per_host(|k| &k.cmdline),
            host_tuned_profiles: per_host(|k| &k.tuned_active),
            rows,
            contributions,
        }
    }

    /// The merged rows. No fleet default is decided on them: a row keeps
    /// the disposition its representative host gave it. Read only.
    pub fn rows(&self) -> &InspectionSnapshot {
        &self.rows
    }

    /// Each host's kernel command line, `(hostname, cmdline)`, in the
    /// merge's host order. A host with no kernel and boot section has no
    /// entry.
    pub fn host_cmdlines(&self) -> &[(String, String)] {
        &self.host_cmdlines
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

    /// The merged rows, given up to the fleet pass that decides them.
    /// `decide_fleet` is the one caller: anything else that writes or
    /// renders this snapshot ships rows no fleet default was decided on.
    pub fn into_undecided_rows(self) -> InspectionSnapshot {
        self.rows
    }
}

/// The list a merged row is in. One per list the generic merge
/// (`merge_items`) builds; a type kept in two lists (a package in
/// `packages_added` and `base_image_only`) is two kinds.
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
    /// before host agreement, and final.
    Final,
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
            return Self::Final;
        }
        match disposition {
            Disposition::Locked { .. } => Self::Final,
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
    contributions: BTreeMap<ItemKey, Vec<HostContribution>>,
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
            let hosts = self.contributions.entry(item).or_default();
            if hosts.last().is_some_and(|c| c.host == self.host) {
                continue;
            }
            hosts.push(HostContribution {
                host: self.host.to_string(),
                contribution: Contribution::of(disposition),
            });
        }
    }
}

/// Each host's contribution to every item, in host order. `hosts` and
/// `hostnames` are in the merge's host order.
pub(super) fn record_contributions(
    hosts: &[InspectionSnapshot],
    hostnames: &[String],
    class: &ClassPaths,
) -> BTreeMap<ItemKey, Vec<HostContribution>> {
    let mut contributions = BTreeMap::new();
    for (host, name) in hosts.iter().zip(hostnames) {
        let mut recorder = Recorder {
            host: name,
            class,
            contributions,
        };
        visit_rows(host, &mut recorder);
        contributions = recorder.contributions;
    }
    contributions
}

/// Writes each item's tallies on every merged row of it (spec § 4.4,
/// § 6.13): included-on, edited-on, no-decision, and the hosts per
/// exclusion reason.
struct Tallier<'a> {
    contributions: &'a BTreeMap<ItemKey, Vec<HostContribution>>,
}

impl RowVisitorMut for Tallier<'_> {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &mut [T]) {
        for row in rows {
            let item = ItemKey {
                kind,
                key: row.identity_key().into_owned(),
            };
            let Some(contributions) = self.contributions.get(&item) else {
                continue;
            };
            let Some(prevalence) = row.aggregate_mut() else {
                continue;
            };
            let (mut included_on, mut edited_on, mut no_decision) = (0, 0, 0);
            let mut reasons: Vec<ReasonHosts> = Vec::new();
            for c in contributions {
                match &c.contribution {
                    Contribution::Included => included_on += 1,
                    Contribution::Edited { include: true } => {
                        included_on += 1;
                        edited_on += 1;
                    }
                    Contribution::NoDecision => no_decision += 1,
                    Contribution::Excluded { reason } => {
                        match reasons.iter_mut().find(|r| &r.reason == reason) {
                            Some(r) => r.hosts.push(c.host.clone()),
                            None => reasons.push(ReasonHosts {
                                reason: reason.clone(),
                                hosts: vec![c.host.clone()],
                            }),
                        }
                    }
                    Contribution::Edited { include: false } | Contribution::Final => {}
                }
            }
            prevalence.included_on = included_on;
            prevalence.edited_on = edited_on;
            prevalence.no_decision = no_decision;
            prevalence.reasons = reasons;
        }
    }
}

/// Write every merged row's tallies from `contributions`.
pub(super) fn write_tallies(
    merged: &mut InspectionSnapshot,
    contributions: &BTreeMap<ItemKey, Vec<HostContribution>>,
) {
    visit_rows_mut(merged, &mut Tallier { contributions });
}
