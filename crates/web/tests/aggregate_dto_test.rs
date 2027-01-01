//! The aggregate view's row contract (convergence spec § 9.2, § 3.3):
//! every row sends its disposition, its fleet level, its carry advisories
//! and the prevalence contract, built from a real merge and the fleet
//! pass, and the view counts each section's rows by core's `bucket`.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::network::{NMConnection, NetworkSection};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, SelinuxContext, SelinuxSection,
};
use inspectah_core::types::units::{
    DefaultTarget, TargetUnit, UnitFragment, UnitName, UnitSection, UnitSubject,
};
use inspectah_refine::session::RefineSession;
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The hash a value option carries (spec § 9.2): the SHA-256 of the
/// stored value's JSON, built here from the JSON text rather than through
/// the server's helper.
fn value_hash<T: serde::Serialize>(value: &T) -> String {
    let json = serde_json::to_string(value).expect("a value serializes");
    inspectah_core::types::hash::ContentHash::from_content(json.as_bytes())
        .as_str()
        .to_owned()
}

/// The fields § 7 removes from every aggregate row.
const RETIRED_ROW_FIELDS: [&str; 3] = ["include", "locked", "attention_reason"];

/// A host snapshot that passes aggregate validation.
fn host(name: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(name));
    snapshot.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snapshot
}

/// A snapshot written and read back, as a tarball carries it.
fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = crate::own_base::with_own_base(snapshot.clone())
        .to_validated_json()
        .expect("the snapshot writes");
    InspectionSnapshot::load(&json).expect("the snapshot reads back")
}

/// The aggregate of `hosts`, merged, decided, written and read back, as
/// `inspectah aggregate` writes it.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let hosts = hosts.iter().map(written_and_read).collect();
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    written_and_read(&inspectah_pipeline::defaults::decide_fleet(facts))
}

/// `/api/aggregate/view` served from `snapshot`.
async fn aggregate_view(snapshot: InspectionSnapshot) -> Value {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snapshot))),
    });
    let app = inspectah_web::router(state, "http://localhost:8642");
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/aggregate/view")
                .header("host", "localhost:8642")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).expect("the view is JSON")
}

/// Every row of a section, flat or by zone.
fn rows(section: &Value) -> Vec<&Value> {
    let flat = section["items"].as_array().into_iter().flatten();
    let zoned = ["consensus", "near_consensus", "divergent"]
        .into_iter()
        .flat_map(|z| {
            section["zones"][z]["items"]
                .as_array()
                .into_iter()
                .flatten()
        });
    flat.chain(zoned).collect()
}

/// The section `id` of `view`.
fn section<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("no {id} section: {}", view["sections"]))
}

/// The one row of section `id` whose `item_id.kind` is `kind` and whose
/// key matches `key`.
fn row<'a>(view: &'a Value, id: &str, kind: &str, key: Value) -> &'a Value {
    let found: Vec<&Value> = rows(section(view, id))
        .into_iter()
        .filter(|r| r["item_id"]["kind"] == kind && (key.is_null() || r["item_id"]["key"] == key))
        .collect();
    assert_eq!(found.len(), 1, "one {kind} row {key} in {id}: {found:?}");
    found[0]
}

fn assert_no_retired_fields(row: &Value) {
    for field in RETIRED_ROW_FIELDS {
        assert!(row.get(field).is_none(), "a row sends no `{field}`: {row}");
    }
    assert!(
        row["triage"].get("prevalence").is_none(),
        "the triage sends no `prevalence`: {row}"
    );
}

fn config_host(name: &str, path: &str, content: &str) -> InspectionSnapshot {
    let mut snapshot = host(name);
    snapshot.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snapshot
}

/// An added `x86_64` package, included as the collector records it.
fn added(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "baseos".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// A host's package section with leaf data: `pkgs` added, `leaves` the
/// explicit ones, `tree` each leaf's recorded auto dependencies.
fn leaf_rpm(pkgs: &[&str], leaves: &[&str], tree: &[(&str, &[&str])]) -> RpmSection {
    let id = |name: &str| format!("{name}.x86_64");
    RpmSection {
        packages_added: pkgs.iter().map(|p| added(p)).collect(),
        leaf_packages: Some(leaves.iter().map(|p| id(p)).collect()),
        auto_packages: Some(
            pkgs.iter()
                .filter(|p| !leaves.contains(p))
                .map(|p| id(p))
                .collect(),
        ),
        leaf_dep_tree: Value::Object(
            tree.iter()
                .map(|(leaf, deps)| {
                    (
                        id(leaf),
                        json!(deps.iter().map(|d| id(d)).collect::<Vec<_>>()),
                    )
                })
                .collect(),
        ),
        ..Default::default()
    }
}

/// § 9.2's two aggregate row examples, as assertions: a configuration
/// file two hosts hold differently, tied 1/1, and a package explicit on 5
/// of 20 hosts that the other 15 installed with `ansible-core`.
#[tokio::test]
async fn aggregate_row_carries_disposition_and_prevalence() {
    const PATH: &str = "/etc/sysctl.d/99-driftify.conf";
    let view = aggregate_view(fleet(vec![
        config_host("web1", PATH, "vm.swappiness = 10\n"),
        config_host("web2", PATH, "vm.swappiness = 20\n"),
    ]))
    .await;
    let config = row(&view, "config", "Config", json!({"path": PATH}));
    assert_no_retired_fields(config);
    assert_eq!(config["disposition"]["kind"], "decided", "{config}");
    assert!(config["disposition"]["include"].is_boolean(), "{config}");
    assert_eq!(config["disposition"]["edited"], false, "{config}");
    assert_eq!(config["level"], "plain", "{config}");
    let selected = config["variants"]["selected"].as_str().expect("a hash");
    let winner = config["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["hash"] == selected)
        .expect("the selected option");
    assert_eq!(winner["selected"], true);
    assert_eq!(winner["host_count"], 1);
    assert_eq!(
        config["advisories"],
        json!([{"key": "tied_winner", "winner_hosts_list": winner["hosts"],
                "winner_hosts": 1, "total": 2, "tied_count": 1}]),
        "{config}"
    );
    assert_eq!(config["prevalence"]["count"], 2, "present on both hosts");
    assert_eq!(config["prevalence"]["total"], 2);
    for field in ["included_on", "edited_on", "no_decision", "reasons"] {
        assert!(
            config["prevalence"].get(field).is_some(),
            "{field}: {config}"
        );
    }
    assert!(
        config["prevalence"].get("explicit_on").is_none(),
        "only a package says where it is explicit: {config}"
    );
    assert!(config["triage"]["bucket"].is_string() && config["triage"]["reason"].is_string());

    let hosts: Vec<InspectionSnapshot> = (1..=20)
        .map(|i| {
            let mut h = host(&format!("h{i:02}"));
            h.rpm = Some(if i <= 5 {
                leaf_rpm(&["jq"], &["jq"], &[("jq", &[])])
            } else {
                leaf_rpm(
                    &["jq", "ansible-core"],
                    &["ansible-core"],
                    &[("ansible-core", &["jq"])],
                )
            });
            h
        })
        .collect();
    let view = aggregate_view(fleet(hosts)).await;
    let jq = row(
        &view,
        "packages",
        "Package",
        json!({"name": "jq", "arch": "x86_64"}),
    );
    assert_no_retired_fields(jq);
    let reason = json!({"kind": "installed_with", "parents": ["ansible-core.x86_64"]});
    assert_eq!(
        jq["disposition"],
        json!({"kind": "decided", "include": false, "reason": reason, "edited": false})
    );
    assert_eq!(jq["level"], "plain");
    assert_eq!(jq["advisories"], json!([]));
    let others: Vec<String> = (6..=20).map(|i| format!("h{i:02}")).collect();
    assert_eq!(
        jq["prevalence"],
        json!({"count": 20, "total": 20, "included_on": 5, "edited_on": 0,
               "no_decision": 0, "explicit_on": 5,
               "reasons": [{"reason": reason, "hosts": others}]})
    );
}

fn unit_name(name: &str) -> UnitName {
    name.to_owned().try_into().expect("a unit name")
}

fn vendor_target(name: &str) -> TargetUnit {
    TargetUnit::try_from(
        UnitSubject::new(
            unit_name(name),
            UnitFragment::Vendor {
                file: unit_name(name),
                owning_package: Some("systemd".into()),
            },
        )
        .expect("a subject"),
    )
    .expect("a target")
}

fn label(type_: &str) -> FcontextRule {
    FcontextRule::Label {
        spec: "/srv/www(/.*)?".into(),
        file_type: FcontextFileType::All,
        context: SelinuxContext {
            user: "system_u".into(),
            role: "object_r".into(),
            type_: type_.into(),
            level: Some("s0".into()),
        },
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

/// A host with the default target `target`, the tuned profile `tuned`
/// (none when empty), the file-context label `context` and the kernel
/// command line `cmdline`.
fn value_host(
    name: &str,
    target: &str,
    tuned: &str,
    context: &str,
    cmdline: &str,
) -> InspectionSnapshot {
    let mut h = host(name);
    h.units = Some(UnitSection {
        default_target: Some(DefaultTarget {
            target: vendor_target(target),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        ..Default::default()
    });
    h.kernel_boot = Some(KernelBootSection {
        tuned_active: tuned.into(),
        tuned_disposition: Disposition::from_bool(!tuned.is_empty()),
        ..crate::kernel_rows_support::kernel_with_rows(name, cmdline)
    });
    h.selinux = Some(SelinuxSection {
        fcontext_rules: vec![label(context)],
        ..Default::default()
    });
    h
}

/// The value rows carry their counts from the merged facts (spec § 6.8,
/// § 9.2): a tuned profile on 2 of 3 hosts reads 2/3, the default target
/// and the file-context rule list each value with its hosts, and each
/// kernel argument is a System Tuning row with its values and advisories.
#[tokio::test]
async fn fleet_tuned_default_target_fcontext_rows_carry_counts() {
    let view = aggregate_view(fleet(vec![
        value_host(
            "host-a",
            "graphical.target",
            "web-tuned",
            "httpd_sys_content_t",
            "quiet audit=1",
        ),
        value_host(
            "host-b",
            "graphical.target",
            "web-tuned",
            "httpd_sys_content_t",
            "quiet audit=1",
        ),
        value_host("host-c", "multi-user.target", "", "var_t", "quiet audit=0"),
    ]))
    .await;

    let tuned = row(&view, "system_tuning", "TunedSelection", Value::Null);
    assert_no_retired_fields(tuned);
    assert_eq!(tuned["prevalence"]["count"], 2, "on 2 hosts: {tuned}");
    assert_eq!(tuned["prevalence"]["total"], 3, "of 3: {tuned}");
    assert_eq!(tuned["prevalence"]["included_on"], 2, "{tuned}");
    assert_eq!(
        tuned["variants"]["options"],
        json!([{"hash": value_hash(&"web-tuned"), "value": "web-tuned",
                "hosts": ["host-a", "host-b"], "host_count": 2, "selected": true}])
    );
    assert!(tuned.get("variant_payload").is_none(), "{tuned}");
    assert_eq!(tuned["level"], "plain");

    let target = row(&view, "units", "DefaultTarget", Value::Null);
    assert_no_retired_fields(target);
    assert_eq!(
        target["prevalence"]["count"], 3,
        "every host sets one: {target}"
    );
    assert_eq!(target["prevalence"]["total"], 3);
    assert_eq!(
        target["variants"],
        json!({"count": 2, "selected": value_hash(&vendor_target("graphical.target")), "options": [
            {"hash": value_hash(&vendor_target("graphical.target")), "value": "graphical.target",
             "hosts": ["host-a", "host-b"], "host_count": 2, "selected": true},
            {"hash": value_hash(&vendor_target("multi-user.target")), "value": "multi-user.target",
             "hosts": ["host-c"], "host_count": 1, "selected": false},
        ]})
    );
    assert_eq!(
        target["advisories"],
        json!([{"key": "payload_differs", "winner_hosts": 2, "total": 3}]),
        "{target}"
    );

    let fcontext = view["fcontext_rules"].as_array().expect("fcontext_rules");
    assert_eq!(fcontext.len(), 1, "{fcontext:?}");
    let rule = &fcontext[0];
    assert_eq!(rule["kind"], "rule");
    assert_eq!(rule["subject"], "/srv/www(/.*)?");
    assert_eq!(rule["prevalence"]["count"], 3, "{rule}");
    assert_eq!(rule["prevalence"]["total"], 3);
    assert_eq!(
        rule["disposition"]["reason"]["kind"], "value_differs_across_hosts",
        "{rule}"
    );
    assert_eq!(rule["level"], "warn", "{rule}");
    let values = rule["values"].as_array().expect("values");
    assert_eq!(values.len(), 2, "{rule}");
    assert_eq!(values[0]["hosts"], json!(["host-a", "host-b"]));
    assert_eq!(values[1]["hosts"], json!(["host-c"]));

    let audit = kernel_argument_row(&view, "audit");
    let options = &audit["variants"]["options"];
    assert_eq!(options[0]["value"], "audit=1", "{audit}");
    assert_eq!(options[0]["hosts"], json!(["host-a", "host-b"]));
    assert_eq!(options[0]["selected"], true);
    assert_eq!(options[1]["selected"], false);
    assert!(
        audit["advisories"]
            .as_array()
            .expect("advisories")
            .iter()
            .any(|a| a["key"] == "payload_differs"),
        "{audit}"
    );
}

/// A host with `/etc/a.conf`, the packages `pkgs` and one network
/// connection, which is informational.
fn stats_host(name: &str, pkgs: &[&str]) -> InspectionSnapshot {
    let mut h = config_host(name, "/etc/a.conf", "a\n");
    h.rpm = Some(RpmSection {
        packages_added: pkgs.iter().map(|p| added(p)).collect(),
        ..Default::default()
    });
    h.network = Some(NetworkSection {
        connections: vec![NMConnection {
            path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
            name: "eth0".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    h
}

/// Each section's `stats` are its rows counted by core's `bucket` (spec
/// § 3.3): an excluded row and an informational one each count in their
/// own bucket, and the buckets add up to the rows sent.
#[tokio::test]
async fn aggregate_view_carries_stats_from_bucket() {
    let view = aggregate_view(fleet(vec![
        stats_host("host-a", &["jq", "grub2-pc"]),
        stats_host("host-b", &["jq", "vim"]),
    ]))
    .await;
    let stats = &view["stats"];
    let sections = view["sections"].as_array().expect("sections");
    assert!(!sections.is_empty());
    for s in sections {
        let id = s["id"].as_str().expect("an id");
        let rows = rows(s);
        let count = |bucket: &str| {
            rows.iter()
                .filter(|r| {
                    let d = &r["disposition"];
                    match bucket {
                        "included" => d["kind"] == "decided" && d["include"] == true,
                        "excluded" => {
                            (d["kind"] == "decided" && d["include"] == false)
                                || d["kind"] == "locked"
                        }
                        _ => d["kind"] == "informational",
                    }
                })
                .count()
        };
        assert_eq!(
            stats[id],
            json!({"total": rows.len(), "included": count("included"),
                   "excluded": count("excluded"), "informational": count("informational")}),
            "{id}"
        );
    }
    assert_eq!(
        stats["packages"],
        json!({"total": 3, "included": 1, "excluded": 2, "informational": 0}),
        "vim and grub2-pc are on one host each"
    );
    assert_eq!(
        stats["network"],
        json!({"total": 1, "included": 0, "excluded": 0, "informational": 1})
    );
}

/// A fleet content group with no selected variant still has its row, with
/// its options and no selection (carried from Task 29b: the web view must
/// not assume a `Selected` row).
#[tokio::test]
async fn a_config_path_with_no_selected_variant_keeps_its_row() {
    const PATH: &str = "/etc/app.conf";
    let mut merged = fleet(vec![
        config_host("host-a", PATH, "a\n"),
        config_host("host-b", PATH, "b\n"),
    ]);
    for entry in &mut merged.config.as_mut().expect("config").files {
        entry.variant_selection = inspectah_core::types::aggregate::VariantSelection::Alternative;
        entry.disposition = Disposition::excluded();
    }
    let view = aggregate_view(merged).await;
    let config = row(&view, "config", "Config", json!({"path": PATH}));
    assert_eq!(config["variants"]["selected"], "", "{config}");
    let options = config["variants"]["options"].as_array().expect("options");
    assert_eq!(options.len(), 2);
    assert!(options.iter().all(|o| o["selected"] == false), "{config}");
    assert_eq!(config["disposition"]["include"], false);
}

/// A router serving `snapshot`, kept across requests.
fn served(snapshot: InspectionSnapshot) -> axum::Router {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snapshot))),
    });
    inspectah_web::router(state, "http://localhost:8642")
}

/// `method path` on `app` with a JSON body, its status and its JSON body.
async fn send(app: &axum::Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("host", "localhost:8642")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned())),
    )
}

/// An op posted to `/api/op`.
async fn op(app: &axum::Router, op: &str, target: Value) -> (StatusCode, Value) {
    send(
        app,
        "POST",
        "/api/op",
        json!({"kind": "Op", "op": op, "target": target}),
    )
    .await
}

/// The three-host value fleet of the counts test above.
fn value_fleet() -> InspectionSnapshot {
    fleet(vec![
        value_host(
            "host-a",
            "graphical.target",
            "web-tuned",
            "httpd_sys_content_t",
            "quiet",
        ),
        value_host(
            "host-b",
            "graphical.target",
            "web-tuned",
            "httpd_sys_content_t",
            "quiet",
        ),
        value_host("host-c", "multi-user.target", "db-tuned", "var_t", "quiet"),
    ])
}

/// A value option's hash is the SHA-256 of the JSON of the value the
/// snapshot stores (spec § 9.2): for the default target the whole
/// `TargetUnit`, so it covers the fragment as well as the name.
#[tokio::test]
async fn value_option_hash_is_sha256_of_stored_value_json() {
    let snapshot = value_fleet();
    let stored = snapshot
        .units
        .as_ref()
        .unwrap()
        .default_target
        .as_ref()
        .unwrap();
    let stored_values = stored.values.as_ref().expect("a fleet lists its values");
    let view = aggregate_view(snapshot.clone()).await;
    let target = row(&view, "units", "DefaultTarget", Value::Null);
    let options = target["variants"]["options"].as_array().expect("options");
    assert_eq!(options.len(), stored_values.len());
    for (option, stored) in options.iter().zip(stored_values) {
        let json = serde_json::to_string(&stored.value).expect("the value serializes");
        assert!(
            json.contains("\"fragment\""),
            "the stored value has its fragment: {json}"
        );
        assert_eq!(option["hash"], value_hash(&stored.value), "{option}");
        assert_eq!(
            option["value"],
            stored.value.name().as_unit_name().as_str(),
            "display text, not the stored value"
        );
    }
    let local = TargetUnit::try_from(
        UnitSubject::new(
            unit_name("graphical.target"),
            UnitFragment::Local {
                file: unit_name("graphical.target"),
            },
        )
        .expect("a subject"),
    )
    .expect("a target");
    assert_ne!(
        value_hash(&local),
        value_hash(&vendor_target("graphical.target")),
        "one name, another fragment: another option"
    );
}

/// The value rows through `/api/op` (spec § 9.2): a listed value is
/// selected and keeps the include, a value no host has is 422, an edit or
/// a discard is 400, and on a single host a selection is 400.
#[tokio::test]
async fn value_rows_select_through_the_api() {
    let app = served(value_fleet());
    let multi = value_hash(&vendor_target("multi-user.target"));
    let (status, body) = op(
        &app,
        "SelectVariant",
        json!({"item_id": {"kind": "DefaultTarget"}, "target": multi}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let target = row(&view, "units", "DefaultTarget", Value::Null);
    assert_eq!(target["variants"]["selected"], multi, "{target}");
    assert_eq!(
        target["disposition"],
        json!({"kind": "decided", "include": true, "edited": true})
    );
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(
        preview.contains("set-default -- multi-user.target"),
        "{preview}"
    );
    // The advisories follow the selected value, held by 1 host of 3.
    assert_eq!(
        target["advisories"],
        json!([{"key": "minority_winner", "winner_hosts": 1, "total": 3},
               {"key": "payload_differs", "winner_hosts": 1, "total": 3}]),
        "{target}"
    );
    assert_eq!(
        target["prevalence"]["count"], 3,
        "presence stays the hosts': {target}"
    );

    let db = value_hash(&"db-tuned");
    let (status, body) = op(
        &app,
        "SelectVariant",
        json!({"item_id": {"kind": "TunedSelection"}, "target": db}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    for item_id in [
        json!({"kind": "DefaultTarget"}),
        json!({"kind": "TunedSelection"}),
    ] {
        let (status, body) = op(
            &app,
            "SelectVariant",
            json!({"item_id": item_id, "target": value_hash(&"rescue.target")}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{item_id}: {body}"
        );
        let (status, body) = op(
            &app,
            "EditVariant",
            json!({"item_id": item_id, "content": "x", "based_on": null}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{item_id}: {body}");
        let (status, body) = op(
            &app,
            "DiscardVariant",
            json!({"item_id": item_id, "variant": multi}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{item_id}: {body}");
    }

    let single = served(value_host(
        "solo",
        "graphical.target",
        "web-tuned",
        "var_t",
        "quiet",
    ));
    for (item_id, hash) in [
        (
            json!({"kind": "DefaultTarget"}),
            value_hash(&vendor_target("graphical.target")),
        ),
        (json!({"kind": "TunedSelection"}), value_hash(&"web-tuned")),
    ] {
        let (status, body) = op(
            &single,
            "SelectVariant",
            json!({"item_id": item_id, "target": hash}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{item_id}: {body}");
    }
}

/// A file-context rule that hosts set differently is switched by its id at
/// `warn` (spec § 9.1): without the acknowledgement 422
/// `warn_unacknowledged`, with it included, the most prevalent value
/// rendered. An unparsed line is listed with its hosts and no id, and an
/// op that names one does not deserialize (400).
#[tokio::test]
async fn the_file_context_switch_carries_the_acknowledgement() {
    let mut hosts = vec![
        value_host(
            "host-a",
            "graphical.target",
            "",
            "httpd_sys_content_t",
            "quiet",
        ),
        value_host(
            "host-b",
            "graphical.target",
            "",
            "httpd_sys_content_t",
            "quiet",
        ),
        value_host("host-c", "graphical.target", "", "var_t", "quiet"),
    ];
    for h in &mut hosts[1..] {
        h.selinux
            .as_mut()
            .unwrap()
            .fcontext_rules
            .push(FcontextRule::Unparsed {
                raw: "/srv/legacy -z bogus_t".into(),
                hosts: None,
            });
    }
    let app = served(fleet(hosts));
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let rows = view["fcontext_rules"].as_array().expect("fcontext_rules");
    assert_eq!(
        rows[1],
        json!({"kind": "unparsed", "raw": "/srv/legacy -z bogus_t", "hosts": ["host-b", "host-c"]})
    );
    let id = rows[0]["item_id"].clone();
    assert_eq!(
        id,
        json!({"kind": "FcontextRule", "key": {"key": {"kind": "path", "spec": "/srv/www(/.*)?", "file_type": "all"}}})
    );

    // The rule's command, as the preview's SELinux `RUN` writes it once the
    // rule is included; which value it carries is pinned by refine's value
    // choice test.
    let rule = "semanage fcontext -a -t httpd_sys_content_t '/srv/www(/.*)?'";
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(
        !preview.contains(rule),
        "nothing is written before the include: {preview}"
    );

    let (status, body) = op(&app, "SetInclude", json!({"item_id": id, "include": true})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body, json!({"error": "warn_unacknowledged", "item_id": id}));

    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": id, "include": true, "acknowledged": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(
        view["fcontext_rules"][0]["disposition"],
        json!({"kind": "decided", "include": true,
               "reason": {"kind": "value_differs_across_hosts"}, "edited": true})
    );
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(preview.contains(rule), "{preview}");

    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": {"kind": "FcontextRule", "key": {"key": {"kind": "unparsed", "raw": "/srv/legacy -z bogus_t"}}},
               "include": true, "acknowledged": true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// "Exclude all" on SELinux excludes every decided row in the group, an
/// included `warn` file-context rule too, with no acknowledgement and as
/// one undo step (spec § 9.1).
#[tokio::test]
async fn exclude_all_on_selinux_excludes_the_file_context_rules() {
    let app = served(fleet(vec![
        value_host(
            "host-a",
            "graphical.target",
            "",
            "httpd_sys_content_t",
            "quiet",
        ),
        value_host(
            "host-b",
            "graphical.target",
            "",
            "httpd_sys_content_t",
            "quiet",
        ),
        value_host("host-c", "graphical.target", "", "var_t", "quiet"),
    ]));
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let id = view["fcontext_rules"][0]["item_id"].clone();
    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": id, "include": true, "acknowledged": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let included = |view: &Value| view["fcontext_rules"][0]["disposition"]["include"].clone();

    let (status, body) = send(
        &app,
        "POST",
        "/api/batch-toggle/selinux",
        json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(included(&view), false, "{}", view["fcontext_rules"]);
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(!preview.contains("semanage fcontext -a -t"), "{preview}");

    let (status, body) = send(&app, "POST", "/api/undo", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(included(&view), true, "one undo step restores it");
}

/// "Exclude all" on System Tuning in a fleet turns every decided kernel
/// argument row off in the same batch as the tuned row, leaves each
/// selection (a typed value stays selected) and is undone in one step;
/// the rows show the result (kernel argument rows spec § 6.6).
#[tokio::test]
async fn exclude_all_tuning_covers_kernel_arguments_in_a_fleet() {
    let app = served(fleet(vec![
        value_host(
            "host-a",
            "graphical.target",
            "web-tuned",
            "var_t",
            "hugepages=1024 nosmt",
        ),
        value_host(
            "host-b",
            "graphical.target",
            "web-tuned",
            "var_t",
            "hugepages=1024 nosmt",
        ),
        value_host(
            "host-c",
            "graphical.target",
            "web-tuned",
            "var_t",
            "hugepages=2048 nosmt",
        ),
    ]));
    let (status, body) = op(
        &app,
        "EditVariant",
        json!({"item_id": {"kind": "KernelArgument", "key": {"name": "hugepages"}},
               "content": "hugepages=4096", "based_on": null}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Each argument row's include and the value it selects.
    let list = |view: &Value| -> Vec<(String, bool, Value)> {
        rows(section(view, "system_tuning"))
            .into_iter()
            .filter(|r| r["item_id"]["kind"] == "KernelArgument")
            .map(|r| {
                let selected = r["variants"]["options"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|o| o["selected"] == true)
                    .map(|o| o["value"].clone())
                    .unwrap_or(Value::Null);
                (
                    r["item_id"]["key"]["name"].as_str().unwrap().to_owned(),
                    r["disposition"]["include"].as_bool().unwrap(),
                    selected,
                )
            })
            .collect()
    };
    let tuned_included = |view: &Value| {
        row(view, "system_tuning", "TunedSelection", Value::Null)["disposition"]["include"].clone()
    };
    let before = vec![
        ("hugepages".to_owned(), true, json!("hugepages=4096")),
        ("nosmt".to_owned(), true, json!("nosmt")),
    ];
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(list(&view), before);
    assert_eq!(tuned_included(&view), true);

    let (status, body) = send(
        &app,
        "POST",
        "/api/batch-toggle/system_tuning",
        json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(
        list(&view),
        vec![
            ("hugepages".to_owned(), false, json!("hugepages=4096")),
            ("nosmt".to_owned(), false, json!("nosmt")),
        ]
    );
    assert_eq!(tuned_included(&view), false);

    let (status, body) = send(&app, "POST", "/api/undo", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(list(&view), before, "one undo step restores every row");
    assert_eq!(tuned_included(&view), true);
}

/// A host with one SELinux port label and one compose file, both carried.
fn port_and_compose_host(name: &str) -> InspectionSnapshot {
    use inspectah_core::types::containers::{ComposeFile, ComposeService, ContainerSection};
    use inspectah_core::types::selinux::SelinuxPortLabel;
    let mut h = host(name);
    h.selinux = Some(SelinuxSection {
        port_labels: vec![SelinuxPortLabel {
            protocol: "tcp".into(),
            port: "8080".into(),
            label_type: "http_port_t".into(),
            disposition: Disposition::included(),
            aggregate: None,
        }],
        ..Default::default()
    });
    h.containers = Some(ContainerSection {
        compose_files: vec![ComposeFile {
            path: "opt/app/docker-compose.yml".into(),
            images: vec![ComposeService {
                service: "web".into(),
                image: "app:2".into(),
            }],
            disposition: Disposition::included(),
            raw_content: Some("services:\n  web:\n    image: app:2\n".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    h
}

/// The files of the export of `state`'s session: each path below the
/// export's top directory, with its text.
fn exported(state: &AppState) -> std::collections::BTreeMap<String, String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let tarball = dir.path().join("export.tar.gz");
    {
        let session = state.session.lock().unwrap();
        session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&tarball)
            .expect("the export writes");
    }
    let file = std::fs::File::open(&tarball).expect("the tarball");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut files = std::collections::BTreeMap::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("an entry");
        let path = entry.path().expect("a path").to_string_lossy().into_owned();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
        let below = path.split_once('/').map_or("", |(_, rest)| rest);
        files.insert(
            below.to_owned(),
            String::from_utf8_lossy(&bytes).into_owned(),
        );
    }
    files
}

/// Two hosts whose compose files run the same images and publish another
/// port are two versions to choose. The diff shows the port, selecting
/// either ships that host's text and keeps the other with the
/// alternatives. A password in the hosts' files is in none of them.
#[tokio::test]
async fn compose_versions_are_compared_and_shipped_by_their_text() {
    use inspectah_pipeline::redaction::{RedactOptions, redact};
    const SECRET: &str = "Zq7mV2Kx9pwLr4";
    let text = |port: u16, password: &str| {
        format!(
            "services:\n  web:\n    image: app:2\n    ports: [\"{port}:80\"]\n    \
             environment:\n      POSTGRES_PASSWORD: {password}\n"
        )
    };
    let hosts = [("host-a", 8080), ("host-b", 9090)].map(|(name, port)| {
        let mut h = port_and_compose_host(name);
        let compose = &mut h.containers.as_mut().expect("containers").compose_files[0];
        compose.raw_content = Some(text(port, SECRET));
        redact(&mut h, &RedactOptions::default());
        h
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(hosts.to_vec())))),
    });
    let app = inspectah_web::router(state.clone(), "http://localhost:8642");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert!(!view.to_string().contains(SECRET), "{view}");
    let compose = row(&view, "containers", "Compose", Value::Null).clone();
    let options = compose["variants"]["options"].as_array().expect("options");
    let version = |host: &str| {
        let of_host = |o: &&Value| o["hosts"] == json!([host]);
        options.iter().find(of_host).expect("a version")["hash"].clone()
    };
    let (a, b) = (version("host-a"), version("host-b"));

    let request = json!({"item_id": compose["item_id"], "base": a, "target": b});
    let (status, diff) = send(&app, "POST", "/api/aggregate/diff", request).await;
    assert_eq!(status, StatusCode::OK, "{diff}");
    assert_eq!(diff["base_hosts"], json!(["host-a"]));
    assert_eq!(diff["target_hosts"], json!(["host-b"]));
    assert_eq!(diff["stats"]["total_changes"], 2, "{diff}");
    let diff = diff.to_string();
    assert!(
        diff.contains("8080:80") && diff.contains("9090:80"),
        "{diff}"
    );
    assert!(diff.contains("POSTGRES_PASSWORD"), "{diff}");
    assert!(!diff.contains(SECRET), "{diff}");

    for (hash, selected, other) in [(&b, "9090:80", "8080:80"), (&a, "8080:80", "9090:80")] {
        let choice = json!({"item_id": compose["item_id"], "target": hash});
        let (status, answer) = op(&app, "SelectVariant", choice).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let files = exported(&state);
        let shipped = &files["compose/opt/app/docker-compose.yml"];
        assert!(shipped.contains(selected), "{shipped}");
        assert!(!shipped.contains(SECRET), "{shipped}");
        let kept: Vec<_> = files
            .iter()
            .filter(|(path, _)| {
                path.starts_with("aggregate/variants/opt/app/docker-compose.yml/")
                    && path.ends_with(".content")
            })
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].1.contains(other), "{kept:?}");
        assert!(!kept[0].1.contains(SECRET), "{kept:?}");
    }
}

/// A compose file under `/etc` is a configuration row too. That row has
/// the one choice, both copies in the export are the version it ships, and
/// the containers row says where the choice is. A compose file with no
/// configuration row keeps its own.
#[tokio::test]
async fn a_compose_file_in_the_configuration_has_one_choice() {
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_pipeline::redaction::{RedactOptions, redact};
    const PATH: &str = "/etc/app/compose.yml";
    let hosts = [("host-a", 8080), ("host-b", 9090)].map(|(name, port)| {
        let text = format!(
            "services:\n  web:\n    image: app:2\n    ports: [\"{port}:80\"]\n    \
             environment:\n      WEB_AUTH: FAKE-x\n      DB_PASSWORD: FAKE-pw-{port}\n"
        );
        let mut h = port_and_compose_host(name);
        let files = &mut h.containers.as_mut().expect("containers").compose_files;
        files[0].raw_content = Some(text.clone());
        let mut in_etc = files[0].clone();
        in_etc.path = PATH.trim_start_matches('/').into();
        files.push(in_etc);
        h.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: PATH.into(),
                content: text,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut h, &RedactOptions::default());
        h
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(hosts.to_vec())))),
    });
    let app = inspectah_web::router(state.clone(), "http://localhost:8642");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let key = |path: &str| json!({"path": path});
    let compose = row(&view, "containers", "Compose", key("etc/app/compose.yml")).clone();
    assert_eq!(
        compose["version_note"],
        json!({"kind": "version_chosen_in_configuration"})
    );
    assert_eq!(compose["variants"]["count"], 2);
    let in_opt = row(
        &view,
        "containers",
        "Compose",
        key("opt/app/docker-compose.yml"),
    );
    assert!(in_opt.get("version_note").is_none(), "{in_opt}");
    let mut to_review: Vec<String> = view["summary"]["actionable_variant_items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["item_id"]["key"]["path"].to_string())
        .collect();
    to_review.sort();
    assert_eq!(
        to_review,
        ["\"/etc/app/compose.yml\"", "\"opt/app/docker-compose.yml\""]
    );

    let config = row(&view, "config", "Config", key(PATH)).clone();
    let options = config["variants"]["options"].as_array().expect("options");
    for option in options.iter().chain(&options[..1]) {
        let port = if option["hosts"] == json!(["host-a"]) {
            "8080:80"
        } else {
            "9090:80"
        };
        let choice = json!({"item_id": config["item_id"], "target": option["hash"]});
        let (status, answer) = op(&app, "SelectVariant", choice).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let files = exported(&state);
        let copies = ["config/etc/app/compose.yml", "compose/etc/app/compose.yml"];
        for copy in copies {
            assert!(files[copy].contains(port), "{copy}: {}", files[copy]);
        }
    }

    let choice = json!({"item_id": compose["item_id"], "target": options[1]["hash"]});
    let (status, answer) = op(&app, "SelectVariant", choice).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(
        answer["error"],
        "etc/app/compose.yml ships the version chosen in Configuration Files: choose it there"
    );

    // The review counts the file once, and as chosen until a reset.
    let reviewed = |view: &Value| -> Vec<(String, bool)> {
        let items = view["summary"]["actionable_variant_items"].as_array();
        let items = items.expect("items").iter();
        items
            .filter(|item| item["item_id"]["key"]["path"].to_string().contains("etc/"))
            .map(|item| {
                let kind = item["item_id"]["kind"].as_str().expect("a kind");
                (kind.to_owned(), item["picked"] == json!(true))
            })
            .collect()
    };
    let once = |picked: bool| vec![("Config".to_owned(), picked)];
    assert_eq!(reviewed(&view), once(false));
    let (_, chosen) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(reviewed(&chosen), once(true));

    // An edit adds no host's version, so the row still follows.
    let edit = json!({
        "item_id": config["item_id"],
        "content": "services: {}\n",
        "based_on": options[1]["hash"],
    });
    let (status, answer) = op(&app, "EditVariant", edit).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, edited) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let row_now = row(&edited, "containers", "Compose", key("etc/app/compose.yml"));
    assert_eq!(row_now["version_note"], compose["version_note"]);
    assert_eq!(reviewed(&edited), once(true));

    let (status, answer) = send(&app, "POST", "/api/reset", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, after) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(reviewed(&after), once(false));
}

/// Where one host's configuration has a version the containers section
/// lacks, both rows offer a choice, both are counted, and neither says that
/// it follows.
#[tokio::test]
async fn a_compose_file_with_more_versions_in_the_configuration_keeps_its_choice() {
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    let hosts = [("host-a", 1), ("host-b", 2), ("host-c", 3)].map(|(name, level)| {
        let text = format!("environment:\n  LEVEL: {level}\n");
        let mut h = port_and_compose_host(name);
        let files = &mut h.containers.as_mut().expect("containers").compose_files;
        files[0].path = "etc/app/compose.yml".into();
        files[0].raw_content = Some(text.clone());
        if level == 3 {
            files.clear();
        }
        h.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/app/compose.yml".into(),
                content: text,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        h
    });
    let app = served(fleet(hosts.to_vec()));
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let compose = row(
        &view,
        "containers",
        "Compose",
        json!({"path": "etc/app/compose.yml"}),
    );
    assert!(compose.get("version_note").is_none(), "{compose}");
    assert_eq!(compose["variants"]["count"], 2);
    let items = view["summary"]["actionable_variant_items"].as_array();
    let mut kinds: Vec<&str> = items
        .expect("items")
        .iter()
        .filter_map(|item| item["item_id"]["kind"].as_str())
        .filter(|kind| matches!(*kind, "Config" | "Compose"))
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["Compose", "Config"]);
    let hash = &compose["variants"]["options"][1]["hash"];
    let choice = json!({"item_id": compose["item_id"], "target": hash});
    let (status, answer) = op(&app, "SelectVariant", choice).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// The diff's text is what the export ships of each version, so a secret a
/// redacted snapshot still holds is scrubbed on the wire as it is there.
#[tokio::test]
async fn a_compose_diff_shows_the_text_the_export_ships() {
    use inspectah_core::types::redaction::RedactionState;
    const SECRET: &str = "Zq7mV2Kx9pwLr4";
    let hosts = [("host-a", "1"), ("host-b", "2")].map(|(name, level)| {
        let mut h = port_and_compose_host(name);
        h.containers.as_mut().expect("containers").compose_files[0].raw_content = Some(format!(
            "environment:\n  LEVEL: {level}\n  POSTGRES_PASSWORD: {SECRET}\n"
        ));
        h
    });
    let mut merged = fleet(hosts.to_vec());
    merged.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "test".into(),
        config_hash: String::new(),
    });
    let app = served(merged);
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let compose = row(&view, "containers", "Compose", Value::Null);
    let options = &compose["variants"]["options"];
    let request = json!({
        "item_id": compose["item_id"],
        "base": options[0]["hash"],
        "target": options[1]["hash"],
    });
    let (status, diff) = send(&app, "POST", "/api/aggregate/diff", request).await;
    assert_eq!(status, StatusCode::OK, "{diff}");
    let diff = diff.to_string();
    assert!(diff.contains("POSTGRES_PASSWORD: <REDACTED>"), "{diff}");
    assert!(!diff.contains(SECRET), "{diff}");
}

/// A version recorded with no text has none to compare: the diff says so.
#[tokio::test]
async fn a_compose_version_with_no_text_has_no_diff() {
    let with_text = port_and_compose_host("host-a");
    let mut without = port_and_compose_host("host-b");
    without
        .containers
        .as_mut()
        .expect("containers")
        .compose_files[0]
        .raw_content = None;
    let app = served(fleet(vec![with_text, without]));
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let compose = row(&view, "containers", "Compose", Value::Null);
    let options = &compose["variants"]["options"];
    let request = json!({
        "item_id": compose["item_id"],
        "base": options[0]["hash"],
        "target": options[1]["hash"],
    });
    let (status, answer) = send(&app, "POST", "/api/aggregate/diff", request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(
        answer["error"],
        "a version of this file was recorded without its text"
    );
}

/// The fleet's SELinux port and compose switches change what ships: each
/// `SetInclude` is accepted under the id the view sends, the refreshed
/// view shows the row excluded by an edit, the Containerfile and the
/// export drop it, a repeat is a no-op that records nothing, and an id
/// in another spelling is refused (spec § 9.1). "Exclude all" on SELinux
/// names the port by the same id.
#[tokio::test]
async fn port_and_compose_switches_change_the_export() {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(vec![
            port_and_compose_host("host-a"),
            port_and_compose_host("host-b"),
        ])))),
    });
    let app = inspectah_web::router(state.clone(), "http://localhost:8642");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let port_id = row(&view, "selinux", "SelinuxPort", Value::Null)["item_id"].clone();
    assert_eq!(port_id["key"], json!({"protocol_port": "tcp:8080"}));
    let compose_id = row(&view, "containers", "Compose", Value::Null)["item_id"].clone();
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(
        preview.contains("RUN semanage port -a -t http_port_t -p tcp 8080"),
        "{preview}"
    );
    assert!(
        preview.contains("Compose Stacks (reference only)"),
        "{preview}"
    );

    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": port_id, "include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": compose_id, "include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let excluded = json!({"kind": "decided", "include": false, "edited": true});
    for (section_id, kind) in [("selinux", "SelinuxPort"), ("containers", "Compose")] {
        assert_eq!(
            row(&view, section_id, kind, Value::Null)["disposition"],
            excluded,
            "{kind}"
        );
    }
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(!preview.contains("semanage port"), "{preview}");
    assert!(
        !preview.contains("Compose Stacks (reference only)"),
        "{preview}"
    );

    let files = exported(&state);
    let containerfile = &files["Containerfile"];
    assert!(!containerfile.contains("semanage port"), "{containerfile}");
    assert!(
        !files.keys().any(|f| f.starts_with("compose/")),
        "an excluded compose file is not exported: {:?}",
        files.keys()
    );

    // A repeat changes nothing and records nothing.
    let generation = view["generation"].clone();
    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": port_id, "include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(view["generation"], generation, "a no-op records nothing");

    // The batch spelling and any other are refused, not accepted silently.
    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": {"kind": "SelinuxPort", "key": {"protocol_port": "tcp/8080"}},
               "include": true}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // "Exclude all" names the port as the view does: back on, then off.
    let (status, body) = op(
        &app,
        "SetInclude",
        json!({"item_id": port_id, "include": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app,
        "POST",
        "/api/batch-toggle/selinux",
        json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    assert_eq!(
        row(&view, "selinux", "SelinuxPort", Value::Null)["disposition"]["include"],
        false
    );
}

/// The five-host fleet of the kernel argument rows spec § 1: three hosts
/// hold `hugepages=1024`, two `hugepages=2048`.
fn hugepages_fleet() -> InspectionSnapshot {
    let host_with = |name: &str, cmdline: &str| {
        let mut h = host(name);
        h.kernel_boot = Some(crate::kernel_rows_support::kernel_with_rows(name, cmdline));
        h
    };
    fleet(vec![
        host_with("host-a", "nosmt hugepages=1024"),
        host_with("host-b", "nosmt hugepages=1024"),
        host_with("host-c", "nosmt hugepages=1024"),
        host_with("host-d", "nosmt hugepages=2048"),
        host_with("host-e", "nosmt hugepages=2048"),
    ])
}

/// The `hugepages` row of a fleet view's System Tuning section.
fn hugepages_entry(view: &Value) -> Value {
    kernel_argument_row(view, "hugepages").clone()
}

/// The options of a kernel argument row as `(value, hosts, selected)`.
fn listed(entry: &Value) -> Vec<(Value, Value, bool)> {
    entry["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .map(|o| {
            (
                o["value"].clone(),
                o["hosts"].clone(),
                o["selected"] == true,
            )
        })
        .collect()
}

/// Reselecting the two-host value through the API moves the row's
/// selection and the advisories to it (kernel argument rows spec § 6.5).
#[tokio::test]
async fn reselection_moves_advisories_and_marker() {
    let app = served(hugepages_fleet());
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let entry = hugepages_entry(&view);
    assert_eq!(
        listed(&entry),
        vec![
            (
                json!("hugepages=1024"),
                json!(["host-a", "host-b", "host-c"]),
                true
            ),
            (json!("hugepages=2048"), json!(["host-d", "host-e"]), false),
        ]
    );
    assert_eq!(
        entry["advisories"],
        json!([{"key": "payload_differs", "winner_hosts": 3, "total": 5}])
    );
    let (status, body) = op(
        &app,
        "SelectVariant",
        json!({
            "item_id": {"kind": "KernelArgument", "key": {"name": "hugepages"}},
            "target": value_hash(&json!(["2048"])),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let entry = hugepages_entry(&view);
    assert_eq!(
        listed(&entry),
        vec![
            (
                json!("hugepages=1024"),
                json!(["host-a", "host-b", "host-c"]),
                false
            ),
            (json!("hugepages=2048"), json!(["host-d", "host-e"]), true),
        ]
    );
    assert_eq!(
        entry["advisories"],
        json!([
            {"key": "minority_winner", "winner_hosts": 2, "total": 5},
            {"key": "payload_differs", "winner_hosts": 2, "total": 5}
        ])
    );
}

/// The § 10 sequence on the § 1 fleet: `hugepages=4096` typed is offered
/// after the hosts' values, holding no host and selected, with
/// `minority_winner` at no host; every host count is unchanged. The same
/// row after the export is reopened.
#[tokio::test]
async fn typed_row_after_typed_edit() {
    let session = Arc::new(Mutex::new(RefineSession::new(hugepages_fleet())));
    let app = inspectah_web::router(
        Arc::new(AppState {
            session: session.clone(),
        }),
        "http://localhost:8642",
    );
    let (status, body) = op(
        &app,
        "EditVariant",
        json!({
            "item_id": {"kind": "KernelArgument", "key": {"name": "hugepages"}},
            "content": "hugepages=4096",
            "based_on": null,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let check = |view: &Value| {
        let entry = hugepages_entry(view);
        assert_eq!(
            listed(&entry),
            vec![
                (
                    json!("hugepages=1024"),
                    json!(["host-a", "host-b", "host-c"]),
                    false
                ),
                (json!("hugepages=2048"), json!(["host-d", "host-e"]), false),
                (json!("hugepages=4096"), json!([]), true),
            ]
        );
        assert_eq!(
            entry["advisories"],
            json!([
                {"key": "minority_winner", "winner_hosts": 0, "total": 5},
                {"key": "payload_differs", "winner_hosts": 0, "total": 5}
            ])
        );
    };
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    check(&view);
    let exported = {
        let session = session.lock().unwrap();
        session
            .export_plan(session.generation())
            .expect("the session exports")
            .projected()
            .clone()
    };
    check(&aggregate_view(written_and_read(&exported)).await);
}

/// The fleet kernel argument row `name` in System Tuning.
fn kernel_argument_row<'a>(view: &'a Value, name: &str) -> &'a Value {
    row(
        view,
        "system_tuning",
        "KernelArgument",
        json!({"name": name}),
    )
}

/// Each fleet kernel argument is a System Tuning row after the tuned row
/// (kernel argument rows spec § 6.2): its disposition, its host decision
/// counts with the tuned row's fields, and every value its hosts hold as
/// an option written as the argument (§ 4.3), with a typed value last.
#[tokio::test]
async fn kernel_argument_aggregate_rows() {
    // The § 6.2 example: `hugepages=4096` typed on the § 1 fleet.
    let app = served(hugepages_fleet());
    let (status, body) = op(
        &app,
        "EditVariant",
        json!({
            "item_id": {"kind": "KernelArgument", "key": {"name": "hugepages"}},
            "content": "hugepages=4096",
            "based_on": null,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let kinds: Vec<&Value> = rows(section(&view, "system_tuning"))
        .into_iter()
        .map(|r| &r["item_id"])
        .collect();
    assert_eq!(
        kinds,
        vec![
            &json!({"kind": "KernelArgument", "key": {"name": "nosmt"}}),
            &json!({"kind": "KernelArgument", "key": {"name": "hugepages"}}),
        ],
        "one row per tally, in tally order"
    );
    let hugepages = kernel_argument_row(&view, "hugepages");
    assert_no_retired_fields(hugepages);
    assert_eq!(
        hugepages["disposition"],
        json!({"kind": "decided", "include": true, "edited": true})
    );
    assert_eq!(
        hugepages["prevalence"],
        json!({"count": 5, "total": 5, "included_on": 5, "edited_on": 0,
               "no_decision": 0, "reasons": []})
    );
    let typed = value_hash(&json!(["4096"]));
    assert_eq!(
        hugepages["variants"],
        json!({"count": 3, "selected": typed, "options": [
            {"hash": value_hash(&json!(["1024"])), "value": "hugepages=1024",
             "hosts": ["host-a", "host-b", "host-c"], "host_count": 3, "selected": false},
            {"hash": value_hash(&json!(["2048"])), "value": "hugepages=2048",
             "hosts": ["host-d", "host-e"], "host_count": 2, "selected": false},
            {"hash": typed, "value": "hugepages=4096", "hosts": [], "host_count": 0,
             "selected": true, "typed": {"kind": "typed_value"}},
        ]})
    );
    assert_eq!(
        hugepages["advisories"],
        json!([
            {"key": "minority_winner", "winner_hosts": 0, "total": 5},
            {"key": "payload_differs", "winner_hosts": 0, "total": 5}
        ])
    );
    // The row offers the picker, so the banner counts no row without one.
    assert_eq!(
        view["summary"]["variants_without_picker"],
        json!({}),
        "{}",
        view["summary"]
    );
    // A row every host agrees on still offers its one value.
    let nosmt = kernel_argument_row(&view, "nosmt");
    assert_eq!(
        nosmt["variants"],
        json!({"count": 1, "selected": value_hash(&json!([null])), "options": [
            {"hash": value_hash(&json!([null])), "value": "nosmt",
             "hosts": ["host-a", "host-b", "host-c", "host-d", "host-e"],
             "host_count": 5, "selected": true},
        ]})
    );

    // A bare flag and an empty assignment are two options with their
    // literal text; a value no spelling can write carries `unavailable`;
    // the counts read the tuned row's fields.
    let view = aggregate_view(fleet(vec![
        value_host(
            "host-a",
            "graphical.target",
            "web-tuned",
            "var_t",
            "printk.time opt=good",
        ),
        value_host(
            "host-b",
            "graphical.target",
            "web-tuned",
            "var_t",
            "printk.time opt=good",
        ),
        value_host(
            "host-c",
            "graphical.target",
            "web-tuned",
            "var_t",
            "printk.time= opt=a\"b",
        ),
    ]))
    .await;
    let printk = kernel_argument_row(&view, "printk.time");
    let options = |row: &Value| -> Vec<(Value, Value, Value)> {
        row["variants"]["options"]
            .as_array()
            .expect("options")
            .iter()
            .map(|o| {
                (
                    o["value"].clone(),
                    o["hosts"].clone(),
                    o["unavailable"].clone(),
                )
            })
            .collect()
    };
    assert_eq!(
        options(printk),
        vec![
            (
                json!("printk.time"),
                json!(["host-a", "host-b"]),
                Value::Null
            ),
            (json!("printk.time="), json!(["host-c"]), Value::Null),
        ]
    );
    let opt = kernel_argument_row(&view, "opt");
    assert_eq!(
        options(opt),
        vec![
            (json!("opt=good"), json!(["host-a", "host-b"]), Value::Null),
            (
                json!("opt=a\"b"),
                json!(["host-c"]),
                json!({"kind": "unwritable_kernel_argument"})
            ),
        ]
    );
    let tuned = row(&view, "system_tuning", "TunedSelection", Value::Null);
    let fields = |row: &Value| -> Vec<String> {
        let mut keys: Vec<String> = row["prevalence"]
            .as_object()
            .expect("prevalence")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(fields(opt), fields(tuned));
    // host-c's own row is excluded as unwritable and untouched, so it
    // contributes no decision (§ 4.4).
    assert_eq!(
        opt["prevalence"],
        json!({"count": 3, "total": 3, "included_on": 2, "edited_on": 0,
               "no_decision": 1, "reasons": []})
    );
    let kinds: Vec<&Value> = rows(section(&view, "system_tuning"))
        .into_iter()
        .map(|r| &r["item_id"]["kind"])
        .collect();
    assert_eq!(kinds[0], "TunedSelection", "the tuned row comes first");
}

/// The aggregate view carries no separate kernel argument list: the
/// fleet's arguments are the System Tuning rows, one per tally (kernel
/// argument rows spec § 6.2).
#[tokio::test]
async fn aggregate_view_has_no_kernel_argument_list() {
    let view = aggregate_view(hugepages_fleet()).await;
    assert!(
        view.get("kernel_arguments").is_none(),
        "{}",
        view["kernel_arguments"]
    );
    let names: Vec<&Value> = rows(section(&view, "system_tuning"))
        .into_iter()
        .filter(|r| r["item_id"]["kind"] == "KernelArgument")
        .map(|r| &r["item_id"]["key"]["name"])
        .collect();
    assert_eq!(names, vec![&json!("nosmt"), &json!("hugepages")]);
}

/// Hosts of the grouping fleet. The last one is the odd one out.
const GROUPING_HOSTS: [&str; 4] = ["host-a", "host-b", "host-c", "host-d"];

/// Host `i` of a four-host fleet with a row of every kind the page
/// groups: `-same` and `-all` on every host alike, `-differs` with another
/// version on `host-d`, `-half` on two hosts and `-one` on one.
fn grouping_host(i: usize) -> InspectionSnapshot {
    use inspectah_core::accounts::account_ref;
    use inspectah_core::types::containers::{
        ComposeFile, ComposeService, ContainerSection, FlatpakApp, QuadletUnit,
    };
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::network::FirewallZone;
    use inspectah_core::types::nonrpm::{
        FileType, LanguagePackage, NonRpmItem, NonRpmSoftwareSection, PayloadRedaction,
        UncheckedPayload, UnmanagedFile, UnmanagedFileSection,
    };
    use inspectah_core::types::ownership::{Mode, Ownership, OwnershipSection, PathRecord};
    use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection};
    use inspectah_core::types::selinux::SelinuxPortLabel;
    use inspectah_core::types::storage::{FstabEntry, StorageSection};
    use inspectah_core::types::units::{
        CarriedUnit, PresetDefault, SystemdDropIn, UnitState, UnitStateChange,
    };

    let odd = i == 3;
    let version = if odd { "2" } else { "1" };
    let text = |differs: bool| format!("value = {}\n", if differs { version } else { "1" });
    let mut h = value_host(
        GROUPING_HOSTS[i],
        if odd {
            "graphical.target"
        } else {
            "multi-user.target"
        },
        if odd { "db-tuned" } else { "web-tuned" },
        "httpd_sys_content_t",
        "nosmt",
    );

    let mut packages = vec![PackageEntry {
        version: format!("{version}.0"),
        release: "1".into(),
        ..added("newer-on-one")
    }];
    packages.extend((i < 2).then(|| added("half")));
    packages.extend(odd.then(|| added("one")));
    h.rpm = Some(RpmSection {
        packages_added: packages,
        ..Default::default()
    });

    let file = |path: &str, content: String| ConfigFileEntry {
        path: path.into(),
        kind: ConfigFileKind::Unowned,
        content,
        disposition: Disposition::included(),
        ..Default::default()
    };
    let mut files = vec![
        file("/etc/same.conf", text(false)),
        file("/etc/differs.conf", text(true)),
        file("/etc/owner-differs.conf", text(false)),
        file("/etc/cron.d/same", text(false)),
        file("/etc/cron.d/differs", text(true)),
        file(
            "/etc/NetworkManager/system-connections/same.nmconnection",
            text(false),
        ),
        file(
            "/etc/NetworkManager/system-connections/differs.nmconnection",
            text(true),
        ),
    ];
    files.extend((i < 2).then(|| file("/etc/half.conf", text(false))));
    files.extend(odd.then(|| file("/etc/one.conf", text(false))));
    h.config = Some(ConfigSection {
        files,
        ..Default::default()
    });
    h.ownership = Some(OwnershipSection {
        paths: [(
            Destination::new("/etc/owner-differs.conf").expect("a path"),
            PathRecord::File {
                host: Ownership::Recorded {
                    owner: account_ref(0, Some("root".into())),
                    group: if odd {
                        account_ref(8, Some("mail".into()))
                    } else {
                        account_ref(0, Some("root".into()))
                    },
                    mode: Mode::new(0o644).expect("a mode"),
                },
                clamp: None,
            },
        )]
        .into(),
        ..Default::default()
    });

    let unit = |name: &str, state: UnitState, preset: PresetDefault| {
        let name = unit_name(name);
        let subject = UnitSubject::new(
            name.clone(),
            UnitFragment::Vendor {
                file: name,
                owning_package: Some("chrony".into()),
            },
        )
        .expect("a subject");
        let unit = CarriedUnit::try_from(subject).expect("a carried unit");
        let mut change = UnitStateChange::new(unit, state, Some(preset)).expect("a change");
        change.disposition = Disposition::included();
        change
    };
    let drop_in = |unit: &str, content: String| SystemdDropIn {
        unit: unit.into(),
        path: format!("/etc/systemd/system/{unit}.d/10.conf"),
        content,
        disposition: Disposition::included(),
        ..Default::default()
    };
    let units = h.units.as_mut().expect("the value host's units");
    units.state_changes = vec![
        unit("same.service", UnitState::Enabled, PresetDefault::Disable),
        if odd {
            unit(
                "differs.service",
                UnitState::Disabled,
                PresetDefault::Enable,
            )
        } else {
            unit(
                "differs.service",
                UnitState::Enabled,
                PresetDefault::Disable,
            )
        },
    ];
    units.drop_ins = vec![
        drop_in("same.service", text(false)),
        drop_in("differs.service", text(true)),
    ];

    let quadlet = |name: &str, tag: &str| QuadletUnit {
        path: format!("/etc/containers/systemd/{name}.container"),
        name: format!("{name}.container"),
        content: format!("[Container]\nImage=quay.io/app:{tag}\n"),
        image: format!("quay.io/app:{tag}"),
        disposition: Disposition::included(),
        ..Default::default()
    };
    // Every host runs the same image, so only the text tells two apart.
    let compose = |name: &str, port: Option<&str>| ComposeFile {
        path: format!("opt/{name}/compose.yml"),
        images: vec![ComposeService {
            service: "web".into(),
            image: "app:1".into(),
        }],
        raw_content: port.map(|port| {
            format!("services:\n  web:\n    image: app:1\n    ports: [\"{port}:80\"]\n")
        }),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let flatpak = |app_id: &str| FlatpakApp {
        app_id: app_id.into(),
        remote: "flathub".into(),
        branch: "stable".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let mut flatpaks = vec![flatpak("org.all")];
    flatpaks.extend((i < 2).then(|| flatpak("org.half")));
    flatpaks.extend(odd.then(|| flatpak("org.one")));
    h.containers = Some(ContainerSection {
        quadlet_units: vec![quadlet("same", "1"), quadlet("differs", version)],
        compose_files: vec![
            compose("same", Some("1")),
            compose("differs", Some(version)),
            compose("no-text", None),
        ],
        flatpak_apps: flatpaks,
        ..Default::default()
    });

    let connection = |name: &str| NMConnection {
        path: format!("/etc/NetworkManager/system-connections/{name}.nmconnection"),
        name: name.into(),
        method: "manual".into(),
        conn_type: "ethernet".into(),
        ..Default::default()
    };
    let zone = |name: &str, service: &str| FirewallZone {
        path: format!("/etc/firewalld/zones/{name}.xml"),
        name: name.into(),
        services: vec![service.into()],
        ..Default::default()
    };
    h.network = Some(NetworkSection {
        connections: ["same", "differs", "no-text"].map(connection).to_vec(),
        firewall_zones: vec![
            zone("same", "ssh"),
            zone("differs", if odd { "https" } else { "ssh" }),
        ],
        ..Default::default()
    });

    let mount = |point: &str, options: &str| FstabEntry {
        device: "/dev/sdb1".into(),
        mount_point: point.into(),
        fstype: "xfs".into(),
        options: options.into(),
        disposition: Disposition::informational(),
        ..Default::default()
    };
    h.storage = Some(StorageSection {
        fstab_entries: vec![
            mount("/same", "defaults"),
            mount("/differs", if odd { "ro" } else { "defaults" }),
        ],
        ..Default::default()
    });

    let cron = |path: &str| CronJob {
        path: path.into(),
        source: "cron.d".into(),
        ..Default::default()
    };
    let crontab = |user: &str, minute: &str| {
        CronJob::personal(user, Crontab::Text(format!("{minute} * * * * /bin/true\n")))
    };
    h.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![
            cron("/etc/cron.d/same"),
            cron("/etc/cron.d/differs"),
            cron("/etc/cron.d/no-text"),
            crontab("same", "1"),
            crontab("differs", version),
        ],
        ..Default::default()
    });

    let port = |port: &str, label: &str| SelinuxPortLabel {
        protocol: "tcp".into(),
        port: port.into(),
        label_type: label.into(),
        disposition: Disposition::included(),
        aggregate: None,
    };
    h.selinux
        .as_mut()
        .expect("the value host's selinux")
        .port_labels = vec![
        port("1", "http_port_t"),
        port("2", if odd { "websm_port_t" } else { "http_port_t" }),
    ];

    let venv = |name: &str, version: &str| NonRpmItem {
        path: format!("/opt/{name}/venv"),
        name: name.into(),
        method: "python venv".into(),
        packages: vec![LanguagePackage {
            name: "flask".into(),
            version: version.into(),
            pinned: true,
        }],
        disposition: Disposition::included(),
        ..Default::default()
    };
    h.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![
            venv("same", "1"),
            venv("differs", version),
            NonRpmItem {
                path: "/opt/bin/tool".into(),
                name: "tool".into(),
                method: "ELF binary".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    let unmanaged = |path: &str, digest: &str| UnmanagedFile {
        path: path.into(),
        file_type: FileType::ElfBinary,
        content_hash: digest.into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let link = |path: &str, target: &str| UnmanagedFile {
        file_type: FileType::Symlink,
        link_target: target.into(),
        ..unmanaged(path, "")
    };
    h.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![
            unmanaged("/opt/same", &"1".repeat(64)),
            unmanaged("/opt/differs", &version.repeat(64)),
            link("/opt/link-same", "/opt/same"),
            link("/opt/link-differs", if odd { "/opt/x" } else { "/opt/y" }),
            UnmanagedFile {
                payload_redaction: PayloadRedaction::Withheld(UncheckedPayload::NotUtf8),
                ..unmanaged("/opt/withheld", "")
            },
        ],
        total_count: 5,
        ..Default::default()
    });
    h
}

/// One rule places every fleet row: hosts that hold more than one version
/// or state put it in the first group, and any other row goes by how many
/// hosts have it. A row the scans did not record enough of to compare is
/// placed by its host count too, and says so in a note.
#[tokio::test]
async fn every_row_kind_is_grouped_by_one_rule() {
    const FIRST: Option<&str> = Some("Divergent");
    const MIDDLE: Option<&str> = Some("NearConsensus");
    const LAST: Option<&str> = Some("Consensus");
    let path = |p: &str| json!({ "path": p });
    let nm = |n: &str| {
        path(&format!(
            "/etc/NetworkManager/system-connections/{n}.nmconnection"
        ))
    };
    let package = |n: &str| json!({"name": n, "arch": "x86_64"});
    let flatpak = |id: &str| json!({"app_id": id, "remote": "flathub", "branch": "stable"});
    let env = |n: &str| json!({"ecosystem": "pip", "path": format!("/opt/{n}/venv")});
    let nonrpm = |eco: &str, p: &str| json!({"by": "path", "ecosystem": eco, "path": p});
    let port = |p: &str| json!({"protocol_port": format!("tcp:{p}")});

    let app = served(fleet((0..4).map(grouping_host).collect()));
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let cases: Vec<(&str, &str, Value, Option<&str>)> = vec![
        // A newer package on one host is not a version to choose, so a
        // package goes by its host count alone.
        ("packages", "Package", package("newer-on-one"), LAST),
        ("packages", "Package", package("half"), MIDDLE),
        ("packages", "Package", package("one"), FIRST),
        ("config", "Config", path("/etc/same.conf"), LAST),
        ("config", "Config", path("/etc/differs.conf"), FIRST),
        ("config", "Config", path("/etc/owner-differs.conf"), FIRST),
        ("config", "Config", path("/etc/half.conf"), MIDDLE),
        ("config", "Config", path("/etc/one.conf"), FIRST),
        ("units", "Unit", json!({"unit": "same.service"}), LAST),
        ("units", "Unit", json!({"unit": "differs.service"}), FIRST),
        (
            "units",
            "DropIn",
            path("/etc/systemd/system/same.service.d/10.conf"),
            LAST,
        ),
        (
            "units",
            "DropIn",
            path("/etc/systemd/system/differs.service.d/10.conf"),
            FIRST,
        ),
        ("units", "DefaultTarget", Value::Null, FIRST),
        (
            "containers",
            "Quadlet",
            path("/etc/containers/systemd/same.container"),
            LAST,
        ),
        (
            "containers",
            "Quadlet",
            path("/etc/containers/systemd/differs.container"),
            FIRST,
        ),
        ("containers", "Flatpak", flatpak("org.all"), LAST),
        ("containers", "Flatpak", flatpak("org.half"), MIDDLE),
        ("containers", "Flatpak", flatpak("org.one"), FIRST),
        ("containers", "Compose", path("opt/same/compose.yml"), LAST),
        (
            "containers",
            "Compose",
            path("opt/no-text/compose.yml"),
            LAST,
        ),
        (
            "containers",
            "Compose",
            path("opt/differs/compose.yml"),
            FIRST,
        ),
        // A connection and a cron file hold no text: their configuration
        // rows do, and one with no configuration row carries a note.
        ("network", "NMConnection", nm("same"), LAST),
        ("network", "NMConnection", nm("differs"), FIRST),
        ("network", "NMConnection", nm("no-text"), LAST),
        (
            "network",
            "FirewallZone",
            path("/etc/firewalld/zones/same.xml"),
            LAST,
        ),
        (
            "network",
            "FirewallZone",
            path("/etc/firewalld/zones/differs.xml"),
            FIRST,
        ),
        ("storage", "Fstab", json!({"mount_point": "/same"}), LAST),
        (
            "storage",
            "Fstab",
            json!({"mount_point": "/differs"}),
            FIRST,
        ),
        ("scheduled_tasks", "CronJob", path("/etc/cron.d/same"), LAST),
        (
            "scheduled_tasks",
            "CronJob",
            path("/etc/cron.d/differs"),
            FIRST,
        ),
        (
            "scheduled_tasks",
            "CronJob",
            path("/etc/cron.d/no-text"),
            LAST,
        ),
        (
            "scheduled_tasks",
            "CronJob",
            path("var/spool/cron/same"),
            LAST,
        ),
        (
            "scheduled_tasks",
            "CronJob",
            path("var/spool/cron/differs"),
            FIRST,
        ),
        ("selinux", "SelinuxPort", port("1"), LAST),
        ("selinux", "SelinuxPort", port("2"), FIRST),
        (
            "non_rpm_software",
            "NonRpm",
            nonrpm("pip", "/opt/same/venv"),
            LAST,
        ),
        (
            "non_rpm_software",
            "NonRpm",
            nonrpm("pip", "/opt/differs/venv"),
            FIRST,
        ),
        // A program found by its path has no digest to compare.
        (
            "non_rpm_software",
            "NonRpm",
            nonrpm("other", "/opt/bin/tool"),
            LAST,
        ),
        ("language_packages", "LanguageEnv", env("same"), LAST),
        ("language_packages", "LanguageEnv", env("differs"), FIRST),
        ("unmanaged_files", "UnmanagedFile", path("/opt/same"), LAST),
        (
            "unmanaged_files",
            "UnmanagedFile",
            path("/opt/differs"),
            FIRST,
        ),
        (
            "unmanaged_files",
            "UnmanagedFile",
            path("/opt/link-same"),
            LAST,
        ),
        (
            "unmanaged_files",
            "UnmanagedFile",
            path("/opt/link-differs"),
            FIRST,
        ),
        // A withheld file records why, not what it holds.
        (
            "unmanaged_files",
            "UnmanagedFile",
            path("/opt/withheld"),
            LAST,
        ),
        // System Tuning is one open list, with no groups.
        ("system_tuning", "TunedSelection", Value::Null, None),
        (
            "system_tuning",
            "KernelArgument",
            json!({"name": "nosmt"}),
            None,
        ),
    ];
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(id, kind, key, expected)| {
            let row = row(&view, id, kind, key.clone());
            // The zone a row says and the group it is sent in agree.
            let zone = row["triage"]["zone"].as_str();
            let group = match zone {
                FIRST => "divergent",
                LAST => "consensus",
                // The middle group, or a row in no group.
                _ => "near_consensus",
            };
            let items = section(&view, id)["zones"][group]["items"].as_array();
            assert!(items.expect("a group").contains(row), "{row}");
            (zone != *expected).then(|| format!("{id} {kind} {key}: {zone:?}, not {expected:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // The rows on more than one host that the scans did not record enough
    // of to compare say so, and no other row does.
    let noted: std::collections::BTreeSet<String> = view["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .flat_map(rows)
        .filter(|r| r["comparison_note"] == json!({"kind": "not_fully_compared"}))
        .map(|r| r["item_id"]["key"]["path"].as_str().expect("a path").into())
        .collect();
    assert_eq!(
        noted.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "/etc/NetworkManager/system-connections/no-text.nmconnection",
            "/etc/cron.d/no-text",
            "/opt/bin/tool",
            "/opt/withheld",
            "opt/no-text/compose.yml",
        ]
    );

    // Every kind the page sends is in the table.
    let tabled: std::collections::BTreeSet<&str> = cases.iter().map(|(_, k, ..)| *k).collect();
    for r in view["sections"].as_array().expect("sections") {
        for r in rows(r) {
            let kind = r["item_id"]["kind"].as_str().expect("a kind");
            assert!(tabled.contains(kind), "no case for {kind}");
        }
    }

    // Choosing the version one host holds, or the one three hold, leaves
    // the row where it is.
    let id = json!({"kind": "Config", "key": {"path": "/etc/differs.conf"}});
    for host_count in [1, 3] {
        let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        let config = row(&view, "config", "Config", path("/etc/differs.conf"));
        let target = config["variants"]["options"]
            .as_array()
            .expect("options")
            .iter()
            .find(|o| o["host_count"] == host_count)
            .expect("an option")["hash"]
            .clone();
        let (status, answer) = op(
            &app,
            "SelectVariant",
            json!({"item_id": id, "target": target}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        let config = row(&view, "config", "Config", path("/etc/differs.conf"));
        assert_eq!(config["variants"]["selected"], target);
        assert_eq!(config["triage"]["zone"].as_str(), FIRST, "{config}");
    }
}

/// Host `i` of a fleet whose rows each hold a secret, `secret`, and, in
/// the `differs` rows, a setting that is another on the last host.
fn secret_host(i: usize, secret: &str) -> InspectionSnapshot {
    use inspectah_core::types::containers::{
        ComposeFile, ContainerSection, FlatpakApp, QuadletUnit,
    };
    use inspectah_core::types::network::FirewallZone;
    use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};
    use inspectah_core::types::scheduled::{CronJob, Crontab, ScheduledTaskSection};
    use inspectah_core::types::storage::{FstabEntry, StorageSection};
    use inspectah_core::types::units::SystemdDropIn;

    let mut h = host(GROUPING_HOSTS[i]);
    let setting = |name: &str| match name {
        "differs" => format!("level={}\n", if i == 3 { "2" } else { "1" }),
        _ => "level=1\n".to_owned(),
    };
    let text = |name: &str| format!("{}password={secret}\n", setting(name));
    let file = |path: String, content: String| ConfigFileEntry {
        path,
        kind: ConfigFileKind::Unowned,
        content,
        disposition: Disposition::included(),
        ..Default::default()
    };
    let nm = |name: &str| format!("/etc/NetworkManager/system-connections/{name}.nmconnection");
    let mut files = vec![file("/etc/plain.conf".into(), setting("plain"))];
    for name in ["same", "differs"] {
        files.push(file(format!("/etc/{name}.conf"), text(name)));
        files.push(file(format!("/etc/cron.d/{name}"), text(name)));
        files.push(file(nm(name), format!("[wifi-security]\n{}", text(name))));
    }
    h.config = Some(ConfigSection {
        files,
        ..Default::default()
    });
    h.units = Some(UnitSection {
        drop_ins: ["same", "differs"]
            .map(|name| SystemdDropIn {
                unit: format!("{name}.service"),
                path: format!("/etc/systemd/system/{name}.service.d/10.conf"),
                content: format!("[Service]\nEnvironment={}", text(name)),
                ..Default::default()
            })
            .to_vec(),
        ..Default::default()
    });
    h.containers = Some(ContainerSection {
        quadlet_units: ["same", "differs"]
            .map(|name| QuadletUnit {
                path: format!("/etc/containers/systemd/{name}.container"),
                name: format!("{name}.container"),
                content: format!("[Container]\nImage=app\nEnvironment={}", text(name)),
                ..Default::default()
            })
            .to_vec(),
        compose_files: ["same", "differs"]
            .map(|name| ComposeFile {
                path: format!("opt/{name}/compose.yml"),
                raw_content: Some(format!(
                    "services:\n  db:\n    environment:\n      {}      POSTGRES_PASSWORD: {secret}\n",
                    setting(name).replace('=', ": "),
                )),
                ..Default::default()
            })
            .to_vec(),
        flatpak_apps: vec![FlatpakApp {
            app_id: "org.same".into(),
            remote: "corp".into(),
            branch: "stable".into(),
            remote_url: format!("https://u:{secret}@flatpak.example/repo/"),
            ..Default::default()
        }],
        ..Default::default()
    });
    h.network = Some(NetworkSection {
        connections: ["same", "differs"]
            .map(|name| NMConnection {
                path: nm(name),
                name: name.into(),
                ..Default::default()
            })
            .to_vec(),
        firewall_zones: vec![FirewallZone {
            path: "/etc/firewalld/zones/same.xml".into(),
            name: "same".into(),
            content: format!("<zone>\n<description>password={secret}</description>\n</zone>\n"),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mount = |point: &str, options: String| FstabEntry {
        device: "//nas/share".into(),
        mount_point: point.into(),
        fstype: "cifs".into(),
        options,
        ..Default::default()
    };
    h.storage = Some(StorageSection {
        fstab_entries: vec![
            mount("/same", format!("username=u,password={secret}")),
            mount("/plain", "ro".into()),
        ],
        ..Default::default()
    });
    h.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![
            CronJob {
                path: "/etc/cron.d/same".into(),
                ..Default::default()
            },
            CronJob {
                path: "/etc/cron.d/differs".into(),
                ..Default::default()
            },
            CronJob::personal("same", Crontab::Text(text("same"))),
            CronJob::personal("differs", Crontab::Text(text("differs"))),
        ],
        ..Default::default()
    });
    h.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            path: "/opt/same/venv".into(),
            name: "same".into(),
            method: "python venv".into(),
            packages: vec![LanguagePackage {
                name: "flask".into(),
                version: format!("git+https://u:{secret}@git.example/flask.git"),
                pinned: true,
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    h
}

/// Where each `(section, kind, path or name)` of a view is, with the note
/// it carries.
fn zones_and_notes(view: &Value) -> std::collections::BTreeMap<String, (String, String)> {
    let sections = view["sections"].as_array().expect("sections");
    let all = sections.iter().flat_map(rows).map(|r| {
        let key = &r["item_id"]["key"];
        let name = ["path", "mount_point", "app_id"]
            .into_iter()
            .find_map(|f| key[f].as_str())
            .unwrap_or_default();
        let kind = r["item_id"]["kind"].as_str().expect("a kind");
        let text = |v: &Value| v.as_str().unwrap_or("none").to_owned();
        (
            format!("{kind} {name}"),
            (
                text(&r["triage"]["zone"]),
                text(&r["comparison_note"]["kind"]),
            ),
        )
    });
    all.collect()
}

/// A value that redaction replaced leaves a row where its host count puts
/// it, with a note that the values may differ. A known difference elsewhere
/// in the text puts the row in the first group, which needs no note. A
/// `--no-redaction` scan has its values compared, so it gets no note.
#[tokio::test]
async fn a_replaced_value_is_noted_and_moves_no_row() {
    use inspectah_pipeline::redaction::{RedactOptions, redact};

    let secret = |i: usize| format!("Zq7mV2host{i}Kx9pw");
    let redacted = |mut host: InspectionSnapshot| {
        redact(&mut host, &RedactOptions::default());
        assert!(!host.redactions.is_empty());
        host
    };
    for hosts in [2, 4] {
        // The odd host is the last of four.
        let of = |i: usize| if hosts == 4 { i } else { i + 2 };
        let fleet_of = (0..hosts).map(|i| redacted(secret_host(of(i), &secret(i))));
        let view = aggregate_view(fleet(fleet_of.collect())).await;
        assert!(
            !view.to_string().contains("Kx9pw"),
            "a secret is on the wire"
        );
        let zoned = |zone: &str| if hosts == 4 { zone } else { "none" }.to_owned();
        for (row, (zone, note)) in zones_and_notes(&view) {
            let expected = if row.contains("differs") {
                (zoned("Divergent"), "none")
            } else if row.contains("plain") {
                (zoned("Consensus"), "none")
            } else {
                (zoned("Consensus"), "redacted_values_may_differ")
            };
            assert_eq!((zone, note.as_str()), expected, "{hosts} hosts, {row}");
        }
    }

    // The values kept, one on every host: compared, and the same.
    let kept = (0..4).map(|i| secret_host(i, &secret(0))).collect();
    let view = aggregate_view(fleet(kept)).await;
    for (row, (zone, note)) in zones_and_notes(&view) {
        let differs = row.contains("differs");
        assert_eq!(
            zone,
            if differs { "Divergent" } else { "Consensus" },
            "{row}"
        );
        assert_eq!(note, "none", "{row}");
    }
    // The values kept, one on each host: compared, and different.
    let kept = (0..4).map(|i| secret_host(i, &secret(i))).collect();
    let rows = zones_and_notes(&aggregate_view(fleet(kept)).await);
    let here = |row: &str| (rows[row].0.as_str(), rows[row].1.as_str());
    for row in [
        "Config /etc/same.conf",
        "CronJob var/spool/cron/same",
        "Compose opt/same/compose.yml",
    ] {
        assert_eq!(here(row), ("Divergent", "none"), "{row}");
    }
    assert_eq!(here("Config /etc/plain.conf"), ("Consensus", "none"));
}

/// A row one host has compares nothing, so it carries no note.
#[tokio::test]
async fn a_row_on_one_host_has_no_note() {
    let mut hosts: Vec<_> = (0..4).map(grouping_host).collect();
    for h in &mut hosts[1..] {
        h.non_rpm_software = None;
    }
    let view = aggregate_view(fleet(hosts)).await;
    let tool = json!({"by": "path", "ecosystem": "other", "path": "/opt/bin/tool"});
    let tool = row(&view, "non_rpm_software", "NonRpm", tool);
    assert_eq!(tool["triage"]["zone"], "Divergent", "{tool}");
    assert!(tool["comparison_note"].is_null(), "{tool}");
}

/// A version the operator writes says nothing of the hosts, so an edit,
/// any later choice of version, an undo and a redo leave the row in the
/// group the scans put it in, with the hosts the scans found it on.
#[tokio::test]
async fn an_operators_version_never_moves_a_row() {
    const WRITTEN: &str = "written = by hand\n";
    let written = inspectah_core::types::hash::ContentHash::from_content(WRITTEN.as_bytes());
    let written = written.as_str();
    let app = served(fleet((0..4).map(grouping_host).collect()));
    let cases = [
        ("config", "Config", "/etc/same.conf", "Consensus"),
        ("config", "Config", "/etc/differs.conf", "Divergent"),
        ("config", "Config", "/etc/half.conf", "NearConsensus"),
        (
            "units",
            "DropIn",
            "/etc/systemd/system/same.service.d/10.conf",
            "Consensus",
        ),
        (
            "units",
            "DropIn",
            "/etc/systemd/system/differs.service.d/10.conf",
            "Divergent",
        ),
        (
            "containers",
            "Quadlet",
            "/etc/containers/systemd/same.container",
            "Consensus",
        ),
        (
            "containers",
            "Quadlet",
            "/etc/containers/systemd/differs.container",
            "Divergent",
        ),
    ];
    let mut wrong = Vec::new();
    for (id, kind, path, expected) in cases {
        let item = json!({"kind": kind, "key": {"path": path}});
        let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        let hosts = row(&view, id, kind, json!({"path": path}))["prevalence"]["count"].clone();

        let edit = json!({"item_id": item, "content": WRITTEN});
        let (status, answer) = op(&app, "EditVariant", edit).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        let edited = row(&view, id, kind, json!({"path": path}));
        assert_eq!(edited["variants"]["selected"], written);
        let of_a_host = edited["variants"]["options"]
            .as_array()
            .expect("options")
            .iter()
            .find(|o| o["host_count"] != 0)
            .expect("a host's version")["hash"]
            .clone();
        let choices = [
            ("a host's version", of_a_host),
            ("the edit again", json!(written)),
        ];

        let mut check = |step: &str, view: &Value| {
            let row = row(view, id, kind, json!({"path": path}));
            let zone = row["triage"]["zone"].as_str();
            if zone != Some(expected) || row["prevalence"]["count"] != hosts {
                let count = &row["prevalence"]["count"];
                wrong.push(format!("{path}, {step}: {zone:?} on {count} hosts"));
            }
        };
        check("edit", &view);
        for (step, hash) in &choices {
            let choice = json!({"item_id": item, "target": hash});
            let (status, answer) = op(&app, "SelectVariant", choice).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
            check(step, &view);
        }
        for _ in 0..=choices.len() {
            let (status, answer) = send(&app, "POST", "/api/undo", json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
            check("undo", &view);
        }
        for step in [
            "redo the edit",
            "redo a host's version",
            "redo the edit again",
        ] {
            let (status, answer) = send(&app, "POST", "/api/redo", json!({})).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
            check(step, &view);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The first group lists the rows that offer a version to choose, then
/// the rest, each part in the section's own order.
#[tokio::test]
async fn rows_with_a_version_to_choose_come_first_in_the_first_group() {
    let view = aggregate_view(fleet((0..4).map(grouping_host).collect())).await;
    let first = |id: &str| -> Vec<&str> {
        section(&view, id)["zones"]["divergent"]["items"]
            .as_array()
            .expect("the first group")
            .iter()
            .map(|r| r["item_id"]["kind"].as_str().expect("a kind"))
            .collect()
    };
    assert_eq!(first("units"), ["DropIn", "DefaultTarget", "Unit"]);
    assert_eq!(first("containers"), ["Quadlet", "Compose", "Flatpak"]);
    let config: Vec<&Value> = section(&view, "config")["zones"]["divergent"]["items"]
        .as_array()
        .expect("the first group")
        .iter()
        .map(|r| &r["variants"])
        .collect();
    let picker_count = config.iter().filter(|v| !v.is_null()).count();
    assert!(
        picker_count > 0 && picker_count < config.len(),
        "{config:?}"
    );
    assert!(
        config[..picker_count].iter().all(|v| !v.is_null()),
        "{config:?}"
    );
}

/// Under three hosts there are no groups, and no row names one.
#[tokio::test]
async fn two_hosts_have_no_groups() {
    let view = aggregate_view(fleet((2..4).map(grouping_host).collect())).await;
    for section in view["sections"].as_array().expect("sections") {
        assert!(section["zones"].is_null(), "{section}");
        for row in rows(section) {
            assert!(row["triage"].get("zone").is_none(), "{row}");
        }
    }
}

/// The section whose "Exclude all" excludes an item of each kind, or
/// `None` for a kind no section's action reaches. A new kind does not
/// compile until it is given an answer here, and one with a section must
/// be in [`exclude_all_reaches_every_kind_with_a_switch`]'s fleet.
fn exclude_all_section(item: &inspectah_refine::types::ItemId) -> Option<&'static str> {
    use inspectah_refine::types::ItemId;
    match item {
        ItemId::Package { .. } => Some("packages"),
        ItemId::Config { .. } => Some("config"),
        ItemId::TunedSelection | ItemId::KernelArgument { .. } => Some("system_tuning"),
        ItemId::SelinuxPort { .. } | ItemId::FcontextRule { .. } => Some("selinux"),
        ItemId::Unit { .. } | ItemId::DropIn { .. } | ItemId::DefaultTarget => Some("units"),
        ItemId::CronJob { .. } => Some("scheduled_tasks"),
        ItemId::Quadlet { .. } | ItemId::Compose { .. } | ItemId::Flatpak { .. } => {
            Some("containers")
        }
        ItemId::NonRpm(_) => Some("non_rpm_software"),
        ItemId::LanguageEnv { .. } => Some("language_packages"),
        ItemId::UnmanagedFile { .. } => Some("unmanaged_files"),
        // A repo's switch is not a row of the package list, and its files
        // follow it. A group's members are rows of their own.
        ItemId::Repo { .. } | ItemId::RepoFile { .. } | ItemId::Group { .. } => None,
        // No page shows a switch for these.
        ItemId::ModuleStream { .. }
        | ItemId::VersionLock { .. }
        | ItemId::LanguagePackage { .. }
        | ItemId::NMConnection { .. }
        | ItemId::FirewallZone { .. }
        | ItemId::AtJob { .. }
        | ItemId::Fstab { .. } => None,
    }
}

/// The kinds that [`exclude_all_section`] gives a section.
const EXCLUDE_ALL_KINDS: [&str; 16] = [
    "Compose",
    "Config",
    "CronJob",
    "DefaultTarget",
    "DropIn",
    "FcontextRule",
    "Flatpak",
    "KernelArgument",
    "LanguageEnv",
    "NonRpm",
    "Package",
    "Quadlet",
    "SelinuxPort",
    "TunedSelection",
    "Unit",
    "UnmanagedFile",
];

/// The sections "Exclude all" can hold a row of.
const EXCLUDE_ALL_SECTIONS: [&str; 9] = [
    "packages",
    "config",
    "system_tuning",
    "selinux",
    "units",
    "scheduled_tasks",
    "containers",
    "language_packages",
    "unmanaged_files",
];

/// The grouping fleet with a locked file on every host, each with its own
/// content.
fn exclude_all_fleet() -> InspectionSnapshot {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::machine_state::CarriableMember;
    use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem};
    use inspectah_core::util::{METHOD_PIP_DIST_INFO, METHOD_PYTHON_VENV};
    fleet(
        (0..4)
            .map(|i| {
                let mut h = grouping_host(i);
                h.config
                    .as_mut()
                    .expect("config")
                    .files
                    .push(ConfigFileEntry {
                        path: LOCKED_FILE.into(),
                        kind: ConfigFileKind::Unowned,
                        content: format!("{}\n", GROUPING_HOSTS[i]),
                        disposition: Disposition::decided(
                            false,
                            Some(DefaultReason::MachineState {
                                member: CarriableMember::Hostname,
                            }),
                        ),
                        ..Default::default()
                    });
                // Language environments as a scan records them, one with
                // another version on the last host.
                let env = |method: &str, name: &str, version: &str| NonRpmItem {
                    path: format!("/opt/{name}"),
                    name: name.into(),
                    method: method.into(),
                    packages: vec![LanguagePackage {
                        name: "flask".into(),
                        version: version.into(),
                        pinned: true,
                    }],
                    disposition: Disposition::included(),
                    ..Default::default()
                };
                let software = h.non_rpm_software.as_mut().expect("software");
                software.items.retain(|item| item.method != "python venv");
                software.items.extend([
                    env(METHOD_PIP_DIST_INFO, "pip", if i == 3 { "2" } else { "1" }),
                    env(METHOD_PYTHON_VENV, "venv", "1"),
                ]);
                h
            })
            .collect(),
    )
}

const LOCKED_FILE: &str = "/etc/hostname";

/// The ids of the rows of section `id` that show a switch, as text, sorted:
/// every decided one the view sends, the file-context rules included.
fn switches(view: &Value, id: &str) -> Vec<String> {
    let lists: Vec<&Value> = match id {
        "selinux" => view["fcontext_rules"].as_array().unwrap().iter().collect(),
        "config" => view["machine_state"].as_array().unwrap().iter().collect(),
        _ => Vec::new(),
    };
    let mut ids: Vec<String> = rows(section(view, id))
        .into_iter()
        .chain(lists)
        .filter(|r| r["disposition"]["kind"] == "decided")
        .map(|r| r["item_id"].to_string())
        .collect();
    ids.sort();
    ids
}

/// `items`, sorted, with each item that is not from an RPM by its path: a
/// language environment has a row under Non-RPM Software too, with an id of
/// that section's.
fn by_row(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut keys: Vec<String> = items
        .into_iter()
        .map(|item| {
            let id: Value = serde_json::from_str(&item).unwrap();
            match id["kind"].as_str() {
                Some("NonRpm" | "LanguageEnv") => id["key"]["path"].to_string(),
                _ => item,
            }
        })
        .collect();
    keys.sort();
    keys
}

/// The part of `view` that the operator's decisions make, without what a
/// step changes on its own.
fn decided_part(mut view: Value) -> Value {
    for step in ["generation", "can_undo", "can_redo", "autosave"] {
        view.as_object_mut().unwrap().remove(step);
    }
    view
}

/// "Exclude all" on each fleet section records one exclusion for each item
/// that shows a switch there, whatever number of versions it has, and none
/// for a locked row or one another section decides. The view counts the
/// same items, the result is the one that switching each row off gives,
/// and one undo puts all of it back.
#[tokio::test]
async fn exclude_all_covers_every_switch_of_a_fleet_section_once() {
    let snapshot = exclude_all_fleet();
    for id in EXCLUDE_ALL_SECTIONS.into_iter().chain(["non_rpm_software"]) {
        let app = served(snapshot.clone());
        let (_, before) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        let expected = switches(&before, id);
        assert!(!expected.is_empty(), "{id} has a switch");

        let slug = if id == "packages" {
            "packages-group"
        } else {
            id
        };
        assert_eq!(
            before["batch_exclude_targets"][slug],
            expected.len(),
            "{id}: the count"
        );
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/batch-toggle/{slug}"),
            json!({"include": false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{id}: {body}");
        let (_, ops) = send(&app, "GET", "/api/ops", Value::Null).await;
        let swept = by_row(
            ops.as_array()
                .unwrap()
                .iter()
                .map(|o| o["target"]["item_id"].to_string()),
        );
        assert_eq!(
            swept,
            by_row(expected.clone()),
            "{id}: one exclusion per item"
        );
        assert!(!swept.iter().any(|i| i.contains(LOCKED_FILE)));

        let (_, after) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        assert_eq!(after["stats"][id]["included"], 0, "{id}");
        let by_hand = served(snapshot.clone());
        for item in &expected {
            let item: Value = serde_json::from_str(item).unwrap();
            let (status, body) = op(
                &by_hand,
                "SetInclude",
                json!({"item_id": item, "include": false}),
            )
            .await;
            // A row an earlier exclusion already turned off, such as a
            // drop-in with its unit, has nothing left to change.
            assert!(
                status == StatusCode::OK
                    || body["error"]
                        .as_str()
                        .is_some_and(|e| e.starts_with("nothing to change:")),
                "{id} {item}: {body}"
            );
        }
        let (_, by_hand) = send(&by_hand, "GET", "/api/aggregate/view", Value::Null).await;
        assert_eq!(
            decided_part(after),
            decided_part(by_hand),
            "{id}: the same as each row by hand"
        );

        let (status, _) = send(&app, "POST", "/api/undo", json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, undone) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        assert_eq!(undone["can_undo"], false, "{id}: one step");
        assert_eq!(decided_part(undone), decided_part(before), "{id}: undone");
    }
}

/// The packages that the first `dnf install` of `containerfile` names.
pub(crate) fn installs(containerfile: &str) -> Vec<&str> {
    containerfile
        .lines()
        .skip_while(|line| !line.starts_with("RUN dnf install"))
        .skip(1)
        .map_while(|line| line.strip_suffix(" \\"))
        .map(str::trim)
        .take_while(|line| !line.starts_with("&&"))
        .collect()
}

/// "Exclude all" on Packages records nothing for a dependency, which is no
/// row. The image then installs neither the package nor its dependency, as
/// when each row is excluded by hand, and a package included again brings
/// its dependency back. What the package needs and the host also installed
/// on its own is a row, one for each architecture, and stays excluded.
#[tokio::test]
async fn exclude_all_on_packages_leaves_dependencies_to_dnf() {
    use inspectah_core::types::units::{CarriedUnit, PresetDefault, UnitState, UnitStateChange};
    // The SELinux settings install it, whatever the operator excludes.
    const TOOL: &str = "policycoreutils-python-utils";
    // Written while the image has `web-libs`, which no install line names.
    const DEPENDENCY_LINE: &str = "RUN systemctl disable -- web-libs.service";
    let id = |name: &str| format!("{name}.x86_64");
    let host = |i: usize| {
        let mut h = grouping_host(i);
        let name = unit_name("web-libs.service");
        let subject = UnitSubject::new(
            name.clone(),
            UnitFragment::Vendor {
                file: name,
                owning_package: Some("web-libs".into()),
            },
        )
        .expect("a subject");
        let unit = CarriedUnit::try_from(subject).expect("a carried unit");
        let change = UnitStateChange::new(unit, UnitState::Disabled, Some(PresetDefault::Enable));
        let units = h.units.as_mut().expect("units");
        units.state_changes.push(change.expect("a change"));
        let shared_i686 = PackageEntry {
            arch: "i686".into(),
            ..added("shared")
        };
        let closures = [
            (id("web"), vec![id("web-libs"), id("shared")]),
            (id("web-libs"), Vec::new()),
            (id("shared"), Vec::new()),
            ("shared.i686".into(), Vec::new()),
        ];
        h.rpm = Some(RpmSection {
            packages_added: vec![
                added("web"),
                added("web-libs"),
                added("shared"),
                shared_i686,
            ],
            leaf_packages: Some(vec![id("web"), id("shared"), "shared.i686".into()]),
            auto_packages: Some(vec![id("web-libs")]),
            leaf_dep_tree: json!({id("web"): [id("web-libs")]}),
            dep_closures: Some(closures.into_iter().collect()),
            dep_alternatives: Some(Default::default()),
            unresolved_requirements: Some(Vec::new()),
            ..Default::default()
        });
        crate::scanned(h)
    };
    let rows = [("web", "x86_64"), ("shared", "x86_64"), ("shared", "i686")];
    for (view, snapshot) in [
        ("/api/view", host(0)),
        ("/api/aggregate/view", fleet((0..4).map(host).collect())),
    ] {
        let set = async |app: &axum::Router, (name, arch): (&str, &str), include: bool| {
            let item = json!({"kind": "Package", "key": {"name": name, "arch": arch}});
            let target = json!({"item_id": item, "include": include});
            let (status, body) = op(app, "SetInclude", target).await;
            assert_eq!(status, StatusCode::OK, "{view} {name}.{arch}: {body}");
        };
        let packages = async |app: &axum::Router| {
            let (_, body) = send(app, "GET", view, Value::Null).await;
            [
                "packages",
                "sections",
                "not_carried_packages",
                "containerfile_preview",
            ]
            .map(|field| body[field].clone())
        };
        // What the image installs, and whether the dependency is in it.
        let image = async |app: &axum::Router| {
            let [_, _, not_carried, containerfile] = packages(app).await;
            let containerfile = containerfile.as_str().expect("a preview").to_owned();
            let left_out: Vec<String> = not_carried
                .as_array()
                .expect("the packages not carried")
                .iter()
                .map(|row| row["display_name"].as_str().expect("a name").to_owned())
                .collect();
            let has_dependency = containerfile.lines().any(|line| line == DEPENDENCY_LINE);
            assert_eq!(
                left_out,
                if has_dependency {
                    vec![]
                } else {
                    vec!["web-libs"]
                },
                "{view}: the dependency is in the image or listed as not carried"
            );
            let installed = installs(&containerfile).join(" ");
            (installed, has_dependency)
        };

        let batch = served(snapshot.clone());
        let by_hand = served(snapshot);
        let (_, body) = send(&batch, "GET", view, Value::Null).await;
        assert_eq!(
            body["batch_exclude_targets"]["packages"],
            rows.len(),
            "{view}: the count"
        );
        let all = format!("{TOOL} shared.i686 shared.x86_64 web");
        assert_eq!(image(&batch).await, (all, true), "{view}: at first");

        let path = "/api/batch-toggle/packages";
        let (status, body) = send(&batch, "POST", path, json!({"include": false})).await;
        assert_eq!(status, StatusCode::OK, "{view}: {body}");
        for row in rows {
            set(&by_hand, row, false).await;
        }
        assert_eq!(image(&batch).await, (TOOL.into(), false), "{view}: swept");
        assert_eq!(packages(&batch).await, packages(&by_hand).await, "{view}");

        set(&batch, rows[0], true).await;
        set(&by_hand, rows[0], true).await;
        let web = format!("{TOOL} web");
        assert_eq!(image(&batch).await, (web, true), "{view}: web again");
        assert_eq!(packages(&batch).await, packages(&by_hand).await, "{view}");
    }
}

/// One undo of "Exclude all" brings back a version the operator chose and
/// one they edited, not the versions the merge selected.
#[tokio::test]
async fn one_undo_of_exclude_all_restores_a_chosen_and_an_edited_version() {
    const CHOSEN: &str = "/etc/differs.conf";
    const EDITED: &str = "/etc/half.conf";
    const TEXT: &str = "written = by hand\n";
    let app = served(exclude_all_fleet());
    let view = async || {
        send(&app, "GET", "/api/aggregate/view", Value::Null)
            .await
            .1
    };
    let selected = |view: &Value, path: &str| {
        let row = row(view, "config", "Config", json!({"path": path}));
        (
            row["variants"]["selected"].clone(),
            row["disposition"]["include"].clone(),
        )
    };
    let id = |path: &str| json!({"kind": "Config", "key": {"path": path}});

    let opened = view().await;
    let merged = row(&opened, "config", "Config", json!({"path": CHOSEN}))["variants"].clone();
    let other = merged["options"]
        .as_array()
        .expect("options")
        .iter()
        .map(|option| option["hash"].clone())
        .find(|hash| *hash != merged["selected"])
        .expect("another host's version");
    let choice = json!({"item_id": id(CHOSEN), "target": other});
    let (status, body) = op(&app, "SelectVariant", choice).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let edit = json!({"item_id": id(EDITED), "content": TEXT});
    let (status, body) = op(&app, "EditVariant", edit).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let written = inspectah_core::types::hash::ContentHash::from_content(TEXT.as_bytes());
    let written = json!(written.as_str());

    let before = view().await;
    let included = selected(&before, EDITED).1;
    assert_eq!(selected(&before, CHOSEN), (other.clone(), json!(true)));
    assert_eq!(selected(&before, EDITED).0, written);

    let path = "/api/batch-toggle/config";
    let (status, body) = send(&app, "POST", path, json!({"include": false})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let swept = view().await;
    assert_eq!(selected(&swept, CHOSEN), (other.clone(), json!(false)));
    assert_eq!(selected(&swept, EDITED), (written.clone(), json!(false)));

    let (status, body) = send(&app, "POST", "/api/undo", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let undone = view().await;
    assert_eq!(selected(&undone, CHOSEN), (other, json!(true)));
    assert_eq!(selected(&undone, EDITED), (written, included));
    assert_eq!(decided_part(undone), decided_part(before));
}

/// Every kind whose row has a switch is excluded by its own section's
/// "Exclude all".
#[tokio::test]
async fn exclude_all_reaches_every_kind_with_a_switch() {
    let snapshot = exclude_all_fleet();
    let mut kinds = std::collections::BTreeSet::new();
    for slug in EXCLUDE_ALL_SECTIONS.into_iter().chain(["software"]) {
        let app = served(snapshot.clone());
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/batch-toggle/{slug}"),
            json!({"include": false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{slug}: {body}");
        let (_, ops) = send(&app, "GET", "/api/ops", Value::Null).await;
        for swept in ops.as_array().unwrap() {
            let id = &swept["target"]["item_id"];
            let item = serde_json::from_value(id.clone()).expect("an item id");
            let section = exclude_all_section(&item).unwrap_or_else(|| panic!("{slug}: {id}"));
            assert!(slug == section || slug == "software", "{slug}: {id}");
            kinds.insert(id["kind"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), EXCLUDE_ALL_KINDS);
}

/// A language environment as a scan writes it for `method`, with one
/// package at `version`, or none when `version` is empty.
fn scanned_env(method: &str, version: &str) -> inspectah_core::types::nonrpm::NonRpmItem {
    use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem};
    use inspectah_core::util::*;
    let (confidence, manifests): (_, &[&str]) = match method {
        METHOD_PYTHON_VENV => ("high", &["requirements.txt"]),
        METHOD_NPM_LOCKFILE => ("high", &["package.json", "package-lock.json"]),
        METHOD_GEM_LOCKFILE => ("high", &["Gemfile", "Gemfile.lock"]),
        METHOD_NPM_GLOBAL => ("high", &[]),
        METHOD_NPM_MANIFEST => ("low", &["package.json"]),
        METHOD_PIP_DIST_INFO | METHOD_GEM_SYSTEM => ("medium", &[]),
        other => panic!("no scan writes {other}"),
    };
    let disposition = Disposition::decided(
        confidence == "high",
        (confidence != "high")
            .then_some(inspectah_core::defaults::reasons::DefaultReason::LowConfidence),
    );
    NonRpmItem {
        path: scanned_path(method),
        name: "app".into(),
        method: method.into(),
        confidence: confidence.into(),
        disposition,
        packages: (!version.is_empty())
            .then(|| LanguagePackage {
                name: "example".into(),
                version: version.into(),
                pinned: false,
            })
            .into_iter()
            .collect(),
        manifest_files: manifests
            .iter()
            .map(|name| (name.to_string(), format!("example {version}\n")))
            .collect(),
        ..Default::default()
    }
}

/// Where [`scanned_env`] puts the environment of `method`.
fn scanned_path(method: &str) -> String {
    format!("opt/{}", method.replace(' ', "-"))
}

/// A host with every kind of language environment a scan records, each
/// holding its package at `version`.
fn language_host(name: &str, version: &str) -> InspectionSnapshot {
    let mut h = host(name);
    h.non_rpm_software = Some(inspectah_core::types::nonrpm::NonRpmSoftwareSection {
        items: LANGUAGE_METHODS
            .iter()
            .map(|(method, _)| scanned_env(method, version))
            .collect(),
        ..Default::default()
    });
    h
}

/// Every method a scan writes for a language environment, with its
/// ecosystem.
const LANGUAGE_METHODS: [(&str, &str); 7] = [
    ("python venv", "pip"),
    ("pip dist-info", "pip"),
    ("npm lockfile", "npm"),
    ("npm manifest", "npm"),
    ("npm global", "npm"),
    ("gem lockfile", "gem"),
    ("gem system", "gem"),
];

/// The two rows of a language environment in a fleet: its own under
/// Language Packages and the one under Non-RPM Software.
fn language_row_ids(method: &str, ecosystem: &str) -> [(&'static str, &'static str, Value); 2] {
    let path = scanned_path(method);
    [
        (
            "language_packages",
            "LanguageEnv",
            json!({"ecosystem": ecosystem, "path": path}),
        ),
        (
            "non_rpm_software",
            "NonRpm",
            json!({"by": "path", "ecosystem": ecosystem, "path": path}),
        ),
    ]
}

/// The versions of the environment at `path` that `state`'s session
/// includes.
fn included_versions(state: &AppState, path: &str) -> Vec<String> {
    state
        .session
        .lock()
        .unwrap()
        .snapshot_projected()
        .non_rpm_software
        .iter()
        .flat_map(|n| &n.items)
        .filter(|i| i.path == path && i.disposition.is_included())
        .map(|i| i.packages.first().map_or("", |p| &p.version).to_owned())
        .collect()
}

/// In a fleet, the environment every method records is one row under
/// Language Packages and one under Non-RPM Software. When hosts differ it
/// offers each host's version, the chosen one is the only one included,
/// and it is the one the export holds. Either row's switch excludes and
/// includes that one version.
#[tokio::test]
async fn every_language_method_is_a_row_with_its_versions_in_a_fleet() {
    let snapshot = fleet(vec![
        language_host("host-a", "1.0"),
        language_host("host-b", "1.0"),
        language_host("host-c", "2.0"),
    ]);
    for (method, ecosystem) in LANGUAGE_METHODS {
        let path = scanned_path(method);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(RefineSession::new(snapshot.clone()))),
        });
        let app = inspectah_web::router(state.clone(), "http://localhost:8642");
        let view = async || {
            send(&app, "GET", "/api/aggregate/view", Value::Null)
                .await
                .1
        };

        let opened = view().await;
        let ids = language_row_ids(method, ecosystem);
        for (section, kind, key) in &ids {
            let row = row(&opened, section, kind, key.clone());
            assert_eq!(row["triage"]["zone"], "Divergent", "{method} {section}");
        }
        let (section, kind, key) = &ids[0];
        let env = row(&opened, section, kind, key.clone());
        assert_eq!(env["section_metadata"]["ecosystem"], ecosystem, "{method}");
        let lists = env["variant_payload"]["variant_packages"]
            .as_array()
            .unwrap_or_else(|| panic!("{method} has versions: {env}"));
        assert_eq!(lists.len(), 2, "{method}");
        let other = lists
            .iter()
            .find(|l| l["packages"][0]["detected_version"] == "2.0")
            .unwrap_or_else(|| panic!("{method}: {lists:?}"));

        let choice = json!({
            "item_id": {"kind": kind, "key": key},
            "target": other["content_hash"],
        });
        let (status, body) = op(&app, "SelectVariant", choice).await;
        assert_eq!(status, StatusCode::OK, "{method}: {body}");

        // Whichever row is switched, one version is in or none is.
        for (_, kind, key) in &ids {
            for include in [false, true] {
                let target = json!({
                    "item_id": {"kind": kind, "key": key},
                    "include": include,
                });
                let (status, body) = op(&app, "SetInclude", target).await;
                assert!(
                    status == StatusCode::OK
                        || body["error"]
                            .as_str()
                            .is_some_and(|e| e.starts_with("nothing to change:")),
                    "{method} {kind} {include}: {body}"
                );
                let expected: &[&str] = if include { &["2.0"] } else { &[] };
                assert_eq!(
                    included_versions(&state, &path),
                    expected,
                    "{method} {kind} {include}"
                );
            }
        }

        let files = exported(&state);
        let containerfile = &files["Containerfile"];
        let active = |line: &&str| !line.starts_with('#') && line.contains(path.as_str());
        match method {
            // Below high confidence the block is comments for the operator.
            "pip dist-info" => {
                assert!(containerfile.contains("example==2.0"), "{containerfile}");
            }
            "gem system" => {
                assert!(containerfile.contains("example:2.0"), "{containerfile}");
            }
            "npm manifest" => {
                assert!(
                    containerfile.contains(&format!("# npm packages: /{path} (low confidence")),
                    "{containerfile}"
                );
            }
            // A scan pins no global package, so the line names no version.
            "npm global" => assert_eq!(
                containerfile
                    .lines()
                    .filter(|l| l.starts_with("RUN npm install -g") && l.contains("-- example &&"))
                    .count(),
                1,
                "{containerfile}"
            ),
            _ => {
                assert!(containerfile.lines().any(|l| active(&l)), "{containerfile}");
                let root = format!(
                    "language-packages/{ecosystem}/{}/",
                    inspectah_core::util::env_hash(&path)
                );
                let staged: Vec<&String> = files
                    .iter()
                    .filter(|(name, text)| name.starts_with(&root) && !text.is_empty())
                    .map(|(_, text)| text)
                    .collect();
                assert!(!staged.is_empty(), "{method}: {:?}", files.keys());
                assert!(staged.iter().all(|t| *t == "example 2.0\n"), "{staged:?}");
            }
        }
    }
}

/// A host whose environment holds no package is a version like any other:
/// its row offers it, and refine accepts the choice.
#[tokio::test]
async fn an_environment_with_no_packages_is_a_version_to_choose() {
    let app = served(fleet(vec![
        language_host("host-a", "1.0"),
        language_host("host-b", "1.0"),
        language_host("host-c", ""),
    ]));
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    for (method, ecosystem) in LANGUAGE_METHODS {
        let [(section, kind, key), _] = language_row_ids(method, ecosystem);
        let options = row(&view, section, kind, key.clone())["variants"]["options"].clone();
        let empty = options
            .as_array()
            .and_then(|options| options.iter().find(|o| o["hosts"] == json!(["host-c"])))
            .unwrap_or_else(|| panic!("{method}: {options}"));
        let choice = json!({"item_id": {"kind": kind, "key": key}, "target": empty["hash"]});
        let (status, body) = op(&app, "SelectVariant", choice).await;
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
    }
}

/// "Exclude all" on either section that lists the language environments
/// counts each once, excludes it once whatever its versions, and one undo
/// brings the chosen versions back.
#[tokio::test]
async fn exclude_all_takes_every_language_environment_once() {
    let snapshot = fleet(vec![
        language_host("host-a", "1.0"),
        language_host("host-b", "1.0"),
        language_host("host-c", "2.0"),
    ]);
    for section in ["language_packages", "non_rpm_software"] {
        let app = served(snapshot.clone());
        for (method, ecosystem) in LANGUAGE_METHODS {
            let [(_, kind, key), _] = language_row_ids(method, ecosystem);
            let id = json!({"kind": kind, "key": key});
            op(&app, "SetInclude", json!({"item_id": id, "include": true})).await;
        }
        let (_, before) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        assert_eq!(before["stats"][section]["included"], 7, "{section}");
        assert_eq!(before["batch_exclude_targets"][section], 7, "{section}");
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/batch-toggle/{section}"),
            json!({"include": false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{section}: {body}");
        let (_, after) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        assert_eq!(after["stats"][section]["included"], 0, "{section}");
        let (status, _) = send(&app, "POST", "/api/undo", json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, undone) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
        assert_eq!(decided_part(undone), decided_part(before), "{section}");
    }
}

/// Hosts that all have a package for another architecture than their base
/// image's name it with that architecture, in the preview and the export.
#[tokio::test]
async fn a_fleet_installs_another_architectures_package_as_that_build() {
    let host = |name: &str| {
        let mut h = host(name);
        h.baseline.packages = inspectah_core::test_support::base_packages(["bash"]);
        h.rpm = Some(RpmSection {
            packages_added: vec![
                added("web"),
                PackageEntry {
                    arch: "i686".into(),
                    ..added("shared")
                },
            ],
            ..Default::default()
        });
        h
    };
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(vec![
            host("host-a"),
            host("host-b"),
        ])))),
    });
    let app = inspectah_web::router(state.clone(), "http://localhost:8642");
    let (_, view) = send(&app, "GET", "/api/aggregate/view", Value::Null).await;
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert_eq!(installs(preview), ["shared.i686", "web"], "{preview}");
    let files = exported(&state);
    let containerfile = &files["Containerfile"];
    assert_eq!(installs(containerfile), ["shared.i686", "web"]);
}
