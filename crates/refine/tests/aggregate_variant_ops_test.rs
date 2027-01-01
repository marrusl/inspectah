use inspectah_core::types::Disposition;
use std::collections::BTreeMap;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::{
    AggregatePrevalence, AggregateSnapshotMeta, VariantSelection,
};
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{
    ComposeFile, ComposeService, ContainerSection, QuadletUnit,
};
use inspectah_core::types::units::{SystemdDropIn, UnitSection};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ContentHash, ItemId, RefineError, RefinementOp, TimelineEntry};

use crate::helpers::{write_session, write_session_at, write_tarball};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Build a aggregate snapshot with config variants for testing.
///
/// Creates a aggregate of `host_count` hosts with a config file at `path` that has
/// two variants: `content_a` (Selected, seen on `count_a` hosts) and
/// `content_b` (Alternative, seen on `count_b` hosts).
fn make_variant_snapshot(
    path: &str,
    content_a: &str,
    count_a: i32,
    content_b: &str,
    count_b: i32,
) -> InspectionSnapshot {
    let host_count = (count_a + count_b) as usize;
    let mut snap = InspectionSnapshot {
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "test".into(),
            host_count,
            hostnames: (0..host_count).map(|i| format!("host-{i}")).collect(),
            merged_at: "2026-05-21T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        }),
        ..Default::default()
    };
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: path.into(),
                content: content_a.into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: count_a,
                    total: host_count as i32,
                    hosts: (0..count_a as usize).map(|i| format!("host-{i}")).collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ConfigFileEntry {
                path: path.into(),
                content: content_b.into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: count_b,
                    total: host_count as i32,
                    hosts: (count_a as usize..host_count)
                        .map(|i| format!("host-{i}"))
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
    });
    snap
}

/// Build a aggregate snapshot with a single "Only" config variant.
fn make_single_variant_snapshot(
    path: &str,
    content: &str,
    host_count: usize,
) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot {
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "test".into(),
            host_count,
            hostnames: (0..host_count).map(|i| format!("host-{i}")).collect(),
            merged_at: "2026-05-21T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        }),
        ..Default::default()
    };
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            disposition: Disposition::included(),
            variant_selection: VariantSelection::Only,
            aggregate: Some(AggregatePrevalence {
                count: host_count as i32,
                total: host_count as i32,
                hosts: (0..host_count).map(|i| format!("host-{i}")).collect(),
                ..Default::default()
            }),
            ..Default::default()
        }],
    });
    snap
}

/// Helper to find all config entries for a given path in a projected snapshot.
fn variants_for_path(snap: &InspectionSnapshot, path: &str) -> Vec<ConfigFileEntry> {
    snap.config
        .as_ref()
        .map(|c| c.files.iter().filter(|e| e.path == path).cloned().collect())
        .unwrap_or_default()
}

// ===========================================================================
// SelectVariant tests
// ===========================================================================

#[test]
fn select_variant_swaps_selected_and_alternative() {
    let path = "/etc/nginx/nginx.conf";
    let content_a = "worker_processes 4;";
    let content_b = "worker_processes 8;";

    let snap = make_variant_snapshot(path, content_a, 3, content_b, 2);
    let mut session = RefineSession::new(snap);

    // Before: content_a is Selected, content_b is Alternative
    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_a)
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_b)
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );

    // Apply SelectVariant targeting content_b
    let hash_b = ContentHash::from_content(content_b.as_bytes());
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::Config { path: path.into() },
            target: hash_b,
            acknowledged: false,
        })
        .unwrap();

    // After: content_b is Selected, content_a is Alternative
    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_b)
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_a)
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
}

#[test]
fn select_variant_already_selected_is_noop_but_harmless() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    let hash_a = ContentHash::from_content(b"aaa");
    // Selecting the already-Selected variant should succeed (idempotent)
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::Config { path: path.into() },
            target: hash_a,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == "aaa")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
}

// ===========================================================================
// EditVariant tests
// ===========================================================================

#[test]
fn edit_variant_creates_new_user_variant() {
    let path = "/etc/nginx/nginx.conf";
    let snap = make_variant_snapshot(path, "original-a", 3, "original-b", 2);
    let mut session = RefineSession::new(snap);

    let new_content = "worker_processes auto;";
    let hash_a = ContentHash::from_content(b"original-a");
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: new_content.into(),
            based_on: Some(hash_a),
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);

    // Should now have 3 variants: original-a (Alternative), original-b (Alternative),
    // new_content (Selected — user edit becomes the active variant)
    assert_eq!(variants.len(), 3, "edit should add a new variant");
    let new_variant = variants.iter().find(|v| v.content == new_content).unwrap();
    assert_eq!(new_variant.variant_selection, VariantSelection::Selected);

    // The previously-Selected original-a should now be Alternative
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == "original-a")
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
}

#[test]
fn edit_variant_converges_with_existing_content() {
    let path = "/etc/test.conf";
    let content_a = "version=1";
    let content_b = "version=2";
    let snap = make_variant_snapshot(path, content_a, 3, content_b, 2);
    let mut session = RefineSession::new(snap);

    // Edit with content that matches the existing content_b
    // This should converge: select the matching variant instead of creating a duplicate
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: content_b.into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);

    // Should still have exactly 2 variants (no duplicate created)
    assert_eq!(variants.len(), 2, "convergence should not create duplicate");
    // content_b should now be Selected (converged edit selects it)
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_b)
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
}

#[test]
fn edit_variant_based_on_nonexistent_hash_rejected() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    let bogus_hash = ContentHash::new("f".repeat(64)).unwrap();
    // based_on pointing to a non-existent hash should be rejected
    let result = session.apply(RefinementOp::EditVariant {
        item_id: ItemId::Config { path: path.into() },
        content: "new-content".into(),
        based_on: Some(bogus_hash),
        acknowledged: false,
    });
    assert!(
        result.is_err(),
        "EditVariant with bogus based_on hash must be rejected"
    );
}

#[test]
fn edit_variant_on_only_item_transitions_to_selected_alternative() {
    let path = "/etc/single.conf";
    let snap = make_single_variant_snapshot(path, "only-content", 5);
    let mut session = RefineSession::new(snap);

    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: "user-edit".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 2, "edit on Only creates a second variant");

    // User edit becomes Selected
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == "user-edit")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    // Original becomes Alternative
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == "only-content")
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
}

// ===========================================================================
// DiscardVariant tests
// ===========================================================================

#[test]
fn discard_user_created_variant() {
    let path = "/etc/nginx/nginx.conf";
    let snap = make_variant_snapshot(path, "host-a", 3, "host-b", 2);
    let mut session = RefineSession::new(snap);

    // Create a user variant
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: "user-edit".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    assert_eq!(variants_for_path(&proj, path).len(), 3);

    // Discard the user variant
    let user_hash = ContentHash::from_content(b"user-edit");
    session
        .apply(RefinementOp::DiscardVariant {
            item_id: ItemId::Config { path: path.into() },
            variant: user_hash,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 2, "discard should remove the user variant");
    assert!(!variants.iter().any(|v| v.content == "user-edit"));
}

#[test]
fn discard_selected_falls_back_to_original_selection() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "high-prev", 4, "low-prev", 1);
    let mut session = RefineSession::new(snap);

    // Create user variant (becomes Selected)
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: "user-content".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    // Verify user-content is Selected
    let proj = session.snapshot_projected();
    assert_eq!(
        variants_for_path(&proj, path)
            .iter()
            .find(|v| v.content == "user-content")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );

    // Discard the Selected user variant
    let user_hash = ContentHash::from_content(b"user-content");
    session
        .apply(RefinementOp::DiscardVariant {
            item_id: ItemId::Config { path: path.into() },
            variant: user_hash,
            acknowledged: false,
        })
        .unwrap();

    // Fallback: most-prevalent host-sourced variant becomes Selected
    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == "high-prev")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
        "fallback should select the most-prevalent host-sourced variant",
    );
}

#[test]
fn discard_host_sourced_variant_fails() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "host-a", 3, "host-b", 2);
    let mut session = RefineSession::new(snap);

    let hash_a = ContentHash::from_content(b"host-a");
    let result = session.apply(RefinementOp::DiscardVariant {
        item_id: ItemId::Config { path: path.into() },
        variant: hash_a,
        acknowledged: false,
    });
    assert!(
        result.is_err(),
        "discarding a host-sourced variant should fail"
    );
}

#[test]
fn discard_leaving_one_variant_becomes_only() {
    let path = "/etc/single.conf";
    let snap = make_single_variant_snapshot(path, "original", 5);
    let mut session = RefineSession::new(snap);

    // Add a user variant (now 2 variants)
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: "user-edit".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    // Discard the user variant (back to 1)
    let user_hash = ContentHash::from_content(b"user-edit");
    session
        .apply(RefinementOp::DiscardVariant {
            item_id: ItemId::Config { path: path.into() },
            variant: user_hash,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 1);
    assert_eq!(
        variants[0].variant_selection,
        VariantSelection::Only,
        "single remaining variant should be Only",
    );
}

// ===========================================================================
// Undo tests
// ===========================================================================

#[test]
fn undo_select_variant_restores_previous_selection() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    let hash_b = ContentHash::from_content(b"bbb");
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::Config { path: path.into() },
            target: hash_b,
            acknowledged: false,
        })
        .unwrap();

    // After apply: bbb is Selected
    let proj = session.snapshot_projected();
    assert_eq!(
        variants_for_path(&proj, path)
            .iter()
            .find(|v| v.content == "bbb")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );

    // Undo
    session.undo().unwrap();

    // After undo: aaa is Selected again (original state)
    let proj = session.snapshot_projected();
    assert_eq!(
        variants_for_path(&proj, path)
            .iter()
            .find(|v| v.content == "aaa")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    assert_eq!(
        variants_for_path(&proj, path)
            .iter()
            .find(|v| v.content == "bbb")
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
}

#[test]
fn undo_edit_variant_removes_user_content() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: "user-edit".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    // After apply: 3 variants
    let proj = session.snapshot_projected();
    assert_eq!(variants_for_path(&proj, path).len(), 3);

    // Undo
    session.undo().unwrap();

    // After undo: back to 2 original variants
    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert!(!variants.iter().any(|v| v.content == "user-edit"));
    // Original selection should be restored
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == "aaa")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
}

#[test]
fn undo_discard_variant_restores_discarded_variant() {
    let path = "/etc/test.conf";
    let snap = make_variant_snapshot(path, "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    // Create then discard a user variant
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config { path: path.into() },
            content: "user-edit".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let user_hash = ContentHash::from_content(b"user-edit");
    session
        .apply(RefinementOp::DiscardVariant {
            item_id: ItemId::Config { path: path.into() },
            variant: user_hash,
            acknowledged: false,
        })
        .unwrap();

    // After discard: 2 variants
    let proj = session.snapshot_projected();
    assert_eq!(variants_for_path(&proj, path).len(), 2);

    // Undo the discard
    session.undo().unwrap();

    // After undo: 3 variants again (user-edit restored)
    let proj = session.snapshot_projected();
    let variants = variants_for_path(&proj, path);
    assert_eq!(variants.len(), 3);
    assert!(variants.iter().any(|v| v.content == "user-edit"));
}

// ===========================================================================
// Validation tests
// ===========================================================================

#[test]
fn select_variant_unknown_path_fails() {
    let snap = make_variant_snapshot("/etc/real.conf", "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    let hash = ContentHash::from_content(b"aaa");
    let result = session.apply(RefinementOp::SelectVariant {
        item_id: ItemId::Config {
            path: "/etc/nonexistent.conf".into(),
        },
        target: hash,
        acknowledged: false,
    });
    assert!(result.is_err(), "select on unknown path should fail");
}

#[test]
fn select_variant_unknown_hash_fails() {
    let snap = make_variant_snapshot("/etc/test.conf", "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    let bogus = ContentHash::new("0".repeat(64)).unwrap();
    let result = session.apply(RefinementOp::SelectVariant {
        item_id: ItemId::Config {
            path: "/etc/test.conf".into(),
        },
        target: bogus,
        acknowledged: false,
    });
    assert!(result.is_err(), "select with unknown hash should fail");
}

#[test]
fn discard_variant_unknown_hash_fails() {
    let snap = make_variant_snapshot("/etc/test.conf", "aaa", 3, "bbb", 2);
    let mut session = RefineSession::new(snap);

    let bogus = ContentHash::new("0".repeat(64)).unwrap();
    let result = session.apply(RefinementOp::DiscardVariant {
        item_id: ItemId::Config {
            path: "/etc/test.conf".into(),
        },
        variant: bogus,
        acknowledged: false,
    });
    assert!(result.is_err(), "discard with unknown hash should fail");
}

// ===========================================================================
// DropIn/Quadlet/Compose helper functions
// ===========================================================================

/// Build a aggregate snapshot with two DropIn variants for testing.
fn make_dropin_variant_snapshot(
    path: &str,
    content_a: &str,
    count_a: i32,
    content_b: &str,
    count_b: i32,
) -> InspectionSnapshot {
    let host_count = (count_a + count_b) as usize;
    let mut snap = InspectionSnapshot {
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "test".into(),
            host_count,
            hostnames: (0..host_count).map(|i| format!("host-{i}")).collect(),
            merged_at: "2026-05-21T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        }),
        ..Default::default()
    };
    snap.units = Some(UnitSection {
        drop_ins: vec![
            SystemdDropIn {
                unit: "test.service".into(),
                path: path.into(),
                content: content_a.into(),
                disposition: Disposition::included(),
                shadow_type: None,
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: count_a,
                    total: host_count as i32,
                    hosts: (0..count_a as usize).map(|i| format!("host-{i}")).collect(),
                    ..Default::default()
                }),
            },
            SystemdDropIn {
                unit: "test.service".into(),
                path: path.into(),
                content: content_b.into(),
                disposition: Disposition::included(),
                shadow_type: None,
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: count_b,
                    total: host_count as i32,
                    hosts: (count_a as usize..host_count)
                        .map(|i| format!("host-{i}"))
                        .collect(),
                    ..Default::default()
                }),
            },
        ],
        ..Default::default()
    });
    snap
}

/// Build a aggregate snapshot with two Quadlet variants for testing.
fn make_quadlet_variant_snapshot(
    path: &str,
    content_a: &str,
    count_a: i32,
    content_b: &str,
    count_b: i32,
) -> InspectionSnapshot {
    let host_count = (count_a + count_b) as usize;
    let mut snap = InspectionSnapshot {
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "test".into(),
            host_count,
            hostnames: (0..host_count).map(|i| format!("host-{i}")).collect(),
            merged_at: "2026-05-21T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        }),
        ..Default::default()
    };
    snap.containers = Some(ContainerSection {
        quadlet_units: vec![
            QuadletUnit {
                path: path.into(),
                name: "test.container".into(),
                content: content_a.into(),
                image: "quay.io/test:latest".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: count_a,
                    total: host_count as i32,
                    hosts: (0..count_a as usize).map(|i| format!("host-{i}")).collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            QuadletUnit {
                path: path.into(),
                name: "test.container".into(),
                content: content_b.into(),
                image: "quay.io/test:latest".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: count_b,
                    total: host_count as i32,
                    hosts: (count_a as usize..host_count)
                        .map(|i| format!("host-{i}"))
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    snap
}

/// Build a aggregate snapshot with two Compose variants (different images lists).
fn make_compose_variant_snapshot(path: &str) -> InspectionSnapshot {
    let host_count = 5;
    let mut snap = InspectionSnapshot {
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "test".into(),
            host_count,
            hostnames: (0..host_count).map(|i| format!("host-{i}")).collect(),
            merged_at: "2026-05-21T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        }),
        ..Default::default()
    };
    snap.containers = Some(ContainerSection {
        compose_files: vec![
            ComposeFile {
                path: path.into(),
                images: vec![ComposeService {
                    service: "web".into(),
                    image: "nginx:1.24".into(),
                }],
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 3,
                    total: host_count as i32,
                    hosts: vec!["host-0".into(), "host-1".into(), "host-2".into()],
                    ..Default::default()
                }),
                raw_content: None,
            },
            ComposeFile {
                path: path.into(),
                images: vec![ComposeService {
                    service: "web".into(),
                    image: "nginx:1.25".into(),
                }],
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 2,
                    total: host_count as i32,
                    hosts: vec!["host-3".into(), "host-4".into()],
                    ..Default::default()
                }),
                raw_content: None,
            },
        ],
        ..Default::default()
    });
    snap
}

/// Helper to find all DropIn entries for a given path in a projected snapshot.
fn dropins_for_path(snap: &InspectionSnapshot, path: &str) -> Vec<SystemdDropIn> {
    snap.units
        .as_ref()
        .map(|s| {
            s.drop_ins
                .iter()
                .filter(|e| e.path == path)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Helper to find all Quadlet entries for a given path in a projected snapshot.
fn quadlets_for_path(snap: &InspectionSnapshot, path: &str) -> Vec<QuadletUnit> {
    snap.containers
        .as_ref()
        .map(|c| {
            c.quadlet_units
                .iter()
                .filter(|e| e.path == path)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Helper to find all Compose entries for a given path in a projected snapshot.
fn compose_for_path(snap: &InspectionSnapshot, path: &str) -> Vec<ComposeFile> {
    snap.containers
        .as_ref()
        .map(|c| {
            c.compose_files
                .iter()
                .filter(|e| e.path == path)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

// ===========================================================================
// DropIn variant tests
// ===========================================================================

#[test]
fn select_variant_dropin_swaps_selection() {
    let path = "/etc/systemd/system/test.service.d/override.conf";
    let content_a = "[Service]\nTimeoutStartSec=90";
    let content_b = "[Service]\nTimeoutStartSec=120";

    let snap = make_dropin_variant_snapshot(path, content_a, 3, content_b, 2);
    let mut session = RefineSession::new(snap);

    // Before: content_a is Selected
    let proj = session.snapshot_projected();
    let variants = dropins_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_a)
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );

    // Select content_b
    let hash_b = ContentHash::from_content(content_b.as_bytes());
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::DropIn { path: path.into() },
            target: hash_b,
            acknowledged: false,
        })
        .unwrap();

    // After: content_b is Selected
    let proj = session.snapshot_projected();
    let variants = dropins_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_b)
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_a)
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
}

#[test]
fn edit_variant_dropin_creates_user_variant() {
    let path = "/etc/systemd/system/test.service.d/override.conf";
    let snap = make_dropin_variant_snapshot(path, "original-a", 3, "original-b", 2);
    let mut session = RefineSession::new(snap);

    let new_content = "[Service]\nTimeoutStartSec=300";
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::DropIn { path: path.into() },
            content: new_content.into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = dropins_for_path(&proj, path);
    assert_eq!(variants.len(), 3, "edit should add a new drop-in variant");
    let new_variant = variants.iter().find(|v| v.content == new_content).unwrap();
    assert_eq!(new_variant.variant_selection, VariantSelection::Selected);
}

#[test]
fn discard_variant_dropin_removes_user_variant() {
    let path = "/etc/systemd/system/test.service.d/override.conf";
    let snap = make_dropin_variant_snapshot(path, "host-a", 3, "host-b", 2);
    let mut session = RefineSession::new(snap);

    // Create a user variant
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::DropIn { path: path.into() },
            content: "user-dropin".into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    assert_eq!(dropins_for_path(&proj, path).len(), 3);

    // Discard the user variant
    let user_hash = ContentHash::from_content(b"user-dropin");
    session
        .apply(RefinementOp::DiscardVariant {
            item_id: ItemId::DropIn { path: path.into() },
            variant: user_hash,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = dropins_for_path(&proj, path);
    assert_eq!(
        variants.len(),
        2,
        "discard should remove the user drop-in variant"
    );
    assert!(!variants.iter().any(|v| v.content == "user-dropin"));
}

// ===========================================================================
// Quadlet variant tests
// ===========================================================================

#[test]
fn select_variant_quadlet_works() {
    let path = "/etc/containers/systemd/app.container";
    let content_a = "[Container]\nImage=quay.io/app:v1";
    let content_b = "[Container]\nImage=quay.io/app:v2";

    let snap = make_quadlet_variant_snapshot(path, content_a, 3, content_b, 2);
    let mut session = RefineSession::new(snap);

    // Select content_b
    let hash_b = ContentHash::from_content(content_b.as_bytes());
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::Quadlet { path: path.into() },
            target: hash_b,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = quadlets_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_b)
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    assert_eq!(
        variants
            .iter()
            .find(|v| v.content == content_a)
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
}

#[test]
fn edit_variant_quadlet_works() {
    let path = "/etc/containers/systemd/app.container";
    let snap = make_quadlet_variant_snapshot(path, "original-a", 3, "original-b", 2);
    let mut session = RefineSession::new(snap);

    let new_content = "[Container]\nImage=quay.io/app:v3";
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Quadlet { path: path.into() },
            content: new_content.into(),
            based_on: None,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = quadlets_for_path(&proj, path);
    assert_eq!(variants.len(), 3, "edit should add a new quadlet variant");
    let new_variant = variants.iter().find(|v| v.content == new_content).unwrap();
    assert_eq!(new_variant.variant_selection, VariantSelection::Selected);
}

// ===========================================================================
// Compose variant tests
// ===========================================================================

#[test]
fn select_variant_compose_works() {
    let path = "/opt/app/docker-compose.yml";
    let snap = make_compose_variant_snapshot(path);
    let mut session = RefineSession::new(snap);

    // Compute hash of the Alternative variant (nginx:1.25)
    let alt_images = vec![ComposeService {
        service: "web".into(),
        image: "nginx:1.25".into(),
    }];
    let hash_b = ContentHash::from_content(serde_json::to_string(&alt_images).unwrap().as_bytes());

    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::Compose { path: path.into() },
            target: hash_b,
            acknowledged: false,
        })
        .unwrap();

    let proj = session.snapshot_projected();
    let variants = compose_for_path(&proj, path);
    assert_eq!(variants.len(), 2);
    // The nginx:1.25 variant should now be Selected
    assert_eq!(
        variants
            .iter()
            .find(|v| v.images[0].image == "nginx:1.25")
            .unwrap()
            .variant_selection,
        VariantSelection::Selected,
    );
    assert_eq!(
        variants
            .iter()
            .find(|v| v.images[0].image == "nginx:1.24")
            .unwrap()
            .variant_selection,
        VariantSelection::Alternative,
    );
    // The path's include moves to the selected variant alone.
    let included: Vec<_> = variants
        .iter()
        .filter(|v| v.disposition.is_included())
        .map(|v| v.images[0].image.as_str())
        .collect();
    assert_eq!(included, ["nginx:1.25"]);
}

/// Two compose versions with the same images are told apart by their text,
/// when one is selected and when the changes are counted.
#[test]
fn select_variant_compose_goes_by_the_text() {
    let path = "/opt/app/docker-compose.yml";
    let mut snap = make_compose_variant_snapshot(path);
    let texts = ["ports: [\"8080:80\"]\n", "ports: [\"9090:80\"]\n"];
    let files = &mut snap.containers.as_mut().unwrap().compose_files;
    for (file, text) in files.iter_mut().zip(texts) {
        file.images.clear();
        file.raw_content = Some(text.into());
    }
    let mut session = RefineSession::new(snap);
    assert_eq!(session.pending_changes().variants_changed, 0);

    for (target, changed) in [(1, 2), (0, 0)] {
        session
            .apply(RefinementOp::SelectVariant {
                item_id: ItemId::Compose { path: path.into() },
                target: ContentHash::from_content(texts[target].as_bytes()),
                acknowledged: false,
            })
            .unwrap();
        let selected: Vec<_> = compose_for_path(&session.snapshot_projected(), path)
            .into_iter()
            .filter(|v| v.variant_selection == VariantSelection::Selected)
            .map(|v| v.raw_content.unwrap())
            .collect();
        assert_eq!(selected, [texts[target]]);
        assert_eq!(session.pending_changes().variants_changed, changed);
    }
}

#[test]
fn edit_variant_compose_rejected() {
    let path = "/opt/app/docker-compose.yml";
    let snap = make_compose_variant_snapshot(path);
    let mut session = RefineSession::new(snap);

    let result = session.apply(RefinementOp::EditVariant {
        item_id: ItemId::Compose { path: path.into() },
        content: "should-not-work".into(),
        based_on: None,
        acknowledged: false,
    });
    assert!(
        result.is_err(),
        "EditVariant must be rejected for Compose items"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.ends_with(
            "A compose file cannot be edited in refine. Export, then edit the file in the export."
        ),
        "{err_msg}"
    );
}

#[test]
fn edit_variant_based_on_hash_from_different_item_rejected() {
    // Create snapshot with two config paths, each having variants.
    // Hash from path A used as based_on for EditVariant on path B should fail.
    let host_count = 5;
    let mut snap = InspectionSnapshot {
        aggregate_meta: Some(AggregateSnapshotMeta {
            label: "test".into(),
            host_count,
            hostnames: (0..host_count).map(|i| format!("host-{i}")).collect(),
            merged_at: "2026-05-21T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        }),
        ..Default::default()
    };
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            // Path A
            ConfigFileEntry {
                path: "/etc/path-a.conf".into(),
                content: "path-a-content".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 3,
                    total: host_count as i32,
                    hosts: vec!["host-0".into(), "host-1".into(), "host-2".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/path-a.conf".into(),
                content: "path-a-variant-2".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 2,
                    total: host_count as i32,
                    hosts: vec!["host-3".into(), "host-4".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            // Path B
            ConfigFileEntry {
                path: "/etc/path-b.conf".into(),
                content: "path-b-content".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 4,
                    total: host_count as i32,
                    hosts: vec![
                        "host-0".into(),
                        "host-1".into(),
                        "host-2".into(),
                        "host-3".into(),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/path-b.conf".into(),
                content: "path-b-variant-2".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 1,
                    total: host_count as i32,
                    hosts: vec!["host-4".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
    });

    let mut session = RefineSession::new(snap);

    // Get hash of path-a content
    let hash_from_path_a = ContentHash::from_content(b"path-a-content");

    // Try to use path-a's hash as based_on for an edit on path-b — should fail
    let result = session.apply(RefinementOp::EditVariant {
        item_id: ItemId::Config {
            path: "/etc/path-b.conf".into(),
        },
        content: "new-content-for-b".into(),
        based_on: Some(hash_from_path_a),
        acknowledged: false,
    });
    assert!(
        result.is_err(),
        "EditVariant with based_on hash from a different item's path must be rejected"
    );
}

#[test]
fn discard_variant_compose_rejected() {
    let path = "/opt/app/docker-compose.yml";
    let snap = make_compose_variant_snapshot(path);
    let mut session = RefineSession::new(snap);

    let bogus = ContentHash::new("0".repeat(64)).unwrap();
    let result = session.apply(RefinementOp::DiscardVariant {
        item_id: ItemId::Compose { path: path.into() },
        variant: bogus,
        acknowledged: false,
    });
    assert!(
        result.is_err(),
        "DiscardVariant must be rejected for Compose items"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.ends_with(
            "A compose file cannot be edited in refine, so it has no edit to discard. To change \
             which version the export has, select another one."
        ),
        "{err_msg}"
    );
}

// ===========================================================================
// Selection decides what ships
// ===========================================================================

/// The variant kinds whose include is toggled per path.
#[derive(Debug, Clone, Copy)]
enum ShippedKind {
    Config,
    DropIn,
    Quadlet,
}

/// The order the user picks a variant and includes the path in.
#[derive(Debug, Clone, Copy)]
enum PickOrder {
    SelectThenInclude,
    IncludeThenSelect,
}

impl ShippedKind {
    fn path(self) -> &'static str {
        match self {
            Self::Config => "/etc/sysctl.d/99-fleet.conf",
            Self::DropIn => "/etc/systemd/system/test.service.d/override.conf",
            Self::Quadlet => "/etc/containers/systemd/test.container",
        }
    }

    fn snapshot(self, a: &str, b: &str) -> InspectionSnapshot {
        let path = self.path();
        match self {
            Self::Config => make_variant_snapshot(path, a, 3, b, 2),
            Self::DropIn => make_dropin_variant_snapshot(path, a, 3, b, 2),
            Self::Quadlet => make_quadlet_variant_snapshot(path, a, 3, b, 2),
        }
    }

    fn item_id(self) -> ItemId {
        let path = self.path().to_string();
        match self {
            Self::Config => ItemId::Config { path },
            Self::DropIn => ItemId::DropIn { path },
            Self::Quadlet => ItemId::Quadlet { path },
        }
    }

    /// Every entry at the path as (content, selection, included).
    fn rows(self, snap: &InspectionSnapshot) -> Vec<(String, VariantSelection, bool)> {
        let path = self.path();
        match self {
            Self::Config => variants_for_path(snap, path)
                .into_iter()
                .map(|e| (e.content, e.variant_selection, e.disposition.is_included()))
                .collect(),
            Self::DropIn => dropins_for_path(snap, path)
                .into_iter()
                .map(|e| (e.content, e.variant_selection, e.disposition.is_included()))
                .collect(),
            Self::Quadlet => quadlets_for_path(snap, path)
                .into_iter()
                .map(|e| (e.content, e.variant_selection, e.disposition.is_included()))
                .collect(),
        }
    }
}

/// Pick variant B (not the merge's winner) and include the path, in
/// either order: the export ships B and only B, and the row the view
/// shows (the Selected entry) is the included one.
#[test]
fn selected_variant_is_the_one_the_export_ships() {
    use inspectah_pipeline::render::configtree::{Destination, staged_writes};

    let content_a = "winner = a\n";
    let content_b = "chosen = b\n";
    for kind in [
        ShippedKind::Config,
        ShippedKind::DropIn,
        ShippedKind::Quadlet,
    ] {
        for order in [PickOrder::SelectThenInclude, PickOrder::IncludeThenSelect] {
            let case = format!("{kind:?} {order:?}");
            let mut session = RefineSession::new(kind.snapshot(content_a, content_b));
            let select = RefinementOp::SelectVariant {
                item_id: kind.item_id(),
                target: ContentHash::from_content(content_b.as_bytes()),
                acknowledged: false,
            };
            let include = RefinementOp::SetInclude {
                item_id: kind.item_id(),
                include: true,
                acknowledged: false,
            };
            let ops = match order {
                PickOrder::SelectThenInclude => [select, include],
                PickOrder::IncludeThenSelect => [include, select],
            };
            for op in ops {
                session.apply(op).expect(&case);
            }

            let projected = session.snapshot_projected();
            let rows = kind.rows(&projected);
            let included: Vec<_> = rows.iter().filter(|r| r.2).collect();
            assert_eq!(
                included.len(),
                1,
                "{case}: exactly one variant included: {rows:?}"
            );
            assert_eq!(included[0].0, content_b, "{case}: B is included: {rows:?}");
            assert_eq!(
                included[0].1,
                VariantSelection::Selected,
                "{case}: the included variant is the Selected one: {rows:?}"
            );

            // Quadlets are written by unit name, not through the staged
            // config tree; the projection above is what that writer reads.
            if !matches!(kind, ShippedKind::Quadlet) {
                let dest = Destination::new(kind.path()).expect("valid destination");
                let staged = staged_writes(&projected);
                let write = staged
                    .writes
                    .get(&dest)
                    .unwrap_or_else(|| panic!("{case}: nothing written at {dest:?}: {staged:?}"));
                assert_eq!(write.content, content_b, "{case}: shipped content");
            }
        }
    }
}

/// Including then switching back to the winner moves the include back:
/// a path never carries two included variants.
#[test]
fn reselecting_the_winner_moves_the_include_back() {
    let content_a = "winner = a\n";
    let content_b = "chosen = b\n";
    for kind in [
        ShippedKind::Config,
        ShippedKind::DropIn,
        ShippedKind::Quadlet,
    ] {
        let mut session = RefineSession::new(kind.snapshot(content_a, content_b));
        for target in [content_b, content_a] {
            session
                .apply(RefinementOp::SelectVariant {
                    item_id: kind.item_id(),
                    target: ContentHash::from_content(target.as_bytes()),
                    acknowledged: false,
                })
                .unwrap();
            if target == content_b {
                session
                    .apply(RefinementOp::SetInclude {
                        item_id: kind.item_id(),
                        include: true,
                        acknowledged: false,
                    })
                    .unwrap();
            }
        }
        let rows = kind.rows(&session.snapshot_projected());
        let included: Vec<_> = rows.iter().filter(|r| r.2).map(|r| &r.0).collect();
        assert_eq!(included, vec![content_a], "{kind:?}: {rows:?}");
    }
}

/// Excluding the path excludes every variant, whichever is selected.
#[test]
fn excluding_the_path_excludes_every_variant() {
    let content_a = "winner = a\n";
    let content_b = "chosen = b\n";
    for kind in [
        ShippedKind::Config,
        ShippedKind::DropIn,
        ShippedKind::Quadlet,
    ] {
        let mut session = RefineSession::new(kind.snapshot(content_a, content_b));
        for op in [
            RefinementOp::SetInclude {
                item_id: kind.item_id(),
                include: true,
                acknowledged: false,
            },
            RefinementOp::SelectVariant {
                item_id: kind.item_id(),
                target: ContentHash::from_content(content_b.as_bytes()),
                acknowledged: false,
            },
            RefinementOp::SetInclude {
                item_id: kind.item_id(),
                include: false,
                acknowledged: false,
            },
        ] {
            session.apply(op).unwrap();
        }
        let rows = kind.rows(&session.snapshot_projected());
        assert!(rows.iter().all(|r| !r.2), "{kind:?}: {rows:?}");
    }
}

// ===========================================================================
// Repo files: a variant kind with a picker and a diff (spec § 6.8, § 9.2)
// ===========================================================================

const REPO_PATH: &str = "/etc/yum.repos.d/app.repo";

/// A fleet whose repo file at [`REPO_PATH`] holds `a` on two hosts,
/// selected and included, and `b` on one, an excluded alternative. A
/// config row at the same path holds `a` too, as a `.repo` file's
/// configuration row does.
fn repo_variant_snapshot(a: &str, b: &str) -> InspectionSnapshot {
    use inspectah_core::types::rpm::{RepoFile, RpmSection};
    let mut snap = make_variant_snapshot(REPO_PATH, a, 2, "other config", 1);
    // The config rows at the path are excluded, so the repo file's
    // selected version is what the export stages.
    for file in &mut snap.config.as_mut().unwrap().files {
        file.disposition = Disposition::excluded();
    }
    let row = |content: &str, include: bool, selection, hosts: &[&str]| RepoFile {
        path: REPO_PATH.into(),
        content: content.into(),
        disposition: Disposition::from_bool(include),
        variant_selection: selection,
        aggregate: Some(AggregatePrevalence {
            count: hosts.len() as i32,
            total: 3,
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Default::default()
        }),
        ..Default::default()
    };
    snap.rpm = Some(RpmSection {
        repo_files: vec![
            row(a, true, VariantSelection::Selected, &["host-0", "host-1"]),
            row(b, false, VariantSelection::Alternative, &["host-2"]),
        ],
        ..Default::default()
    });
    snap
}

/// (content, selection, included) of each repo file at [`REPO_PATH`].
fn repo_rows(snap: &InspectionSnapshot) -> Vec<(String, VariantSelection, bool)> {
    snap.rpm
        .as_ref()
        .unwrap()
        .repo_files
        .iter()
        .filter(|f| f.path == REPO_PATH)
        .map(|f| {
            (
                f.content.clone(),
                f.variant_selection,
                f.disposition.is_included(),
            )
        })
        .collect()
}

/// Selecting the other repo-file variant moves the selection and the
/// path's include to it, and leaves the config row at the same path as it
/// was.
#[test]
fn select_variant_on_a_repo_file_moves_selection_and_include() {
    let (a, b) = ("[app]\nbaseurl=https://a/\n", "[app]\nbaseurl=https://b/\n");
    let mut session = RefineSession::new(repo_variant_snapshot(a, b));
    let config_before = variants_for_path(&session.snapshot_projected(), REPO_PATH);

    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::RepoFile {
                path: REPO_PATH.into(),
            },
            target: ContentHash::from_content(b.as_bytes()),
            acknowledged: false,
        })
        .expect("a repo-file variant can be selected");

    let proj = session.snapshot_projected();
    assert_eq!(
        repo_rows(&proj),
        vec![
            (a.to_string(), VariantSelection::Alternative, false),
            (b.to_string(), VariantSelection::Selected, true),
        ]
    );
    assert_eq!(variants_for_path(&proj, REPO_PATH), config_before);
}

/// A hash no repo-file variant has is an unknown target; a repo file
/// offers no edit and no discard, and its include is its repo's switch.
#[test]
fn repo_file_ops_other_than_select_are_refused() {
    use inspectah_refine::types::RefineError;
    let (a, b) = ("[app]\nbaseurl=https://a/\n", "[app]\nbaseurl=https://b/\n");
    let mut session = RefineSession::new(repo_variant_snapshot(a, b));
    let item_id = ItemId::RepoFile {
        path: REPO_PATH.into(),
    };
    let unknown = session.apply(RefinementOp::SelectVariant {
        item_id: item_id.clone(),
        target: ContentHash::from_content(b"no host has this"),
        acknowledged: false,
    });
    assert!(
        matches!(unknown, Err(RefineError::UnknownTarget(_))),
        "{unknown:?}"
    );
    let edit = session.apply(RefinementOp::EditVariant {
        item_id: item_id.clone(),
        content: "[app]\n".into(),
        based_on: None,
        acknowledged: false,
    });
    assert!(matches!(edit, Err(RefineError::BadRequest(_))), "{edit:?}");
    let discard = session.apply(RefinementOp::DiscardVariant {
        item_id: item_id.clone(),
        variant: ContentHash::from_content(b.as_bytes()),
        acknowledged: false,
    });
    assert!(
        matches!(discard, Err(RefineError::BadRequest(_))),
        "{discard:?}"
    );
    let include = session.apply(RefinementOp::SetInclude {
        item_id,
        include: true,
        acknowledged: false,
    });
    assert!(
        matches!(include, Err(RefineError::BadRequest(_))),
        "{include:?}"
    );
    assert_eq!(
        repo_rows(&session.snapshot_projected())[0].1,
        VariantSelection::Selected
    );
}

/// Selecting a repo-file variant is an operator's edit of the path: every
/// entry there is marked `edited`, the path's include and reason stay as
/// they were, and the selected entry carries the include. Checked on an
/// included path and on an excluded one.
#[test]
fn selecting_a_repo_file_variant_marks_the_path_edited() {
    use inspectah_core::defaults::reasons::DefaultReason;
    let (a, b) = ("[app]\nbaseurl=https://a/\n", "[app]\nbaseurl=https://b/\n");
    let reason = || Some(DefaultReason::NotOnEveryHost);
    for include in [true, false] {
        let mut snap = repo_variant_snapshot(a, b);
        let rpm = snap.rpm.as_mut().unwrap();
        rpm.repo_files[0].disposition = Disposition::decided(include, reason());
        rpm.repo_files[1].disposition = Disposition::decided(false, reason());
        let mut session = RefineSession::new(snap);
        session
            .apply(RefinementOp::SelectVariant {
                item_id: ItemId::RepoFile {
                    path: REPO_PATH.into(),
                },
                target: ContentHash::from_content(b.as_bytes()),
                acknowledged: false,
            })
            .expect("a repo-file variant can be selected");
        let proj = session.snapshot_projected();
        let by_content = |content: &str| {
            proj.rpm
                .as_ref()
                .unwrap()
                .repo_files
                .iter()
                .find(|f| f.path == REPO_PATH && f.content == content)
                .unwrap()
                .disposition
                .clone()
        };
        let edited = |include| Disposition::Decided {
            include,
            reason: reason(),
            edited: true,
        };
        assert_eq!(
            by_content(b),
            edited(include),
            "include {include}: selected"
        );
        assert_eq!(by_content(a), edited(false), "include {include}: other");
    }
}

/// A repo-file selection follows the rule of every other variant kind:
/// selecting the version the path already ships, and nothing else, leaves
/// it unedited; once a selection changed the version, the path stays
/// edited when a later one selects the first version back; and undo
/// replays the selections that remain, down to none.
#[test]
fn a_repo_file_path_stays_edited_once_its_version_changed() {
    let (a, b) = ("[app]\nbaseurl=https://a/\n", "[app]\nbaseurl=https://b/\n");
    let select = |content: &str| RefinementOp::SelectVariant {
        item_id: ItemId::RepoFile {
            path: REPO_PATH.into(),
        },
        target: ContentHash::from_content(content.as_bytes()),
        acknowledged: false,
    };
    let edited = |session: &RefineSession| -> Vec<bool> {
        session
            .snapshot_projected()
            .rpm
            .as_ref()
            .unwrap()
            .repo_files
            .iter()
            .filter(|f| f.path == REPO_PATH)
            .map(|f| matches!(f.disposition, Disposition::Decided { edited: true, .. }))
            .collect()
    };

    let mut session = RefineSession::new(repo_variant_snapshot(a, b));
    session.apply(select(a)).unwrap();
    assert_eq!(
        edited(&session),
        [false, false],
        "the shipped version selected"
    );

    let mut session = RefineSession::new(repo_variant_snapshot(a, b));
    session.apply(select(b)).unwrap();
    assert_eq!(edited(&session), [true, true], "the other version selected");
    session.apply(select(a)).unwrap();
    assert_eq!(
        edited(&session),
        [true, true],
        "the first version selected back"
    );
    assert_eq!(
        repo_rows(&session.snapshot_projected())[0].1,
        VariantSelection::Selected
    );
    session.undo().unwrap();
    assert_eq!(edited(&session), [true, true], "the selection back undone");
    session.undo().unwrap();
    assert_eq!(edited(&session), [false, false], "both selections undone");
}

/// A `RepoFile` selection names one of the path's recorded repo-file
/// variants. A config variant the operator wrote at the same path (a
/// `.repo` file is also a config row) is not one.
#[test]
fn a_repo_file_selection_refuses_a_config_variant_at_the_same_path() {
    use inspectah_refine::types::RefineError;
    let (a, b) = ("[app]\nbaseurl=https://a/\n", "[app]\nbaseurl=https://b/\n");
    let written = "[app]\nbaseurl=https://written/\n";
    let mut session = RefineSession::new(repo_variant_snapshot(a, b));
    session
        .apply(RefinementOp::EditVariant {
            item_id: ItemId::Config {
                path: REPO_PATH.into(),
            },
            content: written.into(),
            based_on: None,
            acknowledged: false,
        })
        .expect("the config row at the path can be edited");
    let selected = session.apply(RefinementOp::SelectVariant {
        item_id: ItemId::RepoFile {
            path: REPO_PATH.into(),
        },
        target: ContentHash::from_content(written.as_bytes()),
        acknowledged: false,
    });
    assert!(
        matches!(selected, Err(RefineError::UnknownTarget(_))),
        "{selected:?}"
    );
    assert_eq!(
        repo_rows(&session.snapshot_projected()),
        vec![
            (a.to_string(), VariantSelection::Selected, true),
            (b.to_string(), VariantSelection::Alternative, false),
        ]
    );
}

/// Two versions of a repo file that define different sections naming
/// different keys. After the other version is selected, the repo
/// switches, the ownership of the keys and the export follow the selected
/// version: its section's switch drops the file, its key and its package,
/// and brings them back, and the section only the unselected version
/// defines has nothing to decide.
#[test]
fn repo_toggles_follow_the_selected_repo_file_version() {
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::rpm::{PackageEntry, RepoFile};
    use inspectah_pipeline::render;
    use inspectah_refine::types::RefineError;

    const KEY_A: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-app-a";
    const KEY_B: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-app-b";
    let a = format!(
        "[app]\nbaseurl=https://a.example.com/\nenabled=1\ngpgcheck=1\ngpgkey=file://{KEY_A}\n"
    );
    let b = format!(
        "[app-b]\nbaseurl=https://b.example.com/\nenabled=1\ngpgcheck=1\ngpgkey=file://{KEY_B}\n"
    );
    let mut snap = repo_variant_snapshot(&a, &b);
    let rpm = snap.rpm.as_mut().unwrap();
    let key = |path: &str| RepoFile {
        path: path.into(),
        content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\nkey\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    rpm.gpg_keys = vec![key(KEY_A), key(KEY_B)];
    let package = |name: &str, repo: &str| PackageEntry {
        name: name.into(),
        version: "1".into(),
        release: "1.el9".into(),
        arch: "noarch".into(),
        source_repo: repo.into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    rpm.packages_added = vec![package("tool-a", "app"), package("tool-b", "app-b")];
    // A baseline without the packages, so the classifier keeps them.
    snap.baseline = inspectah_core::baseline::BaselineData {
        image_digest: "sha256:test".into(),
        packages: Default::default(),
        extracted_at: "2026-11-30T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };

    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::RepoFile {
                path: REPO_PATH.into(),
            },
            target: ContentHash::from_content(b.as_bytes()),
            acknowledged: false,
        })
        .expect("a repo-file variant can be selected");
    assert_eq!(session.repo_owns("app-b"), vec![KEY_B, REPO_PATH]);
    assert!(session.repo_owns("app").is_empty());

    let set_repo = |session: &mut RefineSession, id: &str, include: bool| {
        session.apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo { path: id.into() },
            include,
            acknowledged: false,
        })
    };
    let stale = set_repo(&mut session, "app", false);
    assert!(
        matches!(stale, Err(RefineError::NoopTarget(_))),
        "the unselected version's section has nothing to decide: {stale:?}"
    );

    let included = |session: &RefineSession, path: &str| {
        let rpm = session.snapshot_projected().rpm.unwrap();
        rpm.repo_files
            .iter()
            .chain(rpm.gpg_keys.iter())
            .any(|f| f.path == path && f.disposition.is_included())
    };
    let package_included = |session: &RefineSession, name: &str| {
        let rpm = session.snapshot_projected().rpm.unwrap();
        rpm.packages_added
            .iter()
            .any(|p| p.name == name && p.disposition.is_included())
    };
    let staged = |session: &RefineSession| {
        let snap = session.snapshot_projected();
        let dir = tempfile::tempdir().expect("tempdir");
        render::render_all(&snap, &RenderContext { target: None }, dir.path()).expect("render");
        std::fs::read_to_string(
            dir.path()
                .join("config")
                .join(REPO_PATH.trim_start_matches('/')),
        )
        .ok()
    };
    assert!(package_included(&session, "tool-b"));
    assert_eq!(staged(&session).as_deref(), Some(b.as_str()));

    set_repo(&mut session, "app-b", false).expect("the selected version's repo can be excluded");
    assert!(!included(&session, REPO_PATH), "the repo file is dropped");
    assert!(!included(&session, KEY_B), "its key is dropped");
    assert!(
        included(&session, KEY_A),
        "the other version's key has no owner"
    );
    assert!(
        !package_included(&session, "tool-b"),
        "its package is dropped"
    );
    assert_eq!(staged(&session), None, "the export stages no repo file");

    set_repo(&mut session, "app-b", true).expect("the selected version's repo can be included");
    assert!(included(&session, REPO_PATH));
    assert!(included(&session, KEY_B));
    assert!(package_included(&session, "tool-b"));
    assert_eq!(staged(&session).as_deref(), Some(b.as_str()));
}

/// A repo file the hosts hold in two versions is carried by its selected
/// one, so its repo reads as carried and an include, which would change
/// nothing, is refused and records no step.
#[test]
fn a_repo_file_in_two_versions_reads_as_carried() {
    let (a, b) = (
        "[app]\nbaseurl=https://a.example.com/\n",
        "[app]\nbaseurl=https://b.example.com/\n",
    );
    let set_repo = |include| RefinementOp::SetInclude {
        item_id: ItemId::Repo { path: "app".into() },
        include,
        acknowledged: false,
    };
    let mut session = RefineSession::new(repo_variant_snapshot(a, b));
    for chosen in [a, b] {
        session
            .apply(RefinementOp::SelectVariant {
                item_id: ItemId::RepoFile {
                    path: REPO_PATH.into(),
                },
                target: ContentHash::from_content(chosen.as_bytes()),
                acknowledged: false,
            })
            .expect("a repo-file variant can be selected");
        let state = session.repo_state("app");
        assert_eq!((state.carriage_included, state.carriage_count), (1, 1));
        assert!(state.carried());
        let steps = session.timeline_len();
        let refused = session.apply(set_repo(true));
        assert!(
            matches!(&refused, Err(RefineError::NoopTarget(m)) if m.contains("already kept")),
            "{refused:?}"
        );
        assert_eq!(session.timeline_len(), steps);
    }

    session
        .apply(set_repo(false))
        .expect("a carried repo turns off");
    let state = session.repo_state("app");
    assert!(!state.kept);
    assert_eq!((state.carriage_included, state.carriage_count), (0, 1));
}

/// Two spellings of one path are one destination, which the export copies
/// when either entry is included, so the repo reads as carried, as the
/// entry's own export state does; turning the repo off drops both.
#[test]
fn a_key_under_two_spellings_is_carried_when_either_is_included() {
    use inspectah_core::types::rpm::RepoFile;
    use inspectah_refine::types::RepoOwnedExport;

    const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-app";
    const OTHER_SPELLING: &str = "/etc/pki//rpm-gpg/RPM-GPG-KEY-app";
    let content = format!(
        "[app]\nbaseurl=https://a.example.com/\ngpgkey=file://{KEY} file://{OTHER_SPELLING}\n"
    );
    let mut snap = repo_variant_snapshot(&content, "[app]\nbaseurl=https://b.example.com/\n");
    let key = |path: &str, include| RepoFile {
        path: path.into(),
        content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\nkey\n".into(),
        disposition: Disposition::from_bool(include),
        ..Default::default()
    };
    snap.rpm.as_mut().unwrap().gpg_keys = vec![key(KEY, true), key(OTHER_SPELLING, false)];
    let mut session = RefineSession::new(snap);
    let export = |session: &RefineSession| {
        let owned = session.repo_owned();
        let entry = owned
            .iter()
            .find(|e| e.destination == KEY)
            .expect("the key");
        entry.export.clone()
    };

    let state = session.repo_state("app");
    assert_eq!((state.carriage_included, state.carriage_count), (2, 2));
    assert!(matches!(export(&session), RepoOwnedExport::Ships { .. }));

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo { path: "app".into() },
            include: false,
            acknowledged: false,
        })
        .expect("a carried repo turns off");
    assert_eq!(session.repo_state("app").carriage_included, 0);
    assert_eq!(export(&session), RepoOwnedExport::NotShipped);
}

/// A repo op is read with the repo index in force when it was made, by the
/// export and the controls alike. Version A defines `[site]` and `[other]`,
/// sharing a file and a key; `site` is excluded; version B, defining
/// `[SITE]` and `[other]`, is selected; `other` is excluded. The exclusion
/// named `site`, which B does not define, so `SITE` was never excluded:
/// it keeps the file and the key, and its control says it is kept.
#[test]
fn repo_controls_read_each_op_with_the_index_it_was_made_under() {
    use inspectah_core::types::rpm::RepoFile;

    const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-site";
    let section = |id: &str| {
        format!(
            "[{id}]\nbaseurl=https://{id}.example.com/\nenabled=1\ngpgcheck=1\ngpgkey=file://{KEY}\n"
        )
    };
    let a = format!("{}\n{}", section("site"), section("other"));
    let b = format!("{}\n{}", section("SITE"), section("other"));
    let mut snap = repo_variant_snapshot(&a, &b);
    snap.rpm.as_mut().unwrap().gpg_keys = vec![RepoFile {
        path: KEY.into(),
        content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\nkey\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }];
    let mut session = RefineSession::new(snap);
    let set_repo = |session: &mut RefineSession, id: &str, include: bool| {
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Repo { path: id.into() },
                include,
                acknowledged: false,
            })
            .unwrap_or_else(|e| panic!("repo {id} can be set to {include}: {e:?}"));
    };
    set_repo(&mut session, "site", false);
    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::RepoFile {
                path: REPO_PATH.into(),
            },
            target: ContentHash::from_content(b.as_bytes()),
            acknowledged: false,
        })
        .expect("a repo-file variant can be selected");
    set_repo(&mut session, "other", false);

    let rpm = session.snapshot_projected().rpm.unwrap();
    let carried = |path: &str| {
        rpm.repo_files
            .iter()
            .chain(rpm.gpg_keys.iter())
            .any(|f| f.path == path && f.disposition.is_included())
    };
    assert!(carried(REPO_PATH), "SITE keeps the file");
    assert!(carried(KEY), "SITE keeps the key");
    assert!(session.repo_state("SITE").kept, "no op excluded SITE");
    assert!(!session.repo_state("other").kept);
}

// ===========================================================================
// A selection that names a version the file does not hold
// ===========================================================================

const VENV_PATH: &str = "/opt/venv";
const TOOL_PATH: &str = "/opt/tool";

/// Every kind with versions at a path, in one fleet of five: two versions
/// of each, the first selected.
fn every_version_kind() -> (InspectionSnapshot, Vec<ItemId>) {
    use inspectah_core::types::nonrpm::{
        LanguagePackage, NonRpmItem, NonRpmSoftwareSection, UnmanagedFile, UnmanagedFileSection,
    };
    let compose = "/opt/app/docker-compose.yml";
    let (a, b) = ("a = 1\n", "b = 2\n");
    let mut snap = make_compose_variant_snapshot(compose);
    snap.schema_version = inspectah_core::snapshot::SCHEMA_VERSION;
    for file in &mut snap.containers.as_mut().unwrap().compose_files {
        file.raw_content = Some(format!("image: {}\n", file.images[0].image));
    }
    snap.config = ShippedKind::Config.snapshot(a, b).config;
    snap.units = ShippedKind::DropIn.snapshot(a, b).units;
    snap.containers.as_mut().unwrap().quadlet_units = ShippedKind::Quadlet
        .snapshot(a, b)
        .containers
        .unwrap()
        .quadlet_units;
    snap.rpm = repo_variant_snapshot("[app]\nname=a\n", "[app]\nname=b\n").rpm;
    let selections = [VariantSelection::Selected, VariantSelection::Alternative];
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: [a, b]
            .into_iter()
            .zip(selections)
            .map(|(content, variant_selection)| UnmanagedFile {
                path: TOOL_PATH.into(),
                content_hash: ContentHash::from_content(content.as_bytes())
                    .as_str()
                    .into(),
                disposition: Disposition::from_bool(content == a),
                variant_selection,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: ["3.0.0", "3.1.0"]
            .into_iter()
            .map(|version| NonRpmItem {
                path: VENV_PATH.into(),
                name: "venv".into(),
                method: "python venv".into(),
                disposition: Disposition::from_bool(version == "3.0.0"),
                packages: vec![LanguagePackage {
                    name: "flask".into(),
                    version: version.into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    let ids = vec![
        ShippedKind::Config.item_id(),
        ShippedKind::DropIn.item_id(),
        ShippedKind::Quadlet.item_id(),
        ItemId::Compose {
            path: compose.into(),
        },
        ItemId::RepoFile {
            path: REPO_PATH.into(),
        },
        ItemId::UnmanagedFile {
            path: TOOL_PATH.into(),
        },
        ItemId::LanguageEnv {
            ecosystem: "pip".into(),
            path: VENV_PATH.into(),
        },
    ];
    (snap, ids)
}

fn select_version(item_id: ItemId, target: ContentHash) -> RefinementOp {
    RefinementOp::SelectVariant {
        item_id,
        target,
        acknowledged: false,
    }
}

/// A session can name a compose version by its images, as the builds that
/// compared images alone saved it. No version has that name now, so the
/// session is refused and says why, rather than resuming with no version
/// selected and nothing to ship.
#[test]
fn a_saved_compose_choice_by_images_is_refused_on_resume() {
    let path = "/opt/app/docker-compose.yml";
    let (snap, _) = every_version_kind();
    let second = compose_for_path(&snap, path).pop().unwrap();
    let by_images =
        ContentHash::from_content(&serde_json::to_vec(&second.images).expect("images serialize"));
    let by_text = ContentHash::from_content(second.raw_content.as_ref().unwrap().as_bytes());

    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("fleet.tar.gz");
    write_tarball(&tarball, &snap);
    let resume = |target: ContentHash| {
        let op = select_version(ItemId::Compose { path: path.into() }, target);
        write_session(&tarball, vec![TimelineEntry::Op(op)]);
        RefineSession::resume_from(&tarball)
    };

    let Err(refused) = resume(by_images) else {
        panic!("a choice of a version the file does not hold must not resume");
    };
    assert_eq!(
        refused.to_string(),
        "saved timeline entry 1 is refused: it names a version of \
         /opt/app/docker-compose.yml that this tarball does not have; another release of \
         inspectah may have saved the session"
    );

    let resumed = resume(by_text).unwrap().expect("a session file");
    let shipped: Vec<_> = compose_for_path(&resumed.snapshot_projected(), path)
        .into_iter()
        .filter(|f| f.disposition.is_included())
        .map(|f| f.raw_content)
        .collect();
    assert_eq!(shipped, [second.raw_content]);
}

/// A compose file under `/etc` that is a configuration row too, with two
/// versions: the two sections spell its path differently.
fn compose_with_config_row() -> InspectionSnapshot {
    let mut snap = make_compose_variant_snapshot("etc/app/compose.yml");
    let files = &mut snap.containers.as_mut().unwrap().compose_files;
    let mut rows = Vec::new();
    for (file, text) in files.iter_mut().zip(COMPOSE_TEXTS) {
        file.raw_content = Some(text.into());
        rows.push(ConfigFileEntry {
            path: "/etc/app/compose.yml".into(),
            content: text.into(),
            disposition: Disposition::included(),
            variant_selection: file.variant_selection,
            aggregate: file.aggregate.clone(),
            ..Default::default()
        });
    }
    snap.schema_version = inspectah_core::snapshot::SCHEMA_VERSION;
    snap.config = Some(ConfigSection {
        files: rows,
        withheld: Vec::new(),
    });
    snap
}

const COMPOSE_TEXTS: [&str; 2] = ["ports: [\"8080:80\"]\n", "ports: [\"9090:80\"]\n"];

/// The text that each section ships of [`compose_with_config_row`]'s file:
/// the configuration's, then the containers'.
fn shipped_texts(session: &RefineSession) -> [String; 2] {
    let snap = session.snapshot_projected();
    let config = snap.config.as_ref().unwrap().files.iter();
    let containers = snap.containers.as_ref().unwrap();
    let mut config: Vec<_> = config
        .filter(|e| e.disposition.is_included())
        .map(|e| e.content.clone())
        .collect();
    let compose = containers.compose_files.iter();
    config.extend(
        compose
            .filter(|e| e.disposition.is_included())
            .map(|e| e.raw_content.clone().unwrap()),
    );
    config.try_into().expect("one version in each section")
}

/// The version chosen in the configuration is the one the containers
/// section ships, through a selection, an edit, undo, redo and reset.
#[test]
fn a_compose_file_follows_its_configuration_row() {
    let [a, b] = COMPOSE_TEXTS;
    let item_id = ItemId::Config {
        path: "/etc/app/compose.yml".into(),
    };
    let mut session = RefineSession::new(compose_with_config_row());
    assert_eq!(shipped_texts(&session), [a, a]);
    assert!(!session.is_dirty());

    let second = ContentHash::from_content(b.as_bytes());
    session
        .apply(select_version(item_id.clone(), second.clone()))
        .unwrap();
    assert_eq!(shipped_texts(&session), [b, b]);
    // The two versions of one file, not of two.
    assert_eq!(session.pending_changes().variants_changed, 2);
    session.undo().unwrap();
    assert_eq!(shipped_texts(&session), [a, a]);
    session.redo().unwrap();
    assert_eq!(shipped_texts(&session), [b, b]);

    // An edit is the configuration's alone. The other copy is the version
    // the edit was made from.
    session.undo().unwrap();
    let edited = "ports: [\"7070:80\"]\n";
    session
        .apply(RefinementOp::EditVariant {
            item_id,
            content: edited.into(),
            based_on: Some(second),
            acknowledged: false,
        })
        .unwrap();
    assert_eq!(shipped_texts(&session), [edited, b]);
    // The edit is no host's version, so the two still go together.
    let on_compose = select_version(
        ItemId::Compose {
            path: "etc/app/compose.yml".into(),
        },
        ContentHash::from_content(a.as_bytes()),
    );
    let refused = session.apply(on_compose);
    assert!(
        matches!(refused, Err(RefineError::VersionChosenInConfiguration(_))),
        "{refused:?}"
    );
    session.reset().unwrap();
    assert_eq!(shipped_texts(&session), [a, a]);
}

/// A choice on the containers row is refused, and one that a saved session
/// holds has no effect.
#[test]
fn a_choice_on_the_compose_row_does_not_split_the_two() {
    let [a, b] = COMPOSE_TEXTS;
    let choice = select_version(
        ItemId::Compose {
            path: "etc/app/compose.yml".into(),
        },
        ContentHash::from_content(b.as_bytes()),
    );
    let snap = compose_with_config_row();
    let refused = RefineSession::new(snap.clone()).apply(choice.clone());
    assert!(
        matches!(refused, Err(RefineError::VersionChosenInConfiguration(_))),
        "{refused:?}"
    );

    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("fleet.tar.gz");
    write_tarball(&tarball, &snap);
    write_session(&tarball, vec![TimelineEntry::Op(choice)]);
    let resumed = RefineSession::resume_from(&tarball)
        .unwrap()
        .expect("a session file");
    assert_eq!(shipped_texts(&resumed), [a, a]);
}

/// Where either row lacks a version the other has, each keeps its own
/// choice.
#[test]
fn a_compose_file_with_other_versions_in_the_configuration_keeps_its_choice() {
    let [a, b] = COMPOSE_TEXTS;
    let c = "ports: [\"6060:80\"]\n";
    let select = |item_id: ItemId, text: &str| {
        select_version(item_id, ContentHash::from_content(text.as_bytes()))
    };
    let on_compose = ItemId::Compose {
        path: "etc/app/compose.yml".into(),
    };
    let on_config = ItemId::Config {
        path: "/etc/app/compose.yml".into(),
    };

    let mut lacks_one = compose_with_config_row();
    lacks_one.config.as_mut().unwrap().files.pop();
    let mut session = RefineSession::new(lacks_one);
    session.apply(select(on_compose.clone(), b)).unwrap();
    assert_eq!(shipped_texts(&session), [a, b]);

    let mut has_one_more = compose_with_config_row();
    let files = &mut has_one_more.config.as_mut().unwrap().files;
    let mut third = files[1].clone();
    third.content = c.into();
    files.push(third);
    let mut session = RefineSession::new(has_one_more);
    session.apply(select(on_config.clone(), c)).unwrap();
    assert_eq!(shipped_texts(&session), [c, a]);
    // Nor does it follow to a version that both have.
    session.apply(select(on_config, b)).unwrap();
    assert_eq!(shipped_texts(&session), [b, a]);
    assert_eq!(session.pending_changes().variants_changed, 2);
    session.apply(select(on_compose, b)).unwrap();
    assert_eq!(shipped_texts(&session), [b, b]);
    assert_eq!(session.pending_changes().variants_changed, 4);
}

/// Each row keeps its own include, and one that is left out does not keep
/// the other from the version chosen.
#[test]
fn a_compose_file_follows_its_configuration_row_with_either_left_out() {
    let [_, b] = COMPOSE_TEXTS;
    let on_config = ItemId::Config {
        path: "/etc/app/compose.yml".into(),
    };
    let on_compose = ItemId::Compose {
        path: "etc/app/compose.yml".into(),
    };
    for (left_out, want) in [
        (&on_config, [None, Some(b)]),
        (&on_compose, [Some(b), None]),
    ] {
        let mut session = RefineSession::new(compose_with_config_row());
        session
            .apply(RefinementOp::SetInclude {
                item_id: left_out.clone(),
                include: false,
                acknowledged: false,
            })
            .unwrap();
        let second = ContentHash::from_content(b.as_bytes());
        session
            .apply(select_version(on_config.clone(), second))
            .unwrap();
        let snap = session.snapshot_projected();
        let config = &snap.config.as_ref().unwrap().files;
        let compose = &snap.containers.as_ref().unwrap().compose_files;
        let shipped = [
            config
                .iter()
                .find(|e| e.disposition.is_included())
                .map(|e| e.content.as_str()),
            compose
                .iter()
                .find(|e| e.disposition.is_included())
                .and_then(|e| e.raw_content.as_deref()),
        ];
        assert_eq!(shipped, want, "{left_out:?}");
    }
}

/// Every kind with versions refuses a saved choice, or a saved discard,
/// of one the file does not hold, in the redo tail too.
#[test]
fn a_saved_op_on_a_version_that_is_not_there_is_refused_on_resume() {
    let (snap, ids) = every_version_kind();
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("fleet.tar.gz");
    write_tarball(&tarball, &snap);
    let nowhere = ContentHash::from_content(b"no version holds this");
    let mut ops: Vec<RefinementOp> = ids
        .into_iter()
        .map(|id| select_version(id, nowhere.clone()))
        .collect();
    ops.push(RefinementOp::DiscardVariant {
        item_id: ShippedKind::Config.item_id(),
        variant: nowhere.clone(),
        acknowledged: false,
    });
    let mut wrong = Vec::new();
    for op in ops {
        for cursor in [0, 1] {
            write_session_at(&tarball, vec![TimelineEntry::Op(op.clone())], cursor);
            match RefineSession::resume_from(&tarball) {
                Err(RefineError::ReplayRefused { entry: 1, cause })
                    if matches!(*cause, RefineError::SavedVersionMissing(_)) => {}
                Err(other) => wrong.push(format!("{op:?} at {cursor}: {other}")),
                Ok(_) => wrong.push(format!("{op:?} at {cursor}: resumed")),
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A choice that matches no version leaves the path as it was, on every
/// kind: it never leaves the path with nothing selected.
#[test]
fn a_choice_that_matches_no_version_changes_nothing() {
    use inspectah_refine::aggregate::variant_ops;
    let (snap, ids) = every_version_kind();
    let nowhere = ContentHash::from_content(b"no version holds this");
    let mut wrong = Vec::new();
    for id in ids {
        let mut after = snap.clone();
        if let ItemId::RepoFile { path } = &id {
            variant_ops::select_repo_file(after.rpm.as_mut().unwrap(), path, &nowhere);
        } else {
            let mut state = variant_ops::seeded_state(&after);
            variant_ops::apply_select(&mut state, &id, &nowhere);
            variant_ops::materialize_variants(&mut after, &state);
        }
        if serde_json::to_value(&after).unwrap() != serde_json::to_value(&snap).unwrap() {
            wrong.push(id);
        }
    }
    assert!(wrong.is_empty(), "changed: {wrong:?}");
}
