//! Refine's display rows, built from the classifier's result.
//!
//! The classifier is [`inspectah_pipeline::classify`]: it decides each
//! row's triage tag. This module builds refine's `Refined*` rows from that
//! tag and the snapshot's entry, and adds refine's own projection fields
//! (ownership). It decides nothing.

use crate::types::{
    RefinedConfig, RefinedDropIn, RefinedFlatpak, RefinedPackage, RefinedQuadlet,
    RefinedServiceState, RefinedTunedSelection,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_pipeline::classify::{self, Classified, package_disposition};

/// Pair each classified row with the snapshot entry it keys. The
/// classifier returns one row per entry, in the snapshot's order.
fn paired<K: PartialEq + std::fmt::Debug, E>(
    classified: Vec<Classified<K>>,
    entries: &[E],
    key: impl Fn(&E) -> K,
) -> impl Iterator<Item = (&E, Classified<K>)> {
    debug_assert_eq!(classified.len(), entries.len());
    entries.iter().zip(classified).inspect(move |(entry, c)| {
        debug_assert_eq!(
            c.key,
            key(entry),
            "classified rows follow the snapshot's order"
        );
    })
}

/// Package rows. A row whose reason decides its disposition
/// ([`package_disposition`]) carries that disposition.
pub fn classify_packages(snap: &InspectionSnapshot) -> Vec<RefinedPackage> {
    let Some(rpm) = snap.rpm.as_ref() else {
        return Vec::new();
    };
    paired(
        classify::classify_packages(snap),
        &rpm.packages_added,
        |e| format!("{}.{}", e.name, e.arch),
    )
    .map(|(entry, c)| {
        let mut entry = entry.clone();
        if let Some(disposition) = package_disposition(&c.tag.primary_reason) {
            entry.disposition = disposition;
        }
        RefinedPackage {
            entry,
            triage: c.tag,
        }
    })
    .collect()
}

/// Config rows, each with the scan's ownership record at its path.
pub fn classify_configs(snap: &InspectionSnapshot) -> Vec<RefinedConfig> {
    let Some(config) = snap.config.as_ref() else {
        return Vec::new();
    };
    paired(classify::classify_configs(snap), &config.files, |e| {
        e.path.clone()
    })
    .map(|(entry, c)| RefinedConfig {
        entry: entry.clone(),
        triage: c.tag,
        ownership: crate::projection::row_ownership(snap, &entry.path),
    })
    .collect()
}

/// Service state change rows and drop-in rows.
pub fn classify_services(
    snap: &InspectionSnapshot,
) -> (Vec<RefinedServiceState>, Vec<RefinedDropIn>) {
    let Some(units) = snap.units.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let (states, dropins) = classify::classify_services(snap);
    let states = paired(states, &units.state_changes, |e| e.unit().name().clone())
        .map(|(entry, c)| RefinedServiceState {
            entry: entry.clone(),
            triage: c.tag,
        })
        .collect();
    let dropins = paired(dropins, &units.drop_ins, |e| e.path.clone())
        .map(|(entry, c)| RefinedDropIn {
            entry: entry.clone(),
            triage: c.tag,
        })
        .collect();
    (states, dropins)
}

/// Quadlet rows and flatpak rows.
pub fn classify_containers(
    snap: &InspectionSnapshot,
) -> (Vec<RefinedQuadlet>, Vec<RefinedFlatpak>) {
    let Some(containers) = snap.containers.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let (quadlets, flatpaks) = classify::classify_containers(snap);
    let quadlets = paired(quadlets, &containers.quadlet_units, |e| e.path.clone())
        .map(|(entry, c)| RefinedQuadlet {
            entry: entry.clone(),
            triage: c.tag,
        })
        .collect();
    let flatpaks = paired(flatpaks, &containers.flatpak_apps, |e| e.app_id.clone())
        .map(|(entry, c)| RefinedFlatpak {
            entry: entry.clone(),
            triage: c.tag,
        })
        .collect();
    (quadlets, flatpaks)
}

/// The tuned row, at most one per host: the active profile, its custom
/// profiles and whether the snapshot includes the selection.
pub fn classify_tuned(snap: &InspectionSnapshot) -> Vec<RefinedTunedSelection> {
    let Some(kernel_boot) = snap.kernel_boot.as_ref() else {
        return Vec::new();
    };
    classify::classify_tuned(snap)
        .into_iter()
        .map(|c| RefinedTunedSelection {
            active_profile: c.key,
            custom_profiles: classify::tuned_custom_profiles(snap),
            triage: c.tag,
            include: kernel_boot.tuned_disposition.is_included(),
        })
        .collect()
}
