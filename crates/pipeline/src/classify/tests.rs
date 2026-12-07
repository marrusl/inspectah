//! The classifier's unit tests, moved with it from refine.
//!
//! The tests read each row as refine's display rows held it: the
//! snapshot's entry beside its tag. A package's entry carries the
//! disposition `decide_host` gives an anaconda class
//! ([`anaconda_disposition`]), so the anaconda cases read as the scan
//! writes them.

use super::*;
use inspectah_core::defaults::reasons::LockReason;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::ConfigFileEntry;
use inspectah_core::types::containers::{FlatpakApp, QuadletUnit};
use inspectah_core::types::units::SystemdDropIn;

/// A classified row beside the snapshot entry it keys.
struct Row<E> {
    entry: E,
    triage: TriageTag,
}

fn rows<K: PartialEq + std::fmt::Debug, E: Clone>(
    classified: Vec<Classified<K>>,
    entries: &[E],
    key: impl Fn(&E) -> K,
) -> Vec<Row<E>> {
    assert_eq!(
        classified.len(),
        entries.len(),
        "one classified row per entry"
    );
    classified
        .into_iter()
        .zip(entries)
        .map(|(c, e)| {
            assert_eq!(c.key, key(e), "rows are in the snapshot's order");
            Row {
                entry: e.clone(),
                triage: c.tag,
            }
        })
        .collect()
}

fn package_rows(snap: &InspectionSnapshot) -> Vec<Row<PackageEntry>> {
    let entries = snap
        .rpm
        .as_ref()
        .map(|r| r.packages_added.as_slice())
        .unwrap_or_default();
    let mut out = rows(classify_packages(snap), entries, |e| {
        format!("{}.{}", e.name, e.arch)
    });
    for row in &mut out {
        if let Some(d) = anaconda_disposition(&row.triage.primary_reason) {
            row.entry.disposition = d;
        }
    }
    out
}

/// The disposition core's package rules give an anaconda class, with no
/// other fact about the package.
fn anaconda_disposition(reason: &TriageReason) -> Option<Disposition> {
    use inspectah_core::defaults::rules::{
        AutoCarriageFact, PackageFacts, UnitOwnerFact, decide_package,
    };
    reason.anaconda_class().map(|class| {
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
    })
}

fn config_rows(snap: &InspectionSnapshot) -> Vec<Row<ConfigFileEntry>> {
    let entries = snap
        .config
        .as_ref()
        .map(|c| c.files.as_slice())
        .unwrap_or_default();
    rows(classify_configs(snap), entries, |e| e.path.clone())
}

fn service_rows(snap: &InspectionSnapshot) -> (Vec<Row<UnitStateChange>>, Vec<Row<SystemdDropIn>>) {
    let (states, dropins) = classify_services(snap);
    let Some(units) = snap.units.as_ref() else {
        return (
            rows(states, &[], |_| unreachable!()),
            rows(dropins, &[], |_| unreachable!()),
        );
    };
    (
        rows(states, &units.state_changes, |e| e.unit().name().clone()),
        rows(dropins, &units.drop_ins, |e| e.path.clone()),
    )
}

fn container_rows(snap: &InspectionSnapshot) -> (Vec<Row<QuadletUnit>>, Vec<Row<FlatpakApp>>) {
    let (quadlets, flatpaks) = classify_containers(snap);
    let Some(c) = snap.containers.as_ref() else {
        return (
            rows(quadlets, &[], |_| unreachable!()),
            rows(flatpaks, &[], |_| unreachable!()),
        );
    };
    (
        rows(quadlets, &c.quadlet_units, |e| e.path.clone()),
        rows(flatpaks, &c.flatpak_apps, |e| e.app_id.clone()),
    )
}

/// The tuned row: the active profile, its custom profiles and its tag.
struct TunedRow {
    active_profile: String,
    custom_profiles: Vec<String>,
    triage: TriageTag,
}

fn tuned_rows(snap: &InspectionSnapshot) -> Vec<TunedRow> {
    classify_tuned(snap)
        .into_iter()
        .map(|c| TunedRow {
            active_profile: c.key,
            custom_profiles: tuned_custom_profiles(snap),
            triage: c.tag,
        })
        .collect()
}

/// The catalog's shared render fixture, which the Rust and the
/// TypeScript lookups both render.
const RENDER_FIXTURE: &str =
    include_str!("../../../web/ui/src/__tests__/fixtures/contract/catalog-render.json");

#[test]
fn unresolved_redaction_hint_is_a_catalog_key() {
    let wire = serde_json::to_value(TriageReason::UnresolvedRedactionHint).unwrap();
    assert_eq!(wire, serde_json::json!(UNRESOLVED_REDACTION_HINT));
    assert!(
        inspectah_core::catalog::label(UNRESOLVED_REDACTION_HINT).is_some_and(|l| !l.is_empty()),
        "{UNRESOLVED_REDACTION_HINT} has a catalog label"
    );
    // Its catalog message is the wire name tagged `kind`, with no fields;
    // the shared fixture renders exactly that message.
    let message = serde_json::json!({ "kind": wire });
    let fixture: serde_json::Value = serde_json::from_str(RENDER_FIXTURE).unwrap();
    let case = fixture["sentences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["message"] == message)
        .unwrap_or_else(|| panic!("the render fixture has no case for {message}"));
    assert_eq!(
        inspectah_core::catalog::sentence(&message),
        case["sentence"].as_str().unwrap()
    );
}

#[test]
fn anaconda_class_follows_the_reason() {
    use inspectah_core::defaults::reasons::DefaultReason;
    let cases = [
        (
            TriageReason::PackagePlatformPlumbing,
            Some(Disposition::Locked {
                reason: LockReason::InstallerPlatform,
            }),
        ),
        (
            TriageReason::PackageInstallerDefault,
            Some(Disposition::decided(
                false,
                Some(DefaultReason::InstallerDefault),
            )),
        ),
        (
            TriageReason::PackageInstallerPromotedService,
            Some(Disposition::included()),
        ),
        (
            TriageReason::PackageInstallerPromotedConfig,
            Some(Disposition::included()),
        ),
        (
            TriageReason::PackageInstallerAmbiguous,
            Some(Disposition::included()),
        ),
        (
            TriageReason::PackageInstallerEvidenceUnavailable,
            Some(Disposition::included()),
        ),
        (TriageReason::PackageConfigCaptured, None),
        (TriageReason::PackageUserAdded, None),
        (TriageReason::PackageBaselineMatch, None),
        (TriageReason::PackageNoRepoSource, None),
    ];
    for (reason, expected) in cases {
        assert_eq!(anaconda_disposition(&reason), expected, "{reason:?}");
    }
}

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

#[allow(clippy::needless_update)]
mod package_classification {
    use super::*;
    use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
    use inspectah_core::types::rpm::{RpmSection, VersionChange, VersionChangeDirection};

    fn pkg(name: &str, state: PackageState, source_repo: &str) -> PackageEntry {
        PackageEntry {
            name: name.to_string(),
            arch: "x86_64".to_string(),
            state,
            source_repo: source_repo.to_string(),
            ..Default::default()
        }
    }

    fn vc(name: &str, direction: VersionChangeDirection) -> VersionChange {
        VersionChange {
            name: name.to_string(),
            arch: "x86_64".to_string(),
            direction,
            ..Default::default()
        }
    }

    fn vc_arch(name: &str, arch: &str, direction: VersionChangeDirection) -> VersionChange {
        VersionChange {
            name: name.to_string(),
            arch: arch.to_string(),
            direction,
            ..Default::default()
        }
    }

    fn pkg_arch(name: &str, arch: &str, state: PackageState, source_repo: &str) -> PackageEntry {
        PackageEntry {
            name: name.to_string(),
            arch: arch.to_string(),
            state,
            source_repo: source_repo.to_string(),
            ..Default::default()
        }
    }

    fn snap_with_baseline(
        baseline_names: Option<Vec<String>>,
        packages: Vec<PackageEntry>,
    ) -> InspectionSnapshot {
        snap_with_baseline_and_vc(baseline_names, packages, vec![])
    }

    fn snap_with_baseline_and_vc(
        baseline_names: Option<Vec<String>>,
        packages: Vec<PackageEntry>,
        version_changes: Vec<VersionChange>,
    ) -> InspectionSnapshot {
        let baseline = baseline_names.map(|names| {
            let pkgs = names
                .into_iter()
                .map(|n| {
                    let key = format!("{}.x86_64", n);
                    let entry = BaselinePackageEntry {
                        name: n,
                        epoch: Some("0".to_string()),
                        version: "1.0".to_string(),
                        release: "1.el9".to_string(),
                        arch: "x86_64".to_string(),
                    };
                    (key, entry)
                })
                .collect();
            BaselineData {
                image_digest: "sha256:test".to_string(),
                packages: pkgs,
                extracted_at: "2026-01-01T00:00:00Z".to_string(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }
        });
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: packages,
                version_changes,
                ..Default::default()
            }),
            baseline,
            ..Default::default()
        }
    }

    fn assert_bucket(tag: &TriageTag, expected: TriageBucket) {
        match &tag.triage {
            Triage::SingleHost(b) => assert_eq!(*b, expected, "bucket mismatch"),
            Triage::Aggregate(_) => panic!("expected SingleHost, got Aggregate"),
        }
    }

    #[test]
    fn verified_added_in_baseline_is_baseline() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg("glibc", PackageState::Added, "rhel-9-baseos")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Baseline);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageBaselineMatch
        );
    }

    #[test]
    fn verified_added_not_in_baseline_recognized_repo_is_site() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg("httpd", PackageState::Added, "rhel-9-appstream")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageUserAdded
        );
    }

    #[test]
    fn verified_added_no_repo_is_investigate() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg("mystery", PackageState::Added, "")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn verified_modified_upgrade_is_site() {
        let snap = snap_with_baseline_and_vc(
            Some(vec!["kernel".into()]),
            vec![pkg("kernel", PackageState::Modified, "rhel-9-baseos")],
            vec![vc("kernel", VersionChangeDirection::Upgrade)],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageVersionChanged
        );
    }

    #[test]
    fn verified_modified_downgrade_is_investigate() {
        let snap = snap_with_baseline_and_vc(
            Some(vec!["kernel".into()]),
            vec![pkg("kernel", PackageState::Modified, "rhel-9-baseos")],
            vec![vc("kernel", VersionChangeDirection::Downgrade)],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageVersionChanged
        );
    }

    #[test]
    fn verified_modified_no_version_change_entry_defaults_to_site() {
        let snap = snap_with_baseline(
            Some(vec!["kernel".into()]),
            vec![pkg("kernel", PackageState::Modified, "rhel-9-baseos")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageVersionChanged
        );
    }

    #[test]
    fn verified_modified_not_in_baseline_upgrade_is_site() {
        let snap = snap_with_baseline_and_vc(
            Some(vec!["glibc".into()]),
            vec![pkg("kernel", PackageState::Modified, "rhel-9-baseos")],
            vec![vc("kernel", VersionChangeDirection::Upgrade)],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageVersionChanged
        );
    }

    #[test]
    fn verified_modified_no_repo_is_investigate() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg("kernel", PackageState::Modified, "")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn verified_local_install_is_investigate() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg("custom-tool", PackageState::LocalInstall, "")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageLocalInstall
        );
    }

    #[test]
    fn verified_no_repo_state_is_investigate() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg("orphan-pkg", PackageState::NoRepo, "some-repo")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn snap_baseline_field_drives_verified_mode() {
        use std::collections::HashMap;
        let mut pkgs = HashMap::new();
        pkgs.insert(
            "glibc.x86_64".to_string(),
            BaselinePackageEntry {
                name: "glibc".to_string(),
                epoch: Some("0".to_string()),
                version: "2.34".to_string(),
                release: "83.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![pkg("glibc", PackageState::Added, "rhel-9-baseos")],
                ..Default::default()
            }),
            baseline: Some(BaselineData {
                image_digest: "sha256:abc".to_string(),
                packages: pkgs,
                extracted_at: "2026-01-01T00:00:00Z".to_string(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }),
            ..Default::default()
        };
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Baseline);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageBaselineMatch
        );
    }

    #[test]
    fn degraded_added_is_investigate_provenance_unavailable() {
        let snap = snap_with_baseline(
            None,
            vec![pkg("httpd", PackageState::Added, "rhel-9-appstream")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageProvenanceUnavailable
        );
    }

    #[test]
    fn degraded_local_install_still_investigate() {
        let snap = snap_with_baseline(
            None,
            vec![pkg("custom-tool", PackageState::LocalInstall, "")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageLocalInstall
        );
    }

    #[test]
    fn degraded_no_repo_state_still_investigate() {
        let snap = snap_with_baseline(None, vec![pkg("orphan", PackageState::NoRepo, "some-repo")]);
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn commandline_source_repo_is_investigate() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into()]),
            vec![pkg(
                "rpmfusion-free-release",
                PackageState::Added,
                "@commandline",
            )],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn commandline_config_captured_auto_excludes() {
        use inspectah_core::types::config::{ConfigFileEntry as CfgEntry, ConfigSection};
        use inspectah_core::types::rpm::{FileOwnershipEntry, RpmSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![pkg(
                    "rpmfusion-free-release",
                    PackageState::Added,
                    "@commandline",
                )],
                file_ownership: vec![FileOwnershipEntry {
                    package_name: "rpmfusion-free-release".into(),
                    paths: vec![
                        "/etc/yum.repos.d/rpmfusion-free.repo".into(),
                        "/etc/pki/rpm-gpg/RPM-GPG-KEY-rpmfusion-free-el-9".into(),
                    ],
                }],
                ..Default::default()
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    CfgEntry {
                        path: "/etc/yum.repos.d/rpmfusion-free.repo".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    CfgEntry {
                        path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-rpmfusion-free-el-9".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };

        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageConfigCaptured,
            "should have PackageConfigCaptured reason"
        );
    }

    #[test]
    fn commandline_with_non_etc_file_not_auto_excluded() {
        use inspectah_core::types::config::{ConfigFileEntry as CfgEntry, ConfigSection};
        use inspectah_core::types::rpm::{FileOwnershipEntry, RpmSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: vec![pkg("epel-release", PackageState::Added, "@commandline")],
                file_ownership: vec![FileOwnershipEntry {
                    package_name: "epel-release".into(),
                    paths: vec!["/etc/yum.repos.d/epel.repo".into(), "/usr/bin/crb".into()],
                }],
                ..Default::default()
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![CfgEntry {
                    path: "/etc/yum.repos.d/epel.repo".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_ne!(
            result[0].triage.primary_reason,
            TriageReason::PackageConfigCaptured,
            "should not be config-captured"
        );
    }

    #[test]
    fn commandline_source_repo_degraded_is_investigate() {
        let snap = snap_with_baseline(
            None,
            vec![pkg("custom-tool", PackageState::Added, "@commandline")],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn degraded_empty_source_repo_is_investigate() {
        let snap = snap_with_baseline(None, vec![pkg("mystery", PackageState::Added, "")]);
        let result = package_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn verified_mixed_packages_classification() {
        let snap = snap_with_baseline(
            Some(vec!["glibc".into(), "bash".into()]),
            vec![
                pkg("glibc", PackageState::Added, "rhel-9-baseos"),
                pkg("httpd", PackageState::Added, "rhel-9-appstream"),
                pkg("custom", PackageState::LocalInstall, ""),
                pkg("unknown", PackageState::Added, ""),
            ],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 4);

        assert_bucket(&result[0].triage, TriageBucket::Baseline);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageBaselineMatch
        );

        assert_bucket(&result[1].triage, TriageBucket::Site);
        assert_eq!(
            result[1].triage.primary_reason,
            TriageReason::PackageUserAdded
        );

        assert_bucket(&result[2].triage, TriageBucket::Investigate);
        assert_eq!(
            result[2].triage.primary_reason,
            TriageReason::PackageLocalInstall
        );

        assert_bucket(&result[3].triage, TriageBucket::Investigate);
        assert_eq!(
            result[3].triage.primary_reason,
            TriageReason::PackageNoRepoSource
        );
    }

    #[test]
    fn multiarch_downgrade_only_affects_matching_arch() {
        let snap = snap_with_baseline_and_vc(
            Some(vec!["openssl".into()]),
            vec![
                pkg_arch("openssl", "x86_64", PackageState::Modified, "rhel-9-baseos"),
                pkg_arch("openssl", "i686", PackageState::Modified, "rhel-9-baseos"),
            ],
            vec![
                vc_arch("openssl", "x86_64", VersionChangeDirection::Upgrade),
                vc_arch("openssl", "i686", VersionChangeDirection::Downgrade),
            ],
        );
        let result = package_rows(&snap);
        assert_eq!(result.len(), 2);

        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::PackageVersionChanged
        );

        assert_bucket(&result[1].triage, TriageBucket::Investigate);
        assert_eq!(
            result[1].triage.primary_reason,
            TriageReason::PackageVersionChanged
        );
    }

    use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};

    fn config_entry(path: &str, kind: ConfigFileKind) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.to_string(),
            kind,
            category: ConfigCategory::default(),
            disposition: Disposition::included(),
            ..Default::default()
        }
    }

    #[test]
    fn os_default_pki_rpm_gpg_no_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry(
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-centosofficial",
                    ConfigFileKind::Unowned,
                )],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert!(
            result[0].triage.annotations.is_empty(),
            "no SensitivePath annotation"
        );
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(result[0].triage.primary_reason, TriageReason::ConfigUnowned);
    }

    #[test]
    fn os_default_security_pam_no_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry(
                    "/etc/security/limits.conf",
                    ConfigFileKind::Unowned,
                )],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert!(
            result[0].triage.annotations.is_empty(),
            "no SensitivePath annotation"
        );
    }

    #[test]
    fn os_default_ssl_no_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry(
                    "/etc/ssl/openssl.cnf",
                    ConfigFileKind::Unowned,
                )],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert!(
            result[0].triage.annotations.is_empty(),
            "no SensitivePath annotation"
        );
    }

    #[test]
    fn os_default_ssh_moduli_no_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry("/etc/ssh/moduli", ConfigFileKind::Unowned)],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert!(
            result[0].triage.annotations.is_empty(),
            "no SensitivePath annotation"
        );
    }

    #[test]
    fn non_default_sensitive_path_gets_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry("/etc/shadow", ConfigFileKind::Unowned)],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert!(
            result[0]
                .triage
                .annotations
                .contains(&TriageAnnotation::SensitivePath),
            "SensitivePath annotation expected"
        );
    }

    #[test]
    fn rpm_modified_in_sensitive_path_gets_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry(
                    "/etc/ssh/sshd_config",
                    ConfigFileKind::RpmOwnedModified,
                )],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::ConfigModified
        );
        assert!(
            result[0]
                .triage
                .annotations
                .contains(&TriageAnnotation::SensitivePath),
            "SensitivePath annotation expected for modified sensitive path"
        );
    }

    #[test]
    fn unknown_pki_subdir_gets_annotation() {
        let snap = InspectionSnapshot {
            config: Some(ConfigSection {
                files: vec![config_entry(
                    "/etc/pki/tls/custom.pem",
                    ConfigFileKind::Unowned,
                )],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = config_rows(&snap);
        assert_eq!(result.len(), 1);
        assert!(
            result[0]
                .triage
                .annotations
                .contains(&TriageAnnotation::SensitivePath),
            "SensitivePath annotation expected"
        );
    }

    #[test]
    fn test_baseline_suppressed_package_gets_baseline_not_investigate() {
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    version: "5.2.26".into(),
                    release: "3.el9".into(),
                    epoch: String::new(),
                    state: PackageState::Modified,
                    disposition: Disposition::included(),
                    source_repo: "baseos".into(),
                    ..Default::default()
                }],
                version_changes: vec![VersionChange {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    host_version: "5.2.26-3.el9".into(),
                    base_version: "5.2.26-4.el9".into(),
                    host_epoch: String::new(),
                    base_epoch: String::new(),
                    direction: VersionChangeDirection::Downgrade,
                }],
                baseline_suppressed: Some(vec!["bash.x86_64".into()]),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = package_rows(&snap);
        let bash = result.iter().find(|p| p.entry.name == "bash").unwrap();
        assert_bucket(&bash.triage, TriageBucket::Baseline);
        assert_eq!(
            bash.triage.primary_reason,
            TriageReason::PackageBaselineMatch
        );
    }

    #[test]
    fn test_non_suppressed_downgrade_still_gets_investigate() {
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    version: "2.4.57".into(),
                    release: "4.el9".into(),
                    epoch: String::new(),
                    state: PackageState::Modified,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                }],
                version_changes: vec![VersionChange {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    host_version: "2.4.57-4.el9".into(),
                    base_version: "2.4.57-5.el9".into(),
                    host_epoch: String::new(),
                    base_epoch: String::new(),
                    direction: VersionChangeDirection::Downgrade,
                }],
                baseline_suppressed: Some(Vec::new()),
                ..Default::default()
            }),
            baseline: Some(BaselineData {
                image_digest: "sha256:test".into(),
                packages: std::collections::HashMap::new(),
                extracted_at: "2026-01-01T00:00:00Z".into(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }),
            ..Default::default()
        };

        let result = package_rows(&snap);
        let httpd = result.iter().find(|p| p.entry.name == "httpd").unwrap();
        assert_bucket(&httpd.triage, TriageBucket::Investigate);
    }

    #[test]
    fn sensitive_retained_surfaces_unresolved_hints() {
        use inspectah_core::types::redaction::RedactionHint;

        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::SensitiveRetained {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
                unresolved_count: 1,
                unresolved_hints: vec![RedactionHint {
                    path: "/etc/httpd/conf/httpd.conf".into(),
                    reason: "possible credential".into(),
                    confidence: None,
                }],
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/httpd/conf/httpd.conf".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let result = config_rows(&snap);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert!(
            matches!(
                result[0].triage.primary_reason,
                TriageReason::UnresolvedRedactionHint
            ),
            "SensitiveRetained with unresolved hints must surface Investigate"
        );
    }
}

#[allow(clippy::needless_update)]
mod anaconda_classification {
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
    use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
    use inspectah_core::types::config::{
        ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
    };
    use inspectah_core::types::rpm::{
        FileOwnershipEntry, RpmSection, VersionChange, VersionChangeDirection,
    };
    use inspectah_core::types::units::{PresetDefault, UnitSection, UnitState, UnitStateChange};

    fn assert_bucket(tag: &TriageTag, expected: TriageBucket) {
        match &tag.triage {
            Triage::SingleHost(b) => assert_eq!(*b, expected, "bucket mismatch"),
            Triage::Aggregate(_) => panic!("expected SingleHost, got Aggregate"),
        }
    }

    fn snap_with_anaconda(
        baseline_names: Option<Vec<String>>,
        packages: Vec<PackageEntry>,
        services: Option<UnitSection>,
        config: Option<ConfigSection>,
        file_ownership: Vec<FileOwnershipEntry>,
    ) -> InspectionSnapshot {
        let baseline = baseline_names.map(|names| {
            let pkgs = names
                .into_iter()
                .map(|n| {
                    let key = format!("{}.x86_64", n);
                    let entry = BaselinePackageEntry {
                        name: n,
                        epoch: None,
                        version: "1.0".into(),
                        release: "1.el10".into(),
                        arch: "x86_64".into(),
                    };
                    (key, entry)
                })
                .collect();
            BaselineData {
                image_digest: "sha256:test".to_string(),
                packages: pkgs,
                extracted_at: "2026-01-01T00:00:00Z".to_string(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }
        });
        InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            rpm: Some(RpmSection {
                packages_added: packages,
                file_ownership,
                ..Default::default()
            }),
            units: services,
            config,
            baseline,
            ..Default::default()
        }
    }

    fn snap_with_anaconda_and_vc(
        baseline_names: Option<Vec<String>>,
        packages: Vec<PackageEntry>,
        version_changes: Vec<VersionChange>,
        services: Option<UnitSection>,
        config: Option<ConfigSection>,
        file_ownership: Vec<FileOwnershipEntry>,
    ) -> InspectionSnapshot {
        let mut snap =
            snap_with_anaconda(baseline_names, packages, services, config, file_ownership);
        if let Some(rpm) = &mut snap.rpm {
            rpm.version_changes = version_changes;
        }
        snap
    }

    fn anaconda_pkg(name: &str) -> PackageEntry {
        PackageEntry {
            name: name.into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "anaconda".into(),
            disposition: Disposition::included(), // serde default_true doesn't apply to Default::default()
            ..Default::default()
        }
    }

    fn empty_service_section() -> UnitSection {
        UnitSection {
            state_changes: vec![],
            inventory: vec![],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        }
    }

    // --- Tier 1: platform plumbing hard exclude ---

    #[test]
    fn anaconda_tier1_platform_plumbing_hard_excluded() {
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("grub2-efi-aa64-cdboot"), anaconda_pkg("httpd")],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![],
        );
        let result = package_rows(&snap);
        let grub = result
            .iter()
            .find(|p| p.entry.name == "grub2-efi-aa64-cdboot")
            .unwrap();
        assert_bucket(&grub.triage, TriageBucket::Baseline);
        assert_eq!(
            grub.triage.primary_reason,
            TriageReason::PackagePlatformPlumbing
        );
        assert!(!grub.entry.disposition.is_included());
        assert!(grub.entry.disposition.is_locked());
    }

    #[test]
    fn anaconda_tier1_overrides_version_changed() {
        let mut grub = anaconda_pkg("grub2-tools-extra");
        grub.state = PackageState::Modified;
        let snap = snap_with_anaconda_and_vc(
            Some(vec!["glibc".into(), "grub2-tools-extra".into()]),
            vec![grub],
            vec![VersionChange {
                name: "grub2-tools-extra".into(),
                arch: "x86_64".into(),
                host_version: "2.06".into(),
                base_version: "2.04".into(),
                host_epoch: "1".into(),
                base_epoch: "1".into(),
                direction: VersionChangeDirection::Upgrade,
                ..Default::default()
            }],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![],
        );
        let result = package_rows(&snap);
        let grub = result
            .iter()
            .find(|p| p.entry.name == "grub2-tools-extra")
            .unwrap();
        assert_eq!(
            grub.triage.primary_reason,
            TriageReason::PackagePlatformPlumbing,
            "Tier 1 must override stronger signals for boot-chain packages"
        );
        assert!(grub.entry.disposition.is_locked());
        assert!(!grub.entry.disposition.is_included());
    }

    // --- Precedence: anaconda post-pass must not override version-changed or local-install ---

    #[test]
    fn anaconda_precedence_preserves_version_changed() {
        let mut pkg = anaconda_pkg("tzdata");
        pkg.state = PackageState::Modified;
        let snap = snap_with_anaconda_and_vc(
            Some(vec!["glibc".into(), "tzdata".into()]),
            vec![pkg],
            vec![VersionChange {
                name: "tzdata".into(),
                arch: "x86_64".into(),
                host_version: "2026b".into(),
                base_version: "2026a".into(),
                host_epoch: "0".into(),
                base_epoch: "0".into(),
                direction: VersionChangeDirection::Upgrade,
                ..Default::default()
            }],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![],
        );
        let result = package_rows(&snap);
        let tz = result.iter().find(|p| p.entry.name == "tzdata").unwrap();
        assert_eq!(
            tz.triage.primary_reason,
            TriageReason::PackageVersionChanged,
            "anaconda post-pass must not override PackageVersionChanged"
        );
    }

    #[test]
    fn anaconda_precedence_preserves_local_install() {
        let mut local = anaconda_pkg("custom-rpm");
        local.state = PackageState::LocalInstall;
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![local],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![],
        );
        let result = package_rows(&snap);
        let custom = result
            .iter()
            .find(|p| p.entry.name == "custom-rpm")
            .unwrap();
        assert_eq!(
            custom.triage.primary_reason,
            TriageReason::PackageLocalInstall
        );
    }

    // --- Tier 2 Path A: dual-signal promotion (service + config) ---

    #[test]
    fn anaconda_tier2_dual_signal_promotes_to_site() {
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("firewalld")],
            Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "firewalld.service".to_owned().try_into().unwrap(),
                            Some("firewalld".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                inventory: vec![],
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/firewalld/zones/custom.xml".into(),
                    kind: ConfigFileKind::RpmOwnedModified,
                    category: ConfigCategory::Other,
                    content: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            }),
            vec![FileOwnershipEntry {
                package_name: "firewalld".into(),
                paths: vec!["/etc/firewalld/zones/custom.xml".into()],
            }],
        );
        let result = package_rows(&snap);
        let fw = result.iter().find(|p| p.entry.name == "firewalld").unwrap();
        assert_bucket(&fw.triage, TriageBucket::Site);
        assert_eq!(
            fw.triage.primary_reason,
            TriageReason::PackageInstallerPromotedService
        );
        assert!(fw.entry.disposition.is_included());
    }

    // --- Tier 2 Path B: config-only promotion ---

    #[test]
    fn anaconda_tier2_config_only_promotes_curated_package() {
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("sudo")],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/sudoers".into(),
                    kind: ConfigFileKind::RpmOwnedModified,
                    category: ConfigCategory::Other,
                    content: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            }),
            vec![FileOwnershipEntry {
                package_name: "sudo".into(),
                paths: vec!["/etc/sudoers".into()],
            }],
        );
        let result = package_rows(&snap);
        let sudo = result.iter().find(|p| p.entry.name == "sudo").unwrap();
        assert_bucket(&sudo.triage, TriageBucket::Site);
        assert_eq!(
            sudo.triage.primary_reason,
            TriageReason::PackageInstallerPromotedConfig
        );
    }

    // --- Tier 3: installer noise (soft exclude) ---

    #[test]
    fn anaconda_tier3_installer_noise_soft_excluded() {
        // file_ownership must be non-empty for has_config to be true
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![
                anaconda_pkg("google-noto-sans-vf-fonts"),
                anaconda_pkg("lshw"),
                anaconda_pkg("kernel-tools"),
                anaconda_pkg("biosdevname"),
            ],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/etc/dummy".into()],
            }],
        );
        let result = package_rows(&snap);
        for name in &[
            "google-noto-sans-vf-fonts",
            "lshw",
            "kernel-tools",
            "biosdevname",
        ] {
            let pkg = result.iter().find(|p| p.entry.name == *name).unwrap();
            assert_bucket(&pkg.triage, TriageBucket::Baseline);
            assert_eq!(
                pkg.triage.primary_reason,
                TriageReason::PackageInstallerDefault,
                "wrong reason for {}",
                name
            );
            assert!(
                !pkg.entry.disposition.is_included(),
                "{} should be excluded",
                name
            );
            assert!(
                !pkg.entry.disposition.is_locked(),
                "{} should not be locked",
                name
            );
        }
    }

    // --- Tier 4: ambiguous (defaults to investigate, included) ---

    #[test]
    fn anaconda_tier4_ambiguous_defaults_to_investigate_included() {
        // file_ownership must be non-empty for has_config to be true
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("cronie"), anaconda_pkg("audit")],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/etc/dummy".into()],
            }],
        );
        let result = package_rows(&snap);
        for name in &["cronie", "audit"] {
            let pkg = result.iter().find(|p| p.entry.name == *name).unwrap();
            assert_bucket(&pkg.triage, TriageBucket::Investigate);
            assert_eq!(
                pkg.triage.primary_reason,
                TriageReason::PackageInstallerAmbiguous
            );
            assert!(
                pkg.entry.disposition.is_included(),
                "{} should be included by default",
                name
            );
        }
    }

    // --- Missing evidence: preserves existing classification ---

    #[test]
    fn anaconda_missing_evidence_preserves_existing_classification() {
        // No services, no config → missing evidence
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("firewalld")],
            None,
            None,
            vec![],
        );
        let result = package_rows(&snap);
        let fw = result.iter().find(|p| p.entry.name == "firewalld").unwrap();
        assert_eq!(
            fw.triage.primary_reason,
            TriageReason::PackageUserAdded,
            "missing evidence must preserve existing classification, not reclassify"
        );
        assert!(fw.entry.disposition.is_included());
    }

    #[test]
    fn anaconda_missing_file_ownership_preserves_existing() {
        // Services and config present but file_ownership empty → missing evidence
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("firewalld")],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![], // empty file_ownership
        );
        let result = package_rows(&snap);
        let fw = result.iter().find(|p| p.entry.name == "firewalld").unwrap();
        assert_eq!(
            fw.triage.primary_reason,
            TriageReason::PackageUserAdded,
            "missing file_ownership must preserve existing classification"
        );
    }

    // --- Non-anaconda packages unaffected ---

    #[test]
    fn non_anaconda_package_unaffected_by_classifier() {
        let mut httpd = anaconda_pkg("grub2-tools-extra");
        httpd.source_repo = "appstream".into();
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![httpd],
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![],
        );
        let result = package_rows(&snap);
        let pkg = result
            .iter()
            .find(|p| p.entry.name == "grub2-tools-extra")
            .unwrap();
        assert_ne!(
            pkg.triage.primary_reason,
            TriageReason::PackagePlatformPlumbing
        );
    }

    #[test]
    fn anaconda_classification_neutral_with_installed_groups() {
        use inspectah_core::types::rpm::InstalledGroup;

        let packages = vec![
            anaconda_pkg("grub2-efi-aa64-cdboot"),
            anaconda_pkg("google-noto-sans-vf-fonts"),
            anaconda_pkg("cronie"),
        ];

        // Run with installed_groups = None
        let snap_none = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            packages.clone(),
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/dummy".into()],
            }],
        );
        let result_none = package_rows(&snap_none);

        // Run with installed_groups = Some([]) (no groups)
        let mut snap_empty = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            packages.clone(),
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/dummy".into()],
            }],
        );
        if let Some(rpm) = &mut snap_empty.rpm {
            rpm.installed_groups = Some(vec![]);
        }
        let result_empty = package_rows(&snap_empty);

        // Run with installed_groups = Some([group with cronie])
        let mut snap_groups = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            packages.clone(),
            Some(empty_service_section()),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/dummy".into()],
            }],
        );
        if let Some(rpm) = &mut snap_groups.rpm {
            rpm.installed_groups = Some(vec![InstalledGroup {
                name: "Base".into(),
                members: vec!["cronie".into()],
                ..Default::default()
            }]);
        }
        let result_groups = package_rows(&snap_groups);

        // All three must produce identical classification outcomes
        for (name, expected_reason) in &[
            (
                "grub2-efi-aa64-cdboot",
                TriageReason::PackagePlatformPlumbing,
            ),
            (
                "google-noto-sans-vf-fonts",
                TriageReason::PackageInstallerDefault,
            ),
            ("cronie", TriageReason::PackageInstallerAmbiguous),
        ] {
            let r_none = result_none.iter().find(|p| p.entry.name == *name).unwrap();
            let r_empty = result_empty.iter().find(|p| p.entry.name == *name).unwrap();
            let r_groups = result_groups
                .iter()
                .find(|p| p.entry.name == *name)
                .unwrap();
            assert_eq!(
                r_none.triage.primary_reason, *expected_reason,
                "None: {}",
                name
            );
            assert_eq!(
                r_empty.triage.primary_reason, *expected_reason,
                "Empty: {}",
                name
            );
            assert_eq!(
                r_groups.triage.primary_reason, *expected_reason,
                "Groups: {}",
                name
            );
            assert_eq!(
                r_none.entry.disposition.is_included(),
                r_empty.entry.disposition.is_included(),
                "include mismatch for {}",
                name
            );
            assert_eq!(
                r_none.entry.disposition.is_included(),
                r_groups.entry.disposition.is_included(),
                "include mismatch for {}",
                name
            );
        }
    }

    #[test]
    fn anaconda_degraded_evidence_blocks_tier3_noise_exclusion() {
        // When a service has missing owning_package, evidence is degraded.
        // Tier 3 noise packages must NOT be soft-excluded — they should
        // fall to Tier 4 (include=true) with EvidenceUnavailable reason.
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("kernel-tools"), anaconda_pkg("cronie")],
            Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        // degraded: missing attribution
                        test_carried_unit("mystery.service".to_owned().try_into().unwrap(), None),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                inventory: vec![],
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/dummy".into()],
            }],
        );
        let result = package_rows(&snap);

        // kernel-tools matches INSTALLER_NOISE_PATTERNS but evidence is
        // degraded — must NOT be Tier 3 excluded. Should get
        // EvidenceUnavailable and include=true.
        let kt = result
            .iter()
            .find(|p| p.entry.name == "kernel-tools")
            .unwrap();
        assert_eq!(
            kt.triage.primary_reason,
            TriageReason::PackageInstallerEvidenceUnavailable,
            "noise package with degraded evidence must not be soft-excluded"
        );
        assert!(
            kt.entry.disposition.is_included(),
            "noise package with degraded evidence must be included"
        );

        // cronie is not a noise pattern — should still be Tier 4 ambiguous
        let cr = result.iter().find(|p| p.entry.name == "cronie").unwrap();
        assert_eq!(
            cr.triage.primary_reason,
            TriageReason::PackageInstallerAmbiguous
        );
        assert!(cr.entry.disposition.is_included());
    }

    #[test]
    fn anaconda_clean_evidence_allows_tier3_noise_exclusion() {
        // When all services have owning_package, evidence is clean.
        // Tier 3 noise packages should be soft-excluded normally.
        let snap = snap_with_anaconda(
            Some(vec!["glibc".into()]),
            vec![anaconda_pkg("kernel-tools")],
            Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "sshd.service".to_owned().try_into().unwrap(),
                            Some("openssh-server".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Enable),
                    )
                    .unwrap(),
                ],
                inventory: vec![],
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![],
            }),
            vec![FileOwnershipEntry {
                package_name: "dummy".into(),
                paths: vec!["/dummy".into()],
            }],
        );
        let result = package_rows(&snap);
        let kt = result
            .iter()
            .find(|p| p.entry.name == "kernel-tools")
            .unwrap();
        assert_eq!(
            kt.triage.primary_reason,
            TriageReason::PackageInstallerDefault,
            "noise package with clean evidence should be soft-excluded"
        );
        assert!(!kt.entry.disposition.is_included());
    }
}

mod service_classification {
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
    use inspectah_core::types::units::{
        PresetDefault, SystemdDropIn, UnitSection, UnitState, UnitStateChange,
    };

    fn assert_bucket(tag: &TriageTag, expected: TriageBucket) {
        match &tag.triage {
            Triage::SingleHost(b) => assert_eq!(*b, expected, "bucket mismatch"),
            Triage::Aggregate(_) => panic!("expected SingleHost, got Aggregate"),
        }
    }

    #[test]
    fn service_matching_preset_default_is_site_until_baseline() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "sshd.service".to_owned().try_into().unwrap(),
                            Some("openssh-server".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Enable),
                    )
                    .unwrap(),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (states, dropins) = service_rows(&snap);
        assert_eq!(states.len(), 1);
        assert_eq!(dropins.len(), 0);
        // Until baseline exists, even preset-matching services are Site
        assert_bucket(&states[0].triage, TriageBucket::Site);
        assert_eq!(
            states[0].triage.primary_reason,
            TriageReason::ServiceNonDefaultState
        );
    }

    #[test]
    fn service_differing_from_preset_is_site() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "firewalld.service".to_owned().try_into().unwrap(),
                            Some("firewalld".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (states, _) = service_rows(&snap);
        assert_eq!(states.len(), 1);
        assert_bucket(&states[0].triage, TriageBucket::Site);
        assert_eq!(
            states[0].triage.primary_reason,
            TriageReason::ServiceNonDefaultState
        );
    }

    #[test]
    fn service_without_owning_package_is_investigate() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit("mystery.service".to_owned().try_into().unwrap(), None),
                        UnitState::Enabled,
                        None,
                    )
                    .unwrap(),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (states, _) = service_rows(&snap);
        assert_eq!(states.len(), 1);
        assert_bucket(&states[0].triage, TriageBucket::Investigate);
        assert_eq!(
            states[0].triage.primary_reason,
            TriageReason::ServiceUnknownOrigin
        );
    }

    #[test]
    fn dropin_is_always_site() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                drop_ins: vec![SystemdDropIn {
                    unit: "sshd.service".into(),
                    path: "/etc/systemd/system/sshd.service.d/override.conf".into(),
                    content: "[Service]\nTimeoutStartSec=90".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (states, dropins) = service_rows(&snap);
        assert_eq!(states.len(), 0);
        assert_eq!(dropins.len(), 1);
        assert_bucket(&dropins[0].triage, TriageBucket::Site);
        assert_eq!(
            dropins[0].triage.primary_reason,
            TriageReason::ServiceDropInPresent
        );
    }

    #[test]
    fn no_services_returns_empty() {
        let snap = InspectionSnapshot::default();
        let (states, dropins) = service_rows(&snap);
        assert!(states.is_empty());
        assert!(dropins.is_empty());
    }
}

mod container_classification {
    use super::*;
    use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};

    fn assert_bucket(tag: &TriageTag, expected: TriageBucket) {
        match &tag.triage {
            Triage::SingleHost(b) => assert_eq!(*b, expected, "bucket mismatch"),
            Triage::Aggregate(_) => panic!("expected SingleHost, got Aggregate"),
        }
    }

    #[test]
    fn quadlet_is_site() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                quadlet_units: vec![QuadletUnit {
                    path: "/etc/containers/systemd/myapp.container".into(),
                    name: "myapp.container".into(),
                    image: "quay.io/myorg/myapp:latest".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (quadlets, flatpaks) = container_rows(&snap);
        assert_eq!(quadlets.len(), 1);
        assert_eq!(flatpaks.len(), 0);
        assert_bucket(&quadlets[0].triage, TriageBucket::Site);
        assert_eq!(
            quadlets[0].triage.primary_reason,
            TriageReason::QuadletUserDeployed
        );
    }

    #[test]
    fn flatpak_with_full_provenance_is_site() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                flatpak_apps: vec![FlatpakApp {
                    app_id: "org.mozilla.Firefox".into(),
                    remote: "flathub".into(),
                    branch: "stable".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (quadlets, flatpaks) = container_rows(&snap);
        assert_eq!(quadlets.len(), 0);
        assert_eq!(flatpaks.len(), 1);
        assert_bucket(&flatpaks[0].triage, TriageBucket::Site);
        assert_eq!(
            flatpaks[0].triage.primary_reason,
            TriageReason::FlatpakProvisionedOnFirstBoot
        );
        assert!(
            flatpaks[0]
                .triage
                .annotations
                .contains(&TriageAnnotation::FirstBootProvisioned),
            "expected FirstBootProvisioned annotation"
        );
    }

    #[test]
    fn flatpak_missing_remote_is_investigate() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                flatpak_apps: vec![FlatpakApp {
                    app_id: "org.gnome.Calculator".into(),
                    remote: String::new(),
                    branch: "stable".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (_, flatpaks) = container_rows(&snap);
        assert_eq!(flatpaks.len(), 1);
        assert_bucket(&flatpaks[0].triage, TriageBucket::Investigate);
        assert_eq!(
            flatpaks[0].triage.primary_reason,
            TriageReason::FlatpakIncompleteProvenance
        );
    }

    #[test]
    fn flatpak_missing_branch_is_investigate() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                flatpak_apps: vec![FlatpakApp {
                    app_id: "org.gnome.Calculator".into(),
                    remote: "flathub".into(),
                    branch: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let (_, flatpaks) = container_rows(&snap);
        assert_eq!(flatpaks.len(), 1);
        assert_bucket(&flatpaks[0].triage, TriageBucket::Investigate);
        assert_eq!(
            flatpaks[0].triage.primary_reason,
            TriageReason::FlatpakIncompleteProvenance
        );
    }

    #[test]
    fn no_containers_returns_empty() {
        let snap = InspectionSnapshot::default();
        let (quadlets, flatpaks) = container_rows(&snap);
        assert!(quadlets.is_empty());
        assert!(flatpaks.is_empty());
    }
}

mod tuned_classification {
    use super::*;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::kernelboot::KernelBootSection;
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};

    fn assert_bucket(tag: &TriageTag, expected: TriageBucket) {
        match &tag.triage {
            Triage::SingleHost(b) => assert_eq!(*b, expected, "bucket mismatch"),
            Triage::Aggregate(_) => panic!("expected SingleHost, got Aggregate"),
        }
    }

    fn tuned_pkg() -> PackageEntry {
        PackageEntry {
            name: "tuned".to_string(),
            arch: "noarch".to_string(),
            state: PackageState::Added,
            source_repo: "rhel-9-baseos".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn tuned_non_default_profile_is_site() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                tuned_active: "throughput-performance".to_string(),
                ..Default::default()
            }),
            rpm: Some(RpmSection {
                packages_added: vec![tuned_pkg()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = tuned_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].active_profile, "throughput-performance");
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::TunedNonDefaultProfile
        );
    }

    #[test]
    fn tuned_package_missing_is_investigate() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                tuned_active: "throughput-performance".to_string(),
                ..Default::default()
            }),
            // No RPM section — tuned package not present.
            ..Default::default()
        };
        let result = tuned_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Investigate);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::TunedUnusualState
        );
        assert!(
            result[0]
                .triage
                .annotations
                .contains(&TriageAnnotation::RequiresProjectedPackage {
                    name: "tuned".to_string()
                }),
            "expected RequiresProjectedPackage annotation"
        );
    }

    #[test]
    fn tuned_default_profile_is_site_until_baseline() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                tuned_active: "virtual-guest".to_string(),
                ..Default::default()
            }),
            rpm: Some(RpmSection {
                packages_added: vec![tuned_pkg()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = tuned_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_bucket(&result[0].triage, TriageBucket::Site);
    }

    #[test]
    fn no_tuned_returns_empty() {
        let snap = InspectionSnapshot::default();
        let result = tuned_rows(&snap);
        assert!(result.is_empty());
    }

    /// The custom profiles come from `config.files` (§ 3.6), not from a
    /// second list on `KernelBootSection`. The earlier form of this test
    /// fed `tuned_custom_profiles`, which was the second derivation.
    #[test]
    fn tuned_custom_profiles_are_captured() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                tuned_active: "my-custom-profile".to_string(),
                ..Default::default()
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    ConfigFileEntry {
                        path: "/etc/tuned/my-custom-profile/tuned.conf".to_string(),
                        category: ConfigCategory::Tuned,
                        content: "[main]\nsummary=Custom profile".to_string(),
                        ..Default::default()
                    },
                    ConfigFileEntry {
                        path: "/etc/myapp/app.conf".to_string(),
                        category: ConfigCategory::Other,
                        ..Default::default()
                    },
                ],
            }),
            rpm: Some(RpmSection {
                packages_added: vec![tuned_pkg()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = tuned_rows(&snap);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].custom_profiles,
            vec!["/etc/tuned/my-custom-profile/tuned.conf"]
        );
        assert_bucket(&result[0].triage, TriageBucket::Site);
        assert_eq!(
            result[0].triage.primary_reason,
            TriageReason::TunedCustomProfile
        );
    }

    #[test]
    fn tuned_empty_active_returns_empty() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                tuned_active: String::new(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = tuned_rows(&snap);
        assert!(result.is_empty());
    }
}
