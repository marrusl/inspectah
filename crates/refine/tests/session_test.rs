use inspectah_core::types::Disposition;
use inspectah_core::types::verified_upload::VerifiedUploads;

use inspectah_core::baseline::BaselineData;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::{AggregatePrevalence, AggregateSnapshotMeta};
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::group_render::GroupRenderState;
use inspectah_core::types::rpm::{
    InstalledGroup, PackageEntry, PackageState, RepoFile, RpmSection,
};
use inspectah_refine::group_state;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefineError, RefinementOp};

use crate::helpers::*;

fn test_snapshot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "i686".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/httpd/conf/httpd.conf".into(),
            kind: ConfigFileKind::RpmOwnedModified,
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });
    snap
}

fn empty_baseline() -> BaselineData {
    BaselineData {
        image_digest: "sha256:test".into(),
        packages: std::collections::BTreeMap::new(),
        extracted_at: "2026-05-17T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

fn aggregate(count: i32, total: i32, hosts: &[&str]) -> AggregatePrevalence {
    AggregatePrevalence {
        count,
        total,
        hosts: hosts.iter().map(|host| host.to_string()).collect(),
        ..Default::default()
    }
}

#[test]
fn new_session_has_generation_zero() {
    let session = RefineSession::new(test_snapshot());
    assert_eq!(session.view().generation, 0);
}

#[test]
fn new_session_is_not_dirty() {
    let session = RefineSession::new(test_snapshot());
    assert!(!session.is_dirty());
}

#[test]
fn new_session_has_correct_stats() {
    let session = RefineSession::new(test_snapshot());
    let view = session.view();
    assert_eq!(view.stats.total_packages(), 3);
    assert_eq!(view.stats.included_packages(), 3);
    assert_eq!(view.stats.excluded_packages(), 0);
    assert_eq!(view.stats.total_configs(), 1);
    assert_eq!(view.stats.included_configs(), 1);
    assert_eq!(view.stats.excluded_configs(), 0);
}

#[test]
fn apply_exclude_package() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    assert_eq!(session.view().generation, 1);
    assert_eq!(session.view().stats.excluded_packages(), 1);
    assert_eq!(session.view().stats.included_packages(), 2);
    assert!(session.is_dirty());
}

#[test]
fn apply_unknown_target_returns_error() {
    let mut session = RefineSession::new(test_snapshot());
    let result = session.apply(RefinementOp::SetInclude {
        item_id: ItemId::Package {
            name: "nonexistent".into(),
            arch: "x86_64".into(),
        },
        include: false,
        acknowledged: false,
    });
    assert!(matches!(result, Err(RefineError::UnknownTarget(_))));
}

/// An unmanaged path the scan never recorded is refused and records
/// nothing; a recorded one is accepted.
#[test]
fn set_include_on_an_unknown_unmanaged_path_is_refused() {
    use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
    let mut snap = test_snapshot();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![UnmanagedFile {
            path: "/opt/app/tool".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut session = RefineSession::new(snap);
    let generation = session.generation();
    let set = |path: &str| RefinementOp::SetInclude {
        item_id: ItemId::UnmanagedFile { path: path.into() },
        include: false,
        acknowledged: false,
    };
    let result = session.apply(set("/opt/app/nope"));
    assert!(
        matches!(&result, Err(RefineError::UnknownTarget(p)) if p == "/opt/app/nope"),
        "{result:?}"
    );
    assert_eq!(session.generation(), generation, "nothing is recorded");
    session
        .apply(set("/opt/app/tool"))
        .expect("a recorded path");
    assert_eq!(session.generation(), generation + 1);
}

#[test]
fn apply_wrong_arch_returns_error() {
    let mut session = RefineSession::new(test_snapshot());
    let result = session.apply(RefinementOp::SetInclude {
        item_id: ItemId::Package {
            name: "glibc".into(),
            arch: "s390x".into(),
        },
        include: false,
        acknowledged: false,
    });
    assert!(matches!(result, Err(RefineError::UnknownTarget(_))));
}

#[test]
fn idempotent_exclude_is_noop() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let gen_after_first = session.view().generation;

    // Second exclude of the same target should be a no-op
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    assert_eq!(session.view().generation, gen_after_first);
    assert_eq!(session.ops_history().len(), 1);
}

#[test]
fn undo_reverts_to_original() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    session.undo().unwrap();

    assert!(!session.is_dirty());
    assert_eq!(session.view().stats.excluded_packages(), 0);
    assert_eq!(session.view().generation, 2); // apply=1, undo=2
}

#[test]
fn undo_on_empty_returns_error() {
    let mut session = RefineSession::new(test_snapshot());
    assert!(matches!(session.undo(), Err(RefineError::NothingToUndo)));
}

#[test]
fn redo_after_undo() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    session.undo().unwrap();
    session.redo().unwrap();

    assert!(session.is_dirty());
    assert_eq!(session.view().stats.excluded_packages(), 1);
    assert_eq!(session.view().generation, 3);
}

#[test]
fn redo_with_nothing_undone_returns_error() {
    let mut session = RefineSession::new(test_snapshot());
    assert!(matches!(session.redo(), Err(RefineError::NothingToRedo)));
}

#[test]
fn apply_after_undo_truncates_redo_history() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    session.undo().unwrap();

    // Apply a different op -- should truncate the undone op
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: "/etc/httpd/conf/httpd.conf".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    assert!(matches!(session.redo(), Err(RefineError::NothingToRedo)));
    assert_eq!(session.ops_history().len(), 1);
}

#[test]
fn multiarch_targeting() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "glibc".into(),
                arch: "i686".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    let view = session.view();
    let glibc_x86 = view
        .packages
        .iter()
        .find(|p| p.entry.name == "glibc" && p.entry.arch == "x86_64")
        .unwrap();
    let glibc_i686 = view
        .packages
        .iter()
        .find(|p| p.entry.name == "glibc" && p.entry.arch == "i686")
        .unwrap();

    assert!(glibc_x86.entry.disposition.is_included());
    assert!(!glibc_i686.entry.disposition.is_included());
}

#[test]
fn exclude_config_file() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: "/etc/httpd/conf/httpd.conf".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    let view = session.view();
    assert_eq!(view.stats.excluded_configs(), 1);
    assert!(session.is_dirty());
}

#[test]
fn pending_changes_tracks_excludes() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    let changes = session.pending_changes();
    let pkg_section = changes
        .section(inspectah_refine::types::SectionKind::Package)
        .expect("package section should exist");
    assert_eq!(pkg_section.excluded.len(), 1);
    match &pkg_section.excluded[0] {
        inspectah_refine::types::ItemId::Package { name, .. } => assert_eq!(name, "httpd"),
        other => panic!("expected Package ItemId, got {:?}", other),
    }
    assert!(changes.is_dirty);
}

#[test]
fn exclude_then_include_returns_to_clean() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: false,
        })
        .unwrap();

    // State-based dirty: not dirty because state matches original
    assert!(!session.is_dirty());
}

#[test]
fn undo_all_then_redo_all() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "httpd".into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: "/etc/httpd/conf/httpd.conf".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();

    let view_after_ops = session.view().clone();

    session.undo().unwrap();
    session.undo().unwrap();
    assert!(!session.is_dirty());

    session.redo().unwrap();
    session.redo().unwrap();

    // Stats should match the fully-applied state
    assert_eq!(
        session.view().stats.excluded_packages(),
        view_after_ops.stats.excluded_packages()
    );
    assert_eq!(
        session.view().stats.excluded_configs(),
        view_after_ops.stats.excluded_configs()
    );
}

#[test]
fn stale_generation_export_rejected() {
    let session = RefineSession::new(test_snapshot());
    let tempdir = tempfile::tempdir().unwrap();
    let tarball_path = tempdir.path().join("output.tar.gz");

    // The generation check lives in `export_plan`, so a stale caller is
    // refused before anything is rendered rather than after.
    let result = session.export_plan(999).map(|_| ());
    assert!(matches!(
        result,
        Err(RefineError::StaleGeneration {
            expected: 0,
            actual: 999
        })
    ));
    assert!(
        !tarball_path.exists(),
        "a refused export must not have written a tarball"
    );
}

// -- Viewed ID validation tests ---

#[test]
fn mark_viewed_accepts_valid_packages_id() {
    let mut session = RefineSession::new(test_snapshot());
    assert!(session.mark_viewed("packages:httpd.x86_64").is_ok());
    assert!(session.is_viewed("packages:httpd.x86_64"));
}

#[test]
fn mark_viewed_accepts_valid_configs_id() {
    let mut session = RefineSession::new(test_snapshot());
    assert!(
        session
            .mark_viewed("configs:/etc/httpd/conf/httpd.conf")
            .is_ok()
    );
    assert!(session.is_viewed("configs:/etc/httpd/conf/httpd.conf"));
}

#[test]
fn mark_viewed_accepts_all_valid_sections() {
    let mut session = RefineSession::new(test_snapshot());
    let sections = [
        "packages",
        "configs",
        "units",
        "containers",
        "users_groups",
        "network",
        "storage",
        "scheduled_tasks",
        "non_rpm_software",
        "kernel_boot",
        "selinux",
    ];
    for section in sections {
        let id = format!("{section}:test_item");
        assert!(
            session.mark_viewed(&id).is_ok(),
            "section '{section}' should be valid"
        );
    }
}

#[test]
fn mark_viewed_rejects_missing_colon() {
    let mut session = RefineSession::new(test_snapshot());
    let result = session.mark_viewed("packages-httpd.x86_64");
    assert!(matches!(result, Err(RefineError::BadRequest(_))));
}

#[test]
fn mark_viewed_rejects_empty_item_id() {
    let mut session = RefineSession::new(test_snapshot());
    let result = session.mark_viewed("packages:");
    assert!(matches!(result, Err(RefineError::BadRequest(_))));
}

#[test]
fn mark_viewed_rejects_invalid_section() {
    let mut session = RefineSession::new(test_snapshot());
    let result = session.mark_viewed("pkg:httpd.x86_64");
    assert!(matches!(result, Err(RefineError::BadRequest(_))));
}

#[test]
fn mark_viewed_rejects_cfg_prefix() {
    let mut session = RefineSession::new(test_snapshot());
    let result = session.mark_viewed("cfg:/etc/httpd/conf/httpd.conf");
    assert!(matches!(result, Err(RefineError::BadRequest(_))));
}

// -- Non-leaf Tier 2 view filtering tests --

#[test]
fn test_non_leaf_tier2_excluded_from_view() {
    // Empty baseline (no packages in it) makes all packages Site (user-added).
    // Non-leaf Site packages are hidden from the view because dnf resolves
    // them automatically.
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "apr".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        ..Default::default()
    });
    let session = RefineSession::new(snap);
    let view = session.view();
    assert!(
        view.packages.iter().any(|p| p.entry.name == "httpd"),
        "leaf package must appear in view"
    );
    assert!(
        !view.packages.iter().any(|p| p.entry.name == "apr"),
        "non-leaf Tier 2 package must be filtered from view"
    );
}

#[test]
fn test_non_leaf_needs_review_stays_visible_and_counted_with_leaf_data() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "mystery".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: String::new(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        auto_packages: Some(vec!["mystery.x86_64".into()]),
        ..Default::default()
    });

    let session = RefineSession::new(scanned(snap));
    let view = session.view();
    let mystery = view
        .packages
        .iter()
        .find(|pkg| pkg.entry.name == "mystery" && pkg.entry.arch == "x86_64")
        .expect("needs-review package must stay visible");

    assert!(
        !mystery.entry.disposition.is_included(),
        "needs-review package stays excluded by default"
    );
    assert_eq!(view.stats.total_packages(), 2);
    assert_eq!(view.stats.included_packages(), 1);
    assert_eq!(view.stats.excluded_packages(), 1);
    assert_eq!(view.stats.needs_review_count, 1);
}

#[test]
fn test_user_included_non_leaf_package_stays_visible_under_leaf_filter() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "apr".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        auto_packages: Some(vec!["apr.x86_64".into()]),
        ..Default::default()
    });

    let mut session = RefineSession::new(scanned(snap));
    assert!(
        !session
            .view()
            .packages
            .iter()
            .any(|pkg| pkg.entry.name == "apr"),
        "non-leaf package starts hidden"
    );

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "apr".into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: false,
        })
        .unwrap();

    let apr = session
        .view()
        .packages
        .iter()
        .find(|pkg| pkg.entry.name == "apr" && pkg.entry.arch == "x86_64")
        .expect("manually included non-leaf package must stay visible");
    assert!(apr.entry.disposition.is_included());
}

#[test]
fn test_leaf_data_unavailable_shows_all_packages_in_view() {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: None,
        auto_packages: None,
        ..Default::default()
    });

    let session = RefineSession::new(snap);
    assert_eq!(session.view().packages.len(), 2);
    assert_eq!(session.view().stats.total_packages(), 2);
}

#[test]
fn test_multiarch_leaf_truth_does_not_leak_across_arches_in_view_stats() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                arch: "i686".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["glibc.x86_64".into()]),
        auto_packages: Some(vec!["glibc.i686".into()]),
        ..Default::default()
    });

    let session = RefineSession::new(snap);
    let view = session.view();

    assert_eq!(
        view.packages.len(),
        1,
        "only the matching arch should remain visible"
    );
    assert_eq!(view.packages[0].entry.arch, "x86_64");
    assert_eq!(view.stats.total_packages(), 1);
    assert_eq!(view.stats.included_packages(), 1);
    assert_eq!(view.stats.excluded_packages(), 0);
}

#[test]
fn test_aggregate_snapshot_skips_leaf_only_filter() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "test-aggregate".into(),
        host_count: 5,
        hostnames: vec![
            "host-a".into(),
            "host-b".into(),
            "host-c".into(),
            "host-d".into(),
            "host-e".into(),
        ],
        merged_at: "2026-01-01T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: Default::default(),
        hosts: Vec::new(),
    });
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                aggregate: Some(aggregate(3, 5, &["host-a", "host-b", "host-c"])),
                ..Default::default()
            },
            PackageEntry {
                name: "apr".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                aggregate: Some(aggregate(2, 5, &["host-d", "host-e"])),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        auto_packages: Some(vec!["apr.x86_64".into()]),
        ..Default::default()
    });

    let session = RefineSession::new(snap);
    let view = session.view();

    assert_eq!(
        view.packages.len(),
        2,
        "aggregate snapshots should keep all packages visible"
    );
    assert!(view.packages.iter().any(|pkg| pkg.entry.name == "httpd"));
    assert!(view.packages.iter().any(|pkg| pkg.entry.name == "apr"));
}

// The aggregate Containerfile-preview test that lived here was deleted on
// 2026-11-04. It had been #[ignore]d as a pre-existing failure with no expiry,
// so it pinned nothing while keeping the suite green. The defect it covered is
// real and is tracked in the backlog as
// inspectah-aggregate-preview-has-no-dnf-install-block, which records what the
// test asserted; write the test again with the fix.

// -- Normalization at construction tests --

/// Refine opens a single host with the scan's defaults and recomputes
/// none: a package the base image matches is included.
#[test]
fn test_session_opens_with_the_scan_defaults() {
    let mut snap = InspectionSnapshot::new();
    // Put glibc.x86_64 in the baseline so it classifies as Tier 1 (Baseline).
    let mut baseline_pkgs = std::collections::BTreeMap::new();
    baseline_pkgs.insert(
        "glibc.x86_64".into(),
        inspectah_core::baseline::BaselinePackageEntry {
            name: "glibc".into(),
            version: "2.34".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            epoch: None,
        },
    );
    snap.baseline = BaselineData {
        image_digest: "sha256:test".into(),
        packages: baseline_pkgs,
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "glibc".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "baseos".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let session = RefineSession::new(scanned(snap));
    let view = session.view();
    assert!(
        view.packages[0].entry.disposition.is_included(),
        "a base image match is included by the scan's defaults"
    );
    assert!(
        session.snapshot().rpm.as_ref().unwrap().packages_added[0]
            .disposition
            .is_included(),
        "the opened snapshot holds the scan's default"
    );
}

#[test]
fn test_session_preview_export_parity() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "appstream".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let session = RefineSession::new(scanned(snap));
    assert!(
        session.view().packages[0].entry.disposition.is_included(),
        "View should show a Site leaf as included"
    );
    assert!(
        session
            .snapshot_projected()
            .rpm
            .as_ref()
            .unwrap()
            .packages_added[0]
            .disposition
            .is_included(),
        "Projected snapshot must agree with view"
    );
    assert!(
        session.view().containerfile_preview.contains("httpd"),
        "Preview must render included package"
    );
}

#[test]
fn test_tier1_configs_not_in_containerfile() {
    let mut snap = InspectionSnapshot::new();
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/default.conf".into(),
                kind: ConfigFileKind::RpmOwnedDefault,
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/custom.conf".into(),
                kind: ConfigFileKind::Unowned,
                disposition: Disposition::included(),
                content: "custom content".into(),
                ..Default::default()
            },
        ],
    });
    let session = RefineSession::new(snap);
    let preview = &session.view().containerfile_preview;
    assert!(
        !preview.contains("default.conf"),
        "Tier 1 config must not appear in Containerfile"
    );
}

// -- Repo cascade tests (Task 7) --

#[test]
fn test_exclude_repo_cascades_packages_in_view() {
    let snap = make_snap_with_repos();
    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let epel_pkg = session
        .view()
        .packages
        .iter()
        .find(|p| p.entry.name == "epel-release")
        .unwrap();
    assert!(
        !epel_pkg.entry.disposition.is_included(),
        "epel package must be excluded in view"
    );
}

#[test]
fn test_exclude_repo_cascades_in_projected_snapshot() {
    let snap = make_snap_with_repos();
    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let projected = session.snapshot_projected();
    let epel_pkg = projected
        .rpm
        .as_ref()
        .unwrap()
        .packages_added
        .iter()
        .find(|p| p.name == "epel-release")
        .unwrap();
    assert!(
        !epel_pkg.disposition.is_included(),
        "epel package must be excluded in projected snapshot"
    );
    let orig_pkg = session
        .snapshot()
        .rpm
        .as_ref()
        .unwrap()
        .packages_added
        .iter()
        .find(|p| p.name == "epel-release")
        .unwrap();
    assert!(
        orig_pkg.disposition.is_included(),
        "original snapshot must be unchanged"
    );
}

#[test]
fn test_exclude_repo_rejects_distro_repo() {
    // A distro repo whose file and key the export never carries (a
    // default repo file, a key the base image ships) has no switch.
    let mut snap = make_snap_with_repos();
    let rpm = snap.rpm.as_mut().unwrap();
    for f in &mut rpm.repo_files {
        if f.content.contains("[baseos]") {
            f.is_default_repo = true;
            f.disposition = Disposition::excluded();
        }
    }
    for k in &mut rpm.gpg_keys {
        if k.path.ends_with("centosofficial") {
            k.shipped_by_base = Some("centos-gpg-keys".into());
            k.disposition = Disposition::excluded();
        }
    }
    let mut session = RefineSession::new(snap);
    let result = session.apply(RefinementOp::SetInclude {
        item_id: ItemId::Repo {
            path: "baseos".into(),
        },
        include: false,
        acknowledged: false,
    });
    assert!(
        matches!(&result, Err(RefineError::NoopTarget(m)) if m.contains("nothing to decide")),
        "{result:?}"
    );
}

#[test]
fn test_exclude_repo_rejects_incomplete_provenance() {
    let mut snap = make_snap_with_repos();
    snap.rpm
        .as_mut()
        .unwrap()
        .packages_added
        .push(PackageEntry {
            name: "custom".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "no-repo-file".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    let mut session = RefineSession::new(snap);
    let result = session.apply(RefinementOp::SetInclude {
        item_id: ItemId::Repo {
            path: "no-repo-file".into(),
        },
        include: false,
        acknowledged: false,
    });
    assert!(result.is_err());
}

#[test]
fn test_exclude_repo_is_dirty_with_repo_tracking() {
    let snap = make_snap_with_repos();
    let mut session = RefineSession::new(snap);
    assert!(!session.is_dirty());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    assert!(session.is_dirty());
    let changes = session.pending_changes();
    assert!(changes.repos_excluded().contains(&"epel".to_string()));
}

#[test]
fn test_shared_repo_file_retained_until_last_section() {
    let snap = make_snap_with_multi_section_third_party();
    let mut session = RefineSession::new(snap);

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "custom-a".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let projected = session.snapshot_projected();
    let repo_file = projected
        .rpm
        .as_ref()
        .unwrap()
        .repo_files
        .iter()
        .find(|rf| rf.path.contains("custom-multi"))
        .unwrap();
    assert!(
        repo_file.disposition.is_included(),
        "shared repo file must stay while custom-b is enabled"
    );
    let gpg = projected
        .rpm
        .as_ref()
        .unwrap()
        .gpg_keys
        .iter()
        .find(|k| k.path.contains("RPM-GPG-KEY-custom"))
        .unwrap();
    assert!(
        gpg.disposition.is_included(),
        "shared GPG key must stay while custom-b is enabled"
    );

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "custom-b".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let projected2 = session.snapshot_projected();
    let gpg2 = projected2
        .rpm
        .as_ref()
        .unwrap()
        .gpg_keys
        .iter()
        .find(|k| k.path.contains("RPM-GPG-KEY-custom"))
        .unwrap();
    assert!(
        !gpg2.disposition.is_included(),
        "GPG key excluded once all sections excluded"
    );
}

#[test]
fn test_exclude_repo_then_per_package_then_include_repo() {
    let snap = make_snap_with_repos();
    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    assert!(
        !session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release")
            .unwrap()
            .entry
            .disposition
            .is_included()
    );

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "epel-release".into(),
                arch: "noarch".into(),
            },
            include: true,
            acknowledged: false,
        })
        .unwrap();
    assert!(
        session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release")
            .unwrap()
            .entry
            .disposition
            .is_included()
    );

    // "epel" has exactly one effective member (epel-release), now
    // individually included. The repo's decision is still excluded, so a
    // repo-level include moves it (§ 5.3 of the repo ownership spec) and
    // brings the repo file and key back; the member is unchanged.
    let before = session.timeline_len();
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: true,
            acknowledged: false,
        })
        .expect("the include moves the repo's decision");
    assert_eq!(session.timeline_len(), before + 1);
    assert!(session.repo_state("epel").kept);

    // Now kept, carried and every member included: a second include is
    // refused.
    assert!(matches!(
        session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: true,
            acknowledged: false,
        }),
        Err(RefineError::NoopTarget(m)) if m.contains("already kept")
    ));

    session.undo().unwrap();
    session.undo().unwrap();
    assert!(
        !session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release")
            .unwrap()
            .entry
            .disposition
            .is_included(),
        "undo reverts the repo include and then the per-package include"
    );
}

#[test]
fn test_exclude_repo_undo_redo() {
    let snap = make_snap_with_repos();
    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    assert!(
        !session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release")
            .unwrap()
            .entry
            .disposition
            .is_included()
    );
    session.undo().unwrap();
    assert!(
        session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release")
            .unwrap()
            .entry
            .disposition
            .is_included()
    );
    session.redo().unwrap();
    assert!(
        !session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release")
            .unwrap()
            .entry
            .disposition
            .is_included()
    );
}

#[test]
fn test_exclude_repo_case_insensitive() {
    // Build a snapshot where packages have source_repo in mixed case ("Epel-Testing")
    // but SetInclude(exclude repo) uses lowercase ("epel-testing"). The exclude must still match.
    let mut snap = InspectionSnapshot::new();
    // A baseline (even empty) is required so httpd normalizes to the Site
    // bucket, defaulting to included (no `leaf_packages` means every Site
    // package defaults to leaf), rather than Investigate -> excluded with no
    // baseline at all -- otherwise the exclude op below would already be a
    // no-op under the § 3.2 member-based rule and never exercise the
    // case-insensitive match this test is for.
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "Epel-Testing".into(), // Mixed case
            disposition: Disposition::included(),
            ..Default::default()
        }],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/epel-testing.repo".into(),
            content: "[epel-testing]\nname=EPEL Testing\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut session = RefineSession::new(snap);
    // SetInclude(exclude repo) with lowercase section_id (as the UI sends after RepoIndex lowercasing)
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel-testing".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let projected = session.snapshot_projected();
    let httpd = projected
        .rpm
        .as_ref()
        .unwrap()
        .packages_added
        .iter()
        .find(|p| p.name == "httpd")
        .unwrap();
    assert!(
        !httpd.disposition.is_included(),
        "SetInclude(exclude repo) must match case-insensitively"
    );
}

#[test]
fn test_include_repo_case_insensitive() {
    // Verify SetInclude(include repo) also works case-insensitively after an SetInclude(exclude repo)
    let mut snap = InspectionSnapshot::new();
    // See the baseline comment in `test_exclude_repo_case_insensitive`: without
    // it, nginx normalizes to excluded at construction and the exclude op
    // below is already a no-op under the § 3.2 member-based rule.
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "nginx".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "Epel-Testing".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/epel-testing.repo".into(),
            content: "[epel-testing]\nname=EPEL Testing\ngpgcheck=1\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel-testing".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "epel-testing".into(),
            },
            include: true,
            acknowledged: false,
        })
        .unwrap();
    let projected = session.snapshot_projected();
    let nginx = projected
        .rpm
        .as_ref()
        .unwrap()
        .packages_added
        .iter()
        .find(|p| p.name == "nginx")
        .unwrap();
    assert!(
        nginx.disposition.is_included(),
        "SetInclude(include repo) must match case-insensitively after SetInclude(exclude repo)"
    );
}

// -- § 3.7: group NoopTarget and Inert render state --------------------------

/// Mirrors the § 3.7 host example: "Container Management" has three declared
/// members. `buildah` and `containernetworking-plugins` are present and
/// non-leaf, so an empty baseline (all packages Site-bucket) plus an empty
/// `leaf_packages` list normalizes both to excluded at construction. `podman`
/// is declared but absent from `packages_added` (baseline-suppressed), so it
/// never enters the effective set.
fn container_management_session() -> RefineSession {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "buildah".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "containernetworking-plugins".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            // Leaf, non-member package: survives normalization as included,
            // so the Containerfile always has a non-empty `RUN dnf install`
            // block to assert `active_install_list` against — otherwise the
            // "buildah must not be in the active install list" checks below
            // would hold vacuously against an empty parse.
            PackageEntry {
                name: "vim".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        leaf_packages: Some(vec!["vim.x86_64".into()]),
        auto_packages: Some(vec![
            "buildah.x86_64".into(),
            "containernetworking-plugins.x86_64".into(),
        ]),
        baseline_suppressed: Some(vec!["podman.x86_64".into()]),
        installed_groups: Some(vec![InstalledGroup {
            name: "Container Management".into(),
            members: vec![
                "buildah".into(),
                "containernetworking-plugins".into(),
                "podman".into(),
            ],
            membership: inspectah_core::types::rpm::GroupMembership::Verified { missing: vec![] },
            ..Default::default()
        }]),
        ..Default::default()
    });
    RefineSession::new(scanned(snap))
}

/// A group whose two declared members are both present and locked, so the
/// effective set (present, actionable, not locked) is empty.
fn all_locked_group_session() -> RefineSession {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::Locked {
                    reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                },
                ..Default::default()
            },
            PackageEntry {
                name: "systemd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "baseos".into(),
                disposition: Disposition::Locked {
                    reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                },
                ..Default::default()
            },
        ],
        installed_groups: Some(vec![InstalledGroup {
            name: "Locked Group".into(),
            members: vec!["glibc".into(), "systemd".into()],
            ..Default::default()
        }]),
        ..Default::default()
    });
    RefineSession::new(snap)
}

fn set_include_group(name: &str, include: bool) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id: ItemId::Group {
            name: name.to_string(),
        },
        include,
        acknowledged: false,
    }
}

fn containerfile_of(s: &RefineSession) -> String {
    s.view().containerfile_preview.clone()
}

/// Extracts package names from `RUN dnf install -y` blocks only (never
/// `dnf group install`), so a caller can confirm a package did not slip
/// into the individual install list.
fn active_install_list(containerfile: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_block = false;
    for line in containerfile.lines() {
        let trimmed = line.trim();
        // A `dnf install` list opens the install `RUN`, or follows an
        // earlier dnf command in it.
        if trimmed.starts_with("RUN dnf install -y") || trimmed.starts_with("&& dnf install -y") {
            in_block = true;
            continue;
        }
        if !in_block {
            continue;
        }
        if trimmed.starts_with("&&") || trimmed.is_empty() {
            in_block = false;
            continue;
        }
        names.push(trimmed.trim_end_matches('\\').trim().to_string());
    }
    names
}

struct TestGroupInfo {
    render_state: String,
    effective_member_count: usize,
}

/// A minimal stand-in for `web::web_types::GroupInfo`, computed independently
/// here since `crates/web` isn't a dependency of this integration test.
fn group_info(s: &RefineSession, name: &str) -> TestGroupInfo {
    let render_state = match s.render_context().group_states.get(name) {
        Some(GroupRenderState::Renderable) | None => "renderable",
        Some(GroupRenderState::Excluded) => "excluded",
        Some(GroupRenderState::Ungrouped) => "ungrouped",
        Some(GroupRenderState::Inert) => "inert",
        Some(GroupRenderState::Degraded { .. }) => "degraded",
    }
    .to_string();

    let projected = s.snapshot_projected();
    let (packages_added, members): (Vec<PackageEntry>, Vec<String>) = projected
        .rpm
        .as_ref()
        .map(|r| {
            let members = r
                .installed_groups
                .as_ref()
                .and_then(|gs| gs.iter().find(|g| g.name == name))
                .map(|g| g.members.clone())
                .unwrap_or_default();
            (r.packages_added.clone(), members)
        })
        .unwrap_or_default();

    let effective_member_count = group_state::effective_members(&packages_added, &members).len();

    TestGroupInfo {
        render_state,
        effective_member_count,
    }
}

#[test]
fn group_exclude_on_an_already_excluded_set_is_refused() {
    // § 8.8: Container Management, two non-leaf present members, one
    // baseline-suppressed. The scan's defaults exclude both present
    // members, so a fresh exclude is a no-op before any op runs.
    let mut s = container_management_session();
    match s.apply(set_include_group("Container Management", false)) {
        Err(RefineError::NoopTarget(msg)) => assert_eq!(
            msg,
            "all 2 effective members of 'Container Management' are already excluded"
        ),
        other => panic!("expected NoopTarget, got {other:?}"),
    }
    assert_eq!(s.timeline_len(), 0);
}

#[test]
fn group_include_then_exclude_moves_the_render_state_and_the_export() {
    let mut s = container_management_session();
    s.apply(set_include_group("Container Management", true))
        .unwrap();
    assert_eq!(s.timeline_len(), 1);
    // The group is now Renderable: `dnf group install` carries the group
    // name, and its members are suppressed from the individual install list
    // by design (see containerfile.rs's `group_member_suppressed`).
    let cf = containerfile_of(&s);
    assert!(cf.contains("dnf group install") && cf.contains("\"Container Management\""));
    // Falsifies both the suppression claim above and `active_install_list`
    // itself: the list is non-empty (vim, a leaf non-member) and excludes
    // buildah, a renderable group's member suppressed from individual
    // install. Without `vim` in the fixture this would hold vacuously —
    // there would be no `RUN dnf install` block to parse at all.
    let installed = active_install_list(&cf);
    assert!(
        !installed.is_empty(),
        "vim must appear in the active install list"
    );
    assert!(!installed.contains(&"buildah".to_string()));

    // A second include is the "already included" branch — exact message,
    // not just the refusal kind, since Task 7 and the frontend assert on it.
    match s.apply(set_include_group("Container Management", true)) {
        Err(RefineError::NoopTarget(msg)) => assert_eq!(
            msg,
            "all 2 effective members of 'Container Management' are already included"
        ),
        other => panic!("expected NoopTarget, got {other:?}"),
    }
    assert_eq!(
        s.timeline_len(),
        1,
        "the refused re-include must not record"
    );

    s.apply(set_include_group("Container Management", false))
        .unwrap();
    assert_eq!(
        group_info(&s, "Container Management").render_state,
        "excluded"
    );
    let cf = containerfile_of(&s);
    // Pre-fix, the group's effective set was built from the leaf-filtered
    // display list: both members are non-leaf and excluded, so they drop out
    // of that list entirely, the group reads as having zero members, and the
    // old code's fallthrough treats zero members as Renderable — `dnf group
    // install` would still be emitted for a group installing nothing.
    assert!(!cf.contains("dnf group install"));
    assert!(!active_install_list(&cf).contains(&"buildah".to_string()));

    s.undo().unwrap();
    assert!(containerfile_of(&s).contains("dnf group install"));
    s.redo().unwrap();
    assert!(!containerfile_of(&s).contains("dnf group install"));
}

#[test]
fn a_group_whose_present_members_are_all_locked_is_inert() {
    let mut s = all_locked_group_session();
    let gi = group_info(&s, "Locked Group");
    assert_eq!(gi.render_state, "inert");
    assert_eq!(gi.effective_member_count, 0);
    assert!(!containerfile_of(&s).contains("dnf group install"));
    match s.apply(set_include_group("Locked Group", true)) {
        Err(RefineError::NoopTarget(msg)) => {
            assert_eq!(
                msg,
                "nothing to decide in 'Locked Group': all 2 members are locked"
            )
        }
        other => panic!("expected NoopTarget, got {other:?}"),
    }
    assert!(matches!(
        s.apply(set_include_group("Locked Group", false)),
        Err(RefineError::NoopTarget(_))
    ));
}

// -- Task 7: repo effective members and the member-based no-op rule --------

/// A `Verified` repo "vendor" with two actionable, unlocked members ("a" and
/// "b"), no repo op applied yet. A baseline (even empty) is required so both
/// packages normalize to the Site bucket, defaulting to included (no
/// `leaf_packages` means every Site package defaults to leaf) -- without it
/// both would normalize to Investigate -> excluded at construction and every
/// op below would already be a no-op before the test gets to exercise one.
fn verified_repo_session() -> RefineSession {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "a".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "vendor".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "b".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "vendor".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    RefineSession::new(snap)
}

/// The same `Verified` "vendor" repo, but both declared members are present
/// and locked, so the effective set (present, actionable, not locked) is
/// empty even though the index knows about and accepts the repo.
fn all_members_locked_repo_session() -> RefineSession {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "a".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "vendor".into(),
                disposition: Disposition::Locked {
                    reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                },
                ..Default::default()
            },
            PackageEntry {
                name: "b".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "vendor".into(),
                disposition: Disposition::Locked {
                    reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                },
                ..Default::default()
            },
        ],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    RefineSession::new(snap)
}

/// A `Verified` "vendor" repo with no package attributed to it at all --
/// the index knows the section (and accepts it), but the effective set is
/// empty because nothing installed from it.
fn repo_known_to_index_with_no_packages() -> RefineSession {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    RefineSession::new(snap)
}

/// No `rpm` section at all: `RepoIndex::build` returns an empty index, and
/// any id resolves to `Unknown` provenance.
fn session_with_no_rpm_section() -> RefineSession {
    RefineSession::new(InspectionSnapshot::new())
}

fn set_include_pkg(canonical_id: &str, include: bool) -> RefinementOp {
    let (name, arch) = canonical_id
        .rsplit_once('.')
        .expect("canonical package id has a dot");
    RefinementOp::SetInclude {
        item_id: ItemId::Package {
            name: name.to_string(),
            arch: arch.to_string(),
        },
        include,
        acknowledged: false,
    }
}

fn set_include_repo(section_id: &str, include: bool) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id: ItemId::Repo {
            path: section_id.to_string(),
        },
        include,
        acknowledged: false,
    }
}

/// Canonical `name.arch` ids of every currently-included package in the
/// view -- the install list an exported Containerfile would carry.
fn install_list(s: &RefineSession) -> Vec<String> {
    s.view()
        .packages
        .iter()
        .filter(|p| p.entry.disposition.is_included())
        .map(|p| format!("{}.{}", p.entry.name, p.entry.arch))
        .collect()
}

/// Whether the projected snapshot's repo file ending in `basename` is
/// included -- the export carries it.
fn export_carries_repo_file(s: &RefineSession, basename: &str) -> bool {
    s.snapshot_projected()
        .rpm
        .as_ref()
        .map(|r| {
            r.repo_files
                .iter()
                .any(|rf| rf.path.ends_with(basename) && rf.disposition.is_included())
        })
        .unwrap_or(false)
}

#[test]
fn a_carried_repo_refuses_an_include_whatever_its_packages() {
    // The switch of a carried repo reads on, so it offers no include; one
    // posted to the API directly gets the same answer and names nothing.
    let mut s = verified_repo_session();
    s.apply(set_include_pkg("b.x86_64", false)).unwrap();
    let before = s.timeline_len();
    assert!(matches!(
        s.apply(set_include_repo("vendor", true)),
        Err(RefineError::NoopTarget(m)) if m.contains("already kept")
    ));
    assert_eq!(s.timeline_len(), before);
    assert_eq!(install_list(&s), ["a.x86_64"]);

    // Off and on: what the operator had before, `b` still excluded.
    s.apply(set_include_repo("vendor", false)).unwrap();
    assert!(install_list(&s).is_empty());
    s.apply(set_include_repo("vendor", true)).unwrap();
    assert_eq!(install_list(&s), ["a.x86_64"]);
}

#[test]
fn history_and_members_disagree_in_both_directions() {
    // § 5.3 of the repo ownership spec: the decision is read apart from
    // the members, and an op that moves the decision is accepted. State
    // (a): kept, both members individually excluded. Excluding moves the
    // decision and drops vendor.repo; including then moves it back and
    // restores the members as the exclude found them, excluded by the
    // operator (§ 9.1 of the convergence spec, decision 56).
    let mut a = verified_repo_session();
    a.apply(set_include_pkg("a.x86_64", false)).unwrap();
    a.apply(set_include_pkg("b.x86_64", false)).unwrap();
    let n = a.timeline_len();
    a.apply(set_include_repo("vendor", false)).unwrap();
    assert_eq!(a.timeline_len(), n + 1);
    assert!(!a.repo_state("vendor").kept);
    assert!(!export_carries_repo_file(&a, "vendor.repo"));
    a.apply(set_include_repo("vendor", true)).unwrap();
    assert_eq!(install_list(&a).len(), 0);
    assert!(export_carries_repo_file(&a, "vendor.repo"));
    a.undo().unwrap();
    assert!(!export_carries_repo_file(&a, "vendor.repo"));
    a.redo().unwrap();
    assert!(export_carries_repo_file(&a, "vendor.repo"));

    // State (b): excluded, both members individually included. Including
    // moves the decision and brings the file back.
    let mut b = verified_repo_session();
    b.apply(set_include_repo("vendor", false)).unwrap();
    b.apply(set_include_pkg("a.x86_64", true)).unwrap();
    b.apply(set_include_pkg("b.x86_64", true)).unwrap();
    b.apply(set_include_repo("vendor", true)).unwrap();
    assert!(export_carries_repo_file(&b, "vendor.repo"));
    // Kept and carried: nothing left to include.
    assert!(matches!(
        b.apply(set_include_repo("vendor", true)),
        Err(RefineError::NoopTarget(m)) if m.contains("already kept")
    ));
    b.apply(set_include_repo("vendor", false)).unwrap();
    assert_eq!(install_list(&b).len(), 0);
    assert!(!export_carries_repo_file(&b, "vendor.repo"));
    // Excluded, no member included, nothing more to drop.
    assert!(matches!(
        b.apply(set_include_repo("vendor", false)),
        Err(RefineError::NoopTarget(m)) if m.contains("already excluded")
    ));
}

#[test]
fn a_repo_with_no_effective_member_still_decides_its_file() {
    // Position 26 of the refine-ui-fixup spec, reopened by the repo
    // ownership spec (Mark Russell, 2026-11-21): a repo whose members are
    // all locked, or that has none, can still be switched off, which drops
    // its file, and on again.
    for mut s in [
        all_members_locked_repo_session(),
        repo_known_to_index_with_no_packages(),
    ] {
        assert!(matches!(
            s.apply(set_include_repo("vendor", true)),
            Err(RefineError::NoopTarget(m)) if m == "repo 'vendor' is already kept, with its \
                files and keys carried"
        ));
        s.apply(set_include_repo("vendor", false)).unwrap();
        assert!(!export_carries_repo_file(&s, "vendor.repo"));
        s.apply(set_include_repo("vendor", true)).unwrap();
        assert!(export_carries_repo_file(&s, "vendor.repo"));
        assert_eq!(install_list(&s).len(), 0, "locked members stay excluded");
        assert_eq!(s.timeline_len(), 2);
    }
}

#[test]
fn a_repo_op_with_no_rpm_section_has_nothing_to_decide() {
    // An empty index: the id owns nothing and has no member, so its
    // control is none and both directions are refused.
    let mut s = session_with_no_rpm_section();
    for include in [true, false] {
        match s.apply(set_include_repo("vendor", include)) {
            Err(RefineError::NoopTarget(m)) => assert_eq!(
                m,
                "nothing to decide in 'vendor': no effective member and no file or key the \
                 export can carry"
            ),
            other => panic!("expected NoopTarget, got {other:?}"),
        }
    }
    assert_eq!(s.timeline_len(), 0);
}

/// § 3.3's demotion has to run inside `project_snapshot`, not only in the
/// renderer: the refine view keys the RPM upload control off
/// `repoless_annotation`, so a package whose serving repo the operator
/// just dropped has to grow one. A test of the predicate alone would
/// still pass with the call site deleted.
#[test]
fn excluding_the_serving_repo_annotates_the_package_in_the_projection() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "vendor-release".into(),
                arch: "noarch".into(),
                state: PackageState::Added,
                source_repo: "@commandline".into(),
                disposition: Disposition::included(),
                repo_enabling_from: vec![inspectah_core::types::repo::RepoId::new("bootstrap")],
                ..Default::default()
            },
            // § 3.2 refuses a repo toggle with no effective member, and a
            // package the section merely *serves* is attributed to
            // `@commandline`, not to it. The section needs a member of its
            // own before the operator can drop it at all.
            PackageEntry {
                name: "bootstrap-tool".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "bootstrap".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/bootstrap.repo".into(),
            content: "[bootstrap]\nbaseurl=https://example.invalid/bootstrap\nenabled=1\n".into(),
            is_default_repo: false,
            disposition: Disposition::included(),
            aggregate: None,
            gpgkey_references: Default::default(),
            shipped_by_base: None,
            verified_base_owner: None,
            redaction_changed: Default::default(),
            rejected: None,
            variant_selection: Default::default(),
        }],
        ..Default::default()
    });

    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "vendor-release".into(),
                arch: "noarch".into(),
            },
            include: true,
            acknowledged: false,
        })
        .expect("the package is includable");

    let annotation_of = |s: &RefineSession| {
        s.snapshot_projected()
            .rpm
            .expect("the projection keeps the rpm section")
            .packages_added
            .iter()
            .find(|p| p.name == "vendor-release")
            .expect("the projection keeps the package")
            .repoless_annotation
            .clone()
    };

    assert_eq!(
        annotation_of(&session),
        "",
        "the carried case must be clean, or the assertion below is free"
    );

    session
        .apply(set_include_repo("bootstrap", false))
        .expect("the section is toggleable");

    assert_eq!(
        annotation_of(&session),
        "No repo source: the repo that served vendor-release (bootstrap) \
         is not carried by this export",
    );
}

// ── A shadowed config file is not a second decision ──────────────────
//
// A config file that is also a `units.drop_ins` entry reaches the
// image only through its Service Drop-ins row. The file's own row is
// inventory, so both directions of a toggle on it are refused and
// neither extends the timeline.

const SHADOWED_DROP_IN: &str = "/etc/systemd/system/httpd.service.d/limits.conf";

fn shadowed_drop_in_snapshot() -> InspectionSnapshot {
    use inspectah_core::types::units::{SystemdDropIn, UnitSection};

    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.units = Some(UnitSection {
        drop_ins: vec![SystemdDropIn {
            unit: "httpd.service".into(),
            path: SHADOWED_DROP_IN.into(),
            content: "[Service]\nLimitNOFILE=65536\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: SHADOWED_DROP_IN.into(),
            kind: ConfigFileKind::Unowned,
            content: "[Service]\nLimitNOFILE=65536\n".into(),
            disposition: Disposition::informational(),
            // The pair `finalize_cross_inspector` actually writes. The
            // refusal's predicate is `is_inventory()` alone, but a
            // fixture that cannot occur is a worse guard than one that
            // can.
            shadowed_by: Some(inspectah_core::types::config::ConfigShadow::Units),
            ..Default::default()
        }],
    });
    snap
}

#[test]
fn toggling_a_shadowed_config_file_is_refused_in_both_directions() {
    let mut session = RefineSession::new(shadowed_drop_in_snapshot());
    let before = session.timeline_len();

    for include in [true, false] {
        let result = session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: SHADOWED_DROP_IN.into(),
            },
            include,
            acknowledged: false,
        });
        assert!(
            matches!(result, Err(RefineError::InventoryNotToggleable(_))),
            "SetInclude(Config, {include}) on a shadowed file must be refused, got {result:?}"
        );
        assert_eq!(
            session.timeline_len(),
            before,
            "a refused op must not extend the timeline"
        );
    }
}

// ── A full shadow is its own row, not a state change ─────────────────
//
// An enabled, preset-matched service whose unit file the administrator
// replaced has no state divergence. The shadow reaches the export through
// its drop-in row alone; nothing invents a state change for the unit. The
// fixture also holds one real state change, `httpd.service` enabled against
// a `disable` preset, as the positive control.

const SHADOWED_UNIT: &str = "sshd.service";
const FULL_SHADOW_PATH: &str = "/etc/systemd/system/sshd.service";
const CHANGED_UNIT: &str = "httpd.service";

fn full_shadow_snapshot() -> InspectionSnapshot {
    use inspectah_core::types::ShadowType;
    use inspectah_core::types::units::{
        PresetDefault, SystemdDropIn, UnitInventoryEntry, UnitName, UnitSection, UnitState,
        UnitStateChange,
    };

    let name = |unit: &str| UnitName::try_from(unit.to_string()).unwrap();

    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(
                test_carried_unit(name(CHANGED_UNIT), Some("httpd".into())),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap(),
        ],
        inventory: vec![
            UnitInventoryEntry {
                unit: name(CHANGED_UNIT),
                state: UnitState::Enabled,
                preset: Some(PresetDefault::Disable),
            },
            UnitInventoryEntry {
                unit: name(SHADOWED_UNIT),
                state: UnitState::Enabled,
                preset: Some(PresetDefault::Enable),
            },
        ],
        drop_ins: vec![SystemdDropIn {
            unit: SHADOWED_UNIT.into(),
            path: FULL_SHADOW_PATH.into(),
            content:
                "[Unit]\nDescription=sshd, replaced\n\n[Service]\nExecStart=/usr/sbin/sshd -D\n"
                    .into(),
            disposition: Disposition::included(),
            shadow_type: Some(ShadowType::FullShadow),
            ..Default::default()
        }],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    snap
}

/// Whether the export's staged tree holds the full shadow's file.
fn full_shadow_is_staged(session: &RefineSession) -> bool {
    let out = tempfile::tempdir().unwrap();
    inspectah_pipeline::render::configtree::write_config_tree(
        &session.snapshot_projected(),
        out.path(),
        &VerifiedUploads::new(),
    )
    .unwrap();
    out.path()
        .join("drop-ins")
        .join(FULL_SHADOW_PATH.trim_start_matches('/'))
        .is_file()
}

#[test]
fn a_full_shadow_gets_no_synthetic_state_change_and_toggles_alone() {
    use inspectah_core::types::ShadowType;

    let mut session = RefineSession::new(full_shadow_snapshot());

    // Presence first: the shadow is a drop-in row carrying its shadow type,
    // and the shadow count is read from the drop-in rows.
    let decisions = session.decisions();
    let shadows: Vec<_> = decisions
        .unit_dropins
        .iter()
        .filter(|d| d.entry.shadow_type == Some(ShadowType::FullShadow))
        .collect();
    assert_eq!(shadows.len(), 1, "the full shadow must be one drop-in row");
    assert_eq!(shadows[0].entry.unit, SHADOWED_UNIT);
    assert_eq!(shadows[0].entry.path, FULL_SHADOW_PATH);
    assert_eq!(
        serde_json::to_value(&shadows[0].entry.shadow_type).unwrap(),
        "full_shadow"
    );

    // Then absence: the state rows are filled (the real change is there)
    // and hold no row for the shadowed unit, in the session and in the
    // projected snapshot.
    let session_rows: Vec<&str> = decisions
        .unit_states
        .iter()
        .map(|s| s.unit.as_str())
        .collect();
    assert_eq!(
        session_rows,
        [CHANGED_UNIT],
        "the session's state rows hold the real change and nothing invented"
    );
    let projected = session.snapshot_projected().units.unwrap();
    let projected_rows: Vec<&str> = projected
        .state_changes
        .iter()
        .map(|s| s.unit().name().as_str())
        .collect();
    assert_eq!(
        projected_rows,
        [CHANGED_UNIT],
        "the projected state changes hold the real change and nothing invented"
    );

    // The drop-in toggles alone: staged, then gone, then back.
    assert!(full_shadow_is_staged(&session), "the shadow starts staged");
    let toggle = |include| RefinementOp::SetInclude {
        item_id: ItemId::DropIn {
            path: FULL_SHADOW_PATH.into(),
        },
        include,
        acknowledged: false,
    };
    session.apply(toggle(false)).unwrap();
    assert!(
        !full_shadow_is_staged(&session),
        "SetInclude(false) on the drop-in removes the staged file"
    );
    session.apply(toggle(true)).unwrap();
    assert!(
        full_shadow_is_staged(&session),
        "SetInclude(true) on the drop-in restores the staged file"
    );
}

/// The `RUN systemctl ...` instruction lines of a Containerfile, each joined
/// with its backslash continuation lines into one string.
fn systemctl_instructions(containerfile: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in containerfile.lines() {
        if let Some(instr) = current.as_mut() {
            instr.push(' ');
            instr.push_str(line.trim().trim_end_matches('\\').trim());
            if !line.trim_end().ends_with('\\') {
                out.push(current.take().unwrap());
            }
        } else if line.starts_with("RUN systemctl ") {
            let instr = line.trim_end_matches('\\').trim().to_string();
            if line.trim_end().ends_with('\\') {
                current = Some(instr);
            } else {
                out.push(instr);
            }
        }
    }
    out.extend(current);
    out
}

/// A unit at its preset whose only change is a full shadow gets its shadow
/// file copied and no `systemctl` line; a real state change in the same
/// render keeps its line.
#[test]
fn a_full_shadow_at_its_preset_is_copied_with_no_systemctl_line() {
    let session = RefineSession::new(full_shadow_snapshot());
    let containerfile = &session.view().containerfile_preview;
    let systemctl = systemctl_instructions(containerfile);

    // Positive control: the real state change renders its enable line.
    assert!(
        systemctl
            .iter()
            .any(|i| i.starts_with("RUN systemctl enable") && i.contains(CHANGED_UNIT)),
        "the real state change must render `systemctl enable {CHANGED_UNIT}`, got:\n{containerfile}"
    );

    // The shadow file is still copied.
    assert!(
        containerfile.contains("COPY drop-ins/etc/systemd/system/ /etc/systemd/system/"),
        "the full shadow must still be copied, got:\n{containerfile}"
    );

    // And no systemctl line names the shadowed unit.
    assert!(
        !systemctl.iter().any(|i| i.contains(SHADOWED_UNIT)),
        "no systemctl line may name {SHADOWED_UNIT}, got: {systemctl:?}"
    );
}

/// The reversed condition of the test above, for the same unit and through
/// the same route: given a real state change (enabled where its preset says
/// disable), the shadowed unit keeps its `systemctl enable` line beside the
/// copied shadow. At its preset, as `full_shadow_snapshot()` has it, the
/// same unit gets none.
///
/// The row is recorded `Shadowed`, as the collector records a unit with a
/// full copy under `/etc`: the unit plan carries its enable only while the
/// export stages that copy (§ 10.2 rule 5).
#[test]
fn a_full_shadow_with_a_real_state_change_keeps_its_systemctl_line() {
    use inspectah_core::types::units::{
        CarriedUnit, PresetDefault, UnitFragment, UnitName, UnitState, UnitStateChange, UnitSubject,
    };

    let mut snap = full_shadow_snapshot();
    let units = snap.units.as_mut().unwrap();
    let name = UnitName::try_from(SHADOWED_UNIT.to_string()).unwrap();
    let shadowed = UnitFragment::Shadowed {
        file: name.clone(),
        owning_package: Some("openssh-server".into()),
    };
    units.state_changes.push(
        UnitStateChange::new(
            CarriedUnit::try_from(UnitSubject::new(name, shadowed).expect("file is the unit"))
                .expect("a shadowed service is carried"),
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )
        .unwrap(),
    );
    units
        .inventory
        .iter_mut()
        .find(|e| e.unit.as_str() == SHADOWED_UNIT)
        .expect("the fixture inventories the shadowed unit")
        .preset = Some(PresetDefault::Disable);

    let diverging = RefineSession::new(snap);
    let containerfile = &diverging.view().containerfile_preview;
    let systemctl = systemctl_instructions(containerfile);
    assert!(
        systemctl
            .iter()
            .any(|i| i.starts_with("RUN systemctl enable") && i.contains(SHADOWED_UNIT)),
        "a diverging shadowed unit must render `systemctl enable {SHADOWED_UNIT}`, got:\n{containerfile}"
    );
    assert!(
        containerfile.contains("COPY drop-ins/etc/systemd/system/ /etc/systemd/system/"),
        "the full shadow must still be copied, got:\n{containerfile}"
    );

    let at_preset = RefineSession::new(full_shadow_snapshot());
    let systemctl = systemctl_instructions(&at_preset.view().containerfile_preview);
    assert!(
        !systemctl.iter().any(|i| i.contains(SHADOWED_UNIT)),
        "at its preset, no systemctl line may name {SHADOWED_UNIT}, got: {systemctl:?}"
    );
}

/// The retired synthesis gave a `systemctl` line to an enabled or disabled
/// unit with a full shadow and no known preset (`preset: None`) too, not
/// only to one at its preset. That line is gone as well: the shadow is
/// copied and no `systemctl` line names the unit, in either state.
#[test]
fn a_full_shadow_with_no_known_preset_gets_no_systemctl_line() {
    use inspectah_core::types::units::UnitState;

    for state in [UnitState::Enabled, UnitState::Disabled] {
        let mut snap = full_shadow_snapshot();
        let entry = snap
            .units
            .as_mut()
            .unwrap()
            .inventory
            .iter_mut()
            .find(|e| e.unit.as_str() == SHADOWED_UNIT)
            .expect("the fixture inventories the shadowed unit");
        entry.state = state;
        entry.preset = None;

        let session = RefineSession::new(snap);
        let containerfile = &session.view().containerfile_preview;
        let systemctl = systemctl_instructions(containerfile);

        // Positive control: the real state change renders its enable line.
        assert!(
            systemctl
                .iter()
                .any(|i| i.starts_with("RUN systemctl enable") && i.contains(CHANGED_UNIT)),
            "{state}: the real state change must render, got:\n{containerfile}"
        );
        assert!(
            containerfile.contains("COPY drop-ins/etc/systemd/system/ /etc/systemd/system/"),
            "{state}: the full shadow must still be copied, got:\n{containerfile}"
        );
        assert!(
            !systemctl.iter().any(|i| i.contains(SHADOWED_UNIT)),
            "{state}: no systemctl line may name {SHADOWED_UNIT}, got: {systemctl:?}"
        );
    }
}

// ── The units view fields and operation ──────────────────────────────

/// The decision view names its unit rows `unit_states` and `unit_dropins`;
/// the old `service_*` keys are gone.
#[test]
fn the_decision_view_serializes_unit_keys_and_no_service_keys() {
    let session = RefineSession::new(full_shadow_snapshot());
    let view = serde_json::to_value(session.decisions()).unwrap();

    // Presence first: the new keys carry the fixture's rows.
    let states = view["unit_states"]
        .as_array()
        .expect("the view must carry `unit_states` as an array");
    assert_eq!(states.len(), 1, "one state row, got {states:?}");
    assert_eq!(states[0]["unit"], CHANGED_UNIT);
    let dropins = view["unit_dropins"]
        .as_array()
        .expect("the view must carry `unit_dropins` as an array");
    assert_eq!(dropins.len(), 1, "one drop-in row, got {dropins:?}");
    assert_eq!(dropins[0]["entry"]["path"], FULL_SHADOW_PATH);
    assert_eq!(dropins[0]["entry"]["shadow_type"], "full_shadow");

    // Then absence: neither old key is serialized.
    for old in ["service_states", "service_dropins"] {
        assert!(
            view.get(old).is_none(),
            "the view must not carry the old key `{old}`"
        );
    }
}

const CASCADE_UNIT: &str = "httpd.service";
const CASCADE_DROP_IN: &str = "/etc/systemd/system/httpd.service.d/override.conf";
const CASCADE_FULL_SHADOW: &str = "/etc/systemd/system/httpd.service";
const OTHER_UNIT: &str = "chronyd.service";
const OTHER_DROP_IN: &str = "/etc/systemd/system/chronyd.service.d/override.conf";
const DROP_IN_ONLY_UNIT: &str = "sshd.service";
const DROP_IN_ONLY_PATH: &str = "/etc/systemd/system/sshd.service.d/override.conf";

/// One unit with a state change, an ordinary drop-in and a full shadow;
/// a second unit with a state change and a drop-in, as the control; and a
/// unit with a drop-in and no state change.
fn cascade_snapshot() -> InspectionSnapshot {
    use inspectah_core::types::ShadowType;
    use inspectah_core::types::units::{
        PresetDefault, SystemdDropIn, UnitName, UnitSection, UnitState, UnitStateChange,
    };

    let change = |unit: &str| {
        UnitStateChange::new(
            test_carried_unit(UnitName::try_from(unit.to_string()).unwrap(), None),
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )
        .unwrap()
    };
    let drop_in = |unit: &str, path: &str| SystemdDropIn {
        unit: unit.into(),
        path: path.into(),
        content: "[Service]\nNice=5\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };

    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.units = Some(UnitSection {
        state_changes: vec![change(CASCADE_UNIT), change(OTHER_UNIT)],
        inventory: vec![],
        drop_ins: vec![
            drop_in(CASCADE_UNIT, CASCADE_DROP_IN),
            SystemdDropIn {
                shadow_type: Some(ShadowType::FullShadow),
                ..drop_in(CASCADE_UNIT, CASCADE_FULL_SHADOW)
            },
            drop_in(OTHER_UNIT, OTHER_DROP_IN),
            drop_in(DROP_IN_ONLY_UNIT, DROP_IN_ONLY_PATH),
        ],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    snap
}

/// A `SetInclude` on a unit row, in the wire form the web client sends.
fn unit_op(unit: &str, include: bool) -> RefinementOp {
    serde_json::from_value(serde_json::json!({
        "op": "SetInclude",
        "target": {
            "item_id": {"kind": "Unit", "key": {"unit": unit}},
            "include": include,
        },
    }))
    .expect("a `Unit` SetInclude op must deserialize")
}

/// Each row's key and whether it is included.
type Inclusion = Vec<(String, bool)>;

/// Whether the projected snapshot includes each state row and each drop-in.
fn unit_inclusion(session: &RefineSession) -> (Inclusion, Inclusion) {
    let units = session.snapshot_projected().units.unwrap();
    let states = units
        .state_changes
        .iter()
        .map(|s| {
            (
                s.unit().name().as_str().to_string(),
                s.disposition.is_included(),
            )
        })
        .collect();
    let dropins = units
        .drop_ins
        .iter()
        .map(|d| (d.path.clone(), d.disposition.is_included()))
        .collect();
    (states, dropins)
}

/// Toggling a unit row cascades to every drop-in of that unit, the full
/// shadow included, and to nothing else.
#[test]
fn toggling_a_unit_cascades_to_every_drop_in_of_that_unit() {
    let mut session = RefineSession::new(cascade_snapshot());

    let all_in = (
        vec![
            (CASCADE_UNIT.to_string(), true),
            (OTHER_UNIT.to_string(), true),
        ],
        vec![
            (CASCADE_DROP_IN.to_string(), true),
            (CASCADE_FULL_SHADOW.to_string(), true),
            (OTHER_DROP_IN.to_string(), true),
            (DROP_IN_ONLY_PATH.to_string(), true),
        ],
    );
    assert_eq!(
        unit_inclusion(&session),
        all_in,
        "everything starts included"
    );

    session.apply(unit_op(CASCADE_UNIT, false)).unwrap();
    assert_eq!(
        unit_inclusion(&session),
        (
            vec![
                (CASCADE_UNIT.to_string(), false),
                (OTHER_UNIT.to_string(), true)
            ],
            vec![
                (CASCADE_DROP_IN.to_string(), false),
                (CASCADE_FULL_SHADOW.to_string(), false),
                (OTHER_DROP_IN.to_string(), true),
                (DROP_IN_ONLY_PATH.to_string(), true),
            ],
        ),
        "excluding {CASCADE_UNIT} excludes its row and both its drop-ins, the full shadow \
         included, and leaves the other units alone"
    );

    session.apply(unit_op(CASCADE_UNIT, true)).unwrap();
    assert_eq!(
        unit_inclusion(&session),
        all_in,
        "including {CASCADE_UNIT} again restores its row and both its drop-ins"
    );
}

/// A unit decision is a pending change, listed under the units section,
/// and a return to the unit's default is not.
#[test]
fn a_unit_decision_is_a_pending_change() {
    use inspectah_core::types::units::UnitName;
    use inspectah_refine::types::SectionKind;

    let mut session = RefineSession::new(cascade_snapshot());
    session.apply(unit_op(CASCADE_UNIT, false)).unwrap();
    assert!(session.is_dirty());
    let changes = session.pending_changes();
    let units = changes
        .section(SectionKind::Service)
        .expect("a units section");
    assert_eq!(
        units.excluded,
        vec![ItemId::Unit {
            unit: UnitName::try_from(CASCADE_UNIT.to_string()).unwrap()
        }]
    );
    assert!(units.included.is_empty());

    session.apply(unit_op(CASCADE_UNIT, true)).unwrap();
    assert!(!session.is_dirty(), "back to the default");
    assert!(
        session
            .pending_changes()
            .section(SectionKind::Service)
            .is_none()
    );
}

/// The membership check stays: a unit with a drop-in and no state change
/// has no unit row, so an op naming it is refused with the unit's name.
#[test]
fn a_unit_op_for_a_unit_with_no_state_row_is_refused() {
    let mut session = RefineSession::new(cascade_snapshot());

    // Positive control: a unit with a state row is accepted.
    session.apply(unit_op(CASCADE_UNIT, false)).unwrap();
    let before = session.timeline_len();

    let result = session.apply(unit_op(DROP_IN_ONLY_UNIT, false));
    match result {
        Err(RefineError::UnknownTarget(target)) => assert_eq!(target, DROP_IN_ONLY_UNIT),
        other => panic!("expected UnknownTarget({DROP_IN_ONLY_UNIT}), got {other:?}"),
    }
    assert_eq!(
        session.timeline_len(),
        before,
        "a refused op must not extend the timeline"
    );
    let (_, dropins) = unit_inclusion(&session);
    assert!(
        dropins.contains(&(DROP_IN_ONLY_PATH.to_string(), true)),
        "a refused op must not cascade, got {dropins:?}"
    );
}

/// A viewed id in the unit section uses the section id `units`; the old
/// `services` id is refused, and the refusal names it.
#[test]
fn mark_viewed_takes_the_units_section_and_refuses_services() {
    let mut session = RefineSession::new(test_snapshot());

    // Accepted first.
    session
        .mark_viewed("units:sshd.service")
        .expect("`units` must be a valid viewed section");
    assert!(session.is_viewed("units:sshd.service"));

    // Then refused, by name.
    match session.mark_viewed("services:sshd.service") {
        Err(RefineError::BadRequest(msg)) => assert!(
            msg.contains("'services'"),
            "the refusal must name the refused section, got: {msg}"
        ),
        other => panic!("`services` must be refused as a BadRequest, got {other:?}"),
    }
    assert!(!session.is_viewed("services:sshd.service"));
}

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

// ---------------------------------------------------------------------------
// § 11.1: unit rows carry the plan's reasons, offered files the stager's.
// Hand-built snapshots stand for imported ones: their rows hold no fact
// unless a test sets one.
// ---------------------------------------------------------------------------

mod unit_rows {
    use inspectah_core::baseline::{BasePath, BaselineData};
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::advisory::CarryAdvisory;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
    use inspectah_core::types::declined::{
        AlsoSwitch, DeclinedAction, DeclinedReason, DeclinedWarning, ExcludeFile, IncludeFile,
    };
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::units::{
        AdvisoryUnit, CarriedUnit, MountUnitFinding, SystemdDropIn, UnitAction, UnitFragment,
        UnitName, UnitSection, UnitState, UnitStateChange, UnitSubject,
    };
    use inspectah_refine::projection::{
        DeclinedRenders, DeclinedView, FragmentView, UnitStateView, WithheldView,
    };
    use inspectah_refine::session::RefineSession;
    use inspectah_refine::types::{ItemId, RefinementOp};

    fn name(unit: &str) -> UnitName {
        unit.to_owned().try_into().expect("a unit name")
    }

    /// A state change for `unit` recorded from `fragment`, included, with
    /// no fact set.
    fn change(unit: &str, fragment: UnitFragment, state: UnitState) -> UnitStateChange {
        let subject = UnitSubject::new(name(unit), fragment).expect("a subject");
        let carried = CarriedUnit::try_from(subject).expect("a carried unit");
        UnitStateChange::new(carried, state, None).expect("a state change")
    }

    fn vendor(file: &str, owner: Option<&str>) -> UnitFragment {
        UnitFragment::Vendor {
            file: name(file),
            owning_package: owner.map(str::to_owned),
        }
    }

    fn config(path: &str, content: &str) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }
    }

    fn snapshot(
        changes: Vec<UnitStateChange>,
        files: Vec<ConfigFileEntry>,
        drop_ins: Vec<SystemdDropIn>,
    ) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files,
        });
        snap.units = Some(UnitSection {
            state_changes: changes,
            drop_ins,
            ..Default::default()
        });
        snap
    }

    fn row<'a>(session: &'a RefineSession, unit: &str) -> &'a UnitStateView {
        session
            .decisions()
            .unit_states
            .iter()
            .find(|r| r.unit.as_str() == unit)
            .unwrap_or_else(|| panic!("no unit row for {unit}"))
    }

    fn fixme(reason: DeclinedReason) -> Option<DeclinedView> {
        Some(DeclinedView {
            renders: DeclinedRenders::Fixme,
            reason,
            warning: None,
            commands: vec![],
        })
    }

    /// § 10.3's text for a protected unit, and for a masked `tmp.mount`.
    fn needed(unit: &str, participle: &str) -> String {
        format!(
            "{unit} is {participle} on the source host. Not carried: the image needs this unit."
        )
    }
    const TMP_MOUNT_TEXT: &str = "tmp.mount is masked on the source host, where /tmp is then a \
         directory on the root filesystem. Not carried: the bootc base image mounts /tmp from \
         this unit, and without it /tmp is read-only.";

    /// T12, last sentence: each refusal is a structured `declined` on its
    /// row, and the row's advisories hold `target_needs_unit` with the
    /// refused action. The preview has the Containerfile's line for it. Control: an `enable` of a protected unit is carried and
    /// its row has neither.
    #[test]
    fn t12_each_refusal_is_a_structured_decline_on_an_imported_row() {
        let session = RefineSession::new(snapshot(
            vec![
                change(
                    "bootc-fetch-apply-updates.timer",
                    vendor("bootc-fetch-apply-updates.timer", None),
                    UnitState::Disabled,
                ),
                change(
                    "ostree-remount.service",
                    vendor("ostree-remount.service", None),
                    UnitState::Masked,
                ),
                change(
                    "tmp.mount",
                    vendor("tmp.mount", Some("systemd")),
                    UnitState::Masked,
                ),
                change(
                    "systemd-remount-fs.service",
                    vendor("systemd-remount-fs.service", None),
                    UnitState::Enabled,
                ),
            ],
            vec![],
            vec![],
        ));
        let preview = &session.view().containerfile_preview;
        for (unit, action, text, reason) in [
            (
                "bootc-fetch-apply-updates.timer",
                UnitAction::Disable,
                needed("bootc-fetch-apply-updates.timer", "disabled"),
                DeclinedReason::UnitNeededByImage {
                    action: DeclinedAction::Disable,
                },
            ),
            (
                "ostree-remount.service",
                UnitAction::Mask,
                needed("ostree-remount.service", "masked"),
                DeclinedReason::UnitNeededByImage {
                    action: DeclinedAction::Mask,
                },
            ),
            (
                "tmp.mount",
                UnitAction::Mask,
                TMP_MOUNT_TEXT.to_owned(),
                DeclinedReason::TmpMountNeeded,
            ),
        ] {
            let r = row(&session, unit);
            assert!(r.disposition.is_decided(), "{unit}");
            assert_eq!(
                r.advisories,
                [CarryAdvisory::TargetNeedsUnit { action }],
                "{unit}"
            );
            assert_eq!(r.declined, fixme(reason), "{unit}");
            assert!(
                preview.contains(&format!("# FIXME: {text}")),
                "{unit}:\n{preview}"
            );
        }
        let control = row(&session, "systemd-remount-fs.service");
        assert_eq!(control.declined, None);
        assert_eq!(control.advisories, []);
        assert!(control.disposition.is_included());
    }

    /// T12's imported zero-length files: a protected unit's mask as a
    /// config entry (its path with an interior `.`) and as a drop-in whose
    /// `unit` names another unit (its path with a doubled separator) is
    /// withheld, and the row that offered it says so; a path with `..` is
    /// refused, and its row says so. Control: a config entry with content
    /// at another unit's path is written, and is not listed.
    #[test]
    fn t12_a_withheld_or_refused_offer_is_shown_on_its_row() {
        const ZERO_LENGTH: &str = "a zero-length file at a unit path is a mask; the export \
             carries a mask only as a systemctl mask command";
        let session = RefineSession::new(snapshot(
            vec![],
            vec![
                config("/etc/systemd/system/./ostree-remount.service", ""),
                config("/etc/systemd/system/../escape.service", "[Unit]\n"),
                config("/etc/systemd/system/written.service", "[Unit]\n"),
            ],
            vec![
                SystemdDropIn {
                    unit: "other.service".into(),
                    path: "/etc/systemd//system/ostree-finalize-staged.service".into(),
                    content: String::new(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                SystemdDropIn {
                    unit: "sshd.service".into(),
                    path: "/etc/systemd/system/sshd.service.d/../x.conf".into(),
                    content: "[Service]\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
        ));
        let decisions = session.decisions();
        let withheld = |why: &str, text: &str| WithheldView::Withheld {
            why: why.into(),
            text: text.into(),
        };
        let traversal = WithheldView::Refused {
            rule: "Traversal".into(),
            text: "path traversal detected".into(),
        };
        let configs: Vec<(&str, &WithheldView)> = decisions
            .config_withheld
            .iter()
            .map(|c| (c.path.as_str(), &c.withheld))
            .collect();
        assert_eq!(
            configs,
            [
                (
                    "/etc/systemd/system/./ostree-remount.service",
                    &withheld("ZeroLengthUnitFile", ZERO_LENGTH)
                ),
                ("/etc/systemd/system/../escape.service", &traversal),
            ]
        );
        let drop_ins: Vec<(&str, Option<&str>, Option<&WithheldView>)> = decisions
            .unit_dropins
            .iter()
            .map(|d| {
                (
                    d.entry.path.as_str(),
                    d.kind.as_deref(),
                    d.withheld.as_ref(),
                )
            })
            .collect();
        assert_eq!(
            drop_ins,
            [
                (
                    "/etc/systemd//system/ostree-finalize-staged.service",
                    Some("service"),
                    Some(&withheld("ZeroLengthUnitFile", ZERO_LENGTH))
                ),
                (
                    "/etc/systemd/system/sshd.service.d/../x.conf",
                    Some("service"),
                    Some(&traversal)
                ),
            ]
        );
        assert!(
            session
                .view()
                .containerfile_preview
                .contains("ostree-remount.service"),
            "the preview names the withheld file"
        );
    }

    /// The plan declines a row for its own rule: the view reports the
    /// plan's reason on `declined`, and the row has no advisory, since no
    /// fact of the row gives one.
    #[test]
    fn declined_is_the_plans_reason() {
        let masked = change(
            "kdump.service",
            vendor("kdump.service", None),
            UnitState::Masked,
        );
        let session = RefineSession::new(snapshot(
            vec![masked],
            vec![config("/etc/systemd/system/kdump.service", "[Service]\n")],
            vec![],
        ));
        let r = row(&session, "kdump.service");
        assert!(r.disposition.is_decided());
        assert_eq!(r.advisories, []);
        assert_eq!(
            r.declined,
            Some(DeclinedView {
                renders: DeclinedRenders::Omitted,
                reason: DeclinedReason::MaskBlockedByFile {
                    path: "/etc/systemd/system/kdump.service".into(),
                    exclude: ExcludeFile::UnderConfigurationFiles,
                },
                warning: None,
                commands: vec![],
            })
        );
    }

    /// § 10.4: a runtime updater is an ordinary row, excluded with its
    /// reason on the disposition and no advisory, and has no `declined`:
    /// the plan did not decline it. Control
    /// on the same snapshot: a protected unit's disable is declined.
    #[test]
    fn a_runtime_updater_row_is_excluded_and_not_declined() {
        let mut updater = change(
            "dnf-automatic.timer",
            vendor("dnf-automatic.timer", None),
            UnitState::Enabled,
        );
        updater.disposition = inspectah_core::defaults::rules::decide_unit(
            &inspectah_core::defaults::rules::UnitFacts::of(&updater),
        );
        let session = RefineSession::new(snapshot(
            vec![
                updater,
                change(
                    "bootc-fetch-apply-updates.timer",
                    vendor("bootc-fetch-apply-updates.timer", None),
                    UnitState::Disabled,
                ),
            ],
            vec![],
            vec![],
        ));
        let r = row(&session, "dnf-automatic.timer");
        assert!(!r.disposition.is_included());
        assert!(r.disposition.is_decided());
        assert_eq!(r.advisories, []);
        assert_eq!(r.declined, None);
        assert!(
            row(&session, "bootc-fetch-apply-updates.timer")
                .declined
                .is_some()
        );
    }

    /// A quadlet unit under a directory the base holds as a link is
    /// withheld (containerfile simplification spec § 7.5), and the
    /// projection says so for its row, as the Containerfile's FIXME does.
    /// Excluding the row through `RefineSession` lists nothing.
    #[test]
    fn a_quadlet_under_a_base_link_is_shown_withheld_on_its_row() {
        const UNIT: &str = "/etc/containers/systemd/app.container";
        let mut snap = InspectionSnapshot::new();
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: UNIT.into(),
                name: "app.container".into(),
                content: "[Container]\nImage=registry.example.com/app:1\n".into(),
                image: "registry.example.com/app:1".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.baseline = BaselineData {
            image_digest: "sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870"
                .into(),
            packages: Default::default(),
            extracted_at: "2026-12-05T00:00:00Z".into(),
            release: OsRelease {
                id: "rhel".into(),
                version_id: "10.2".into(),
                ..Default::default()
            },
            accounts: Default::default(),
            paths: [(
                Destination::new("/etc/containers/systemd").expect("a path"),
                BasePath::DirectoryLink {
                    target: "/usr/share/containers/systemd".into(),
                },
            )]
            .into_iter()
            .collect(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap.target_image = inspectah_core::test_support::target_for(&snap.baseline.release);
        let mut session = RefineSession::new(snap);
        let listed: Vec<(String, WithheldView)> = session
            .decisions()
            .quadlet_withheld
            .iter()
            .map(|q| (q.path.clone(), q.withheld.clone()))
            .collect();
        assert_eq!(
            listed,
            [(
                UNIT.to_owned(),
                WithheldView::Withheld {
                    why: "UnderBaseLink".into(),
                    text: "/etc/containers/systemd is a symbolic link to \
                           /usr/share/containers/systemd in the base image, and a COPY into it \
                           would replace the link; the file is in the build context under \
                           base-links/ and is not copied"
                        .into(),
                }
            )]
        );

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Quadlet { path: UNIT.into() },
                include: false,
                acknowledged: false,
            })
            .expect("the quadlet row toggles");
        assert!(session.decisions().quadlet_withheld.is_empty());
    }

    /// T15's pair of config entries, a file and a file under it, are both
    /// withheld as a conflict, and each config row says so. Excluding one
    /// through `RefineSession` stages the other, and neither is listed.
    #[test]
    fn a_withheld_conflict_is_shown_on_each_config_row() {
        const UNIT: &str = "/etc/systemd/system/worker.service";
        const CHILD: &str = "/etc/systemd/system/worker.service/extra.conf";
        let mut session = RefineSession::new(snapshot(
            vec![],
            vec![config(CHILD, "[Service]\n"), config(UNIT, "[Unit]\n")],
            vec![],
        ));
        let listed: Vec<(String, WithheldView)> = session
            .decisions()
            .config_withheld
            .iter()
            .map(|c| (c.path.clone(), c.withheld.clone()))
            .collect();
        let conflict = |other: &str| WithheldView::Withheld {
            why: "Conflict".into(),
            text: format!(
                "{other} is also staged, and one of the two paths is a directory of the other; \
                 exclude one of the two"
            ),
        };
        assert_eq!(
            listed,
            [
                (CHILD.to_owned(), conflict(UNIT)),
                (UNIT.to_owned(), conflict(CHILD))
            ]
        );

        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config { path: CHILD.into() },
                include: false,
                acknowledged: false,
            })
            .expect("the config row toggles");
        assert!(session.decisions().config_withheld.is_empty());
        assert!(
            session
                .view()
                .containerfile_preview
                .contains("COPY config/etc/ /etc/"),
            "{}",
            session.view().containerfile_preview
        );
    }

    /// The derived fields: `kind`, `instance_of` from the name (the rows
    /// built by hand), and `fragment` with `unit_file_path` for each
    /// fragment.
    #[test]
    fn a_unit_row_derives_kind_instance_and_fragment() {
        let session = RefineSession::new(snapshot(
            vec![
                change(
                    "getty@tty2.service",
                    vendor("getty@.service", Some("systemd")),
                    UnitState::Enabled,
                ),
                change(
                    "sshd.socket",
                    vendor("sshd.socket", Some("openssh-server")),
                    UnitState::Enabled,
                ),
                change(
                    "local.service",
                    UnitFragment::Local {
                        file: name("local.service"),
                    },
                    UnitState::Enabled,
                ),
                change(
                    "shadow.service",
                    UnitFragment::Shadowed {
                        file: name("shadow.service"),
                        owning_package: Some("pkg".into()),
                    },
                    UnitState::Enabled,
                ),
                change("ghost.service", UnitFragment::Absent, UnitState::Masked),
                change(
                    "var-lib-pkg.mount",
                    vendor("var-lib-pkg.mount", Some("pkgmount")),
                    UnitState::Enabled,
                ),
            ],
            vec![],
            vec![],
        ));
        // Unit, kind, instance_of, fragment, unit_file_path, owning_package.
        type Derived<'a> = (
            &'a str,
            &'a str,
            Option<&'a str>,
            FragmentView,
            Option<&'a str>,
            Option<&'a str>,
        );
        let derived: Vec<Derived<'_>> = session
            .decisions()
            .unit_states
            .iter()
            .map(|r| {
                (
                    r.unit.as_str(),
                    r.kind.as_str(),
                    r.instance_of.as_ref().map(UnitName::as_str),
                    r.fragment,
                    r.unit_file_path.as_deref(),
                    r.owning_package.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            derived,
            [
                (
                    "getty@tty2.service",
                    "service",
                    Some("getty@.service"),
                    FragmentView::Vendor,
                    None,
                    Some("systemd")
                ),
                (
                    "sshd.socket",
                    "socket",
                    None,
                    FragmentView::Vendor,
                    None,
                    Some("openssh-server")
                ),
                (
                    "local.service",
                    "service",
                    None,
                    FragmentView::Local,
                    Some("/etc/systemd/system/local.service"),
                    None
                ),
                (
                    "shadow.service",
                    "service",
                    None,
                    FragmentView::Shadowed,
                    Some("/etc/systemd/system/shadow.service"),
                    Some("pkg")
                ),
                (
                    "ghost.service",
                    "service",
                    None,
                    FragmentView::Absent,
                    None,
                    None
                ),
                (
                    "var-lib-pkg.mount",
                    "mount",
                    None,
                    FragmentView::Vendor,
                    None,
                    Some("pkgmount")
                ),
            ]
        );
    }

    /// § 11.1: a unit row carries `also[]`, each member's name and links,
    /// and `install_drop_ins[]`, from its state change. A row with neither
    /// has two empty lists.
    #[test]
    fn a_unit_row_carries_its_also_members_and_install_drop_ins() {
        use inspectah_core::types::units::{AlsoMember, MemberLinks};
        use inspectah_refine::projection::AlsoView;
        const DROP_IN: &str = "/etc/systemd/system/m.service.d/10-install.conf";
        let mut owner = change(
            "m.service",
            vendor("m.service", Some("m")),
            UnitState::Enabled,
        );
        owner.also = vec![AlsoMember {
            unit: name("m.socket"),
            links: MemberLinks::Unlinked,
            vendor_drop_ins: vec!["10-vendor.conf".into()],
        }];
        owner.install_drop_ins = vec![DROP_IN.into()];
        let plain = change(
            "plain.service",
            vendor("plain.service", Some("plain")),
            UnitState::Enabled,
        );
        let session = RefineSession::new(snapshot(vec![owner, plain], vec![], vec![]));
        let owner_row = row(&session, "m.service");
        assert_eq!(
            owner_row.also,
            [AlsoView {
                unit: name("m.socket"),
                links: MemberLinks::Unlinked,
            }]
        );
        assert_eq!(owner_row.install_drop_ins, [DROP_IN]);
        let plain_row = row(&session, "plain.service");
        assert!(plain_row.also.is_empty() && plain_row.install_drop_ins.is_empty());
    }

    /// A row declined for its package, whose command also switches a unit
    /// the host has off, carries the warning as typed fields; a member that
    /// agrees leaves the field out of the response.
    #[test]
    fn a_declined_row_carries_the_warning_about_its_also_members() {
        use inspectah_core::types::units::{AlsoMember, MemberLinks};
        let declined = |links| {
            let mut cups = change(
                "cups.service",
                vendor("cups.service", Some("cups")),
                UnitState::Enabled,
            );
            cups.also = vec![AlsoMember {
                unit: name("cups.socket"),
                links,
                vendor_drop_ins: vec![],
            }];
            let mut snap = snapshot(vec![cups], vec![], vec![]);
            snap.rpm = Some(Default::default());
            let session = RefineSession::new(snap);
            row(&session, "cups.service")
                .declined
                .clone()
                .expect("a declined row")
        };
        let off = declined(MemberLinks::Unlinked);
        assert_eq!(
            off.warning,
            Some(DeclinedWarning::AlsoSwitched {
                switch: AlsoSwitch::Enable,
                members: vec![name("cups.socket")],
            })
        );
        assert_eq!(off.commands.len(), 2, "{off:?}");
        let on = serde_json::to_value(declined(MemberLinks::Installed)).expect("JSON");
        assert_eq!(on.get("warning"), None, "{on}");
    }

    /// § 11.1: a unit row carries `required_config[]` and `data_paths[]`
    /// from its state change. A row with neither has two empty lists.
    #[test]
    fn a_unit_row_carries_its_required_config_and_data_paths() {
        let mut wg = change(
            "wg-quick@wg0.service",
            vendor("wg-quick@.service", Some("wireguard-tools")),
            UnitState::Enabled,
        );
        wg.required_config = vec!["/etc/wireguard/wg0.conf".into()];
        let mut dirsrv = change(
            "dirsrv@example.service",
            vendor("dirsrv@.service", Some("389-ds-base")),
            UnitState::Enabled,
        );
        dirsrv.required_config = vec!["/etc/dirsrv/slapd-example".into()];
        dirsrv.data_paths = vec!["/var/lib/dirsrv/slapd-example".into()];
        let plain = change(
            "plain.service",
            vendor("plain.service", Some("plain")),
            UnitState::Enabled,
        );
        let session = RefineSession::new(snapshot(vec![wg, dirsrv, plain], vec![], vec![]));
        let wg_row = row(&session, "wg-quick@wg0.service");
        assert_eq!(wg_row.required_config, ["/etc/wireguard/wg0.conf"]);
        assert!(wg_row.data_paths.is_empty());
        let dirsrv_row = row(&session, "dirsrv@example.service");
        assert_eq!(dirsrv_row.required_config, ["/etc/dirsrv/slapd-example"]);
        assert_eq!(dirsrv_row.data_paths, ["/var/lib/dirsrv/slapd-example"]);
        let plain_row = row(&session, "plain.service");
        assert!(plain_row.required_config.is_empty() && plain_row.data_paths.is_empty());
    }

    /// A mount finding row: no `include` key at all, its fields, the config
    /// row that holds its file, and § 10.6's lines, which the preview
    /// carries too. A finding with no recorded state has `state: null`.
    #[test]
    fn a_mount_finding_row_has_its_fields_and_no_include() {
        let finding = |unit: &str, state: Option<UnitState>, mount_point: &str| {
            let subject = UnitSubject::new(name(unit), UnitFragment::Local { file: name(unit) })
                .expect("a subject");
            MountUnitFinding {
                unit: AdvisoryUnit::try_from(subject).expect("an advisory unit"),
                state_change: state.map(|s| (s, None)),
                mount_point: Some(mount_point.into()),
                nofail: Some(true),
                aggregate: None,
            }
        };
        let mut snap = snapshot(
            vec![],
            vec![config(
                "/etc/systemd/system/srv.mount",
                "[Mount]\nWhere=/srv\n",
            )],
            vec![],
        );
        let units = snap.units.as_mut().expect("a units section");
        units.mount_findings = vec![
            finding("srv.mount", Some(UnitState::Enabled), "/srv"),
            finding("data.mount", None, "/data"),
        ];
        let session = RefineSession::new(snap);
        let rows = &session.decisions().mount_findings;
        let json = serde_json::to_value(rows).expect("the rows serialize");
        assert_eq!(
            json[0],
            serde_json::json!({
                "unit": "srv.mount",
                "kind": "mount",
                "state": "enabled",
                "mount_point": "/srv",
                "fragment": "local",
                "unit_file_path": "/etc/systemd/system/srv.mount",
                "advisories": [
                    "# Advisory: srv.mount is enabled on the source host. inspectah does not \
                     enable, disable or mask a mount, automount or swap unit the administrator \
                     wrote.",
                    "#   Its unit file is copied into the image. No enable line is written, but \
                     the unit still starts if another unit requires it or names its mount point \
                     in RequiresMountsFor=, and it replaces a unit of the same name that the \
                     image ships.",
                    "#   /srv is a symlink into /var in the RHEL bootc base image. The unit must \
                     be renamed for the resolved path (for /srv: var-srv.mount with \
                     Where=/var/srv)."
                ]
            })
        );
        assert_eq!(json[1]["state"], serde_json::Value::Null);
        assert_eq!(
            json[1]["unit_file_path"],
            serde_json::Value::Null,
            "no config row"
        );
        for row in json.as_array().expect("an array") {
            assert!(row.get("include").is_none(), "{row}");
        }
        let preview = &session.view().containerfile_preview;
        for line in &rows[0].advisories {
            assert!(preview.contains(line.as_str()), "{line}\n{preview}");
        }
    }

    /// § 11.1 `default_target`: the recorded target, its toggle and lock,
    /// and the plan's `declined`. Included
    /// with no `declined`; after `SetInclude(DefaultTarget, false)`,
    /// `include: false`; a local target whose config row is excluded,
    /// `declined` with its unit file to include; no record, absent.
    #[test]
    fn the_default_target_is_projected_with_its_toggle_and_decline() {
        use inspectah_core::types::units::{DefaultTarget, TargetUnit};
        use inspectah_refine::projection::DefaultTargetView;
        const LOCAL: &str = "/etc/systemd/system/custom.target";
        let with_target = |unit: &str, fragment: UnitFragment, files| {
            let mut snap = snapshot(vec![], files, vec![]);
            let target =
                TargetUnit::try_from(UnitSubject::new(name(unit), fragment).expect("a subject"))
                    .expect("a target");
            snap.units.as_mut().expect("units").default_target = Some(DefaultTarget {
                target,
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            });
            snap
        };
        let toggle = |include: bool| RefinementOp::SetInclude {
            item_id: ItemId::DefaultTarget,
            include,
            acknowledged: false,
        };

        let mut session = RefineSession::new(with_target(
            "graphical.target",
            vendor("graphical.target", None),
            vec![],
        ));
        let view = |session: &RefineSession| session.decisions().default_target.clone();
        assert_eq!(
            view(&session),
            Some(DefaultTargetView {
                target: name("graphical.target"),
                disposition: Disposition::included(),
                declined: None,
            })
        );
        session.apply(toggle(false)).expect("the toggle applies");
        assert_eq!(
            view(&session).map(|v| (v.disposition.is_included(), v.declined)),
            Some((false, None))
        );

        let mut local = RefineSession::new(with_target(
            "custom.target",
            UnitFragment::Local {
                file: name("custom.target"),
            },
            vec![config(LOCAL, "[Unit]\nDescription=Custom\n")],
        ));
        assert_eq!(view(&local).and_then(|v| v.declined), None, "file staged");
        local
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config { path: LOCAL.into() },
                include: false,
                acknowledged: false,
            })
            .expect("the config row is excluded");
        assert_eq!(
            view(&local).and_then(|v| v.declined),
            Some(DeclinedView {
                renders: DeclinedRenders::Omitted,
                reason: DeclinedReason::UnitFileNotInExport {
                    action: DeclinedAction::SetDefault,
                    path: LOCAL.into(),
                    include: IncludeFile::UnderConfigurationFiles,
                },
                warning: None,
                commands: vec![],
            })
        );

        let none = RefineSession::new(snapshot(vec![], vec![], vec![]));
        assert_eq!(view(&none), None);
    }
}

/// Operator disposition writes (§ 3.2 rule 10, decision 34): every op an
/// operator makes, and every row a cascade, a group switch or a variant
/// selection expands it to, writes through `with_edit`: the new include,
/// the row's reason kept, and `edited` set. A row the op would not change
/// is left as it is, and undo, redo, reset and resume replay the session's
/// ops over the opened snapshot.
mod operator_writes {
    use crate::helpers::make_snap_with_repos;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::ReportAdvisory;
    use inspectah_core::types::advisory::ReportAdvisoryType;
    use inspectah_core::types::aggregate::VariantSelection;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};
    use inspectah_core::types::kernelboot::KernelBootSection;
    use inspectah_core::types::machine_state::CarriableMember;
    use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
    use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};
    use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection};
    use inspectah_core::types::units::{
        CarriedUnit, DefaultTarget, SystemdDropIn, TargetUnit, UnitFragment, UnitName, UnitSection,
        UnitState, UnitStateChange, UnitSubject,
    };
    use inspectah_core::util::METHOD_PYTHON_VENV;
    use inspectah_refine::aggregate::variant_ops::carry_path_include;
    use inspectah_refine::session::RefineSession;
    use inspectah_refine::types::{ItemId, RefineError, RefinementOp};

    const UNIT: &str = "httpd.service";
    const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/limits.conf";
    const QUADLET: &str = "/etc/containers/systemd/web.container";
    /// A personal crontab, the one kind of cron row an op decides.
    const CRONTAB: &str = "var/spool/cron/alice";
    const VENV: &str = "/opt/app/venv";
    const TUNED: &str = "my-profile";
    const HOSTNAME: &str = "/etc/hostname";

    /// A reason with no rule behind it in refine, so a session load keeps
    /// it as the snapshot wrote it.
    fn reason() -> Option<DefaultReason> {
        Some(DefaultReason::NotOnEveryHost)
    }

    fn excluded_with_reason() -> Disposition {
        Disposition::decided(false, reason())
    }

    fn name(unit: &str) -> UnitName {
        unit.to_owned().try_into().expect("a unit name")
    }

    fn vendor(file: &str) -> UnitFragment {
        UnitFragment::Vendor {
            file: name(file),
            owning_package: None,
        }
    }

    /// One row of every kind an operator op writes, each decided with a
    /// reason: excluded where the op includes, included where it excludes.
    fn snapshot() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.baseline = super::empty_baseline();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "podman".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            installed_groups: Some(vec![InstalledGroup {
                name: "Container Management".into(),
                members: vec!["podman".into()],
                ..Default::default()
            }]),
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: HOSTNAME.into(),
                content: "host\n".into(),
                disposition: Disposition::decided(
                    false,
                    Some(DefaultReason::MachineState {
                        member: CarriableMember::Hostname,
                    }),
                ),
                ..Default::default()
            }],
        });
        let carried = CarriedUnit::try_from(UnitSubject::new(name(UNIT), vendor(UNIT)).unwrap())
            .expect("a carried unit");
        let mut change = UnitStateChange::new(carried, UnitState::Enabled, None).unwrap();
        change.disposition = excluded_with_reason();
        let target = TargetUnit::try_from(
            UnitSubject::new(name("graphical.target"), vendor("graphical.target")).unwrap(),
        )
        .expect("a target");
        snap.units = Some(UnitSection {
            state_changes: vec![change],
            drop_ins: vec![SystemdDropIn {
                unit: UNIT.into(),
                path: DROP_IN.into(),
                content: "[Service]\nLimitNOFILE=65536\n".into(),
                disposition: excluded_with_reason(),
                ..Default::default()
            }],
            default_target: Some(DefaultTarget {
                target,
                disposition: excluded_with_reason(),
                aggregate: None,
                values: None,
            }),
            ..Default::default()
        });
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: QUADLET.into(),
                name: "web.container".into(),
                content: "[Container]\nImage=registry.example/web\n".into(),
                disposition: excluded_with_reason(),
                ..Default::default()
            }],
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.App".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                disposition: excluded_with_reason(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.kernel_boot = Some(KernelBootSection {
            tuned_active: TUNED.into(),
            tuned_disposition: excluded_with_reason(),
            ..Default::default()
        });
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: vec![CronJob {
                disposition: Disposition::decided(true, reason()),
                ..CronJob::personal("alice", Crontab::Text("@daily /usr/bin/true\n".into()))
            }],
            ..Default::default()
        });
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: VENV.into(),
                name: "venv".into(),
                method: METHOD_PYTHON_VENV.into(),
                confidence: "high".into(),
                disposition: excluded_with_reason(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap
    }

    /// `snapshot()` with the unit state row included, so its drop-in can
    /// be included on its own.
    fn unit_included() -> InspectionSnapshot {
        let mut snap = snapshot();
        snap.units.as_mut().unwrap().state_changes[0].disposition =
            Disposition::decided(true, reason());
        snap
    }

    fn set(item_id: ItemId, include: bool) -> RefinementOp {
        RefinementOp::SetInclude {
            item_id,
            include,
            acknowledged: false,
        }
    }

    type Row = fn(&InspectionSnapshot) -> Disposition;

    fn package(s: &InspectionSnapshot) -> Disposition {
        s.rpm.as_ref().unwrap().packages_added[0]
            .disposition
            .clone()
    }
    fn hostname(s: &InspectionSnapshot) -> Disposition {
        s.config.as_ref().unwrap().files[0].disposition.clone()
    }
    fn unit(s: &InspectionSnapshot) -> Disposition {
        s.units.as_ref().unwrap().state_changes[0]
            .disposition
            .clone()
    }
    fn drop_in(s: &InspectionSnapshot) -> Disposition {
        s.units.as_ref().unwrap().drop_ins[0].disposition.clone()
    }
    fn default_target(s: &InspectionSnapshot) -> Disposition {
        let units = s.units.as_ref().unwrap();
        units.default_target.as_ref().unwrap().disposition.clone()
    }
    fn quadlet(s: &InspectionSnapshot) -> Disposition {
        s.containers.as_ref().unwrap().quadlet_units[0]
            .disposition
            .clone()
    }
    fn flatpak(s: &InspectionSnapshot) -> Disposition {
        s.containers.as_ref().unwrap().flatpak_apps[0]
            .disposition
            .clone()
    }
    fn tuned(s: &InspectionSnapshot) -> Disposition {
        s.kernel_boot.as_ref().unwrap().tuned_disposition.clone()
    }
    fn cron(s: &InspectionSnapshot) -> Disposition {
        s.scheduled_tasks.as_ref().unwrap().cron_jobs[0]
            .disposition
            .clone()
    }
    fn venv(s: &InspectionSnapshot) -> Disposition {
        s.non_rpm_software.as_ref().unwrap().items[0]
            .disposition
            .clone()
    }
    fn repo_package(s: &InspectionSnapshot) -> Disposition {
        let rpm = s.rpm.as_ref().unwrap();
        let pkg = rpm.packages_added.iter().find(|p| p.name == "epel-release");
        pkg.unwrap().disposition.clone()
    }
    fn repo_file(s: &InspectionSnapshot) -> Disposition {
        let rpm = s.rpm.as_ref().unwrap();
        let file = rpm
            .repo_files
            .iter()
            .find(|f| f.path.ends_with("epel.repo"));
        file.unwrap().disposition.clone()
    }
    fn repo_key(s: &InspectionSnapshot) -> Disposition {
        let rpm = s.rpm.as_ref().unwrap();
        let key = rpm.gpg_keys.iter().find(|k| k.path.ends_with("EPEL-9"));
        key.unwrap().disposition.clone()
    }

    /// Every write site, with the op and every row it reaches.
    fn cases() -> Vec<(&'static str, InspectionSnapshot, RefinementOp, Vec<Row>)> {
        let flatpak_id = ItemId::Flatpak {
            app_id: "org.example.App".into(),
            remote: "flathub".into(),
            branch: "stable".into(),
        };
        vec![
            (
                "package",
                snapshot(),
                set(
                    ItemId::Package {
                        name: "podman".into(),
                        arch: "x86_64".into(),
                    },
                    false,
                ),
                vec![package],
            ),
            (
                "config, a machine-state row",
                snapshot(),
                set(
                    ItemId::Config {
                        path: HOSTNAME.into(),
                    },
                    true,
                ),
                vec![hostname],
            ),
            (
                "unit, with its drop-ins",
                snapshot(),
                set(ItemId::Unit { unit: name(UNIT) }, true),
                vec![unit, drop_in],
            ),
            (
                "drop-in",
                unit_included(),
                set(
                    ItemId::DropIn {
                        path: DROP_IN.into(),
                    },
                    true,
                ),
                vec![drop_in],
            ),
            (
                "default target",
                snapshot(),
                set(ItemId::DefaultTarget, true),
                vec![default_target],
            ),
            (
                "quadlet",
                snapshot(),
                set(
                    ItemId::Quadlet {
                        path: QUADLET.into(),
                    },
                    true,
                ),
                vec![quadlet],
            ),
            ("flatpak", snapshot(), set(flatpak_id, true), vec![flatpak]),
            (
                "tuned profile",
                snapshot(),
                set(ItemId::TunedSelection, true),
                vec![tuned],
            ),
            (
                "group members",
                snapshot(),
                set(
                    ItemId::Group {
                        name: "Container Management".into(),
                    },
                    false,
                ),
                vec![package],
            ),
            (
                "personal crontab",
                snapshot(),
                set(
                    ItemId::CronJob {
                        path: CRONTAB.into(),
                    },
                    false,
                ),
                vec![cron],
            ),
            (
                "language environment",
                snapshot(),
                set(
                    ItemId::LanguageEnv {
                        ecosystem: "pip".into(),
                        path: VENV.into(),
                    },
                    true,
                ),
                vec![venv],
            ),
            (
                "repo cascade, with its owned file",
                make_snap_with_repos(),
                set(
                    ItemId::Repo {
                        path: "epel".into(),
                    },
                    false,
                ),
                vec![repo_package, repo_file, repo_key],
            ),
        ]
    }

    /// The row as the edit should leave it: the opened row's include
    /// flipped, its reason kept, `edited` set.
    fn edited(opened: &Disposition) -> Disposition {
        let Disposition::Decided {
            include, reason, ..
        } = opened
        else {
            panic!("a decided row: {opened:?}");
        };
        Disposition::Decided {
            include: !include,
            reason: reason.clone(),
            edited: true,
        }
    }

    #[test]
    fn operator_writes_keep_reason_and_set_edited() {
        for (label, snap, op, rows) in cases() {
            let mut session = RefineSession::new(snap);
            session
                .apply(op)
                .unwrap_or_else(|e| panic!("{label}: {e:?}"));
            let projected = session.snapshot_projected();
            for row in rows {
                let opened = row(session.snapshot());
                assert_eq!(row(&projected), edited(&opened), "{label}");
            }
        }
        // The rows that load with a reason keep it through the edit.
        let session = RefineSession::new(snapshot());
        for row in [
            unit as Row,
            drop_in,
            default_target,
            quadlet,
            flatpak,
            tuned,
            cron,
            venv,
        ] {
            assert!(
                matches!(
                    row(session.snapshot()),
                    Disposition::Decided {
                        reason: Some(_),
                        ..
                    }
                ),
                "{:?}",
                row(session.snapshot())
            );
        }
        assert!(matches!(
            hostname(session.snapshot()),
            Disposition::Decided {
                reason: Some(DefaultReason::MachineState { .. }),
                ..
            }
        ));
    }

    /// Every write site's change differs from the defaults, and its
    /// inverse, an Undo or a Reset returns to them, though the inverse
    /// leaves `edited` set on the rows it reached.
    #[test]
    fn every_operator_write_is_a_pending_change_until_taken_back() {
        for (label, snap, op, _) in cases() {
            let RefinementOp::SetInclude {
                ref item_id,
                include,
                ..
            } = op
            else {
                unreachable!("{label}: every case is a SetInclude");
            };
            let inverse = set(item_id.clone(), !include);
            let mut session = RefineSession::new(snap);
            assert!(!session.is_dirty(), "{label}: the defaults");

            session
                .apply(op)
                .unwrap_or_else(|e| panic!("{label}: {e:?}"));
            assert!(session.is_dirty(), "{label}");
            session.undo().unwrap();
            assert!(!session.is_dirty(), "{label}: Undo");
            session.redo().unwrap();

            session
                .apply(inverse)
                .unwrap_or_else(|e| panic!("{label} inverse: {e:?}"));
            assert!(!session.is_dirty(), "{label}: the inverse");
            assert!(
                !session.pending_changes().is_dirty,
                "{label}: the summary agrees"
            );
            session.undo().unwrap();
            assert!(session.is_dirty(), "{label}: Undo of the inverse");
            assert!(
                session.pending_changes().is_dirty,
                "{label}: the summary agrees"
            );
            session.reset().unwrap();
            assert!(!session.is_dirty(), "{label}: Reset");
        }
    }

    /// A variant selection moves the path's disposition, `edited`
    /// included, to the selected entry, and excludes every other entry at
    /// the path with the same reason and `edited`.
    #[test]
    fn a_variant_selection_moves_edited_to_the_selected_entry() {
        let entry = |content: &str, selection, disposition| ConfigFileEntry {
            path: "/etc/app.conf".into(),
            content: content.into(),
            variant_selection: selection,
            disposition,
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                entry(
                    "a\n",
                    VariantSelection::Alternative,
                    Disposition::decided(true, reason()).with_edit(true),
                ),
                entry(
                    "b\n",
                    VariantSelection::Selected,
                    Disposition::decided(false, reason()),
                ),
            ],
        });
        carry_path_include(&mut snap);
        let files = &snap.config.as_ref().unwrap().files;
        assert_eq!(
            files[1].disposition,
            Disposition::decided(false, reason()).with_edit(true),
            "the selected entry carries the path's include and edit"
        );
        assert_eq!(
            files[0].disposition,
            Disposition::decided(false, reason()).with_edit(false),
            "the other entry is excluded, with the same reason and edit"
        );
    }

    /// A selection of another variant, and a content edit, change what a
    /// path ships, so each marks the path `edited`, keeping its include
    /// and reason, on every kind with content variants: config, drop-in,
    /// quadlet, compose and unmanaged file. The mark records that the
    /// operator changed the path: selecting the default back, or
    /// discarding the edit, keeps it (spec § 6.2). Selecting the variant
    /// the path already ships changes nothing and leaves it unedited, and
    /// undoing every change does too.
    #[test]
    fn variant_changes_mark_the_path_edited() {
        use inspectah_core::types::containers::{ComposeFile, ComposeService};
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
        use inspectah_refine::types::ContentHash;

        const CONFIG: &str = "/etc/app.conf";
        const COMPOSE: &str = "opt/app/docker-compose.yml";
        const TOOL: &str = "/opt/app/tool";
        let both = |a: VariantSelection| (a, Disposition::decided(true, reason()));
        let hash = |content: &str| ContentHash::from_content(content.as_bytes());
        let compose_hash = |image: &str| {
            let images = vec![ComposeService {
                service: "web".into(),
                image: image.into(),
            }];
            ContentHash::from_content(serde_json::to_string(&images).unwrap().as_bytes())
        };
        let digest = |c: char| c.to_string().repeat(64);

        let mut snap = drop_in_variant_snapshot();
        let config = |content: &str, selection| {
            let (variant_selection, disposition) = both(selection);
            ConfigFileEntry {
                path: CONFIG.into(),
                content: content.into(),
                variant_selection,
                disposition,
                ..Default::default()
            }
        };
        snap.config = Some(ConfigSection {
            files: vec![
                config("a=1\n", VariantSelection::Selected),
                config("a=2\n", VariantSelection::Alternative),
            ],
            ..Default::default()
        });
        let quadlet = |content: &str, selection| {
            let (variant_selection, disposition) = both(selection);
            QuadletUnit {
                name: "web.container".into(),
                path: QUADLET.into(),
                content: content.into(),
                variant_selection,
                disposition,
                ..Default::default()
            }
        };
        let compose = |image: &str, selection| {
            let (variant_selection, disposition) = both(selection);
            ComposeFile {
                path: COMPOSE.into(),
                images: vec![ComposeService {
                    service: "web".into(),
                    image: image.into(),
                }],
                variant_selection,
                disposition,
                ..Default::default()
            }
        };
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![
                quadlet("[Container]\nImage=a\n", VariantSelection::Selected),
                quadlet("[Container]\nImage=b\n", VariantSelection::Alternative),
            ],
            compose_files: vec![
                compose("app:1", VariantSelection::Selected),
                compose("app:2", VariantSelection::Alternative),
            ],
            ..Default::default()
        });
        let unmanaged = |key: char, selection| {
            let (variant_selection, disposition) = both(selection);
            UnmanagedFile {
                path: TOOL.into(),
                content_hash: digest(key),
                bytes_held: Some(true),
                variant_selection,
                disposition,
                ..Default::default()
            }
        };
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![
                unmanaged('a', VariantSelection::Selected),
                unmanaged('b', VariantSelection::Alternative),
            ],
            ..Default::default()
        });

        // Each kind: its id, the other variant's hash, the default's hash,
        // and the shipped entry's disposition after a projection.
        type Shipped = fn(&InspectionSnapshot) -> Disposition;
        let cases: Vec<(ItemId, ContentHash, ContentHash, Shipped)> = vec![
            (
                ItemId::Config {
                    path: CONFIG.into(),
                },
                hash("a=2\n"),
                hash("a=1\n"),
                |s| {
                    s.config
                        .as_ref()
                        .unwrap()
                        .files
                        .iter()
                        .find(|e| e.variant_selection == VariantSelection::Selected)
                        .unwrap()
                        .disposition
                        .clone()
                },
            ),
            (
                ItemId::DropIn {
                    path: DROP_IN.into(),
                },
                hash("[Service]\nB=1\n"),
                hash("[Service]\nA=1\n"),
                |s| {
                    s.units
                        .as_ref()
                        .unwrap()
                        .drop_ins
                        .iter()
                        .find(|e| e.variant_selection == VariantSelection::Selected)
                        .unwrap()
                        .disposition
                        .clone()
                },
            ),
            (
                ItemId::Quadlet {
                    path: QUADLET.into(),
                },
                hash("[Container]\nImage=b\n"),
                hash("[Container]\nImage=a\n"),
                |s| {
                    s.containers
                        .as_ref()
                        .unwrap()
                        .quadlet_units
                        .iter()
                        .find(|e| e.variant_selection == VariantSelection::Selected)
                        .unwrap()
                        .disposition
                        .clone()
                },
            ),
            (
                ItemId::Compose {
                    path: COMPOSE.into(),
                },
                compose_hash("app:2"),
                compose_hash("app:1"),
                |s| {
                    s.containers
                        .as_ref()
                        .unwrap()
                        .compose_files
                        .iter()
                        .find(|e| e.variant_selection == VariantSelection::Selected)
                        .unwrap()
                        .disposition
                        .clone()
                },
            ),
            (
                ItemId::UnmanagedFile { path: TOOL.into() },
                ContentHash::new(digest('b')).unwrap(),
                ContentHash::new(digest('a')).unwrap(),
                |s| {
                    s.unmanaged_files
                        .as_ref()
                        .unwrap()
                        .items
                        .iter()
                        .find(|e| e.variant_selection == VariantSelection::Selected)
                        .unwrap()
                        .disposition
                        .clone()
                },
            ),
        ];
        let select = |item_id: &ItemId, target: &ContentHash| RefinementOp::SelectVariant {
            item_id: item_id.clone(),
            target: target.clone(),
            acknowledged: false,
        };
        let unedited = Disposition::decided(true, reason());
        let edited = Disposition::decided(true, reason()).with_edit(true);
        for (item_id, other, default, shipped) in &cases {
            let mut session = RefineSession::new(snap.clone());
            session.apply(select(item_id, default)).unwrap();
            assert_eq!(
                shipped(&session.snapshot_projected()),
                unedited,
                "{item_id:?}: the shipped variant selected, and nothing else"
            );

            let mut session = RefineSession::new(snap.clone());
            session.apply(select(item_id, other)).unwrap();
            assert_eq!(
                shipped(&session.snapshot_projected()),
                edited,
                "{item_id:?}: another variant selected"
            );
            session.apply(select(item_id, default)).unwrap();
            assert_eq!(
                shipped(&session.snapshot_projected()),
                edited,
                "{item_id:?}: the default selected back"
            );
            // Undo replays the ops that remain: one effective selection,
            // then none.
            session.undo().unwrap();
            assert_eq!(
                shipped(&session.snapshot_projected()),
                edited,
                "{item_id:?}: the selection back undone"
            );
            session.undo().unwrap();
            assert_eq!(
                shipped(&session.snapshot_projected()),
                unedited,
                "{item_id:?}: both selections undone"
            );
        }

        // A content edit selects a new variant made from the template.
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::EditVariant {
                item_id: ItemId::Config {
                    path: CONFIG.into(),
                },
                content: "a=3\n".into(),
                based_on: None,
                acknowledged: false,
            })
            .unwrap();
        let projected = session.snapshot_projected();
        let edited = projected
            .config
            .as_ref()
            .unwrap()
            .files
            .iter()
            .find(|e| e.content == "a=3\n")
            .expect("the edited variant");
        assert_eq!(edited.variant_selection, VariantSelection::Selected);
        assert_eq!(
            edited.disposition,
            Disposition::decided(true, reason()).with_edit(true),
            "a content edit is an edit of the path"
        );

        // Discarding the edit ships the default again, and the path stays
        // edited; undoing the discard and then the edit replays one edit,
        // then none.
        let config_shipped = cases[0].3;
        session
            .apply(RefinementOp::DiscardVariant {
                item_id: ItemId::Config {
                    path: CONFIG.into(),
                },
                variant: hash("a=3\n"),
                acknowledged: false,
            })
            .unwrap();
        let projected = session.snapshot_projected();
        assert!(
            projected
                .config
                .as_ref()
                .unwrap()
                .files
                .iter()
                .any(|e| e.content == "a=1\n" && e.variant_selection == VariantSelection::Selected),
            "the default ships again"
        );
        assert_eq!(
            config_shipped(&projected),
            Disposition::decided(true, reason()).with_edit(true),
            "the edit discarded"
        );
        session.undo().unwrap();
        assert_eq!(
            config_shipped(&session.snapshot_projected()),
            Disposition::decided(true, reason()).with_edit(true),
            "the discard undone"
        );
        session.undo().unwrap();
        assert_eq!(
            config_shipped(&session.snapshot_projected()),
            Disposition::decided(true, reason()),
            "the edit undone"
        );
    }

    /// A fleet path with two drop-in variants, both included and unedited
    /// with a reason, as the merge leaves them, the first selected.
    fn drop_in_variant_snapshot() -> InspectionSnapshot {
        let entry = |content: &str, selection| SystemdDropIn {
            unit: UNIT.into(),
            path: DROP_IN.into(),
            content: content.into(),
            variant_selection: selection,
            disposition: Disposition::decided(true, reason()),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(fleet_meta());
        snap.units = Some(UnitSection {
            drop_ins: vec![
                entry("[Service]\nA=1\n", VariantSelection::Selected),
                entry("[Service]\nB=1\n", VariantSelection::Alternative),
            ],
            ..Default::default()
        });
        snap
    }

    fn fleet_meta() -> inspectah_core::types::aggregate::AggregateSnapshotMeta {
        inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "fleet".into(),
            host_count: 2,
            hostnames: vec!["web-01".into(), "web-02".into()],
            merged_at: "2026-11-30T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        }
    }

    fn by_content(s: &InspectionSnapshot, content: &str) -> Disposition {
        let drop_ins = &s.units.as_ref().unwrap().drop_ins;
        let row = drop_ins.iter().find(|d| d.content == content);
        row.unwrap().disposition.clone()
    }

    /// Through the ops: an edit of the path, then a `SelectVariant`, moves
    /// the include and `edited` to the selected entry and excludes the
    /// other with the same reason and `edited`.
    #[test]
    fn select_variant_op_moves_the_paths_edit_to_the_selected_entry() {
        use inspectah_refine::types::ContentHash;
        let mut session = RefineSession::new(drop_in_variant_snapshot());
        let path = ItemId::DropIn {
            path: DROP_IN.into(),
        };
        session.apply(set(path.clone(), false)).unwrap();
        session.apply(set(path.clone(), true)).unwrap();
        session
            .apply(RefinementOp::SelectVariant {
                item_id: path,
                target: ContentHash::from_content(b"[Service]\nB=1\n"),
                acknowledged: false,
            })
            .unwrap();
        let projected = session.snapshot_projected();
        assert_eq!(
            by_content(&projected, "[Service]\nB=1\n"),
            Disposition::decided(false, reason()).with_edit(true)
        );
        assert_eq!(
            by_content(&projected, "[Service]\nA=1\n"),
            Disposition::decided(true, reason()).with_edit(false)
        );
    }

    /// Selecting a language environment variant keeps the environment's
    /// include (spec § 6.2). From two excluded, unedited variants, the
    /// selection ships nothing: both stay excluded with their reason, and
    /// both are `edited`, since the operator chose which variant the
    /// environment carries. Selecting the first variant back keeps that
    /// mark.
    #[test]
    fn selecting_a_language_variant_records_the_edit() {
        use inspectah_core::aggregate::merge::AggregateMergeable;
        use inspectah_core::types::aggregate::AggregatePrevalence;
        use inspectah_refine::types::ContentHash;
        let variant = |express: &str, lock: &str, host: &str| NonRpmItem {
            path: "opt/webapp".into(),
            packages: vec![inspectah_core::types::nonrpm::LanguagePackage {
                name: "express".into(),
                version: express.into(),
                pinned: true,
            }],
            name: "webapp".into(),
            method: inspectah_core::util::METHOD_NPM_LOCKFILE.into(),
            confidence: "high".into(),
            manifest_files: [
                ("package.json".to_string(), "{}".to_string()),
                ("package-lock.json".to_string(), lock.to_string()),
            ]
            .into_iter()
            .collect(),
            disposition: excluded_with_reason(),
            aggregate: Some(AggregatePrevalence {
                count: 1,
                total: 2,
                hosts: vec![host.into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(fleet_meta());
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![
                variant("4.18.2", r#"{"name":"webapp-a"}"#, "web-01"),
                variant("4.19.0", r#"{"name":"webapp-b"}"#, "web-02"),
            ],
            ..Default::default()
        });
        let items = |s: &InspectionSnapshot| -> Vec<NonRpmItem> {
            s.non_rpm_software.as_ref().unwrap().items.clone()
        };
        let mut session = RefineSession::new(snap);
        let opened = items(session.snapshot());
        assert_ne!(
            opened[0].content_variant_key(),
            opened[1].content_variant_key(),
            "two variants"
        );
        let hash_of = |item: &NonRpmItem| {
            ContentHash::new(item.content_variant_key().unwrap().into_owned())
                .expect("a variant hash")
        };
        let select = |target| RefinementOp::SelectVariant {
            item_id: ItemId::LanguageEnv {
                ecosystem: "npm".into(),
                path: "opt/webapp".into(),
            },
            target,
            acknowledged: false,
        };
        session.apply(select(hash_of(&opened[1]))).unwrap();
        let projected = items(&session.snapshot_projected());
        assert_eq!(
            projected[1].disposition,
            Disposition::decided(false, reason()).with_edit(false),
            "the selected variant stays excluded"
        );
        assert_eq!(
            projected[0].disposition,
            Disposition::decided(false, reason()).with_edit(false),
            "the other variant"
        );

        // Selecting the first variant back keeps the edit; undoing that
        // selection and then the first replays one change, then none.
        let dispositions = |session: &RefineSession| -> Vec<Disposition> {
            items(&session.snapshot_projected())
                .into_iter()
                .map(|item| item.disposition)
                .collect()
        };
        let edited = vec![Disposition::decided(false, reason()).with_edit(false); 2];
        session.apply(select(hash_of(&opened[0]))).unwrap();
        assert_eq!(dispositions(&session), edited, "the first selected back");
        session.undo().unwrap();
        assert_eq!(dispositions(&session), edited, "the selection back undone");
        session.undo().unwrap();
        assert_eq!(
            dispositions(&session),
            vec![excluded_with_reason(); 2],
            "both selections undone"
        );
    }

    /// The issue the repo cascade used to have: an informational package
    /// attributed to the repo is left as it is, its advisory with it.
    #[test]
    fn repo_cascade_keeps_informational_rows() {
        let advisory = Disposition::Informational {
            advisory: Some(ReportAdvisory {
                advisory_type: ReportAdvisoryType::Modernization,
                rationale: "replaced by a newer package".into(),
            }),
        };
        let mut snap = make_snap_with_repos();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added.push(PackageEntry {
            name: "epel-legacy".into(),
            arch: "noarch".into(),
            state: PackageState::Added,
            source_repo: "epel".into(),
            disposition: advisory.clone(),
            ..Default::default()
        });
        let mut session = RefineSession::new(snap);
        let legacy = |s: &InspectionSnapshot| {
            let rpm = s.rpm.as_ref().unwrap();
            let pkg = rpm.packages_added.iter().find(|p| p.name == "epel-legacy");
            pkg.unwrap().disposition.clone()
        };
        assert_eq!(legacy(session.snapshot()), advisory, "opened");
        for include in [false, true] {
            session
                .apply(set(
                    ItemId::Repo {
                        path: "epel".into(),
                    },
                    include,
                ))
                .unwrap_or_else(|e| panic!("{include}: {e:?}"));
            assert_eq!(legacy(&session.snapshot_projected()), advisory, "{include}");
            assert!(
                !repo_package(&session.snapshot_projected()).is_informational(),
                "the decided member moves"
            );
        }
    }

    /// Every write site's no-op: an op that would leave every row it
    /// reaches as it is, a cascaded child included, records no timeline
    /// entry. A unit op whose state row already matches but whose drop-in
    /// would change is recorded.
    #[test]
    fn no_op_write_records_nothing_for_every_kind() {
        let flatpak_id = ItemId::Flatpak {
            app_id: "org.example.App".into(),
            remote: "flathub".into(),
            branch: "stable".into(),
        };
        // Each row in `snapshot()` is already at this include.
        let held = [
            set(ItemId::Unit { unit: name(UNIT) }, false),
            set(
                ItemId::DropIn {
                    path: DROP_IN.into(),
                },
                false,
            ),
            set(ItemId::DefaultTarget, false),
            set(
                ItemId::Quadlet {
                    path: QUADLET.into(),
                },
                false,
            ),
            set(flatpak_id, false),
            set(ItemId::TunedSelection, false),
            set(
                ItemId::CronJob {
                    path: CRONTAB.into(),
                },
                true,
            ),
            set(
                ItemId::LanguageEnv {
                    ecosystem: "pip".into(),
                    path: VENV.into(),
                },
                false,
            ),
        ];
        for op in held {
            let mut session = RefineSession::new(snapshot());
            let before = session.snapshot_projected();
            session
                .apply(op.clone())
                .unwrap_or_else(|e| panic!("{op:?}: {e:?}"));
            assert_eq!(session.timeline_len(), 0, "{op:?} records nothing");
            assert_eq!(session.snapshot_projected(), before, "{op:?}");
        }

        // The state row already excluded, its drop-in included: excluding
        // the unit moves the drop-in, so the op is recorded.
        let mut snap = snapshot();
        snap.units.as_mut().unwrap().drop_ins[0].disposition = Disposition::decided(true, reason());
        let mut session = RefineSession::new(snap);
        session
            .apply(set(ItemId::Unit { unit: name(UNIT) }, false))
            .unwrap();
        assert_eq!(session.timeline_len(), 1, "the cascade changes a child");
        assert_eq!(unit(&session.snapshot_projected()), excluded_with_reason());
        assert_eq!(
            drop_in(&session.snapshot_projected()),
            Disposition::decided(true, reason()).with_edit(false)
        );
    }

    /// A cron row's op decides a personal crontab and no other cron file,
    /// in both directions: a file under `/etc` is a configuration file,
    /// with its own row. A refused op records nothing.
    #[test]
    fn a_cron_row_op_decides_a_personal_crontab_only() {
        const OTHERS: [&str; 3] = ["etc/cron.d/backup", "etc/crontab", "etc/cron.daily/tidy"];
        let mut snap = snapshot();
        let jobs = &mut snap.scheduled_tasks.as_mut().unwrap().cron_jobs;
        jobs.extend(OTHERS.map(|path| CronJob {
            path: path.into(),
            ..Default::default()
        }));
        let mut session = RefineSession::new(snap);
        for path in OTHERS {
            for include in [false, true] {
                let op = set(ItemId::CronJob { path: path.into() }, include);
                match session.apply(op) {
                    Err(RefineError::NoopTarget(message)) => {
                        assert!(message.contains(path), "names the file: {message}")
                    }
                    other => panic!("{path}, include {include}: {other:?}"),
                }
            }
        }
        let missing = ItemId::CronJob {
            path: "var/spool/cron/bob".into(),
        };
        assert!(matches!(
            session.apply(set(missing, false)),
            Err(RefineError::UnknownTarget(_))
        ));
        assert_eq!(session.timeline_len(), 0);

        for include in [false, true] {
            let crontab = ItemId::CronJob {
                path: CRONTAB.into(),
            };
            session.apply(set(crontab, include)).expect("applies");
            assert_eq!(cron(&session.snapshot_projected()).is_included(), include);
        }
    }

    /// An op that changes nothing records nothing and sets no `edited`;
    /// a cascade sets `edited` only on the members it changes.
    #[test]
    fn no_op_write_records_nothing() {
        let mut session = RefineSession::new(snapshot());
        let op = set(
            ItemId::Package {
                name: "podman".into(),
                arch: "x86_64".into(),
            },
            true,
        );
        let _ = session.apply(op);
        assert_eq!(session.timeline_len(), 0, "no timeline entry");
        assert_eq!(
            package(&session.snapshot_projected()),
            package(session.snapshot())
        );
        assert!(matches!(
            package(&session.snapshot_projected()),
            Disposition::Decided { edited: false, .. }
        ));

        // A repo cascade over two members, one already excluded.
        let mut snap = make_snap_with_repos();
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.packages_added.push(PackageEntry {
            name: "epel-off".into(),
            arch: "noarch".into(),
            state: PackageState::Added,
            source_repo: "epel".into(),
            disposition: Disposition::excluded(),
            ..Default::default()
        });
        // Not a leaf, so the session opens it excluded.
        rpm.leaf_packages = Some(vec!["httpd.x86_64".into(), "epel-release.noarch".into()]);
        let mut session = RefineSession::new(snap);
        let off = |s: &InspectionSnapshot| {
            let rpm = s.rpm.as_ref().unwrap();
            let pkg = rpm.packages_added.iter().find(|p| p.name == "epel-off");
            pkg.unwrap().disposition.clone()
        };
        assert!(!off(session.snapshot()).is_included(), "opened excluded");
        session
            .apply(set(
                ItemId::Repo {
                    path: "epel".into(),
                },
                false,
            ))
            .unwrap();
        let projected = session.snapshot_projected();
        assert_eq!(off(&projected), off(session.snapshot()), "left as it is");
        assert!(matches!(
            repo_package(&projected),
            Disposition::Decided {
                include: false,
                edited: true,
                ..
            }
        ));
    }

    /// Undo and reset give the opened row back, reason and `edited:
    /// false`; redo gives the edit again; a session resumed from its
    /// autosave replays to the same rows.
    #[test]
    fn undo_redo_reset_and_replay_restore_the_opened_row() {
        let op = || set(ItemId::Unit { unit: name(UNIT) }, true);
        let mut session = RefineSession::new(snapshot());
        let opened = unit(session.snapshot());
        session.apply(op()).unwrap();
        let after = unit(&session.snapshot_projected());
        assert_eq!(after, edited(&opened));
        session.undo().unwrap();
        assert_eq!(unit(&session.snapshot_projected()), opened, "undo");
        session.redo().unwrap();
        assert_eq!(unit(&session.snapshot_projected()), after, "redo");
        session.reset().unwrap();
        assert_eq!(unit(&session.snapshot_projected()), opened, "reset");

        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("host.tar.gz");
        write_tarball(&tarball, &snapshot());
        let mut session = inspectah_refine::tarball::from_tarball(&tarball).unwrap();
        session.set_tarball_path(tarball.clone());
        session.apply(op()).unwrap();
        let before_resume = session.snapshot_projected();
        drop(session);
        let resumed = RefineSession::resume_from(&tarball)
            .unwrap()
            .expect("an autosave");
        let replayed = resumed.snapshot_projected();
        for row in [unit as Row, drop_in] {
            assert_eq!(row(&replayed), row(&before_resume));
        }
        assert_eq!(unit(&replayed), edited(&opened));
    }

    fn write_tarball(path: &std::path::Path, snap: &InspectionSnapshot) {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        let json = crate::own_base::with_own_base(snap.clone())
            .to_validated_json()
            .unwrap();
        let gz = GzEncoder::new(std::fs::File::create(path).unwrap(), Compression::default());
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_path("host/inspection-snapshot.json").unwrap();
        header.set_size(json.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append(&header, json.as_bytes()).unwrap();
        tar.finish().unwrap();
    }

    /// The projected snapshot behind the Containerfile preview holds the
    /// session row's disposition, reason and `edited` included.
    #[test]
    fn view_projection_keeps_reason_and_edited() {
        let mut session = RefineSession::new(snapshot());
        session
            .apply(set(
                ItemId::Package {
                    name: "podman".into(),
                    arch: "x86_64".into(),
                },
                false,
            ))
            .unwrap();
        let opened = package(session.snapshot());
        let view_pkg = session
            .view()
            .packages
            .iter()
            .find(|p| p.entry.name == "podman")
            .map(|p| p.entry.disposition.clone());
        assert_eq!(view_pkg, Some(edited(&opened)), "the view row");
        assert_eq!(
            package(&session.snapshot_projected()),
            edited(&opened),
            "the projected snapshot"
        );
        assert!(
            !session.view().containerfile_preview.contains("podman"),
            "the preview drops the excluded package"
        );
    }
}

// ── The `warn` acknowledgement (spec § 9.1, decisions 33, 46, 47, 56) ──

const WARN_PKG: &str = "mytool";
const PLAIN_PKG: &str = "free";
const WARN_REPO: &str = "vendor";

fn warn_pkg_id(name: &str) -> ItemId {
    ItemId::Package {
        name: name.into(),
        arch: "x86_64".into(),
    }
}

fn unknown_provenance(include: bool, edited: bool) -> Disposition {
    Disposition::Decided {
        include,
        reason: Some(inspectah_core::defaults::reasons::DefaultReason::UnknownProvenance),
        edited,
    }
}

fn not_needed(include: bool, edited: bool) -> Disposition {
    Disposition::Decided {
        include,
        reason: Some(inspectah_core::defaults::reasons::DefaultReason::NotNeeded),
        edited,
    }
}

/// A `Verified` repo holding a plain package and a `warn` package, both
/// excluded, and a group reaching both.
fn warn_repo_snapshot(warn: Disposition) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    let pkg = |name: &str, disposition: Disposition| PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: WARN_REPO.into(),
        disposition,
        ..Default::default()
    };
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            pkg(PLAIN_PKG, not_needed(false, false)),
            pkg(WARN_PKG, warn),
        ],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        installed_groups: Some(vec![InstalledGroup {
            name: "tools".into(),
            members: vec![PLAIN_PKG.into(), WARN_PKG.into()],
            ..Default::default()
        }]),
        ..Default::default()
    });
    snap
}

fn pkg_disposition(session: &RefineSession, name: &str) -> Disposition {
    session
        .snapshot_projected()
        .rpm
        .unwrap()
        .packages_added
        .into_iter()
        .find(|p| p.name == name)
        .unwrap()
        .disposition
}

fn include_op(item_id: ItemId, include: bool) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id,
        include,
        acknowledged: false,
    }
}

/// A group switch that includes leaves a `warn` row unchanged and lists it,
/// as a repo restore of a `warn` package remembered as included does. Each
/// switch excludes one like any other row.
#[test]
fn cascade_and_group_switch_leave_warn_rows_and_list_them() {
    let repo = || ItemId::Repo {
        path: WARN_REPO.into(),
    };
    let group = || ItemId::Group {
        name: "tools".into(),
    };
    type Case = (
        &'static str,
        InspectionSnapshot,
        Vec<RefinementOp>,
        Disposition,
        Disposition,
    );
    let cases: Vec<Case> = vec![
        (
            "a group switch on",
            warn_repo_snapshot(unknown_provenance(false, false)),
            vec![include_op(group(), true)],
            not_needed(true, true),
            unknown_provenance(false, false),
        ),
        (
            "a repo restore of a warn package remembered as included",
            warn_repo_snapshot(unknown_provenance(true, true)),
            vec![include_op(repo(), false), include_op(repo(), true)],
            not_needed(false, false),
            unknown_provenance(false, true),
        ),
    ];
    for (name, snap, ops, plain, warn) in cases {
        let mut session = RefineSession::new(snap);
        let mut outcome = Default::default();
        for op in ops {
            outcome = session
                .apply_with_outcome(op)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        let outcome: inspectah_refine::session::OpOutcome = outcome;
        assert_eq!(
            outcome.left_unchanged,
            vec![warn_pkg_id(WARN_PKG)],
            "{name}"
        );
        assert_eq!(pkg_disposition(&session, PLAIN_PKG), plain, "{name}: plain");
        assert_eq!(pkg_disposition(&session, WARN_PKG), warn, "{name}: warn");
    }

    // Each excludes an included `warn` row with no acknowledgement.
    for item_id in [repo(), group()] {
        let mut session = RefineSession::new(warn_repo_snapshot(unknown_provenance(true, true)));
        let outcome = session
            .apply_with_outcome(include_op(item_id.clone(), false))
            .unwrap_or_else(|e| panic!("{item_id:?}: {e}"));
        assert!(outcome.left_unchanged.is_empty(), "{item_id:?}");
        assert_eq!(
            pkg_disposition(&session, WARN_PKG),
            unknown_provenance(false, true),
            "{item_id:?} excludes the warn row"
        );
    }

    // A group whose only member left to include is at `warn` changes
    // nothing: refused with that member named, nothing recorded. The API
    // test `a_switch_that_would_leave_only_warn_rows_names_them` covers
    // the response body and the dispositions.
    let mut session = RefineSession::new(warn_repo_snapshot(unknown_provenance(false, false)));
    session.apply(include_op(group(), true)).unwrap();
    let before = session.timeline_len();
    let refused = session.apply(include_op(group(), true));
    assert!(
        matches!(&refused, Err(RefineError::WarnRowsLeftUnchanged(ids)) if *ids == vec![warn_pkg_id(WARN_PKG)]),
        "{refused:?}"
    );
    assert_eq!(session.timeline_len(), before);
}

/// A saved timeline holding a batch that includes does not resume: replay
/// stops at it and names it. A batch of exclusions, a `warn` row's among
/// them, resumes. So does an unacknowledged include of a `warn` package,
/// which is how an include its upload settled reads once the upload is
/// gone: the projection gives it no effect, so the row stays excluded and
/// nothing ships without the acknowledgement.
#[test]
fn replay_stops_at_recorded_include_batch() {
    use inspectah_refine::types::TimelineEntry;
    let snap = warn_repo_snapshot(unknown_provenance(false, false));
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("t.tar.gz");
    write_tarball(&tarball, &snap);
    let exclude_plain = include_op(warn_pkg_id(PLAIN_PKG), false);
    let include_plain = include_op(warn_pkg_id(PLAIN_PKG), true);
    let include_warn = include_op(warn_pkg_id(WARN_PKG), true);
    let acked_warn = RefinementOp::SetInclude {
        item_id: warn_pkg_id(WARN_PKG),
        include: true,
        acknowledged: true,
    };

    type Check = fn(&RefineError) -> bool;
    let refused: Vec<(&str, TimelineEntry, Check)> = vec![
        (
            "a batch that includes",
            TimelineEntry::Batch {
                ops: vec![include_plain.clone()],
            },
            |e| matches!(e, RefineError::BatchNotAccepted),
        ),
        (
            "a batch mixing an exclusion and an include",
            TimelineEntry::Batch {
                ops: vec![exclude_plain.clone(), include_plain.clone()],
            },
            |e| matches!(e, RefineError::BatchNotAccepted),
        ),
    ];
    for (name, second, check) in refused {
        write_session(
            &tarball,
            vec![TimelineEntry::Op(include_plain.clone()), second],
        );
        match RefineSession::resume_from(&tarball) {
            Err(RefineError::ReplayRefused { entry, cause }) => {
                assert_eq!(entry, 2, "{name}");
                assert!(check(&cause), "{name}: {cause:?}");
            }
            Err(other) => panic!("{name}: expected ReplayRefused, got {other}"),
            Ok(_) => panic!("{name}: must not resume"),
        }
    }

    // Resumes, the `warn` row still excluded: an unacknowledged include
    // with no upload to settle it.
    write_session(
        &tarball,
        vec![
            TimelineEntry::Op(include_plain.clone()),
            TimelineEntry::Op(include_warn),
        ],
    );
    let resumed = RefineSession::resume_from(&tarball)
        .expect("resumes")
        .expect("a session file");
    assert_eq!(
        pkg_disposition(&resumed, WARN_PKG),
        unknown_provenance(false, false)
    );

    // Resumes: an acknowledged include, then a batch of exclusions.
    write_session(
        &tarball,
        vec![
            TimelineEntry::Op(acked_warn),
            TimelineEntry::Batch {
                ops: vec![
                    include_op(warn_pkg_id(WARN_PKG), false),
                    exclude_plain.clone(),
                ],
            },
        ],
    );
    let resumed = RefineSession::resume_from(&tarball)
        .expect("resumes")
        .expect("a session file");
    assert_eq!(
        pkg_disposition(&resumed, WARN_PKG),
        unknown_provenance(false, true)
    );
}

/// A configuration member's path: its variants are not locked (§ 6.9).
const MINION_ID: &str = "/etc/rhsm/syspurpose/syspurpose.json";

/// A two-host fleet whose syspurpose differs: a `machine_state_varies`
/// row at `warn`, with variant `a` selected and `include` as given.
fn varies_snapshot(include: bool) -> InspectionSnapshot {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::aggregate::VariantSelection;
    use inspectah_core::types::machine_state::CarriableMember;
    let disposition = |include: bool| Disposition::Decided {
        include,
        reason: Some(DefaultReason::MachineStateVaries {
            member: CarriableMember::Syspurpose,
        }),
        edited: include,
    };
    let variant = |content: &str, host: &str, selection, include| ConfigFileEntry {
        path: MINION_ID.into(),
        content: content.into(),
        kind: ConfigFileKind::Unowned,
        disposition: disposition(include),
        variant_selection: selection,
        aggregate: Some(aggregate(1, 2, &[host])),
        ..Default::default()
    };
    InspectionSnapshot {
        schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "fleet".into(),
            host_count: 2,
            hostnames: vec!["h1".into(), "h2".into()],
            merged_at: "2026-11-30T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        }),
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                variant("h1\n", "h1", VariantSelection::Selected, include),
                variant("h2\n", "h2", VariantSelection::Alternative, false),
            ],
        }),
        ..Default::default()
    }
}

fn hash(content: &str) -> inspectah_refine::types::ContentHash {
    inspectah_refine::types::ContentHash::from_content(content.as_bytes())
}

fn minion() -> ItemId {
    ItemId::Config {
        path: MINION_ID.into(),
    }
}

fn edit(acknowledged: bool) -> RefinementOp {
    RefinementOp::EditVariant {
        item_id: minion(),
        content: "edited\n".into(),
        based_on: Some(hash("h1\n")),
        acknowledged,
    }
}

/// Discards the edited variant, which the edit selected: the selection
/// falls back to a host's.
fn discard_edited(acknowledged: bool) -> RefinementOp {
    RefinementOp::DiscardVariant {
        item_id: minion(),
        variant: hash("edited\n"),
        acknowledged,
    }
}

fn select_other(acknowledged: bool) -> RefinementOp {
    RefinementOp::SelectVariant {
        item_id: minion(),
        target: hash("h2\n"),
        acknowledged,
    }
}

/// What the minion id row ships: the included variant's content.
fn minion_shipped(session: &RefineSession) -> Option<String> {
    session
        .snapshot_projected()
        .config
        .unwrap()
        .files
        .into_iter()
        .find(|e| e.path == MINION_ID && e.disposition.is_included())
        .map(|e| e.content)
}

/// Editing, discarding the selected variant of, or selecting another
/// variant on an included `warn` row each changes what it ships, so each
/// needs the acknowledgement, live and on replay. On an excluded row none
/// does, and a discard of a variant that is not selected changes nothing
/// the row ships. A host's variant cannot be discarded, so the discard
/// case first selects an edit, acknowledged.
#[test]
fn edit_and_discard_on_included_warn_row_need_acknowledgement() {
    type Case = (&'static str, Vec<RefinementOp>, fn(bool) -> RefinementOp);
    let cases: Vec<Case> = vec![
        ("edit", vec![], edit),
        (
            "discard the selected variant",
            vec![edit(true)],
            discard_edited,
        ),
        ("select another variant", vec![], select_other),
    ];
    for (name, setup, op) in cases {
        let mut session = RefineSession::new(varies_snapshot(true));
        for s in &setup {
            session.apply(s.clone()).unwrap();
        }
        let shipped = minion_shipped(&session);
        assert!(shipped.is_some(), "{name}");
        let steps = session.timeline_len();
        let refused = session.apply(op(false));
        assert!(
            matches!(&refused, Err(RefineError::WarnUnacknowledged(id)) if *id == minion()),
            "{name}: {refused:?}"
        );
        assert_eq!(session.timeline_len(), steps, "{name}: nothing recorded");
        assert_eq!(minion_shipped(&session), shipped, "{name}");
        session
            .apply(op(true))
            .unwrap_or_else(|e| panic!("{name} acknowledged: {e}"));
        assert_ne!(minion_shipped(&session), shipped, "{name}");

        // On an excluded row the op ships nothing: no acknowledgement.
        let mut session = RefineSession::new(varies_snapshot(false));
        for s in &setup {
            session.apply(s.clone()).unwrap();
        }
        session
            .apply(op(false))
            .unwrap_or_else(|e| panic!("{name} on an excluded row: {e}"));
        assert_eq!(minion_shipped(&session), None, "{name}");
    }

    // Discarding a variant that is not selected leaves what ships.
    let mut session = RefineSession::new(varies_snapshot(true));
    session.apply(edit(true)).unwrap();
    session.apply(select_other(true)).unwrap();
    session
        .apply(discard_edited(false))
        .expect("discarding an unselected variant ships nothing new");
    assert_eq!(minion_shipped(&session).as_deref(), Some("h2\n"));

    // The override is two ops: select while excluded, then an
    // acknowledged include.
    let mut session = RefineSession::new(varies_snapshot(false));
    session.apply(select_other(false)).unwrap();
    assert!(matches!(
        session.apply(include_op(minion(), true)),
        Err(RefineError::WarnUnacknowledged(_))
    ));
    session
        .apply(RefinementOp::SetInclude {
            item_id: minion(),
            include: true,
            acknowledged: true,
        })
        .unwrap();
    assert_eq!(minion_shipped(&session).as_deref(), Some("h2\n"));
    session.undo().unwrap();
    assert_eq!(
        minion_shipped(&session),
        None,
        "undo reverts the include first"
    );

    // On replay: an unacknowledged edit or discard of the included row
    // stops resume; acknowledged, the fleet's two variants resume with
    // the edit or the discard applied.
    use inspectah_refine::types::TimelineEntry;
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("fleet.tar.gz");
    write_tarball(&tarball, &varies_snapshot(true));
    type Replay = (
        &'static str,
        Vec<RefinementOp>,
        fn(bool) -> RefinementOp,
        &'static str,
    );
    let replays: Vec<Replay> = vec![
        ("edit", vec![], edit, "edited\n"),
        ("discard", vec![edit(true)], discard_edited, "h1\n"),
    ];
    for (name, setup, op, ships) in replays {
        let entries = |ack: bool| -> Vec<TimelineEntry> {
            setup
                .iter()
                .cloned()
                .chain([op(ack)])
                .map(TimelineEntry::Op)
                .collect()
        };
        write_session(&tarball, entries(false));
        match RefineSession::resume_from(&tarball) {
            Err(RefineError::ReplayRefused { entry, cause }) => {
                assert_eq!(entry, setup.len() + 1, "{name}");
                assert!(
                    matches!(&*cause, RefineError::WarnUnacknowledged(id) if *id == minion()),
                    "{name}: {cause:?}"
                );
            }
            Err(other) => panic!("{name}: expected ReplayRefused, got {other}"),
            Ok(_) => panic!("{name}: must not resume"),
        }
        write_session(&tarball, entries(true));
        let resumed = RefineSession::resume_from(&tarball)
            .unwrap_or_else(|e| panic!("{name} acknowledged: {e}"))
            .expect("a session file");
        assert_eq!(minion_shipped(&resumed).as_deref(), Some(ships), "{name}");
    }
}

/// A two-host fleet whose hosts share one `/etc/hostname`: a
/// `machine_state` row at `warn`, excluded. One variant, so no lock.
fn shared_hostname_snapshot() -> InspectionSnapshot {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::machine_state::CarriableMember;
    InspectionSnapshot {
        schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "fleet".into(),
            host_count: 2,
            hostnames: vec!["h1".into(), "h2".into()],
            merged_at: "2026-12-01T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        }),
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/hostname".into(),
                content: "web\n".into(),
                kind: ConfigFileKind::Unowned,
                disposition: Disposition::decided(
                    false,
                    Some(DefaultReason::MachineState {
                        member: CarriableMember::Hostname,
                    }),
                ),
                aggregate: Some(aggregate(2, 2, &["h1", "h2"])),
                ..Default::default()
            }],
        }),
        ..Default::default()
    }
}

/// An operator's edit adds a variant row, but the hosts still share one
/// identity: the lock check counts host variants only, so an
/// acknowledged include and edit of a shared fleet hostname resume and
/// export.
#[test]
fn edit_of_shared_fleet_identity_resumes_and_exports() {
    use inspectah_refine::types::TimelineEntry;
    let id = ItemId::Config {
        path: "/etc/hostname".into(),
    };
    let ops = vec![
        RefinementOp::SetInclude {
            item_id: id.clone(),
            include: true,
            acknowledged: true,
        },
        RefinementOp::EditVariant {
            item_id: id,
            content: "edited\n".into(),
            based_on: Some(hash("web\n")),
            acknowledged: true,
        },
    ];

    let mut session = RefineSession::new(shared_hostname_snapshot());
    for op in &ops {
        session.apply(op.clone()).unwrap();
    }
    let generation = session.generation();
    session
        .export_plan(generation)
        .expect("an edit of a shared identity exports");

    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("fleet.tar.gz");
    write_tarball(&tarball, &shared_hostname_snapshot());
    write_session(&tarball, ops.into_iter().map(TimelineEntry::Op).collect());
    let resumed = RefineSession::resume_from(&tarball)
        .expect("an edit of a shared identity resumes")
        .expect("a session file");
    let shipped: Vec<String> = resumed
        .snapshot_projected()
        .config
        .unwrap()
        .files
        .into_iter()
        .filter(|e| e.path == "/etc/hostname" && e.disposition.is_included())
        .map(|e| e.content)
        .collect();
    assert_eq!(shipped, ["edited\n"]);
}

/// Two Go binaries named `tool` at `/opt/a/tool` and `/opt/b/tool`, both
/// included: two non-RPM items that share only a name.
fn same_name_binaries() -> InspectionSnapshot {
    use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
    let binary = |path: &str| NonRpmItem {
        path: path.into(),
        name: "tool".into(),
        method: "ELF binary".into(),
        confidence: "high".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let mut snap = test_snapshot();
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![binary("/opt/a/tool"), binary("/opt/b/tool")],
        ..Default::default()
    });
    snap
}

/// A non-RPM item's id is the merge's identity, not its name: two items
/// that share a name at two paths have two ids, each spelled as the
/// merge's identity key, and the wire form names the path.
#[test]
fn nonrpm_same_name_items_have_distinct_ids() {
    use inspectah_core::aggregate::merge::AggregateMergeable;
    use inspectah_core::types::nonrpm::{NonRpmEcosystem, NonRpmIdentity};
    let snap = same_name_binaries();
    let items = &snap.non_rpm_software.as_ref().unwrap().items;
    let ids: Vec<ItemId> = items.iter().map(|i| ItemId::NonRpm(i.identity())).collect();
    assert_ne!(ids[0], ids[1]);
    for item in items {
        assert_eq!(item.identity().to_string(), item.identity_key());
    }
    assert_eq!(
        serde_json::to_value(&ids[1]).unwrap(),
        serde_json::json!({"kind": "NonRpm", "key": {"by": "path", "ecosystem": "other", "path": "/opt/b/tool"}})
    );
    let pathless = inspectah_core::types::nonrpm::NonRpmItem {
        name: "tool".into(),
        ..Default::default()
    };
    assert_eq!(
        pathless.identity(),
        NonRpmIdentity::Name {
            name: "tool".into()
        }
    );
    assert_eq!(
        items[0].identity(),
        NonRpmIdentity::Path {
            ecosystem: NonRpmEcosystem::Other,
            path: "/opt/a/tool".into()
        }
    );
}

/// `SetInclude` on `/opt/b/tool` excludes that binary only; the binary
/// of the same name at `/opt/a/tool` stays included. An id naming no item
/// is refused.
#[test]
fn nonrpm_set_include_changes_only_the_named_item() {
    use inspectah_core::types::nonrpm::{NonRpmEcosystem, NonRpmIdentity};
    let mut session = RefineSession::new(same_name_binaries());
    let at = |path: &str| {
        ItemId::NonRpm(NonRpmIdentity::Path {
            ecosystem: NonRpmEcosystem::Other,
            path: path.into(),
        })
    };
    session
        .apply(RefinementOp::SetInclude {
            item_id: at("/opt/b/tool"),
            include: false,
            acknowledged: false,
        })
        .unwrap();
    let projected = session.snapshot_projected();
    let included: Vec<(&str, bool)> = projected
        .non_rpm_software
        .as_ref()
        .unwrap()
        .items
        .iter()
        .map(|i| (i.path.as_str(), i.disposition.is_included()))
        .collect();
    assert_eq!(included, [("/opt/a/tool", true), ("/opt/b/tool", false)]);

    let unknown = session.apply(RefinementOp::SetInclude {
        item_id: at("/opt/c/tool"),
        include: false,
        acknowledged: false,
    });
    assert!(
        matches!(unknown, Err(RefineError::UnknownTarget(_))),
        "{unknown:?}"
    );
}

// -- Exclude all: a batch that changes nothing is refused --------------------

fn exclude(item_id: ItemId) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id,
        include: false,
        acknowledged: false,
    }
}

fn glibc(arch: &str) -> ItemId {
    ItemId::Package {
        name: "glibc".into(),
        arch: arch.into(),
    }
}

/// A batch whose ops leave the projection as it is is refused with
/// `NoopTarget` and records nothing, as a repo or group switch that
/// changes nothing is, so the next Undo reverts a real change. A batch
/// that changes some of its rows and not others applies, once.
#[test]
fn a_batch_that_changes_nothing_is_refused_and_not_recorded() {
    let mut session = RefineSession::new(test_snapshot());
    session
        .apply(exclude(glibc("x86_64")))
        .expect("the single exclusion applies");
    assert_eq!(session.cursor(), 1);

    // One row already excluded, one not: the batch applies as one step.
    session
        .apply_batch(vec![exclude(glibc("x86_64")), exclude(glibc("i686"))])
        .expect("a partly new batch applies");
    assert_eq!(session.cursor(), 2, "the batch is one step");
    assert_eq!(session.timeline_len(), 2);

    // Every row already excluded: refused, nothing recorded.
    let generation = session.generation();
    let refused = session.apply_batch(vec![exclude(glibc("x86_64")), exclude(glibc("i686"))]);
    assert!(
        matches!(&refused, Err(RefineError::NoopTarget(_))),
        "{refused:?}"
    );
    assert_eq!(session.cursor(), 2, "the undo cursor does not move");
    assert_eq!(session.timeline_len(), 2, "nothing recorded");
    assert_eq!(session.generation(), generation);

    // Undo reverts the batch, which re-includes i686.
    session.undo().expect("undo");
    let included = |s: &RefineSession, arch: &str| {
        s.snapshot_projected()
            .rpm
            .unwrap()
            .packages_added
            .into_iter()
            .find(|p| p.name == "glibc" && p.arch == arch)
            .unwrap()
            .disposition
            .is_included()
    };
    assert!(included(&session, "i686"), "undo reverts the batch");
    assert!(!included(&session, "x86_64"));
}

/// How many config paths the edited-variant no-op test edits. Replay
/// builds its variant maps fresh each time, so with this many paths an
/// order that followed map iteration would differ between two replays of
/// the same timeline all but every time.
const EDITED_PATHS: usize = 12;

/// A fleet of two hosts whose [`EDITED_PATHS`] config files each differ,
/// so every path has two variants, `h1` selected and included.
fn edited_paths_snapshot() -> InspectionSnapshot {
    use inspectah_core::types::aggregate::VariantSelection;
    let variant = |path: &str, content: &str, host: &str, selection| ConfigFileEntry {
        path: path.into(),
        content: content.into(),
        kind: ConfigFileKind::Unowned,
        disposition: Disposition::included(),
        variant_selection: selection,
        aggregate: Some(aggregate(1, 2, &[host])),
        ..Default::default()
    };
    let files = (0..EDITED_PATHS)
        .flat_map(|i| {
            let path = format!("/etc/app{i}.conf");
            [
                variant(&path, "h1\n", "h1", VariantSelection::Selected),
                variant(&path, "h2\n", "h2", VariantSelection::Alternative),
            ]
        })
        .collect();
    InspectionSnapshot {
        schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "fleet".into(),
            host_count: 2,
            hostnames: vec!["h1".into(), "h2".into()],
            merged_at: "2026-11-30T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        }),
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files,
        }),
        ..Default::default()
    }
}

/// With edited variants retained at several paths, an Exclude all that
/// is repeated changes nothing and is refused. The no-op check compares
/// two replays, so it holds only if replay places the edited variants in
/// the same order every time: two edits at each path, so the order within
/// a path counts as well as the order of the paths.
#[test]
fn a_repeated_batch_with_edited_variants_is_refused() {
    let mut session = RefineSession::new(edited_paths_snapshot());
    let paths: Vec<ItemId> = (0..EDITED_PATHS)
        .map(|i| ItemId::Config {
            path: format!("/etc/app{i}.conf"),
        })
        .collect();
    for item_id in &paths {
        for content in ["edit a\n", "edit b\n"] {
            session
                .apply(RefinementOp::EditVariant {
                    item_id: item_id.clone(),
                    content: content.into(),
                    based_on: Some(hash("h1\n")),
                    acknowledged: false,
                })
                .expect("the edit applies");
        }
    }
    let batch: Vec<RefinementOp> = paths.iter().cloned().map(exclude).collect();
    session
        .apply_batch(batch.clone())
        .expect("the first Exclude all applies");
    let cursor = session.cursor();

    for attempt in 0..5 {
        let refused = session.apply_batch(batch.clone());
        assert!(
            matches!(&refused, Err(RefineError::NoopTarget(_))),
            "attempt {attempt}: {refused:?}"
        );
        assert_eq!(
            session.cursor(),
            cursor,
            "attempt {attempt}: nothing recorded"
        );
    }
}
