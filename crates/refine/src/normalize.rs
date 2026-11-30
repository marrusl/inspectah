use crate::types::{RefineError, RefinedConfig, RefinedPackage};
use inspectah_core::defaults::reasons::LockReason;
use inspectah_core::defaults::rules::{
    AnacondaClass, AutoCarriageFact, PackageFacts, UnitFacts, UnitOwnerFact, decide_package,
    incompatible_service,
};
use inspectah_core::defaults::tables::is_incompatible_service;
use inspectah_core::repo_ownership::is_inspectah_own_repo_path;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::units::UnitState;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::classify::TriageBucket;
use inspectah_pipeline::render::language_packages::is_language_env;
use inspectah_pipeline::render::not_carried::default_carried_unit_owners;
use inspectah_pipeline::render::repoless::{InstallRepos, PackageRoute, route_for};

/// The default core's package rules give an anaconda class, with no other
/// fact about the package: the fleet pass's anaconda default until
/// `decide_fleet` replaces it. A scan's packages take theirs from
/// `decide_host`.
fn anaconda_default(class: AnacondaClass) -> Disposition {
    decide_package(&PackageFacts {
        explicit: None,
        parents: Vec::new(),
        in_base_image: false,
        repo_less: false,
        investigate: None,
        anaconda: Some(class),
        carriage: AutoCarriageFact::Unjudged,
        unit_owner: UnitOwnerFact::NotOwner,
    })
}

fn canonical_package_id(name: &str, arch: &str) -> String {
    format!("{name}.{arch}")
}

/// Load a raw JSON snapshot for refine.
///
/// Loads through `InspectionSnapshot::load()`, so the schema version gate,
/// machine-state validation and the repo ownership check are the same as
/// every other loader's. A row whose `disposition` is absent takes its
/// field's named serde default, as on every other load path.
///
/// A single host's defaults are the scan's (`decide_host`), so the
/// incompatible-service pass runs on a fleet snapshot only.
pub fn load_for_refine(raw_json: &str) -> Result<InspectionSnapshot, RefineError> {
    let mut snap =
        InspectionSnapshot::load(raw_json).map_err(|e| RefineError::SnapshotLoad(e.to_string()))?;

    if snap.aggregate_meta.is_some() {
        normalize_incompatible_services(&mut snap);
    }
    normalize_merge_hostile_configs(&mut snap);

    Ok(snap)
}

/// Collect canonical package identities from a leaf_dep_tree JSON value,
/// excluding packages that are themselves top-level keys in the tree.
///
/// The tree is a JSON object
/// `{ "leaf.name.arch": ["dep1.name.arch", "dep2.name.arch", ...], ... }`.
/// A top-level key means the package was identified as a leaf in its own
/// right (with its own dependency subtree). In aggregate/merged snapshots a
/// package can be both a leaf on one host and a dependency on another.
/// Only identities that appear exclusively as dependencies (not as
/// top-level keys) should be subtracted from the leaf set.
fn collect_dep_tree_names(tree: &serde_json::Value) -> std::collections::HashSet<&str> {
    let mut deps = std::collections::HashSet::new();
    if let serde_json::Value::Object(map) = tree {
        for (_leaf, dep_list) in map {
            if let serde_json::Value::Array(arr) = dep_list {
                for item in arr {
                    if let serde_json::Value::String(name) = item {
                        deps.insert(name.as_str());
                    }
                }
            }
        }
        // Retain only deps that are NOT top-level keys. A top-level key means
        // the package was independently identified as a leaf — it should stay
        // in the leaf set even if another leaf lists it as a dependency.
        deps.retain(|name| !map.contains_key(*name));
    }
    deps
}

/// Materialize tier-aware include defaults for packages.
///
/// Baseline subtraction: Tier 1 (Routine/baseline match) packages are
/// included because the package manager handles them. Tier 2
/// (Informational/user-added) packages are included only if they are
/// leaf packages (or if leaf data is unavailable), or auto packages that
/// own a unit enabled on the source host, which the scan carries by
/// default too. Tier 3 (NeedsReview/unknown provenance) packages are
/// excluded.
pub fn normalize_package_defaults(snapshot: &mut InspectionSnapshot, packages: &[RefinedPackage]) {
    // Built before the loop: it reads repo and config file dispositions,
    // which this function does not change. They must already be settled:
    // `RefineSession::new` normalizes them first. Normalization runs
    // before any upload exists, so the routes are asked with none.
    let repos = InstallRepos::of(snapshot, &VerifiedUploads::new());
    let rpm = match snapshot.rpm.as_mut() {
        Some(r) => r,
        None => return,
    };

    let leaf_set: Option<std::collections::HashSet<&str>> = rpm.leaf_packages.as_ref().map(|lp| {
        let mut set: std::collections::HashSet<&str> = lp.iter().map(|s| s.as_str()).collect();
        // Exclude transitive dependencies of leaf packages.
        // leaf_dep_tree maps each leaf identity to an array of its dep
        // identities. Any package that appears as a dep of another leaf is
        // not a true leaf — it was pulled in automatically.
        let all_deps = collect_dep_tree_names(&rpm.leaf_dep_tree);
        set.retain(|name| !all_deps.contains(*name));
        set
    });

    let mut site = Vec::new();
    for (i, refined) in packages.iter().enumerate() {
        if i >= rpm.packages_added.len() {
            break;
        }

        // A locked or informational row offers no decision: no default
        // rule here applies to it, so its disposition, an advisory
        // included, is kept.
        if !rpm.packages_added[i].disposition.is_decided() {
            continue;
        }

        // An anaconda-classified package takes its class's default instead
        // of the generic bucket defaults.
        if let Some(class) = refined.triage.primary_reason.anaconda_class() {
            rpm.packages_added[i].disposition = anaconda_default(class);
        } else {
            let bucket = refined.triage.bucket();
            match bucket {
                TriageBucket::Baseline => {
                    rpm.packages_added[i].disposition = Disposition::included();
                }
                TriageBucket::Site => {
                    site.push(i);
                    let package_id = canonical_package_id(
                        rpm.packages_added[i].name.as_str(),
                        rpm.packages_added[i].arch.as_str(),
                    );
                    let is_leaf = match &leaf_set {
                        Some(set) => set.contains(package_id.as_str()),
                        None => true,
                    };
                    rpm.packages_added[i].disposition = Disposition::from_bool(is_leaf);
                }
                TriageBucket::Investigate => {
                    rpm.packages_added[i].disposition = Disposition::excluded();
                }
            }
        }

        // A lock is final: no later rule here changes a locked row.
        if rpm.packages_added[i].disposition.is_locked() {
            continue;
        }

        // Aggregate prevalence gate: items not present on 100% of hosts
        // default to excluded. Universal items keep their tier-based default.
        // Applies after all classification paths, including anaconda.
        if let Some(ref agg) = rpm.packages_added[i].aggregate
            && agg.count < agg.total
        {
            rpm.packages_added[i].disposition = Disposition::excluded();
        }

        // Repo-less RPMs are pre-excluded — user must explicitly include.
        // This is the provenance trust gate per spec. Applies to empty
        // source_repo, `@commandline`, and packages from removed repos.
        //
        // One exemption: a package from a repo the host has disabled,
        // whose `.repo` file the export carries with a source, is not of
        // unknown origin. The export installs it from that repo with
        // `--enablerepo`, so it keeps the default the classifier gave it
        // above, as the scan tarball does. This asks the render's own
        // check rather than restating it. The gate only ever excludes, so
        // a package the classifier excluded, a non-leaf dependency among
        // them, stays excluded.
        //
        // A package whose repo the export no longer carries, such as one
        // whose key an aggregate narrowed out, is not of unknown origin
        // either: it keeps its default and renders the demotion FIXME.
        if !matches!(
            route_for(rpm, &repos, &rpm.packages_added[i]),
            PackageRoute::ByName | PackageRoute::DisabledRepo(_) | PackageRoute::LostRepo(_)
        ) {
            rpm.packages_added[i].disposition = Disposition::excluded();
        }
    }

    // A Site package that owns a unit enabled on the source host is
    // carried by default, as the scan carries it, whether or not a leaf
    // pulls it in. The pipeline decides which those are from the snapshot
    // alone; it never names a package the trust gate excluded, an
    // aggregate's or an anaconda-classified one.
    let unit_owners = default_carried_unit_owners(snapshot, &VerifiedUploads::new());
    if let Some(rpm) = snapshot.rpm.as_mut() {
        for i in site {
            let pkg = &mut rpm.packages_added[i];
            if unit_owners.contains(&canonical_package_id(&pkg.name, &pkg.arch)) {
                pkg.disposition = Disposition::included();
            }
        }
    }
}

/// Paths that fight bootc's /etc 3-way merge or carry host-specific state
/// that is never image-portable.
const MERGE_HOSTILE_PATHS: &[&str] = &["/etc/fstab", "/etc/crypttab"];

/// Lock merge-hostile configs and all fstab entries.
///
/// Fstab entries are host-specific mount state — never image-portable.
/// Config files matching `MERGE_HOSTILE_PATHS` fight bootc's /etc 3-way
/// merge and must not be included in a Containerfile.
pub fn normalize_merge_hostile_configs(snapshot: &mut InspectionSnapshot) {
    // Every fstab entry is host state, never image-portable: it offers no
    // decision.
    if let Some(ref mut storage) = snapshot.storage {
        for entry in &mut storage.fstab_entries {
            entry.disposition = Disposition::informational();
        }
    }
    // /etc/crypttab (and any future merge-hostile path) in config files
    // offers no decision either. No lock reason names it, and an
    // informational row ships nothing. An informational row is kept as it
    // is: rewriting a `ContentNotCaptured` advisory would let a later
    // aggregate of this export count the empty content as the file's.
    if let Some(ref mut config) = snapshot.config {
        for file in &mut config.files {
            if MERGE_HOSTILE_PATHS.contains(&file.path.as_str())
                && !file.disposition.is_informational()
            {
                file.disposition = Disposition::informational();
            }
        }
    }
}

/// Lock the state rows that would enable a service incompatible with an
/// image-based host, on a fleet snapshot, by core's rule (spec § 6.5,
/// decision 13): a row that disables or masks one, and a drop-in for one,
/// are ordinary rows. Removes the enabled entries of those units from
/// `units.inventory`, so they never count as enabled.
pub fn normalize_incompatible_services(snapshot: &mut InspectionSnapshot) {
    let services = match snapshot.units.as_mut() {
        Some(s) => s,
        None => return,
    };

    for sc in &mut services.state_changes {
        if incompatible_service(&UnitFacts::of(sc)).is_some() {
            sc.disposition = Disposition::Locked {
                reason: LockReason::IncompatibleService,
            };
        }
    }

    services
        .inventory
        .retain(|e| !(e.state == UnitState::Enabled && is_incompatible_service(e.unit.as_str())));
}

/// Exclude inspectah's own COPR repo file from the RPM repo files list.
///
/// The inspectah tool's own COPR repo definition should never be carried
/// over to the target image. This is the RPM-level counterpart to the
/// config-level filtering in `normalize_config_defaults`.
pub fn normalize_inspectah_repo_files(snapshot: &mut InspectionSnapshot) {
    let rpm = match snapshot.rpm.as_mut() {
        Some(r) => r,
        None => return,
    };
    for rf in &mut rpm.repo_files {
        if is_inspectah_own_repo_path(&rf.path) {
            rf.disposition = Disposition::excluded();
        }
    }
}

/// Materialize confidence-based include defaults for language environments.
///
/// High-confidence items (lockfile-backed, RPM-filtered) default to included.
/// Medium/low-confidence items default to excluded — users must explicitly
/// include them. Implements the spec's provenance trust gate.
pub fn normalize_language_env_defaults(snapshot: &mut InspectionSnapshot) {
    let nrs = match snapshot.non_rpm_software.as_mut() {
        Some(n) => n,
        None => return,
    };
    for item in &mut nrs.items {
        if !is_language_env(item) {
            continue;
        }
        match item.confidence.as_str() {
            "high" => {
                // Leave include: true (default from serde)
            }
            "medium" | "low" => {
                item.disposition = Disposition::excluded();
            }
            _ => {
                // Unknown/empty confidence — treat as low
                item.disposition = Disposition::excluded();
            }
        }
    }
}

/// Materialize tier-aware include defaults for config files.
///
/// Baseline subtraction: Tier 1 (Routine) configs — RpmOwnedDefault
/// and BaselineMatch — are NOT copied because the package manager or
/// base image already provides them. Tier 2 (Informational) configs
/// are included unless orphaned. Tier 3 (NeedsReview/user-modified)
/// configs are always included.
pub fn normalize_config_defaults(snapshot: &mut InspectionSnapshot, configs: &[RefinedConfig]) {
    let config = match snapshot.config.as_mut() {
        Some(c) => c,
        None => return,
    };
    for (i, refined) in configs.iter().enumerate() {
        if i >= config.files.len() {
            break;
        }

        // Lock inspectah's own COPR repo definition: the migration tool
        // should never carry its own repo into the target image. A row
        // that already offers no decision is kept as it is, so a capture
        // failure stays one and a later aggregate of this export never
        // counts its empty content as the file's.
        if is_inspectah_own_repo_path(&config.files[i].path) {
            if config.files[i].disposition.is_decided() {
                config.files[i].disposition = Disposition::Locked {
                    reason: LockReason::InspectahOwnRepo,
                };
            }
            continue;
        }

        // Advisory and Inventory findings are display-only and carry their
        // rationale in the disposition itself. Tier-based include defaults
        // apply to actionable findings only — assigning one here erases the
        // advisory before any surface can render it, and turns a
        // modernization note into a file the export copies into the image.
        if !matches!(config.files[i].disposition, Disposition::Decided { .. })
            || config.files[i].disposition.is_machine_state()
        {
            continue;
        }

        let bucket = refined.triage.bucket();
        match bucket {
            TriageBucket::Baseline => {
                // Baseline: NOT copied — package manager handles these
                config.files[i].disposition = Disposition::excluded();
            }
            TriageBucket::Site => {
                config.files[i].disposition = Disposition::from_bool(!matches!(
                    config.files[i].kind,
                    inspectah_core::types::config::ConfigFileKind::Orphaned
                ));
            }
            TriageBucket::Investigate => {
                // Investigate: user-customized, include
                config.files[i].disposition = Disposition::included();
            }
        }

        // Aggregate prevalence gate: configs not present on 100% of hosts
        // default to excluded. Universal configs keep their tier-based default.
        if let Some(ref agg) = config.files[i].aggregate
            && agg.count < agg.total
        {
            config.files[i].disposition = Disposition::excluded();
        }
    }
}

#[cfg(test)]
mod tests {
    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::types::ReportAdvisory;
    use inspectah_core::types::units::{
        SystemdDropIn, UnitInventoryEntry, UnitSection, UnitStateChange,
    };

    /// Helper: build a snapshot with a UnitSection whose inventory holds
    /// `enabled_units`, each enabled.
    fn snap_with_services(
        state_changes: Vec<UnitStateChange>,
        enabled_units: Vec<String>,
    ) -> InspectionSnapshot {
        let inventory = enabled_units
            .into_iter()
            .map(|unit| UnitInventoryEntry {
                unit: unit.try_into().expect("valid unit name"),
                state: UnitState::Enabled,
                preset: None,
            })
            .collect();
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            units: Some(UnitSection {
                state_changes,
                inventory,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// Names of the enabled inventory entries, in order.
    fn enabled_names(section: &UnitSection) -> Vec<&str> {
        section
            .inventory
            .iter()
            .filter(|e| e.state == UnitState::Enabled)
            .map(|e| e.unit.as_str())
            .collect()
    }

    fn sc(unit: &str, include: bool) -> UnitStateChange {
        use inspectah_core::types::units::{PresetDefault, UnitState};
        {
            let mut change = UnitStateChange::new(
                test_carried_unit(unit.to_string().try_into().unwrap(), None),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap();
            change.disposition = Disposition::from_bool(include);
            change
        }
    }

    #[test]
    fn config_normalization_preserves_advisory_disposition() {
        use crate::classify::classify_configs;
        use inspectah_core::types::AdvisoryType;
        use inspectah_core::types::config::{
            ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
        };

        const RATIONALE: &str = "sysvinit script — port to a systemd unit";
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/init.d/legacy-app".into(),
                    kind: ConfigFileKind::Unowned,
                    category: ConfigCategory::Other,
                    disposition: Disposition::Informational {
                        advisory: Some(ReportAdvisory::new(AdvisoryType::Modernization, RATIONALE)),
                    },
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let configs = classify_configs(&snap);
        normalize_config_defaults(&mut snap, &configs);

        let entry = &snap.config.as_ref().unwrap().files[0];
        assert_eq!(
            entry.disposition,
            Disposition::Informational {
                advisory: Some(ReportAdvisory::new(AdvisoryType::Modernization, RATIONALE))
            },
            "tier-based include defaults must not overwrite an advisory disposition"
        );
    }

    #[test]
    fn incompatible_service_flagged_include_false() {
        let mut snap = snap_with_services(vec![sc("dnf-makecache.service", true)], vec![]);
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();
        assert!(!services.state_changes[0].disposition.is_included());
    }

    #[test]
    fn compatible_service_not_flagged() {
        let mut snap = snap_with_services(vec![sc("httpd.service", true)], vec![]);
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();
        assert!(services.state_changes[0].disposition.is_included());
    }

    #[test]
    fn incompatible_service_removed_from_enabled_inventory() {
        let mut snap = snap_with_services(
            vec![],
            vec![
                "dnf-makecache.service".into(),
                "httpd.service".into(),
                "packagekit.service".into(),
            ],
        );
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();
        assert_eq!(enabled_names(services), vec!["httpd.service"]);
    }

    #[test]
    fn all_incompatible_services_flagged() {
        let mut snap = snap_with_services(
            vec![
                sc("dnf-makecache.service", true),
                sc("dnf-makecache.timer", true),
                sc("packagekit.service", true),
                sc("packagekit-offline-update.service", true),
                sc("httpd.service", true),
                sc("sshd.service", true),
            ],
            vec![
                "dnf-makecache.service".into(),
                "dnf-makecache.timer".into(),
                "packagekit.service".into(),
                "packagekit-offline-update.service".into(),
                "httpd.service".into(),
                "sshd.service".into(),
            ],
        );
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();

        // state_changes: incompatible ones excluded, compatible ones untouched
        assert!(!services.state_changes[0].disposition.is_included()); // dnf-makecache.service
        assert!(!services.state_changes[1].disposition.is_included()); // dnf-makecache.timer
        assert!(!services.state_changes[2].disposition.is_included()); // packagekit.service
        // A runtime updater is not locked here: the collector excludes it by
        // default, and the operator can include it (§ 10.4).
        assert!(services.state_changes[3].disposition.is_included()); // packagekit-offline-update.service
        assert!(!services.state_changes[3].disposition.is_locked());
        assert!(services.state_changes[4].disposition.is_included()); // httpd.service
        assert!(services.state_changes[5].disposition.is_included()); // sshd.service

        // inventory: only the locked units' enabled entries are removed
        assert_eq!(
            enabled_names(services),
            vec![
                "packagekit-offline-update.service",
                "httpd.service",
                "sshd.service"
            ]
        );
    }

    #[test]
    fn no_services_section_is_noop() {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            ..Default::default()
        };
        // Should not panic.
        normalize_incompatible_services(&mut snap);
        assert!(snap.units.is_none());
    }

    #[test]
    fn already_excluded_service_stays_excluded() {
        let mut snap = snap_with_services(vec![sc("dnf-makecache.service", false)], vec![]);
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();
        assert!(!services.state_changes[0].disposition.is_included());
    }

    #[test]
    fn incompatible_service_is_locked() {
        let mut snap = snap_with_services(vec![sc("dnf-makecache.service", true)], vec![]);
        normalize_incompatible_services(&mut snap);
        let svc = &snap.units.as_ref().unwrap().state_changes[0];
        assert_eq!(
            svc.disposition,
            Disposition::Locked {
                reason: LockReason::IncompatibleService
            }
        );
    }

    /// Decision 13: only an enabling state row is locked; a drop-in for
    /// the unit is an ordinary row.
    #[test]
    fn incompatible_service_dropin_stays_ordinary() {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            units: Some(UnitSection {
                state_changes: vec![sc("dnf-makecache.service", true)],
                drop_ins: vec![SystemdDropIn {
                    unit: "dnf-makecache.service".into(),
                    path: "/etc/systemd/system/dnf-makecache.service.d/override.conf".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();
        // The enabling row is locked.
        assert!(!services.state_changes[0].disposition.is_included());
        assert!(services.state_changes[0].disposition.is_locked());
        // The drop-in is ordinary.
        assert_eq!(services.drop_ins[0].disposition, Disposition::included());
    }

    /// Decision 13: a state row that disables or masks an incompatible
    /// unit is an ordinary row.
    #[test]
    fn incompatible_service_disable_or_mask_stays_ordinary() {
        use inspectah_core::types::units::UnitState;
        for state in [UnitState::Disabled, UnitState::Masked] {
            let mut change = UnitStateChange::new(
                test_carried_unit("dnf-makecache.timer".to_string().try_into().unwrap(), None),
                state,
                None,
            )
            .unwrap();
            change.disposition = Disposition::included();
            let mut snap = InspectionSnapshot {
                units: Some(UnitSection {
                    state_changes: vec![change],
                    ..Default::default()
                }),
                ..Default::default()
            };
            normalize_incompatible_services(&mut snap);
            assert_eq!(
                snap.units.unwrap().state_changes[0].disposition,
                Disposition::included(),
                "{state}"
            );
        }
    }

    #[test]
    fn unrelated_dropin_not_locked() {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            units: Some(UnitSection {
                state_changes: vec![sc("httpd.service", true)],
                drop_ins: vec![SystemdDropIn {
                    unit: "httpd.service".into(),
                    path: "/etc/systemd/system/httpd.service.d/limits.conf".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        normalize_incompatible_services(&mut snap);
        let services = snap.units.as_ref().unwrap();
        assert!(services.drop_ins[0].disposition.is_included());
        assert!(!services.drop_ins[0].disposition.is_locked());
    }

    #[test]
    fn collect_dep_tree_empty() {
        let tree = serde_json::json!({});
        let deps = super::collect_dep_tree_names(&tree);
        assert!(deps.is_empty());
    }

    #[test]
    fn collect_dep_tree_with_deps() {
        let tree = serde_json::json!({
            "git": ["git-core", "perl-Git", "perl-libs"],
            "vim": ["vim-common", "gpm-libs"]
        });
        let deps = super::collect_dep_tree_names(&tree);
        assert_eq!(deps.len(), 5);
        assert!(deps.contains("git-core"));
        assert!(deps.contains("perl-Git"));
        assert!(deps.contains("perl-libs"));
        assert!(deps.contains("vim-common"));
        assert!(deps.contains("gpm-libs"));
    }

    #[test]
    fn collect_dep_tree_skips_non_strings() {
        let tree = serde_json::json!({
            "vim": ["vim-common", 42, null]
        });
        let deps = super::collect_dep_tree_names(&tree);
        assert_eq!(deps.len(), 1);
        assert!(deps.contains("vim-common"));
    }

    #[test]
    fn collect_dep_tree_null_value() {
        let tree = serde_json::Value::Null;
        let deps = super::collect_dep_tree_names(&tree);
        assert!(deps.is_empty());
    }

    #[test]
    fn leaf_set_excludes_transitive_deps() {
        use crate::types::RefinedPackage;
        use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
        use inspectah_pipeline::classify::{Triage, TriageBucket, TriageReason, TriageTag};

        fn site_package(entry: &PackageEntry) -> RefinedPackage {
            RefinedPackage {
                entry: entry.clone(),
                triage: TriageTag {
                    triage: Triage::SingleHost(TriageBucket::Site),
                    primary_reason: TriageReason::PackageProvenanceUnavailable,
                    annotations: Vec::new(),
                },
            }
        }

        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "git".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "perl-Git".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "git-core".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                leaf_packages: Some(vec![
                    "git.x86_64".into(),
                    "perl-Git.x86_64".into(),
                    "git-core.x86_64".into(),
                ]),
                leaf_dep_tree: serde_json::json!({
                    "git.x86_64": ["perl-Git.x86_64", "git-core.x86_64"]
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        // All packages are Site (user-added) — no baseline
        let packages: Vec<RefinedPackage> = snap
            .rpm
            .as_ref()
            .unwrap()
            .packages_added
            .iter()
            .map(site_package)
            .collect();

        normalize_package_defaults(&mut snap, &packages);
        let rpm = snap.rpm.as_ref().unwrap();

        // git is a true leaf — should be included
        assert!(
            rpm.packages_added[0].disposition.is_included(),
            "git should be included (true leaf)"
        );
        // perl-Git is a dep of git — should be excluded
        assert!(
            !rpm.packages_added[1].disposition.is_included(),
            "perl-Git should be excluded (dep of git)"
        );
        // git-core is a dep of git — should be excluded
        assert!(
            !rpm.packages_added[2].disposition.is_included(),
            "git-core should be excluded (dep of git)"
        );
    }

    #[test]
    fn aggregate_leaf_also_dep_of_another_leaf_stays_included() {
        use crate::types::RefinedPackage;
        use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
        use inspectah_pipeline::classify::{Triage, TriageBucket, TriageReason, TriageTag};

        fn site_package(entry: &PackageEntry) -> RefinedPackage {
            RefinedPackage {
                entry: entry.clone(),
                triage: TriageTag {
                    triage: Triage::SingleHost(TriageBucket::Site),
                    primary_reason: TriageReason::PackageProvenanceUnavailable,
                    annotations: Vec::new(),
                },
            }
        }

        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "git".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "perl-Git".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "git-core".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                leaf_packages: Some(vec![
                    "git.x86_64".into(),
                    "perl-Git.x86_64".into(),
                    "git-core.x86_64".into(),
                ]),
                leaf_dep_tree: serde_json::json!({
                    "git.x86_64": ["perl-Git.x86_64", "git-core.x86_64"],
                    "perl-Git.x86_64": ["perl-libs.x86_64"]
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        let packages: Vec<RefinedPackage> = snap
            .rpm
            .as_ref()
            .unwrap()
            .packages_added
            .iter()
            .map(site_package)
            .collect();

        normalize_package_defaults(&mut snap, &packages);
        let rpm = snap.rpm.as_ref().unwrap();

        // git is a top-level leaf — included
        assert!(
            rpm.packages_added[0].disposition.is_included(),
            "git should be included (top-level leaf)"
        );
        // perl-Git is BOTH a dep of git AND a top-level leaf — stays included
        assert!(
            rpm.packages_added[1].disposition.is_included(),
            "perl-Git should be included (top-level leaf, even though also a dep of git)"
        );
        // git-core is only a dep, not a top-level key — excluded
        assert!(
            !rpm.packages_added[2].disposition.is_included(),
            "git-core should be excluded (dep only, not a top-level leaf)"
        );
    }

    // --- merge-hostile config tests ---

    fn snap_with_fstab(
        entries: Vec<inspectah_core::types::storage::FstabEntry>,
    ) -> InspectionSnapshot {
        use inspectah_core::types::storage::StorageSection;
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            storage: Some(StorageSection {
                fstab_entries: entries,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn snap_with_configs(
        files: Vec<inspectah_core::types::config::ConfigFileEntry>,
    ) -> InspectionSnapshot {
        use inspectah_core::types::config::ConfigSection;
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn merge_hostile_fstab_is_informational() {
        use inspectah_core::types::storage::FstabEntry;
        let mut snap = snap_with_fstab(vec![FstabEntry {
            device: "/dev/sda1".into(),
            mount_point: "/boot".into(),
            fstype: "xfs".into(),
            options: "defaults".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }]);
        normalize_merge_hostile_configs(&mut snap);
        let entry = &snap.storage.as_ref().unwrap().fstab_entries[0];
        assert_eq!(entry.disposition, Disposition::informational());
    }

    #[test]
    fn merge_hostile_crypttab_is_informational() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind};
        let mut snap = snap_with_configs(vec![ConfigFileEntry {
            path: "/etc/crypttab".into(),
            kind: ConfigFileKind::Unowned,
            disposition: Disposition::included(),
            ..Default::default()
        }]);
        normalize_merge_hostile_configs(&mut snap);
        let file = &snap.config.as_ref().unwrap().files[0];
        assert_eq!(file.disposition, Disposition::informational());
    }

    /// A merge-hostile config row or inspectah's own COPR repo file that is
    /// already informational keeps its disposition, so a capture failure
    /// stays one and nothing downstream reads the empty content as the
    /// file's. A decided COPR row is locked as `inspectah_own_repo`.
    #[test]
    fn config_locks_and_merge_hostile_rows() {
        use crate::classify::classify_configs;
        use inspectah_core::types::AdvisoryType;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind};

        let copr = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:example:inspectah.repo";
        let dispositions: [Disposition; 3] = [
            Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "permission denied",
                )),
            },
            Disposition::Informational {
                advisory: Some(ReportAdvisory::new(AdvisoryType::Modernization, "port it")),
            },
            Disposition::informational(),
        ];
        for disposition in dispositions {
            let mut snap = snap_with_configs(vec![
                ConfigFileEntry {
                    path: "/etc/crypttab".into(),
                    kind: ConfigFileKind::Unowned,
                    disposition: disposition.clone(),
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: copr.into(),
                    kind: ConfigFileKind::Unowned,
                    disposition: disposition.clone(),
                    ..Default::default()
                },
            ]);
            normalize_merge_hostile_configs(&mut snap);
            let configs = classify_configs(&snap);
            normalize_config_defaults(&mut snap, &configs);

            let files = &snap.config.as_ref().unwrap().files;
            for file in files {
                assert_eq!(file.disposition, disposition, "{}", file.path);
            }
        }

        let copr_row = |disposition: Disposition| {
            let mut snap = snap_with_configs(vec![ConfigFileEntry {
                path: copr.into(),
                kind: ConfigFileKind::Unowned,
                disposition,
                ..Default::default()
            }]);
            let configs = classify_configs(&snap);
            normalize_config_defaults(&mut snap, &configs);
            snap.config.unwrap().files[0].disposition.clone()
        };
        assert_eq!(
            copr_row(Disposition::included()),
            Disposition::Locked {
                reason: LockReason::InspectahOwnRepo
            }
        );
    }

    #[test]
    fn non_hostile_config_untouched() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind};
        let mut snap = snap_with_configs(vec![ConfigFileEntry {
            path: "/etc/httpd/conf/httpd.conf".into(),
            kind: ConfigFileKind::RpmOwnedModified,
            disposition: Disposition::included(),
            ..Default::default()
        }]);
        normalize_merge_hostile_configs(&mut snap);
        let file = &snap.config.as_ref().unwrap().files[0];
        assert!(file.disposition.is_included());
        assert!(!file.disposition.is_locked());
    }

    #[test]
    fn merge_hostile_no_storage_no_config_is_noop() {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            ..Default::default()
        };
        normalize_merge_hostile_configs(&mut snap);
        assert!(snap.storage.is_none());
        assert!(snap.config.is_none());
    }

    #[test]
    fn merge_hostile_fstab_locked_also_sets_crypttab() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
        use inspectah_core::types::storage::{FstabEntry, StorageSection};
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            storage: Some(StorageSection {
                fstab_entries: vec![FstabEntry {
                    device: "/dev/sda1".into(),
                    mount_point: "/boot".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    ConfigFileEntry {
                        path: "/etc/crypttab".into(),
                        kind: ConfigFileKind::Unowned,
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    ConfigFileEntry {
                        path: "/etc/httpd/conf/httpd.conf".into(),
                        kind: ConfigFileKind::RpmOwnedModified,
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };
        normalize_merge_hostile_configs(&mut snap);

        // fstab offers no decision
        let fstab = &snap.storage.as_ref().unwrap().fstab_entries[0];
        assert_eq!(fstab.disposition, Disposition::informational());

        // nor does crypttab
        let crypttab = &snap.config.as_ref().unwrap().files[0];
        assert_eq!(crypttab.disposition, Disposition::informational());

        // httpd.conf untouched
        let httpd = &snap.config.as_ref().unwrap().files[1];
        assert!(httpd.disposition.is_included());
        assert!(!httpd.disposition.is_locked());
    }

    #[test]
    fn collect_dep_tree_excludes_top_level_keys() {
        // A dep that is also a top-level key should NOT appear in the
        // returned set — it's a confirmed leaf.
        let tree = serde_json::json!({
            "git.x86_64": ["perl-Git.x86_64", "git-core.x86_64"],
            "perl-Git.x86_64": ["perl-libs.x86_64"]
        });
        let deps = super::collect_dep_tree_names(&tree);
        // perl-libs.x86_64 and git-core.x86_64 are pure deps.
        assert!(deps.contains("perl-libs.x86_64"));
        assert!(deps.contains("git-core.x86_64"));
        // perl-Git is a top-level key — should NOT be in the dep set
        assert!(
            !deps.contains("perl-Git.x86_64"),
            "perl-Git.x86_64 is a top-level key and should not be in the subtraction set"
        );
        assert_eq!(deps.len(), 2);
    }

    // --- language environment confidence-based defaulting tests ---

    fn snap_with_nonrpm(
        items: Vec<inspectah_core::types::nonrpm::NonRpmItem>,
    ) -> InspectionSnapshot {
        use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items,
                env_files: vec![],
            }),
            ..Default::default()
        }
    }

    fn nonrpm_item(
        method: &str,
        confidence: &str,
        include: bool,
    ) -> inspectah_core::types::nonrpm::NonRpmItem {
        inspectah_core::types::nonrpm::NonRpmItem {
            method: method.to_string(),
            confidence: confidence.to_string(),
            disposition: Disposition::from_bool(include),
            ..Default::default()
        }
    }

    #[test]
    fn high_confidence_language_env_defaults_to_included() {
        let mut snap = snap_with_nonrpm(vec![
            nonrpm_item("npm lockfile", "high", true),
            nonrpm_item("python venv", "high", true),
            nonrpm_item("gem lockfile", "high", true),
        ]);
        normalize_language_env_defaults(&mut snap);
        let nrs = snap.non_rpm_software.as_ref().unwrap();
        assert!(
            nrs.items[0].disposition.is_included(),
            "npm high-confidence should stay included"
        );
        assert!(
            nrs.items[1].disposition.is_included(),
            "venv high-confidence should stay included"
        );
        assert!(
            nrs.items[2].disposition.is_included(),
            "gem high-confidence should stay included"
        );
    }

    #[test]
    fn medium_confidence_language_env_defaults_to_excluded() {
        let mut snap = snap_with_nonrpm(vec![
            nonrpm_item("npm lockfile", "medium", true),
            nonrpm_item("pip dist-info", "medium", true),
        ]);
        normalize_language_env_defaults(&mut snap);
        let nrs = snap.non_rpm_software.as_ref().unwrap();
        assert!(
            !nrs.items[0].disposition.is_included(),
            "npm medium-confidence should default to excluded"
        );
        assert!(
            !nrs.items[1].disposition.is_included(),
            "pip medium-confidence should default to excluded"
        );
    }

    #[test]
    fn low_confidence_language_env_defaults_to_excluded() {
        let mut snap = snap_with_nonrpm(vec![nonrpm_item("python venv", "low", true)]);
        normalize_language_env_defaults(&mut snap);
        let nrs = snap.non_rpm_software.as_ref().unwrap();
        assert!(
            !nrs.items[0].disposition.is_included(),
            "low-confidence should default to excluded"
        );
    }

    #[test]
    fn non_language_env_items_untouched() {
        let mut snap = snap_with_nonrpm(vec![
            nonrpm_item("binary", "medium", true),
            nonrpm_item("git repo", "low", true),
        ]);
        normalize_language_env_defaults(&mut snap);
        let nrs = snap.non_rpm_software.as_ref().unwrap();
        // Non-language items should not be modified by this normalize function
        assert!(
            nrs.items[0].disposition.is_included(),
            "binary item should stay included"
        );
        assert!(
            nrs.items[1].disposition.is_included(),
            "git repo item should stay included"
        );
    }

    #[test]
    fn no_nonrpm_section_is_noop() {
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            ..Default::default()
        };
        normalize_language_env_defaults(&mut snap);
        assert!(snap.non_rpm_software.is_none());
    }

    #[test]
    fn empty_confidence_treated_as_low() {
        let mut snap = snap_with_nonrpm(vec![nonrpm_item("npm lockfile", "", true)]);
        normalize_language_env_defaults(&mut snap);
        let nrs = snap.non_rpm_software.as_ref().unwrap();
        assert!(
            !nrs.items[0].disposition.is_included(),
            "empty confidence should default to excluded"
        );
    }

    // --- repo-less RPM pre-exclusion tests ---

    #[test]
    fn repoless_rpms_pre_excluded_by_normalizer() {
        use crate::types::RefinedPackage;
        use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
        use inspectah_pipeline::classify::{Triage, TriageBucket, TriageReason, TriageTag};

        // Build a snapshot with three packages:
        // 1. Normal package with repo
        // 2. Repo-less package with empty source_repo
        // 3. Repo-less package with disabled repo
        let mut snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![
                    PackageEntry {
                        name: "httpd".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "appstream".into(),
                        disposition: Disposition::included(),
                        repoless_annotation: String::new(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "custom-tool".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: String::new(),
                        disposition: Disposition::included(),
                        repoless_cached: true,
                        repoless_annotation: "Empty source_repo — cached RPM bundled (pre-excluded, no GPG verification)".into(),
                        ..Default::default()
                    },
                    PackageEntry {
                        name: "internal-tool".into(),
                        arch: "x86_64".into(),
                        state: PackageState::Added,
                        source_repo: "disabled-repo".into(),
                        disposition: Disposition::included(),
                        repoless_annotation: "Disabled/removed source_repo — manual resolution needed".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };

        // Build RefinedPackage list — all Site bucket (user-added)
        let packages: Vec<RefinedPackage> = snap
            .rpm
            .as_ref()
            .unwrap()
            .packages_added
            .iter()
            .map(|entry| RefinedPackage {
                entry: entry.clone(),
                triage: TriageTag {
                    triage: Triage::SingleHost(TriageBucket::Site),
                    primary_reason: TriageReason::PackageUserAdded,
                    annotations: Vec::new(),
                },
            })
            .collect();

        normalize_package_defaults(&mut snap, &packages);
        let rpm = snap.rpm.as_ref().unwrap();

        // httpd: normal package, should stay included
        assert!(
            rpm.packages_added[0].disposition.is_included(),
            "Normal package with repo should stay included"
        );

        // custom-tool: repo-less with empty source_repo, should be pre-excluded
        assert!(
            !rpm.packages_added[1].disposition.is_included(),
            "Repo-less package with empty source_repo should be pre-excluded"
        );

        // internal-tool: repo-less with disabled repo, should be pre-excluded
        assert!(
            !rpm.packages_added[2].disposition.is_included(),
            "Repo-less package with disabled repo should be pre-excluded"
        );
    }
}
