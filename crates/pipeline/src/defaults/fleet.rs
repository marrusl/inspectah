//! `decide_fleet`: a fleet's defaults.
//!
//! The fleet pass applies spec § 4.6's nine steps in order, each a
//! function named for its step. Steps 1 to 6 decide one item at a time
//! from its merged rows and what each host decided on it ([`Verdict`]),
//! and a step that marks an item final (1, 3, 4 and 5) is never changed
//! by a later one; only step 7's `unknown_provenance` replaces a step 5
//! reason, as § 4.6 says. Steps 7 to 9 read the decided snapshot.
//!
//! The rules themselves are pure functions in
//! `inspectah_core::defaults::rules`; this module keeps their order,
//! builds the facts each reads, and writes the result.

use std::collections::BTreeMap;

use inspectah_core::aggregate::advisories::ItemTally;
use inspectah_core::aggregate::facts::{RowKind, RowVisitorMut, visit_rows_mut};
use inspectah_core::aggregate::merge::AggregateMergeable;
use inspectah_core::aggregate::validate::{AggregateValidationError, AggregateWarning};
use inspectah_core::aggregate::{Contribution, Contributions, HostContribution, ItemKey};
use inspectah_core::aggregate::{MergedFacts, MergedRows, merge_snapshots_with};
use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
use inspectah_core::defaults::rules::{
    ArgumentValue, Candidate, ConfigFacts, ContentFacts, PackageFacts, PackageFile, RepoFileFacts,
    UnitFacts, UnitFileSource, content_and_presence, decide_fleet_unit_state,
    fleet_installer_platform, fleet_kernel_argument, fleet_machine_identity, fleet_machine_state,
    fleet_package_rules, host_agreement, incompatible_service, inspectah_own_repo_config,
    inspectah_own_repo_file, stock_tuned_profile, unknown_provenance,
};
use inspectah_core::repo_ownership::settle_repo_ownership;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::ValueEntry;
use inspectah_core::types::kernelboot::merge_argument_orders;
use inspectah_core::types::selinux::FcontextRule;
use inspectah_core::types::units::{CarriedUnit, UnitFragment};

use super::host::{host_argument_rows, package_facts};
use super::reconcile::exclude_timers_of_excluded_cron_jobs;
use crate::render::configtree::{is_staged, staged_writes};
use crate::render::repoless::InstallRepos;
use crate::render::safety::{KernelArg, kernel_name_eq, operator_kargs, standalone_spelling};
use crate::render::unit_plan::{etc_unit_path, export_installs, pulled_in_by_carried_owners};
use inspectah_core::types::verified_upload::VerifiedUploads;

/// Merge `snapshots` into a fleet's facts, as `merge_snapshots` does,
/// with the `installed_with` contributions also naming the carried unit
/// owners that pull a package in on any host that carries it: the same per-owner
/// closures `decide_host` names on one host
/// ([`pulled_in_by_carried_owners`]), read from the host as collected so
/// they never depend on its own defaults. The aggregate command merges
/// through this.
pub fn merge_fleet(
    snapshots: Vec<InspectionSnapshot>,
    label: Option<&str>,
    target_image_override: Option<&str>,
) -> Result<(MergedFacts, Vec<AggregateWarning>), Vec<AggregateValidationError>> {
    merge_snapshots_with(snapshots, label, target_image_override, &|host| {
        let host = as_collected(host);
        pulled_in_by_carried_owners(&host, &InstallRepos::of(&host, &VerifiedUploads::new()))
    })
}

/// Decide a fleet's defaults on the merge's facts, and return the
/// aggregate snapshot. This is the merge's one conversion to an
/// [`InspectionSnapshot`] (spec § 4.2): the aggregate command writes and
/// renders exactly what it returns.
///
/// It applies § 4.6's steps in order: rows with nothing to carry (1), the
/// winner (2), locks (3), machine state (4), content and presence
/// exclusions (5), host agreement (6), the context rules and the
/// fleet-only default (7), unit state rows (8) and reconciliation (9).
/// The kernel arguments, which have no disposition, are merged beside the
/// items (§ 6.6).
/// Each item gets exactly one disposition: its winning row carries it, and
/// every other decided row of the item is excluded with the same reason.
///
/// Neither [`MergedFacts`] nor the rows it gives up
/// ([`MergedFacts::rows`], [`MergedFacts::into_rows`]) can be written or
/// rendered, and nothing converts them to a snapshot:
///
/// ```compile_fail
/// fn write(facts: &inspectah_core::aggregate::MergedFacts) {
///     let _ = serde_json::to_string(facts);
/// }
/// ```
///
/// ```compile_fail
/// fn render(facts: &inspectah_core::aggregate::MergedFacts, dir: &std::path::Path) {
///     let ctx = inspectah_core::traits::renderer::RenderContext { target: None };
///     let _ = inspectah_pipeline::render::render_all(facts, &ctx, dir);
/// }
/// ```
///
/// ```compile_fail
/// fn write(facts: &inspectah_core::aggregate::MergedFacts) {
///     let _ = serde_json::to_string(facts.rows());
/// }
/// ```
///
/// ```compile_fail
/// fn render(facts: &inspectah_core::aggregate::MergedFacts, dir: &std::path::Path) {
///     let ctx = inspectah_core::traits::renderer::RenderContext { target: None };
///     let _ = inspectah_pipeline::render::render_all(facts.rows(), &ctx, dir);
/// }
/// ```
///
/// ```compile_fail
/// fn write(facts: inspectah_core::aggregate::MergedFacts) {
///     let _ = serde_json::to_string(&facts.into_rows());
/// }
/// ```
///
/// ```compile_fail
/// fn convert(
///     facts: inspectah_core::aggregate::MergedFacts,
/// ) -> inspectah_core::snapshot::InspectionSnapshot {
///     facts.into_rows().into()
/// }
/// ```
pub fn decide_fleet(facts: MergedFacts) -> InspectionSnapshot {
    let host_cmdlines = facts.host_cmdlines().to_vec();
    let (rows, contributions) = facts.into_parts();
    let mut snapshot = snapshot_of(rows);
    let locks = fleet_locks(&snapshot);
    let mut items = ItemPass {
        contributions: &contributions,
        locks: &locks,
        total: snapshot
            .aggregate_meta
            .as_ref()
            .map_or(0, |m| u32::try_from(m.host_count).unwrap_or(u32::MAX)),
        stages: BTreeMap::new(),
    };
    visit_rows_mut(&mut snapshot, &mut items);
    items.default_target(&mut snapshot);
    items.tuned_profile(&mut snapshot);
    items.fcontext_rules(&mut snapshot);
    let stages = items.stages;
    kernel_arguments(&mut snapshot, &host_cmdlines);
    context_rules(&mut snapshot, &stages);
    unit_state_rows(&mut snapshot, &stages);
    reconciliation(&mut snapshot);
    snapshot
}

/// Where an item's disposition was decided. Steps 7 and 8 read it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// Steps 1, 3, 4 or 5: final.
    Final,
    /// Step 6, and whether a host edited the item.
    HostAgreement { edited: bool },
    /// A unit state row step 8 decides.
    UnitState,
}

/// What steps 1 to 6 decide for one item.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// The item's rows keep the dispositions they have: nothing to carry
    /// (step 1), or a row that offers no decision.
    Keep,
    /// Step 3: locked, final.
    Lock(LockReason),
    /// Step 4: a carriable machine-state path, excluded with
    /// `machine_state` or `machine_state_varies`, final. No host's include
    /// or edit reaches it (decision 44).
    MachineState(DefaultReason),
    /// Step 5: excluded with this reason, final.
    Exclude(DefaultReason),
    /// Step 6: what host agreement gives, and whether a host edited it.
    Agreed {
        disposition: Disposition,
        edited: bool,
    },
    /// A unit state row left for step 8.
    UnitState,
}

impl Verdict {
    fn stage(&self) -> Stage {
        match self {
            Self::Keep | Self::Lock(_) | Self::MachineState(_) | Self::Exclude(_) => Stage::Final,
            Self::Agreed { edited, .. } => Stage::HostAgreement { edited: *edited },
            Self::UnitState => Stage::UnitState,
        }
    }
}

/// What steps 1 to 6 read about one item.
struct ItemFacts<'a> {
    tally: &'a ItemTally,
    /// The winning row's disposition, as its first host gave it.
    carried: &'a Disposition,
    contributions: &'a [HostContribution],
    /// Step 3's lock for the item, judged on its key and winning payload.
    lock: Option<LockReason>,
    /// Step 4's reason, on a carriable machine-state path (§ 6.9), judged
    /// by path and the number of variants.
    machine_state: Option<DefaultReason>,
    /// A file-context rule whose hosts hold more than one value (§ 6.8).
    values_differ: bool,
    /// An unmanaged path where some entries are offered and others not
    /// (§ 6.2).
    entry_kinds_differ: bool,
    /// A unit state row (§ 4.6 step 8).
    unit_state: bool,
    /// Whether § 6.2's per-host content rule applies to the item's kind
    /// ([`RowKind::takes_per_host_rule`]).
    per_host_rule: bool,
}

/// Steps 1 to 6 for one item, in order. The first step that decides the
/// item is the last one that runs.
fn decide_item(f: &ItemFacts<'_>) -> Verdict {
    if nothing_to_carry(f) {
        return Verdict::Keep;
    }
    // Step 2, the winner, is the merge's ranking: `f.tally.winner`.
    if let Some(reason) = f.lock.clone() {
        return Verdict::Lock(reason);
    }
    if let Some(reason) = f.machine_state.clone() {
        return Verdict::MachineState(reason);
    }
    if let Some(reason) = content_and_presence(&ContentFacts {
        values_differ: f.values_differ,
        present: f.tally.present,
        total: f.tally.total,
        entry_kinds_differ: f.entry_kinds_differ,
        per_host_rule: f.per_host_rule,
        winner_hosts: f.tally.winner_count(),
    }) {
        return Verdict::Exclude(reason);
    }
    host_agreement_or_unit_step(f)
}

/// Step 1: an item with no winning row has nothing to carry (every copy
/// unread, or a placeholder), and keeps its informational rows. A winning
/// row that offers no decision (an inventory row, a shadowed file) has
/// nothing to decide either.
fn nothing_to_carry(f: &ItemFacts<'_>) -> bool {
    f.tally.winner.is_none() || f.carried.is_informational()
}

/// Step 6, or the hand-off to step 8: a unit state row takes host
/// agreement only when a host edited it or contributes `runtime_updater`.
fn host_agreement_or_unit_step(f: &ItemFacts<'_>) -> Verdict {
    let edited = f
        .contributions
        .iter()
        .any(|c| matches!(c.contribution, Contribution::Edited { .. }));
    let updater = f.contributions.iter().any(|c| {
        matches!(
            &c.contribution,
            Contribution::Excluded {
                reason: DefaultReason::RuntimeUpdater
            }
        )
    });
    if f.unit_state && !edited && !updater {
        return Verdict::UnitState;
    }
    Verdict::Agreed {
        disposition: host_agreement(f.contributions),
        edited,
    }
}

/// Step 3's locks on the generic lists, by item, judged on each item's
/// key and its rows' payloads, never read from a host's own lock:
/// `incompatible_service` on a state row whose state enables the unit,
/// `inspectah_own_repo` by path, and `installer_platform` on a package
/// any host installed with the anaconda installer and whose name is
/// platform plumbing, read from every host's row through the merge's
/// count, whichever payload won; and `machine_identity` on every variant
/// of a carriable path whose member names the machine and whose hosts
/// hold more than one content (§ 6.9). An incompatible unit's enabled inventory
/// entries stay (§ 6.5, decision 57): the package-owner rule filters them.
fn fleet_locks(snapshot: &InspectionSnapshot) -> BTreeMap<ItemKey, LockReason> {
    let mut locks = BTreeMap::new();
    let mut lock = |kind: RowKind, key: String, candidate: Option<Candidate>| {
        if let Some(Candidate::Lock(reason)) = candidate {
            locks.entry(ItemKey { kind, key }).or_insert(reason);
        }
    };
    if let Some(rpm) = snapshot.rpm.as_ref() {
        for file in &rpm.repo_files {
            lock(
                RowKind::RepoFile,
                file.identity_key().into_owned(),
                inspectah_own_repo_file(&RepoFileFacts { path: &file.path }),
            );
        }
        for pkg in &rpm.packages_added {
            lock(
                RowKind::Package,
                pkg.identity_key().into_owned(),
                fleet_installer_platform(
                    &pkg.name,
                    pkg.aggregate.as_ref().map_or(0, |a| a.anaconda_on),
                ),
            );
        }
    }
    let mut variants: BTreeMap<String, usize> = BTreeMap::new();
    for entry in snapshot.config.iter().flat_map(|c| c.files.iter()) {
        if entry.content_captured() {
            *variants
                .entry(entry.identity_key().into_owned())
                .or_default() += 1;
        }
    }
    for entry in snapshot.config.iter().flat_map(|c| c.files.iter()) {
        let key = entry.identity_key().into_owned();
        lock(
            RowKind::ConfigFile,
            key.clone(),
            fleet_machine_identity(&entry.path, variants.get(&key).copied().unwrap_or(0)),
        );
        lock(
            RowKind::ConfigFile,
            key,
            inspectah_own_repo_config(&ConfigFacts {
                path: &entry.path,
                kind: entry.kind.clone(),
                package: entry.package.as_deref(),
                unresolved_hint: false,
                captured: entry.content_captured(),
            }),
        );
    }
    if let Some(units) = snapshot.units.as_ref() {
        for change in &units.state_changes {
            lock(
                RowKind::UnitState,
                change.identity_key().into_owned(),
                incompatible_service(&UnitFacts::of(change)),
            );
        }
    }
    locks
}

/// Runs steps 1 to 6 on every item and writes each verdict.
struct ItemPass<'a> {
    contributions: &'a Contributions,
    locks: &'a BTreeMap<ItemKey, LockReason>,
    /// The fleet's host count.
    total: u32,
    stages: BTreeMap<ItemKey, Stage>,
}

impl ItemPass<'_> {
    fn record(&mut self, item: ItemKey, verdict: &Verdict) {
        self.stages.insert(item, verdict.stage());
    }

    /// The default target: one item whose winner is its first value.
    fn default_target(&mut self, snapshot: &mut InspectionSnapshot) {
        let Some(target) = snapshot
            .units
            .as_mut()
            .and_then(|u| u.default_target.as_mut())
        else {
            return;
        };
        let item = ItemKey::default_target();
        let verdict =
            self.value_verdict(&item, target.values.as_deref(), &target.disposition, false);
        write_single(&mut target.disposition, &verdict);
        self.record(item, &verdict);
    }

    /// The active tuned profile: one item whose winner is its first value.
    /// With no host holding a profile there is nothing to carry, and the
    /// profile is excluded.
    fn tuned_profile(&mut self, snapshot: &mut InspectionSnapshot) {
        let Some(kernel) = snapshot.kernel_boot.as_mut() else {
            return;
        };
        let item = ItemKey::tuned_profile();
        let Some(values) = kernel.tuned_values.as_deref() else {
            kernel.tuned_disposition = Disposition::excluded();
            self.record(item, &Verdict::Keep);
            return;
        };
        // The merge leaves the profile undecided: no host's row stands
        // for it, so it offers a decision.
        let carried = Disposition::included();
        let verdict = self.value_verdict(&item, Some(values), &carried, false);
        kernel.tuned_disposition = Disposition::included();
        write_single(&mut kernel.tuned_disposition, &verdict);
        self.record(item, &verdict);
    }

    /// Each file-context rule with a disposition: one item per key, its
    /// values the hosts' contexts.
    fn fcontext_rules(&mut self, snapshot: &mut InspectionSnapshot) {
        for rule in snapshot
            .selinux
            .iter_mut()
            .flat_map(|s| s.fcontext_rules.iter_mut())
        {
            let item = ItemKey::fcontext(rule);
            let (disposition, values) = match rule {
                FcontextRule::Label {
                    disposition,
                    values,
                    ..
                }
                | FcontextRule::Unlabel {
                    disposition,
                    values,
                    ..
                }
                | FcontextRule::Equivalence {
                    disposition,
                    values,
                    ..
                } => (disposition, values.as_deref()),
                FcontextRule::Unparsed { .. } => continue,
            };
            let differ = values.is_some_and(|v| v.len() > 1);
            let verdict = self.value_verdict(&item, values, disposition, differ);
            write_single(disposition, &verdict);
            self.record(item, &verdict);
        }
    }

    /// Steps 1 to 6 for an item whose payloads are a value list.
    fn value_verdict<V>(
        &self,
        item: &ItemKey,
        values: Option<&[ValueEntry<V>]>,
        carried: &Disposition,
        values_differ: bool,
    ) -> Verdict {
        let tally = ItemTally::of_values(values.unwrap_or_default(), self.total);
        decide_item(&ItemFacts {
            tally: &tally,
            carried,
            contributions: self.contributions.of(item),
            lock: None,
            machine_state: None,
            values_differ,
            entry_kinds_differ: false,
            unit_state: false,
            per_host_rule: true,
        })
    }
}

impl RowVisitorMut for ItemPass<'_> {
    /// Every item of one list: its rows grouped by identity key, the
    /// variants of one item together.
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &mut [T]) {
        let mut items: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, row) in rows.iter().enumerate() {
            items
                .entry(row.identity_key().into_owned())
                .or_default()
                .push(i);
        }
        for (key, indices) in items {
            let item = ItemKey { kind, key };
            let group: Vec<T> = indices.iter().map(|&i| rows[i].clone()).collect();
            if group.iter().all(|row| row.disposition().is_none()) {
                continue;
            }
            let tally = ItemTally::of_rows(&group);
            let carried = tally
                .winner
                .and_then(|w| group[w].disposition().cloned())
                .unwrap_or_else(Disposition::informational);
            let machine_state = (kind == RowKind::ConfigFile)
                .then(|| {
                    let variants = group
                        .iter()
                        .filter(|r| r.content_variant_key().is_some() && r.content_captured())
                        .count();
                    fleet_machine_state(&item.key, variants)
                })
                .flatten();
            let verdict = decide_item(&ItemFacts {
                tally: &tally,
                carried: &carried,
                contributions: self.contributions.of(&item),
                lock: self.locks.get(&item).cloned(),
                machine_state,
                values_differ: false,
                entry_kinds_differ: entry_kinds_differ(&group),
                unit_state: kind == RowKind::UnitState,
                per_host_rule: kind.takes_per_host_rule(),
            });
            let winner = tally.winner.map(|w| indices[w]);
            for &i in &indices {
                write_row(&mut rows[i], Some(i) == winner, &verdict);
            }
            self.record(item, &verdict);
        }
    }
}

/// Whether some of an item's entries are offered and others not: an
/// unmanaged path where a keyed entry sits beside a decided entry that
/// ships no bytes (a link, a withheld payload).
fn entry_kinds_differ<T: AggregateMergeable>(rows: &[T]) -> bool {
    let offered = rows.iter().any(|r| r.content_variant_key().is_some());
    let observed = rows.iter().any(|r| {
        r.content_variant_key().is_none()
            && r.observation_key().is_some()
            && r.disposition().is_some_and(Disposition::is_decided)
    });
    offered && observed
}

/// Writes an item's verdict on one of its rows. The winning row carries
/// the item's disposition; every other row that offers a decision is
/// excluded with the same reason (spec § 6.2, "One disposition per
/// path"). A lock is written on every row the lock rule covers: each row
/// with a payload. A row that offers no decision (a placeholder, an unread
/// copy, an inventory row) keeps its disposition.
fn write_row<T: AggregateMergeable>(row: &mut T, winner: bool, verdict: &Verdict) {
    let captured = row.content_captured();
    let Some(slot) = row.disposition_mut() else {
        return;
    };
    if slot.is_informational() {
        return;
    }
    let disposition = match verdict {
        Verdict::Keep | Verdict::UnitState => return,
        Verdict::Lock(reason) => {
            if captured {
                *slot = Disposition::Locked {
                    reason: reason.clone(),
                };
            }
            return;
        }
        Verdict::MachineState(reason) | Verdict::Exclude(reason) => {
            Disposition::decided(false, Some(reason.clone()))
        }
        Verdict::Agreed { disposition, .. } => disposition.clone(),
    };
    *slot = if winner {
        disposition
    } else {
        Disposition::decided(false, reason_of(&disposition))
    };
}

/// Writes a verdict on an item with one disposition (a value list's).
fn write_single(slot: &mut Disposition, verdict: &Verdict) {
    match verdict {
        Verdict::Keep | Verdict::UnitState => {}
        Verdict::Lock(reason) => {
            *slot = Disposition::Locked {
                reason: reason.clone(),
            }
        }
        Verdict::MachineState(reason) | Verdict::Exclude(reason) => {
            *slot = Disposition::decided(false, Some(reason.clone()))
        }
        Verdict::Agreed { disposition, .. } => *slot = disposition.clone(),
    }
}

/// A decided disposition's reason.
fn reason_of(disposition: &Disposition) -> Option<DefaultReason> {
    match disposition {
        Disposition::Decided { reason, .. } => reason.clone(),
        Disposition::Locked { .. } | Disposition::Informational { .. } => None,
    }
}

/// The fleet's kernel arguments, merged one by one (spec § 6.6), from
/// each host's command line in the merge's host order. Read only in these
/// landings (decision 45): the arguments are not rows with a disposition.
///
/// Each host's operator arguments ([`operator_kargs`], after the
/// bootloader filter) group by name as the kernel compares names
/// ([`kernel_name_eq`]), in order of first appearance; a host's value for
/// a name is every occurrence of it, in order. Core's rule tallies and
/// decides each argument ([`fleet_kernel_argument`]). The fleet's
/// `cmdline` holds the carried ones, each occurrence of the winning value
/// spelled as the first host in host order that holds it wrote it
/// ([`KernelArg::raw`]), so a bare flag stays bare, an empty assignment
/// keeps its `=` and quoting is kept. A redacted argument is tallied and
/// carried like any other; the kargs file leaves it out and the owed
/// notice names it, as on a single host.
///
/// A host's line puts each argument where the host had it, but the fleet's
/// line puts it beside arguments from other hosts, so a spelling is kept
/// only where the kernel reads it back as the same name and value with
/// another argument after it ([`standalone_spelling`]). An unclosed quote
/// (`audit="1` at the end of a host's line) would read to the end of the
/// fleet's line and swallow what follows, so that occurrence is written in
/// a canonical spelling of its parsed value, which is what § 6.6 compares.
/// Every occurrence is tallied as the host's line holds it. A value no
/// spelling can close (one holding an odd number of `"`) can only stand
/// last on a line, so when the winning value holds one, the argument is
/// not carried, with `unwritable_kernel_argument`.
fn kernel_arguments(snapshot: &mut InspectionSnapshot, host_cmdlines: &[(String, String)]) {
    let Some(kernel) = snapshot.kernel_boot.as_mut() else {
        return;
    };
    let total = snapshot
        .aggregate_meta
        .as_ref()
        .map_or(0, |m| u32::try_from(m.host_count).unwrap_or(u32::MAX));
    let hosts: Vec<(&str, Vec<Spelled<'_>>)> = host_cmdlines
        .iter()
        .map(|(host, cmdline)| {
            let args = operator_kargs(cmdline)
                .into_iter()
                .map(|arg| Spelled {
                    text: standalone_spelling(&arg),
                    arg,
                })
                .collect();
            (host.as_str(), args)
        })
        .collect();
    let mut names: Vec<&str> = Vec::new();
    for Spelled { arg, .. } in hosts.iter().flat_map(|(_, args)| args) {
        if !names.iter().any(|n| kernel_name_eq(n, arg.name())) {
            names.push(arg.name());
        }
    }
    let mut carried: Vec<&str> = Vec::new();
    let mut tallies = Vec::with_capacity(names.len());
    for name in names {
        let observed: Vec<(String, ArgumentValue)> = hosts
            .iter()
            .filter_map(|(host, args)| {
                let value: ArgumentValue = occurrences(args, name)
                    .map(|a| a.arg.value().map(str::to_string))
                    .collect();
                (!value.is_empty()).then(|| (host.to_string(), value))
            })
            .collect();
        // The occurrences of the first host, in host order, that holds a
        // value: the ones the fleet's line writes when that value wins.
        let first_holder = |winner: &ValueEntry<ArgumentValue>| {
            let first = winner.hosts.first()?;
            let (_, args) = hosts.iter().find(|(host, _)| host == first)?;
            Some(occurrences(args, name))
        };
        let tally = fleet_kernel_argument(name.to_string(), observed, total, |winner| {
            first_holder(winner).is_some_and(|mut occ| occ.all(|a| a.text.is_some()))
        });
        if tally.disposition.is_included()
            && let Some(occ) = tally.values.first().and_then(first_holder)
        {
            carried.extend(occ.filter_map(|a| a.text.as_deref()));
        }
        tallies.push(tally);
    }
    kernel.cmdline = carried.join(" ");
    kernel.argument_tallies = tallies;
    let host_orders: Vec<Vec<String>> = host_cmdlines
        .iter()
        .map(|(host, cmdline)| host_argument_rows(cmdline, host).1)
        .collect();
    kernel.argument_order = merge_argument_orders(&host_orders);
}

/// One host's argument and how the fleet's line writes it: `None` when
/// no spelling stands beside another argument ([`standalone_spelling`]).
struct Spelled<'a> {
    arg: KernelArg<'a>,
    text: Option<String>,
}

/// The occurrences of `name` among one host's arguments, in order.
fn occurrences<'a, 'b>(
    args: &'b [Spelled<'a>],
    name: &'b str,
) -> impl Iterator<Item = &'b Spelled<'a>> {
    args.iter()
        .filter(move |a| kernel_name_eq(a.arg.name(), name))
}

/// Step 7: the context rules and the fleet-only default on the merged
/// data, on the items step 6 decided that no host edited.
///
/// - `unknown_provenance` on every package whose merged install route is
///   repo-less, whatever step 5 or 6 gave it and whether or not a host
///   edited it: it is the row's reason in place of any other, and it
///   excludes only a row host agreement included untouched (§ 4.6 step 7).
/// - The package rules of § 6.3 ([`fleet_package_rules`]): an owner of an
///   enabled unit is carried, or held with `unit_owner_held`, and an auto
///   package host agreement included that nothing included pulls in is
///   `not_needed`.
/// - `stock_tuned_profile` when the winning tuned profile is a stock one.
///
/// The package facts are read once, before any package is written, and
/// as `decide_host` reads them: with every package as the hosts collected
/// it ([`as_collected`]), so one package's default never depends on
/// another's, nor on an operator's edit to another row.
fn context_rules(snapshot: &mut InspectionSnapshot, stages: &BTreeMap<ItemKey, Stage>) {
    let facts = package_facts(&as_collected(snapshot));
    if let Some(rpm) = snapshot.rpm.as_mut() {
        for (pkg, f) in rpm.packages_added.iter_mut().zip(&facts) {
            let item = ItemKey {
                kind: RowKind::Package,
                key: pkg.identity_key().into_owned(),
            };
            package_context(&mut pkg.disposition, f, stages.get(&item));
        }
    }
    let untouched =
        stages.get(&ItemKey::tuned_profile()) == Some(&Stage::HostAgreement { edited: false });
    if let Some(kernel) = snapshot.kernel_boot.as_mut()
        && untouched
        && kernel.tuned_disposition.is_included()
        && let Some(Candidate::Reason(reason)) = stock_tuned_profile(&kernel.tuned_active)
    {
        kernel.tuned_disposition = Disposition::decided(false, Some(reason));
    }
}

/// `snapshot` with every decided package row included: the packages as
/// the hosts collected them, which is how the scan judges the
/// auto-carriage class and the unit owners. Locked and informational rows
/// keep theirs.
fn as_collected(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let mut view = snapshot.clone();
    for pkg in view
        .rpm
        .iter_mut()
        .flat_map(|rpm| rpm.packages_added.iter_mut())
        .filter(|pkg| pkg.disposition.is_decided())
    {
        pkg.disposition = Disposition::included();
    }
    view
}

/// Step 7 on one package row.
fn package_context(slot: &mut Disposition, f: &PackageFacts, stage: Option<&Stage>) {
    let Disposition::Decided { include, .. } = *slot else {
        return;
    };
    let untouched = stage == Some(&Stage::HostAgreement { edited: false });
    if let Some(Candidate::Reason(reason)) = unknown_provenance(f) {
        *slot = Disposition::decided(include && !untouched, Some(reason));
        return;
    }
    if untouched && let Some(decided) = fleet_package_rules(f, slot) {
        *slot = decided;
    }
}

/// Step 8: the unit state rows no earlier step decided (spec § 6.4,
/// decision 28). Core's rule decides each row from where its unit's file
/// in the image would come from ([`UnitFileSource`]); this computes that.
///
/// - A local or shadowed unit's own file is carried when the export
///   stages it under `/etc` (the stager's own answer, [`is_staged`]).
/// - A package's file is missing only when the fleet added the package
///   and no row of it is in what the export may install: neither included
///   by steps 6 and 7 nor something an installed package may pull in
///   ([`export_installs`]'s `possible`). An owner no host added is the
///   base image's, and so is a vendor unit's unknown owner. A shadowed
///   unit's unknown owner is no evidence of a providing package, so with
///   its `/etc` file not carried it is not in the image. Reading
///   `possible`, not `certain`, matches the plan, which omits a unit's
///   commands only outside it.
/// - A mask on a name with no unit file needs no file.
/// - An `Unrecorded` row follows the package a winning host's file
///   ownership data names for its vendor file, as a vendor unit does;
///   with none named, nothing puts it in the image.
fn unit_state_rows(snapshot: &mut InspectionSnapshot, stages: &BTreeMap<ItemKey, Stage>) {
    let possible = export_installs(
        snapshot,
        &InstallRepos::of(snapshot, &VerifiedUploads::new()),
    )
    .possible;
    let mut added: BTreeMap<String, bool> = BTreeMap::new();
    for pkg in snapshot.rpm.iter().flat_map(|rpm| &rpm.packages_added) {
        let in_image = possible.contains(&format!("{}.{}", pkg.name, pkg.arch));
        *added.entry(pkg.name.clone()).or_default() |= in_image;
    }
    let carried: Vec<String> = {
        let staged = staged_writes(snapshot);
        snapshot
            .units
            .iter()
            .flat_map(|u| &u.state_changes)
            .filter_map(|change| match change.unit() {
                CarriedUnit::Ordinary(unit) => match unit.fragment() {
                    UnitFragment::Local { file } | UnitFragment::Shadowed { file, .. } => {
                        Some(etc_unit_path(file))
                    }
                    UnitFragment::Vendor { .. }
                    | UnitFragment::Absent
                    | UnitFragment::Unrecorded { .. } => None,
                },
                CarriedUnit::PackagedStorage(_) => None,
            })
            .filter(|path| is_staged(&staged, path))
            .collect()
    };
    for change in snapshot
        .units
        .iter_mut()
        .flat_map(|u| u.state_changes.iter_mut())
    {
        let item = ItemKey {
            kind: RowKind::UnitState,
            key: change.identity_key().into_owned(),
        };
        if stages.get(&item) != Some(&Stage::UnitState) {
            continue;
        }
        let unit = change.unit();
        let source = match unit {
            CarriedUnit::PackagedStorage(_) => {
                UnitFileSource::Package(package_file(unit.owning_package(), &added))
            }
            CarriedUnit::Ordinary(ordinary) => match ordinary.fragment() {
                UnitFragment::Absent => UnitFileSource::NoneNeeded,
                // An owner a winning host's package data names: the unit
                // file comes from that package, as a vendor unit's does.
                UnitFragment::Unrecorded { owner: Some(owner) } => UnitFileSource::Package(
                    package_file(Some(owner.owning_package.as_str()), &added),
                ),
                UnitFragment::Unrecorded { owner: None } => UnitFileSource::Unrecorded,
                UnitFragment::Vendor { owning_package, .. } => {
                    UnitFileSource::Package(package_file(owning_package.as_deref(), &added))
                }
                UnitFragment::Local { file } => UnitFileSource::Own {
                    carried: carried.contains(&etc_unit_path(file)),
                    package: None,
                },
                UnitFragment::Shadowed {
                    file,
                    owning_package,
                } => UnitFileSource::Own {
                    carried: carried.contains(&etc_unit_path(file)),
                    // An unknown owner is no evidence of a package that
                    // provides the vendor file under the shadow.
                    package: owning_package
                        .as_deref()
                        .map(|owner| package_file(Some(owner), &added)),
                },
            },
        };
        change.disposition = decide_fleet_unit_state(source);
    }
}

/// A package's unit file in the image (step 8): missing only when the
/// fleet added `owner` and none of its rows is in the image (`added` maps
/// each added package to whether one is).
fn package_file<'a>(owner: Option<&'a str>, added: &BTreeMap<String, bool>) -> PackageFile<'a> {
    match owner {
        Some(owner) if added.get(owner) == Some(&false) => PackageFile::Missing(owner),
        Some(_) | None => PackageFile::InImage,
    }
}

/// Step 9: reconciliation on the decided snapshot. Repo ownership does
/// not survive the merge on its own: repo files and keys pick their
/// representatives independently, and the config merge clones one host's
/// entry per content variant without reconciling its shadow. Then a
/// generated timer follows its cron job. Neither changes a locked row.
fn reconciliation(snapshot: &mut InspectionSnapshot) {
    settle_repo_ownership(snapshot);
    exclude_timers_of_excluded_cron_jobs(snapshot);
}
/// The aggregate snapshot's fields, moved from the merged rows. Built here
/// and nowhere else, then decided before it is returned. The struct
/// literal names every field, so a field added to the snapshot does not
/// compile here until it is carried.
fn snapshot_of(rows: MergedRows) -> InspectionSnapshot {
    let MergedRows {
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
    } = rows;
    InspectionSnapshot {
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
