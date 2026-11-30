//! `decide_host`: a scan's defaults.

use std::collections::{BTreeSet, HashMap, HashSet};

use inspectah_core::defaults::rules::{
    AutoCarriageFact, ConfigFacts, LanguageEnvFacts, PackageFacts, RepoFileFacts, UnitFacts,
    UnitOwnerFact, decide_config, decide_language_env, decide_package, decide_repo_file,
    decide_unit,
};
use inspectah_core::defaults::tables::is_incompatible_service;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::rpm::RpmSection;
use inspectah_core::types::units::UnitState;
use inspectah_core::types::verified_upload::VerifiedUploads;

use crate::classify::{TriageBucket, TriageReason, classify_configs, classify_packages};
use crate::render::language_packages::is_language_env;
use crate::render::not_carried::{AutoCarriage, classify_auto_carriage, unit_owner_holds};
use crate::render::repoless::{InstallRepos, PackageRoute, route_for};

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
/// An incompatible unit never counts as enabled on the host when the
/// export decides which packages to carry (§ 6.5): its enabled inventory
/// entries are removed, as refine's loader removed them before the scan
/// decided.
fn decide_units(snapshot: &mut InspectionSnapshot) {
    let Some(units) = snapshot.units.as_mut() else {
        return;
    };
    for change in &mut units.state_changes {
        let decided = decide_unit(&UnitFacts::of(change));
        write(&mut change.disposition, decided);
    }
    units
        .inventory
        .retain(|e| !(e.state == UnitState::Enabled && is_incompatible_service(e.unit.as_str())));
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
    let owners = unit_owner_holds(snapshot, &uploads);
    let leaves = leaf_parents(rpm);
    classify_packages(snapshot)
        .into_iter()
        .zip(&rpm.packages_added)
        .map(|(classified, pkg)| {
            let id = classified.key;
            let tag = classified.tag;
            let anaconda = tag.primary_reason.anaconda_class();
            PackageFacts {
                explicit: leaves.as_ref().map(|l| l.explicit.contains(id.as_str())),
                parents: leaves
                    .as_ref()
                    .and_then(|l| l.parents.get(id.as_str()))
                    .map(|p| p.iter().cloned().collect())
                    .unwrap_or_default(),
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

/// The scan's leaves and, for every package a leaf's recorded
/// dependencies name, those leaves.
struct Leaves<'a> {
    /// `leaf_packages`, less any package another leaf's tree names and
    /// that is not a tree key itself: it was pulled in, so not a leaf.
    explicit: HashSet<&'a str>,
    /// Each dependency's leaves, by `name.arch`, sorted.
    parents: HashMap<&'a str, BTreeSet<String>>,
}

/// `None` when the scan has no leaf data.
fn leaf_parents(rpm: &RpmSection) -> Option<Leaves<'_>> {
    let listed = rpm.leaf_packages.as_ref()?;
    let mut parents: HashMap<&str, BTreeSet<String>> = HashMap::new();
    if let Some(tree) = rpm.leaf_dep_tree.as_object() {
        for (leaf, deps) in tree {
            for dep in deps
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str())
            {
                parents.entry(dep).or_default().insert(leaf.clone());
            }
        }
    }
    let tree_keys = rpm.leaf_dep_tree.as_object();
    let explicit = listed
        .iter()
        .map(String::as_str)
        .filter(|id| {
            !parents.contains_key(id) || tree_keys.is_some_and(|keys| keys.contains_key(*id))
        })
        .collect();
    Some(Leaves { explicit, parents })
}
