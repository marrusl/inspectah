use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::{
    AggregatePrevalence, AggregateSnapshotMeta, VariantSelection,
};
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
use inspectah_core::types::units::{SystemdDropIn, UnitSection};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::ContentHash;
use inspectah_web::handlers::AppState;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

fn app(state: Arc<AppState>) -> axum::Router {
    inspectah_web::router(state, "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host))
}

/// A `oneshot` request carries no `Host`, which the router refuses; a
/// real client always sends one.
async fn with_loopback_host(
    mut req: axum::http::Request<axum::body::Body>,
) -> axum::http::Request<axum::body::Body> {
    req.headers_mut()
        .entry(axum::http::header::HOST)
        .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
    req
}

async fn get_json(app: &axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    (status, json)
}

async fn post_json(
    app: &axum::Router,
    path: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    (status, json)
}

fn single_host_state() -> Arc<AppState> {
    let snap = InspectionSnapshot::new();
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

fn aggregate_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-tier".into(),
        host_count: 5,
        hostnames: vec!["web-01".into(), "web-02".into(), "web-03".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

#[tokio::test]
async fn aggregate_health_returns_aggregate_context() {
    let state = aggregate_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/health").await;

    assert_eq!(status, StatusCode::OK);

    let agg = json
        .get("aggregate")
        .expect("aggregate field should be present for aggregate snapshots");
    assert!(
        !agg.is_null(),
        "aggregate should not be null for aggregate snapshots"
    );

    assert_eq!(agg["host_count"], 5);
    assert_eq!(agg["label"], "web-tier");
    assert_eq!(agg["merged_at"], "2026-05-21T12:00:00Z");

    let hostnames = agg["hostnames"]
        .as_array()
        .expect("hostnames should be an array");
    assert_eq!(hostnames.len(), 3);
    assert_eq!(hostnames[0], "web-01");

    // zones_active and variant_count should be present
    assert!(
        agg.get("zones_active").is_some(),
        "zones_active should be present"
    );
    assert!(
        agg.get("variant_count").is_some(),
        "variant_count should be present"
    );
}

#[tokio::test]
async fn single_host_health_returns_null_aggregate() {
    let state = single_host_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/health").await;

    assert_eq!(status, StatusCode::OK);

    let agg = json
        .get("aggregate")
        .expect("aggregate field should be present");
    assert!(
        agg.is_null(),
        "aggregate should be null for single-host snapshots"
    );
}

#[tokio::test]
async fn aggregate_health_includes_session_is_sensitive() {
    let state = aggregate_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/health").await;

    assert_eq!(status, StatusCode::OK);

    let sensitive = json
        .get("session_is_sensitive")
        .expect("session_is_sensitive should be present");
    assert_eq!(sensitive, false, "fresh session should not be sensitive");
}

#[tokio::test]
async fn single_host_health_includes_session_is_sensitive() {
    let state = single_host_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/health").await;

    assert_eq!(status, StatusCode::OK);

    let sensitive = json
        .get("session_is_sensitive")
        .expect("session_is_sensitive should be present");
    assert_eq!(sensitive, false, "fresh session should not be sensitive");
}

#[tokio::test]
async fn aggregate_view_returns_zone_grouped_sections() {
    let state = aggregate_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/aggregate/view").await;

    assert_eq!(status, StatusCode::OK);

    // Assert: containerfile_preview is present and non-empty
    let containerfile = json
        .get("containerfile_preview")
        .expect("containerfile_preview should be present");
    assert!(
        containerfile.is_string(),
        "containerfile_preview should be a string"
    );
    assert!(
        !containerfile.as_str().unwrap().is_empty(),
        "containerfile_preview should not be empty"
    );

    // Assert: session_is_sensitive is a boolean
    let sensitive = json
        .get("session_is_sensitive")
        .expect("session_is_sensitive should be present");
    assert!(
        sensitive.is_boolean(),
        "session_is_sensitive should be a boolean"
    );

    // Assert: sections array is present
    let sections = json
        .get("sections")
        .expect("sections should be present")
        .as_array()
        .expect("sections should be an array");

    // For a 5-host aggregate, zones should be grouped
    // Assert: sections have zones with consensus/near_consensus/divergent
    for section in sections {
        // Check whether this section uses zone grouping (presence of zones field)
        // or flat listing (presence of items field)
        let has_zones = section.get("zones").is_some() && !section.get("zones").unwrap().is_null();
        let has_items = section.get("items").is_some();

        // Each section should have either zones or items (or both empty if no data)
        assert!(has_zones || has_items, "section should have zones or items");

        if has_zones {
            let zones = section.get("zones").unwrap();

            // Check for zone structure
            if let Some(zones_obj) = zones.as_object() {
                // At least one of consensus/near_consensus/divergent should exist
                let has_zone_groups = zones_obj.contains_key("consensus")
                    || zones_obj.contains_key("near_consensus")
                    || zones_obj.contains_key("divergent");
                assert!(
                    has_zone_groups,
                    "zones should have at least one of consensus/near_consensus/divergent"
                );
            }
        }

        // Assert: items have item_id with {kind, key} shape
        if let Some(items) = section.get("items").and_then(|i| i.as_array()) {
            for item in items {
                let item_id = item.get("item_id").expect("item should have item_id");
                assert!(item_id.get("kind").is_some(), "item_id should have kind");
                assert!(item_id.get("key").is_some(), "item_id should have key");
            }
        }
    }

    // Assert: summary.actionable_variant_items lists config variants only
    let summary = json.get("summary").expect("summary should be present");
    let actionable = summary
        .get("actionable_variant_items")
        .expect("actionable_variant_items should be present")
        .as_array()
        .expect("actionable_variant_items should be an array");

    // All actionable items should have kind "config"
    for item in actionable {
        let kind = item
            .get("kind")
            .expect("actionable item should have kind")
            .as_str()
            .expect("kind should be a string");
        assert_eq!(
            kind, "config",
            "actionable_variant_items should only contain config items"
        );
    }

    // Assert: summary.variants_without_picker is a map of section counts
    let informational = summary
        .get("variants_without_picker")
        .expect("variants_without_picker should be present");
    assert!(
        informational.is_object(),
        "variants_without_picker should be a map"
    );
}

#[tokio::test]
async fn aggregate_view_returns_flat_for_aggregate_of_2() {
    // Create a aggregate-of-2 fixture
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "small-aggregate".into(),
        host_count: 2,
        hostnames: vec!["host-01".into(), "host-02".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let (status, json) = get_json(&app, "/api/aggregate/view").await;

    assert_eq!(status, StatusCode::OK);

    // For a 2-host aggregate, sections should use flat listing (no zone grouping)
    let sections = json
        .get("sections")
        .expect("sections should be present")
        .as_array()
        .expect("sections should be an array");

    for section in sections {
        // In a small aggregate, zones should be absent or null (flat listing mode)
        let zones = section.get("zones");
        let has_zones = zones.is_some() && !zones.unwrap().is_null();

        if !has_zones {
            // Assert: items should be present for flat listing
            assert!(
                section.get("items").is_some(),
                "items should be present in flat mode"
            );
        }
    }
}

#[tokio::test]
async fn aggregate_view_returns_error_for_single_host() {
    let state = single_host_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/aggregate/view").await;

    assert_eq!(status, StatusCode::OK);

    // Assert: response has an error field
    let error = json
        .get("error")
        .expect("error field should be present for single-host session");
    assert_eq!(
        error, "not an aggregate session",
        "error message should indicate not an aggregate session"
    );
}

// ---------------------------------------------------------------------------
// Aggregate diff tests
// ---------------------------------------------------------------------------

const VARIANT_A_CONTENT: &str = "# Config A\nserver_name = web-01\nport = 8080\n";
const VARIANT_B_CONTENT: &str = "# Config A\nserver_name = web-02\nport = 9090\ntimeout = 30\n";

fn aggregate_state_with_variants() -> Arc<AppState> {
    let hash_a = ContentHash::from_content(VARIANT_A_CONTENT.as_bytes());
    let hash_b = ContentHash::from_content(VARIANT_B_CONTENT.as_bytes());
    _ = (&hash_a, &hash_b); // suppress unused warnings in fixture

    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-tier".into(),
        host_count: 5,
        hostnames: vec![
            "web-01".into(),
            "web-02".into(),
            "web-03".into(),
            "web-04".into(),
            "web-05".into(),
        ],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/app/config.conf".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                content: VARIANT_A_CONTENT.into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 3,
                    total: 5,
                    hosts: vec!["web-01".into(), "web-02".into(), "web-03".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/app/config.conf".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                content: VARIANT_B_CONTENT.into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 2,
                    total: 5,
                    hosts: vec!["web-04".into(), "web-05".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

#[tokio::test]
async fn aggregate_diff_returns_unified_diff() {
    let state = aggregate_state_with_variants();
    let app = app(state);

    let hash_a = ContentHash::from_content(VARIANT_A_CONTENT.as_bytes());
    let hash_b = ContentHash::from_content(VARIANT_B_CONTENT.as_bytes());

    let (status, json) = post_json(
        &app,
        "/api/aggregate/diff",
        serde_json::json!({
            "item_id": {"kind": "Config", "key": {"path": "/etc/app/config.conf"}},
            "base": hash_a.as_str(),
            "target": hash_b.as_str(),
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);

    // Verify hashes echo back
    assert_eq!(json["base_hash"], hash_a.as_str());
    assert_eq!(json["target_hash"], hash_b.as_str());

    // Verify host lists
    let base_hosts = json["base_hosts"]
        .as_array()
        .expect("base_hosts should be array");
    assert_eq!(base_hosts.len(), 3);
    let target_hosts = json["target_hosts"]
        .as_array()
        .expect("target_hosts should be array");
    assert_eq!(target_hosts.len(), 2);

    // Verify hunks exist with changes
    let hunks = json["hunks"].as_array().expect("hunks should be array");
    assert!(!hunks.is_empty(), "should have at least one hunk");

    // Verify hunk structure
    let hunk = &hunks[0];
    assert!(
        hunk.get("base_range").is_some(),
        "hunk should have base_range"
    );
    assert!(
        hunk.get("target_range").is_some(),
        "hunk should have target_range"
    );
    let changes = hunk["changes"].as_array().expect("changes should be array");
    assert!(!changes.is_empty(), "hunk should have changes");

    // Verify change kinds are valid strings
    for change in changes {
        let kind = change["kind"].as_str().expect("kind should be string");
        assert!(
            ["equal", "delete", "insert"].contains(&kind),
            "change kind should be equal/delete/insert, got: {kind}"
        );
    }

    // Verify stats
    let stats = json.get("stats").expect("stats should be present");
    assert!(
        stats["total_changes"].as_u64().unwrap() > 0,
        "should have changes"
    );
    assert_eq!(
        stats["total_changes"].as_u64().unwrap(),
        stats["insertions"].as_u64().unwrap() + stats["deletions"].as_u64().unwrap()
    );
}

#[tokio::test]
async fn aggregate_diff_422_unknown_item() {
    let state = aggregate_state_with_variants();
    let app = app(state);

    let (status, json) = post_json(
        &app,
        "/api/aggregate/diff",
        serde_json::json!({
            "item_id": {"kind": "Config", "key": {"path": "/etc/nonexistent.conf"}},
            "base": "abc123",
            "target": "def456",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("unknown config path"),
        "error should mention unknown config path"
    );
}

#[tokio::test]
async fn aggregate_diff_422_unknown_hash() {
    let state = aggregate_state_with_variants();
    let app = app(state);

    let hash_a = ContentHash::from_content(VARIANT_A_CONTENT.as_bytes());

    let (status, json) = post_json(
        &app,
        "/api/aggregate/diff",
        serde_json::json!({
            "item_id": {"kind": "Config", "key": {"path": "/etc/app/config.conf"}},
            "base": hash_a.as_str(),
            "target": "nonexistent_hash",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("unknown target hash"),
        "error should mention unknown target hash"
    );
}

#[tokio::test]
async fn aggregate_diff_422_binary() {
    // Build a state with binary content (contains null bytes)
    let binary_content = "binary\0content";
    let text_content = "normal text content\n";

    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "test".into(),
        host_count: 2,
        hostnames: vec!["h1".into(), "h2".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/binary.conf".into(),
                kind: ConfigFileKind::Unowned,
                content: binary_content.into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 1,
                    total: 2,
                    hosts: vec!["h1".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/binary.conf".into(),
                kind: ConfigFileKind::Unowned,
                content: text_content.into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 1,
                    total: 2,
                    hosts: vec!["h2".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    let hash_binary = ContentHash::from_content(binary_content.as_bytes());
    let hash_text = ContentHash::from_content(text_content.as_bytes());

    let (status, json) = post_json(
        &app,
        "/api/aggregate/diff",
        serde_json::json!({
            "item_id": {"kind": "Config", "key": {"path": "/etc/binary.conf"}},
            "base": hash_binary.as_str(),
            "target": hash_text.as_str(),
        }),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        json["error"].as_str().unwrap().contains("binary"),
        "error should mention binary content"
    );
}

// ---------------------------------------------------------------------------
// Informational variant tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn aggregate_view_informational_variants_from_quadlets_and_dropins() {
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-tier".into(),
        host_count: 3,
        hostnames: vec!["h1".into(), "h2".into(), "h3".into()],
        merged_at: "2026-05-22T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });

    // Quadlet with 2 variants (same path, different content)
    snap.containers = Some(ContainerSection {
        quadlet_units: vec![
            QuadletUnit {
                path: "/etc/containers/systemd/app.container".into(),
                name: "app.container".into(),
                content: "[Container]\nImage=quay.io/app:v1\n".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 2,
                    total: 3,
                    hosts: vec!["h1".into(), "h2".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
            QuadletUnit {
                path: "/etc/containers/systemd/app.container".into(),
                name: "app.container".into(),
                content: "[Container]\nImage=quay.io/app:v2\n".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 1,
                    total: 3,
                    hosts: vec!["h3".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    // Service drop-in with 2 variants
    snap.units = Some(UnitSection {
        drop_ins: vec![
            SystemdDropIn {
                unit: "httpd.service".into(),
                path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
                content: "[Service]\nRestart=always\n".into(),
                disposition: Disposition::included(),
                shadow_type: None,
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 2,
                    total: 3,
                    hosts: vec!["h1".into(), "h2".into()],
                    ..Default::default()
                }),
            },
            SystemdDropIn {
                unit: "httpd.service".into(),
                path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
                content: "[Service]\nRestart=on-failure\n".into(),
                disposition: Disposition::included(),
                shadow_type: None,
                variant_selection: VariantSelection::Alternative,
                aggregate: Some(AggregatePrevalence {
                    count: 1,
                    total: 3,
                    hosts: vec!["h3".into()],
                    ..Default::default()
                }),
            },
        ],
        ..Default::default()
    });

    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let (status, json) = get_json(&app, "/api/aggregate/view").await;

    assert_eq!(status, StatusCode::OK);

    let summary = json.get("summary").expect("summary should be present");
    // Quadlets and drop-ins are kinds the variant ops name, so their
    // variants offer a picker and no section counts toward
    // variants_without_picker. The test verifies the variants exist on the
    // items themselves below.
    assert_eq!(
        summary["variants_without_picker"],
        serde_json::json!({}),
        "no section should count: quadlets and drop-ins offer a picker"
    );

    // Verify the containers section has a quadlet item with variants
    let sections = json["sections"].as_array().expect("sections array");
    let containers = sections
        .iter()
        .find(|s| s["id"] == "containers")
        .expect("containers section should exist");

    // Find the quadlet item (may be in zones or flat items)
    let quadlet_item = find_item_in_section(containers, "Quadlet");
    assert!(
        quadlet_item.is_some(),
        "containers section should have a Quadlet item"
    );
    let quadlet = quadlet_item.unwrap();
    let variants = quadlet
        .get("variants")
        .expect("quadlet item should have variants");
    assert!(!variants.is_null(), "variants should not be null");
    assert_eq!(variants["count"], 2, "quadlet should have 2 variants");

    // Verify the services section has a drop-in item with variants
    let services = sections
        .iter()
        .find(|s| s["id"] == "units")
        .expect("services section should exist");
    let dropin_item = find_item_in_section(services, "DropIn");
    assert!(
        dropin_item.is_some(),
        "services section should have a DropIn item"
    );
    let dropin = dropin_item.unwrap();
    let dropin_variants = dropin
        .get("variants")
        .expect("drop-in item should have variants");
    assert!(
        !dropin_variants.is_null(),
        "drop-in variants should not be null"
    );
    assert_eq!(
        dropin_variants["count"], 2,
        "drop-in should have 2 variants"
    );
}

/// Find an item with the given `kind` in a section (checking both zones and flat items).
/// A fleet's quadlet row carries why the export does not copy its unit,
/// as the single-host row does: under a directory the base holds as a
/// link the unit is withheld, and the row says so; with no link the row
/// carries no `withheld`.
#[tokio::test]
async fn aggregate_quadlet_row_carries_withheld_under_a_base_link() {
    const UNIT: &str = "/etc/containers/systemd/app.container";
    let fleet = |linked: bool| {
        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "web-tier".into(),
            host_count: 2,
            hostnames: vec!["h1".into(), "h2".into()],
            merged_at: "2026-12-06T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        });
        let mut paths = BTreeMap::new();
        if linked {
            paths.insert(
                inspectah_core::types::destination::Destination::new("/etc/containers/systemd")
                    .expect("a path"),
                inspectah_core::baseline::BasePath::DirectoryLink {
                    target: "/usr/share/containers/systemd".into(),
                },
            );
        }
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: String::new(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: String::new(),
            release: Default::default(),
            accounts: Default::default(),
            paths,
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: UNIT.into(),
                name: "app.container".into(),
                content: "[Container]\nImage=quay.io/app:v1\n".into(),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Selected,
                aggregate: Some(AggregatePrevalence {
                    count: 2,
                    total: 2,
                    hosts: vec!["h1".into(), "h2".into()],
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap
    };
    let quadlet_row = |json: &serde_json::Value| {
        let containers = json["sections"]
            .as_array()
            .expect("sections array")
            .iter()
            .find(|s| s["id"] == "containers")
            .cloned()
            .expect("containers section");
        find_item_in_section(&containers, "Quadlet")
            .cloned()
            .expect("a quadlet row")
    };

    let linked = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(true)))),
    }));
    let (status, json) = get_json(&linked, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK);
    let row = quadlet_row(&json);
    assert_eq!(row["item_id"]["key"]["path"], UNIT);
    let withheld = &row["withheld"];
    assert_eq!(withheld["outcome"], "withheld", "{row}");
    assert_eq!(withheld["why"], "UnderBaseLink", "{row}");
    let text = withheld["text"].as_str().expect("a reason text");
    for part in ["/usr/share/containers/systemd", "base-links/"] {
        assert!(text.contains(part), "{part} in {text}");
    }

    let plain = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(false)))),
    }));
    let (status, json) = get_json(&plain, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK);
    let row = quadlet_row(&json);
    assert!(row.get("withheld").is_none(), "a copied unit: {row}");
}

fn find_item_in_section<'a>(
    section: &'a serde_json::Value,
    kind: &str,
) -> Option<&'a serde_json::Value> {
    // Check flat items
    if let Some(items) = section.get("items").and_then(|i| i.as_array())
        && let Some(item) = items.iter().find(|i| i["item_id"]["kind"] == kind)
    {
        return Some(item);
    }
    // Check zone-grouped items
    if let Some(zones) = section.get("zones").and_then(|z| z.as_object()) {
        for (_zone_name, zone_group) in zones {
            if let Some(items) = zone_group.get("items").and_then(|i| i.as_array())
                && let Some(item) = items.iter().find(|i| i["item_id"]["kind"] == kind)
            {
                return Some(item);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Repo groups / repo conflict tests
// ---------------------------------------------------------------------------

fn aggregate_state_with_packages() -> Arc<AppState> {
    use crate::own_base::merge_snapshots;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};

    // Build individual per-host snapshots and pass through merge_snapshots()
    // to exercise the full vertical: merge computes → snapshot stores →
    // session copies → handler maps.
    let make_host = |hostname: &str, nginx_repo: &str, nginx_version: &str| -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.meta
            .insert("hostname".into(), serde_json::json!(hostname));
        snap.os_release = Some(OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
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
                    name: "epel-release".into(),
                    arch: "noarch".into(),
                    state: PackageState::Added,
                    source_repo: "epel".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: nginx_repo.into(),
                    version: nginx_version.into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            repo_files: vec![
                RepoFile {
                    path: "/etc/yum.repos.d/centos.repo".into(),
                    content: "[baseos]\nname=CentOS BaseOS\n\n[appstream]\nname=CentOS AppStream\n"
                        .into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                RepoFile {
                    path: "/etc/yum.repos.d/epel.repo".into(),
                    content: "[epel]\nname=EPEL 9\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        snap
    };

    // nginx: appstream on web-01 (minority-first), epel on web-02/web-03 (majority).
    // The first-seen source_repo is appstream; the majority rewrite in
    // merge_rpm_sections() must overwrite it to epel. If the rewrite were
    // removed, this test would fail because source_repo would stay appstream.
    let s1 = make_host("web-01", "appstream", "1.22.0");
    let s2 = make_host("web-02", "epel", "1.24.0");
    let s3 = make_host("web-03", "epel", "1.25.0");

    let (merged, _warnings) =
        merge_snapshots(vec![s1, s2, s3], None, None).expect("merge should succeed");
    let mut merged = inspectah_pipeline::defaults::decide_fleet(merged);

    // Provide an empty baseline so classify_package treats Added
    // packages as Site (user-added) rather than Investigate
    // (provenance-unavailable). Without this, all packages are
    // hidden from the view by normalize_package_defaults.
    merged.baseline = inspectah_core::baseline::BaselineData {
        image_digest: String::new(),
        packages: std::collections::BTreeMap::new(),
        extracted_at: String::new(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };

    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(merged))),
    })
}

/// Collect all aggregate items matching a given source_repo from all sections.
fn aggregate_items_by_repo<'a>(
    json: &'a serde_json::Value,
    repo: &str,
) -> Vec<&'a serde_json::Value> {
    json["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| {
            let mut items = Vec::new();
            if let Some(arr) = s.get("items").and_then(|i| i.as_array()) {
                items.extend(arr.iter());
            }
            if let Some(zones) = s.get("zones").and_then(|z| z.as_object()) {
                for zone_group in zones.values() {
                    if let Some(arr) = zone_group.get("items").and_then(|i| i.as_array()) {
                        items.extend(arr.iter());
                    }
                }
            }
            items
        })
        .filter(|item| item["source_repo"].as_str() == Some(repo))
        .collect()
}

#[tokio::test]
async fn aggregate_view_includes_repo_groups() {
    let state = aggregate_state_with_packages();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/aggregate/view").await;

    assert_eq!(status, StatusCode::OK);
    let repo_groups = json.get("repo_groups").unwrap().as_array().unwrap();
    assert!(!repo_groups.is_empty(), "repo_groups should not be empty");

    // Verify known repos are present
    let section_ids: Vec<&str> = repo_groups
        .iter()
        .map(|g| g["section_id"].as_str().unwrap())
        .collect();
    assert!(
        section_ids.contains(&"appstream"),
        "appstream should be in repo_groups"
    );
    assert!(
        section_ids.contains(&"epel"),
        "epel should be in repo_groups"
    );

    // Verify repo_conflict_count reflects the conflict map
    let conflict_count = json["repo_conflict_count"].as_u64().unwrap();
    assert_eq!(conflict_count, 1, "should have 1 repo conflict (nginx)");
}

#[tokio::test]
async fn aggregate_view_items_have_source_repo_and_conflict() {
    let state = aggregate_state_with_packages();
    let app = app(state);
    let (_, json) = get_json(&app, "/api/aggregate/view").await;

    // Find the packages section
    let packages_section = json["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "packages")
        .expect("packages section should exist");

    // Get all package items (may be in zones or flat)
    let mut all_items = Vec::new();
    if let Some(items) = packages_section.get("items").and_then(|i| i.as_array()) {
        all_items.extend(items.iter());
    }
    if let Some(zones) = packages_section.get("zones").and_then(|z| z.as_object()) {
        for zone_group in zones.values() {
            if let Some(items) = zone_group.get("items").and_then(|i| i.as_array()) {
                all_items.extend(items.iter());
            }
        }
    }

    // httpd should have source_repo "appstream" and no repo_conflict.
    // ItemId::Package serializes as {"kind":"Package","key":{"name":"…","arch":"…"}}.
    let httpd = all_items
        .iter()
        .find(|i| {
            i["item_id"]["key"]["name"].as_str() == Some("httpd")
                && i["item_id"]["key"]["arch"].as_str() == Some("x86_64")
        })
        .expect("httpd.x86_64 should exist");
    assert_eq!(httpd["source_repo"], "appstream");
    assert!(
        httpd.get("repo_conflict").is_none() || httpd["repo_conflict"].is_null(),
        "httpd should not have a repo conflict"
    );

    // nginx should have source_repo and a repo_conflict array
    let nginx = all_items
        .iter()
        .find(|i| {
            i["item_id"]["key"]["name"].as_str() == Some("nginx")
                && i["item_id"]["key"]["arch"].as_str() == Some("x86_64")
        })
        .expect("nginx.x86_64 should exist");
    assert_eq!(nginx["source_repo"], "epel");
    let conflict = nginx["repo_conflict"].as_array().unwrap();
    assert_eq!(conflict.len(), 2, "nginx should have 2 repo sources");
    assert_eq!(conflict[0]["repo"], "epel");
    assert_eq!(conflict[0]["host_count"], 2);
    assert_eq!(conflict[1]["repo"], "appstream");
    assert_eq!(conflict[1]["host_count"], 1);
}

#[tokio::test]
async fn aggregate_exclude_repo_round_trip() {
    let state = aggregate_state_with_packages();
    let app = app(state);

    // 1. Initial view — epel packages included, repo enabled
    let (_, initial) = get_json(&app, "/api/aggregate/view").await;
    let epel_items = aggregate_items_by_repo(&initial, "epel");
    assert!(!epel_items.is_empty(), "should have epel packages");
    for item in &epel_items {
        assert_eq!(
            item["disposition"]["include"], true,
            "epel packages should be included initially"
        );
    }
    let epel_group = initial["repo_groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["section_id"] == "epel")
        .unwrap();
    assert_eq!(epel_group["kept"], true);

    // 2. SetInclude (exclude repo)
    let (status, _) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Repo", "key": {"path": "epel"}},
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 3. After exclude — AggregateItem.include=false AND repo_groups.enabled=false
    let (_, after_exclude) = get_json(&app, "/api/aggregate/view").await;
    let epel_items = aggregate_items_by_repo(&after_exclude, "epel");
    for item in &epel_items {
        assert_eq!(
            item["disposition"]["include"], false,
            "epel packages should be excluded after SetInclude exclude"
        );
    }
    let epel_group = after_exclude["repo_groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["section_id"] == "epel")
        .unwrap();
    assert_eq!(
        epel_group["kept"], false,
        "epel repo should be disabled after SetInclude exclude"
    );

    // 4. SetInclude (include repo)
    let (status, _) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Repo", "key": {"path": "epel"}},
                "include": true
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 5. After include — all back to include=true, repo enabled=true
    let (_, after_include) = get_json(&app, "/api/aggregate/view").await;
    let epel_items = aggregate_items_by_repo(&after_include, "epel");
    for item in &epel_items {
        assert_eq!(
            item["disposition"]["include"], true,
            "epel packages should be re-included after SetInclude include"
        );
    }
    let epel_group = after_include["repo_groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["section_id"] == "epel")
        .unwrap();
    assert_eq!(
        epel_group["kept"], true,
        "epel repo should be re-enabled after SetInclude include"
    );
}

#[tokio::test]
async fn aggregate_view_contains_leaf_authority_metadata() {
    // Aggregate snapshot with partial leaf authority: 2 of 3 hosts had
    // leaf classification data. The aggregate/view response must surface
    // leaf_authority_hosts and leaf_total_hosts for downstream rendering.
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-tier".into(),
        host_count: 3,
        hostnames: vec!["web-01".into(), "web-02".into(), "web-03".into()],
        merged_at: "2026-06-09T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    snap.rpm = Some(inspectah_core::types::rpm::RpmSection {
        leaf_authority_hosts: Some(2),
        leaf_total_hosts: Some(3),
        ..Default::default()
    });

    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let (status, json) = get_json(&app, "/api/aggregate/view").await;

    assert_eq!(status, StatusCode::OK);

    let summary = json
        .get("summary")
        .expect("aggregate/view must include summary");
    assert_eq!(
        summary.get("leaf_authority_hosts").and_then(|v| v.as_u64()),
        Some(2),
        "aggregate/view summary must include leaf_authority_hosts"
    );
    assert_eq!(
        summary.get("leaf_total_hosts").and_then(|v| v.as_u64()),
        Some(3),
        "aggregate/view summary must include leaf_total_hosts"
    );
}

// ---------------------------------------------------------------------------
// System Tuning section
// ---------------------------------------------------------------------------

/// Every item in `section`, flat or zone-grouped.
fn section_items(section: &serde_json::Value) -> Vec<&serde_json::Value> {
    if let Some(items) = section.get("items").and_then(|i| i.as_array()) {
        return items.iter().collect();
    }
    section["zones"]
        .as_object()
        .expect("a section has items or zones")
        .values()
        .flat_map(|zone| zone["items"].as_array().expect("zone items").iter())
        .collect()
}

fn section_ids(json: &serde_json::Value) -> Vec<&str> {
    json["sections"]
        .as_array()
        .expect("sections array")
        .iter()
        .map(|s| s["id"].as_str().expect("section id"))
        .collect()
}

fn system_tuning(json: &serde_json::Value) -> &serde_json::Value {
    json["sections"]
        .as_array()
        .expect("sections array")
        .iter()
        .find(|s| s["id"] == "system_tuning")
        .unwrap_or_else(|| panic!("no system_tuning section in {:?}", section_ids(json)))
}

#[tokio::test]
async fn aggregate_without_tuned_selection_has_an_empty_system_tuning_section() {
    let app = app(aggregate_state());
    let (status, json) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK);

    let section = system_tuning(&json);
    assert_eq!(section["display_name"], "System Tuning");
    assert!(section.get("is_decision_section").is_none(), "{section}");
    assert!(section_items(section).is_empty(), "{section}");

    let ids = section_ids(&json);
    assert!(
        !ids.contains(&"tuned") && !ids.contains(&"sysctls"),
        "no tuned or sysctls section: {ids:?}"
    );
}

#[tokio::test]
async fn aggregate_tuned_selection_is_under_system_tuning() {
    use inspectah_core::types::kernelboot::KernelBootSection;

    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "small-aggregate".into(),
        host_count: 2,
        hostnames: vec!["host-01".into(), "host-02".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::from([("kernel_boot".into(), 2)]),
        hosts: Vec::new(),
    });
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: "site-throughput".into(),
        tuned_disposition: Disposition::included(),
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));
    let (status, json) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK);

    let items = section_items(system_tuning(&json));
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        items[0]["item_id"],
        serde_json::json!({"kind": "TunedSelection"}),
        "the row names no profile (decision 53)"
    );
    assert!(
        !section_ids(&json).contains(&"tuned"),
        "the tuned row has one section"
    );
}

/// T20 in the fleet view: the scheduled section lists the cron job and no
/// timer row, so no include flag on a timer; the timer's unit row in the
/// units section keeps its own. Of the cron jobs, only a personal crontab
/// offers a switch: a file under `/etc` is decided on its configuration
/// row.
#[tokio::test]
async fn aggregate_scheduled_section_offers_no_timer_include() {
    use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection, SystemdTimer};
    use inspectah_core::types::units::{
        CarriedUnit, PresetDefault, UnitFragment, UnitName, UnitState, UnitStateChange, UnitSubject,
    };

    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "timers".into(),
        host_count: 2,
        hostnames: vec!["host-01".into(), "host-02".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::from([("scheduled_tasks".into(), 2), ("units".into(), 2)]),
        hosts: Vec::new(),
    });
    let name = UnitName::try_from("backup.timer".to_owned()).expect("a timer unit name");
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package: None,
    };
    let unit = CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
        .expect("a vendor unit is carried");
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(unit, UnitState::Enabled, Some(PresetDefault::Disable))
                .expect("a state change"),
        ],
        ..Default::default()
    });
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![
            CronJob {
                path: "/etc/cron.d/backup".into(),
                source: "0 2 * * * root /usr/local/bin/backup.sh".into(),
                ..Default::default()
            },
            CronJob::personal("alice", Crontab::Text("@daily /usr/bin/true\n".into())),
        ],
        systemd_timers: vec![SystemdTimer {
            name: "backup".into(),
            on_calendar: "daily".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));
    let (status, json) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK);

    let section = |id: &str| {
        json["sections"]
            .as_array()
            .expect("sections array")
            .iter()
            .find(|s| s["id"] == id)
            .unwrap_or_else(|| panic!("no {id} section in {:?}", section_ids(&json)))
    };
    let mut rows: Vec<(&str, &str, &str)> = section_items(section("scheduled_tasks"))
        .iter()
        .map(|i| {
            let id = &i["item_id"];
            (
                id["kind"].as_str().expect("an item kind"),
                id["key"]["path"].as_str().expect("a path"),
                i["disposition"]["kind"].as_str().expect("a disposition"),
            )
        })
        .collect();
    rows.sort_unstable();
    assert_eq!(
        rows,
        [
            ("CronJob", "/etc/cron.d/backup", "informational"),
            ("CronJob", "var/spool/cron/alice", "decided"),
        ],
        "the cron jobs only"
    );
    assert!(
        !json.to_string().contains("SystemdTimer"),
        "the aggregate view names no timer operation"
    );

    let unit_row = section_items(section("units"))
        .into_iter()
        .find(|i| i["item_id"]["kind"] == "Unit" && i["item_id"]["key"]["unit"] == "backup.timer")
        .unwrap_or_else(|| panic!("no unit row for backup.timer"));
    assert_eq!(unit_row["disposition"]["include"], true, "{unit_row}");
}

/// A repo file is a variant kind with a diff (spec § 9.2): the diff
/// endpoint accepts its `RepoFile` id and diffs two of its variants.
#[tokio::test]
async fn aggregate_diff_accepts_a_repo_file() {
    use inspectah_core::types::rpm::{RepoFile, RpmSection};
    const REPO: &str = "/etc/yum.repos.d/app.repo";
    let (a, b) = ("[app]\nbaseurl=https://a/\n", "[app]\nbaseurl=https://b/\n");
    let row = |content: &str, selection, hosts: &[&str]| RepoFile {
        path: REPO.into(),
        content: content.into(),
        disposition: Disposition::included(),
        variant_selection: selection,
        aggregate: Some(AggregatePrevalence {
            count: hosts.len() as i32,
            total: 3,
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "repos".into(),
        host_count: 3,
        hostnames: vec!["web-01".into(), "web-02".into(), "web-03".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    snap.rpm = Some(RpmSection {
        repo_files: vec![
            row(a, VariantSelection::Selected, &["web-01", "web-02"]),
            row(b, VariantSelection::Alternative, &["web-03"]),
        ],
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let (status, json) = post_json(
        &app,
        "/api/aggregate/diff",
        serde_json::json!({
            "item_id": {"kind": "RepoFile", "key": {"path": REPO}},
            "base": ContentHash::from_content(a.as_bytes()).as_str(),
            "target": ContentHash::from_content(b.as_bytes()).as_str(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["base_hosts"], serde_json::json!(["web-01", "web-02"]));
    assert_eq!(json["target_hosts"], serde_json::json!(["web-03"]));
    assert_eq!(json["stats"]["total_changes"], 2);
}

/// A locked multi-variant path, such as `/etc/hostname` locked as machine
/// identity, offers no choice, so the summary does not list it as an
/// actionable variant item; an unlocked multi-variant path is listed.
#[tokio::test]
async fn summary_leaves_out_locked_variant_paths() {
    use inspectah_core::defaults::reasons::LockReason;
    use inspectah_core::types::machine_state::CarriableMember;

    let row = |path: &str, content: &str, selection, disposition: Disposition, host: &str| {
        ConfigFileEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            content: content.into(),
            disposition,
            variant_selection: selection,
            aggregate: Some(AggregatePrevalence {
                count: 1,
                total: 2,
                hosts: vec![host.into()],
                ..Default::default()
            }),
            ..Default::default()
        }
    };
    let locked = || Disposition::Locked {
        reason: LockReason::MachineIdentity {
            member: CarriableMember::Hostname,
        },
    };
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-tier".into(),
        host_count: 2,
        hostnames: vec!["web-01".into(), "web-02".into()],
        merged_at: "2026-12-01T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            row(
                "/etc/hostname",
                "web-01\n",
                VariantSelection::Selected,
                locked(),
                "web-01",
            ),
            row(
                "/etc/hostname",
                "web-02\n",
                VariantSelection::Alternative,
                locked(),
                "web-02",
            ),
            row(
                "/etc/app.conf",
                "workers=4\n",
                VariantSelection::Selected,
                Disposition::included(),
                "web-01",
            ),
            row(
                "/etc/app.conf",
                "workers=8\n",
                VariantSelection::Alternative,
                Disposition::excluded(),
                "web-02",
            ),
        ],
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let (status, json) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<&str> = json["summary"]["actionable_variant_items"]
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| item["item_id"]["key"]["path"].as_str().expect("a path"))
        .collect();
    assert_eq!(listed, ["/etc/app.conf"]);
}
