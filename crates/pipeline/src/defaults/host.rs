//! `decide_host`: a scan's defaults.

use std::collections::{BTreeSet, HashMap};

use inspectah_core::defaults::leaves::{LeafFacts, leaf_facts};
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::defaults::rules::{
    AutoCarriageFact, ConfigFacts, LanguageEnvFacts, PackageFacts, RepoFileFacts, UnitFacts,
    UnitOwnerFact, decide_config, decide_language_env, decide_package, decide_repo_file,
    decide_unit,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::ValueEntry;
use inspectah_core::types::kernelboot::{ArgumentSelection, ArgumentTally, value_writable};
use inspectah_core::types::repo::RepoParses;
use inspectah_core::types::verified_upload::VerifiedUploads;

use crate::classify::{TriageBucket, TriageReason, classify_configs, classify_packages};
use crate::render::language_packages::is_language_env;
use crate::render::not_carried::{AutoCarriage, classify_auto_carriage, unit_owner_holds};
use crate::render::repoless::{InstallRepos, PackageRoute, route_for};
use crate::render::safety::{kernel_name_eq, operator_kargs};
use crate::render::unit_plan::pulled_in_by_carried_owners;

/// The confidence at which a language environment is included.
const HIGH_CONFIDENCE: &str = "high";

/// Write every single-host default (spec § 5.1) on `snapshot`'s decided
/// rows: each row's facts are read, core's rules decide, and the row gets
/// exactly one disposition, with its reason (§ 4.5).
///
/// A row that offers no decision (`Locked`, `Informational`: an advisory,
/// a shadowed file, a base-image-only package) is left as it is, and so is
/// a row no rule matches: it keeps what the scan recorded, which is
/// included unless a reconciliation pass during collection decided it
/// (the repo ownership pass excludes a default repo file). A fleet
/// snapshot is left as it is too: its defaults are `decide_fleet`'s.
///
/// Configuration files, repo files, units and language environments are
/// decided first. The packages come last, because their install route
/// reads which repo files and keys the export stages, which those rows'
/// dispositions decide. Every package fact is read before any package
/// disposition is written, so one package's default never depends on
/// another's: the auto-carriage class is judged with every package as the
/// scan collected it.
///
/// Called by `finish_scan`, after the dnf cache pass, whose annotation the
/// install route reads.
pub fn decide_host(snapshot: &mut InspectionSnapshot) {
    if snapshot.aggregate_meta.is_some() {
        return;
    }
    decide_configs(snapshot);
    decide_repo_files(snapshot);
    decide_units(snapshot);
    decide_language_envs(snapshot);
    decide_packages(snapshot);
    decide_kernel_arguments(snapshot);
}

/// The host's kernel argument rows (kernel argument rows spec § 4.4),
/// from the redacted `cmdline`, so a redacted value is tallied redacted.
fn decide_kernel_arguments(snapshot: &mut InspectionSnapshot) {
    let hostname = snapshot
        .meta
        .get("hostname")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let Some(kernel) = snapshot.kernel_boot.as_mut() else {
        return;
    };
    let (tallies, order) = host_argument_rows(&kernel.cmdline, &hostname);
    kernel.argument_tallies = tallies;
    kernel.argument_order = order;
}

/// One host line's kernel argument rows and their order (§ 4.4, § 5.1):
/// the operator arguments ([`operator_kargs`]) grouped by name as the
/// kernel compares names ([`kernel_name_eq`]), each named as its first
/// occurrence spells it, in order of first occurrence. A row's one value
/// is every occurrence of the name, in order, held by `hostname`, and is
/// the selection. The row is included, or excluded with
/// `unwritable_kernel_argument` when an occurrence has no canonical
/// spelling. The order names each occurrence's row.
pub(crate) fn host_argument_rows(
    cmdline: &str,
    hostname: &str,
) -> (Vec<ArgumentTally>, Vec<String>) {
    let mut tallies: Vec<ArgumentTally> = Vec::new();
    let mut order = Vec::new();
    for arg in operator_kargs(cmdline) {
        let occurrence = arg.value().map(str::to_string);
        let index = match tallies
            .iter()
            .position(|t| kernel_name_eq(&t.name, arg.name()))
        {
            Some(index) => index,
            None => {
                tallies.push(ArgumentTally {
                    name: arg.name().to_string(),
                    disposition: Disposition::included(),
                    selected: ArgumentSelection::Observed(Vec::new()),
                    values: vec![ValueEntry {
                        value: Vec::new(),
                        hosts: vec![hostname.to_string()],
                    }],
                    aggregate: None,
                });
                tallies.len() - 1
            }
        };
        let tally = &mut tallies[index];
        tally.values[0].value.push(occurrence);
        order.push(tally.name.clone());
    }
    for tally in &mut tallies {
        let value = tally.values[0].value.clone();
        if !value_writable(&tally.name, &value) {
            tally.disposition =
                Disposition::decided(false, Some(DefaultReason::UnwritableKernelArgument));
        }
        tally.selected = ArgumentSelection::Observed(value);
    }
    (tallies, order)
}

/// Set `slot` to `decided` when it offers a decision and a rule matched
/// (`decided` is not the no-rule result, included with no reason).
fn write(slot: &mut Disposition, decided: Disposition) {
    if slot.is_decided() && decided != Disposition::included() {
        *slot = decided;
    }
}

/// A config row's unresolved-hint fact is the classifier's own tag
/// (`UnresolvedRedactionHint`), so the default and the investigate
/// bucket refine shows can never disagree about which row holds a hint.
fn decide_configs(snapshot: &mut InspectionSnapshot) {
    let hinted: Vec<bool> = classify_configs(snapshot)
        .into_iter()
        .map(|c| c.tag.primary_reason == TriageReason::UnresolvedRedactionHint)
        .collect();
    for (entry, unresolved_hint) in snapshot
        .config
        .iter_mut()
        .flat_map(|c| c.files.iter_mut())
        .zip(hinted)
    {
        let decided = decide_config(&ConfigFacts {
            path: &entry.path,
            kind: entry.kind.clone(),
            package: entry.package.as_deref(),
            unresolved_hint,
            captured: entry.content_captured(),
        });
        write(&mut entry.disposition, decided);
    }
}

fn decide_repo_files(snapshot: &mut InspectionSnapshot) {
    for entry in snapshot
        .rpm
        .iter_mut()
        .flat_map(|r| r.repo_files.iter_mut())
    {
        let decided = decide_repo_file(&RepoFileFacts { path: &entry.path });
        write(&mut entry.disposition, decided);
    }
}

/// Unit state rows only. A drop-in is an ordinary row whatever its unit
/// (§ 6.5): no rule decides one.
///
/// The enabled inventory keeps an incompatible unit's entry, so a host
/// where the unit is enabled by preset casts its preset vote in a fleet
/// (§ 6.5, decision 57). The package-owner rule (`enabled_units_by_owner`)
/// filters the incompatible units, so the unit never counts as enabled
/// when the export decides which packages to carry.
fn decide_units(snapshot: &mut InspectionSnapshot) {
    let Some(units) = snapshot.units.as_mut() else {
        return;
    };
    for change in &mut units.state_changes {
        let decided = decide_unit(&UnitFacts::of(change));
        write(&mut change.disposition, decided);
    }
}

fn decide_language_envs(snapshot: &mut InspectionSnapshot) {
    for item in snapshot
        .non_rpm_software
        .iter_mut()
        .flat_map(|n| n.items.iter_mut())
        .filter(|item| is_language_env(item))
    {
        let decided = decide_language_env(&LanguageEnvFacts {
            high_confidence: item.confidence == HIGH_CONFIDENCE,
        });
        write(&mut item.disposition, decided);
    }
}

fn decide_packages(snapshot: &mut InspectionSnapshot) {
    let decided: Vec<Disposition> = package_facts(snapshot).iter().map(decide_package).collect();
    let Some(rpm) = snapshot.rpm.as_mut() else {
        return;
    };
    for (pkg, decided) in rpm.packages_added.iter_mut().zip(decided) {
        write(&mut pkg.disposition, decided);
    }
}

/// Each added package's facts, in row order.
pub(super) fn package_facts(snapshot: &InspectionSnapshot) -> Vec<PackageFacts> {
    let Some(rpm) = snapshot.rpm.as_ref() else {
        return Vec::new();
    };
    // A scan stages no upload, so it proves none.
    let uploads = VerifiedUploads::new();
    let repos = InstallRepos::of(snapshot, &uploads);
    let classes = classify_auto_carriage(snapshot, &uploads);
    let owners = unit_owner_holds(snapshot, &uploads, &RepoParses::new());
    let leaves = leaf_facts(rpm);
    let owner_pullers = pulled_in_by_carried_owners(snapshot, &repos);
    classify_packages(snapshot)
        .into_iter()
        .zip(&rpm.packages_added)
        .map(|(classified, pkg)| {
            let id = classified.key;
            let tag = classified.tag;
            let anaconda = tag.primary_reason.anaconda_class();
            PackageFacts {
                explicit: leaves.as_ref().map(|l| l.is_explicit(id.as_str())),
                parents: parents(leaves.as_ref(), &owner_pullers, id.as_str()),
                in_base_image: anaconda.is_none() && tag.bucket() == TriageBucket::Baseline,
                repo_less: !matches!(
                    route_for(rpm, &repos, pkg),
                    PackageRoute::ByName
                        | PackageRoute::DisabledRepo(_)
                        | PackageRoute::LostRepo(_)
                ),
                investigate: tag.needs_review_cause(),
                anaconda,
                carriage: match &classes {
                    None => AutoCarriageFact::Unjudged,
                    Some(classes) => carriage_fact(classes.get(&id)),
                },
                unit_owner: match owners.get(&id) {
                    None => UnitOwnerFact::NotOwner,
                    Some(None) => UnitOwnerFact::Carried,
                    Some(Some(hold)) => UnitOwnerFact::Held(*hold),
                },
            }
        })
        .collect()
}

/// The packages that pull `id` in: the leaves whose recorded tree names
/// it and the carried unit owners that may install it, sorted. The class
/// counts both kinds of root (`pulled_in_by_default_roots`), so a package
/// it keeps because an owner pulls it in names that owner.
fn parents(
    leaves: Option<&LeafFacts<'_>>,
    owner_pullers: &HashMap<String, BTreeSet<String>>,
    id: &str,
) -> Vec<String> {
    let mut parents: BTreeSet<String> = leaves
        .map(|l| l.parents_of(id))
        .unwrap_or_default()
        .into_iter()
        .collect();
    parents.extend(owner_pullers.get(id).into_iter().flatten().cloned());
    parents.into_iter().collect()
}

/// The auto-carriage class in core terms. A package the class has no
/// entry for is not in it.
fn carriage_fact(class: Option<&AutoCarriage>) -> AutoCarriageFact {
    match class {
        None | Some(AutoCarriage::NotAuto) => AutoCarriageFact::NotAuto,
        Some(AutoCarriage::PulledIn) => AutoCarriageFact::PulledIn,
        Some(AutoCarriage::UnitOwner) => AutoCarriageFact::UnitOwner,
        Some(AutoCarriage::HeldOwner(hold)) => AutoCarriageFact::HeldOwner(*hold),
        Some(AutoCarriage::Unneeded) => AutoCarriageFact::Unneeded,
    }
}
