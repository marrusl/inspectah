//! The single-host and aggregate Playwright presets, recorded from the real router
//! (convergence spec § 9.4: "Where a fixture can be recorded from the real
//! handler on a small snapshot, it is").
//!
//! Each scenario's session is built from a small snapshot in
//! `e2e_presets.rs`, driven through the router with the requests the UI
//! sends, and each body compared with its file under `ui/e2e/fixtures/`.
//! A POST answer is written as the mock serves it, with its `_status`. A
//! backend change that alters a body fails here until the presets are
//! re-recorded:
//!
//! ```text
//! UPDATE_E2E_FIXTURES=1 cargo test -p inspectah-web --test integration e2e_fixtures_test::
//! ```

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::test_support::rpm::TestRpm;
use inspectah_core::types::Disposition;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinementOp, TimelineEntry, ViewDirective};
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api_test::{file_part, post_upload};
use crate::{e2e_presets, units_presets};

/// Set to write the presets instead of comparing against them.
const UPDATE_VAR: &str = "UPDATE_E2E_FIXTURES";
/// The Playwright fixtures, under this crate.
const FIXTURE_DIR: &str = "ui/e2e/fixtures";
/// The status a mocked POST answer is served with.
const STATUS_KEY: &str = "_status";

/// The router over `snap`, once `snap` is shown to be one a scan could
/// write: [`assert_loads`].
fn app(snap: InspectionSnapshot) -> axum::Router {
    assert_loads(&snap);
    router(RefineSession::new(snap))
}

/// The router over `session`.
fn router(session: RefineSession) -> axum::Router {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    });
    inspectah_web::router(state, "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host))
}

/// `snap` serializes and [`InspectionSnapshot::load`] accepts it, and its
/// target names the host's major release, a check the scan makes and the
/// load gate does not repeat. The session is built from `snap` directly,
/// so without this a preset `load` refuses would still be recorded.
fn assert_loads(snap: &InspectionSnapshot) {
    let json = snap.to_validated_json().expect("the preset writes");
    let loaded =
        InspectionSnapshot::load(&json).unwrap_or_else(|e| panic!("the preset loads: {e}"));
    let host = loaded
        .os_release
        .as_ref()
        .expect("load requires a host release");
    inspectah_core::baseline::check_target_ref(host, &loaded.target_image.image_ref)
        .unwrap_or_else(|e| panic!("the preset's target names its host's release: {e:?}"));
}

/// A `oneshot` request carries no `Host`, which the router refuses; a
/// real client always sends one.
async fn with_loopback_host(mut req: Request<Body>) -> Request<Body> {
    req.headers_mut()
        .entry(axum::http::header::HOST)
        .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
    req
}

async fn send(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let mut request = Request::builder().method(method).uri(path);
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&body).expect("the body serializes"))
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).expect("a request"))
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{path} returns JSON: {e}"))
}

async fn view(app: &axum::Router) -> Value {
    send(app, "GET", "/api/view", None).await
}

/// POST `entry` (an op or a directive) to `/api/op`.
async fn op(app: &axum::Router, entry: TimelineEntry) -> Value {
    let body = serde_json::to_value(entry).expect("the entry serializes");
    send(app, "POST", "/api/op", Some(body)).await
}

/// POST an empty JSON body to a history endpoint, as the client does.
async fn step(app: &axum::Router, path: &str) -> Value {
    send(app, "POST", path, Some(json!({}))).await
}

fn set_include(item_id: ItemId, include: bool) -> TimelineEntry {
    TimelineEntry::Op(RefinementOp::SetInclude {
        item_id,
        include,
        acknowledged: false,
    })
}

fn package(name: &str) -> ItemId {
    ItemId::Package {
        name: name.into(),
        arch: "x86_64".into(),
    }
}

fn repo(id: &str) -> ItemId {
    ItemId::Repo { path: id.into() }
}

/// Compare (or, with [`UPDATE_VAR`] set, write) `body` as the fixture
/// `name`; `status` makes it a mocked POST answer.
fn record(name: &str, mut body: Value, status: Option<u16>) {
    if let (Some(status), Some(object)) = (status, body.as_object_mut()) {
        object.insert(STATUS_KEY.to_string(), json!(status));
    }
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(FIXTURE_DIR)
        .join(name);
    let actual = serde_json::to_string_pretty(&body).expect("the body serializes") + "\n";
    if std::env::var_os(UPDATE_VAR).is_some() {
        std::fs::create_dir_all(file.parent().expect("a directory"))
            .expect("the fixture directory is created");
        std::fs::write(&file, &actual)
            .unwrap_or_else(|e| panic!("{} is written: {e}", file.display()));
        return;
    }
    let expected = std::fs::read_to_string(&file).unwrap_or_else(|e| {
        panic!(
            "fixture {} is missing ({e}); record it with {UPDATE_VAR}=1",
            file.display()
        )
    });
    assert!(
        expected == actual,
        "{} differs from what the router returns; re-record with {UPDATE_VAR}=1 and \
         review the diff\n--- returned ---\n{actual}",
        file.display()
    );
}

/// The single-host preset, and the exclude, undo and redo of `httpd`:
/// each answer and the view after it.
#[tokio::test]
async fn single_host_preset_and_its_package_exclude() {
    let app = app(e2e_presets::single_host());
    record("single-host/view.json", view(&app).await, None);

    let answer = op(&app, set_include(package("httpd"), false)).await;
    record("post-responses/op/success.json", answer, Some(200));
    record(
        "sequences/exclude-undo-redo/01-after-exclude.json",
        view(&app).await,
        None,
    );

    let answer = step(&app, "/api/undo").await;
    record("post-responses/undo/success.json", answer, Some(200));
    record(
        "sequences/exclude-undo-redo/02-after-undo.json",
        view(&app).await,
        None,
    );

    let answer = step(&app, "/api/redo").await;
    record("post-responses/redo/success.json", answer, Some(200));
    record(
        "sequences/exclude-undo-redo/03-after-redo.json",
        view(&app).await,
        None,
    );
}

/// The single-host preset after excluding the modified
/// `/etc/sysconfig/network`: the view the config toggle flow reads.
#[tokio::test]
async fn single_host_config_exclude() {
    let app = app(e2e_presets::single_host());
    op(
        &app,
        set_include(
            ItemId::Config {
                path: "/etc/sysconfig/network".into(),
            },
            false,
        ),
    )
    .await;
    record(
        "sequences/config-exclude/01-after-exclude.json",
        view(&app).await,
        None,
    );
}

/// The answer to setting `testuser`'s password choice to none.
#[tokio::test]
async fn single_host_user_password() {
    let app = app(e2e_presets::single_host());
    let answer = send(
        &app,
        "POST",
        "/api/user-password",
        Some(json!({"username": "testuser", "choice": "none"})),
    )
    .await;
    record(
        "post-responses/user-password/success.json",
        answer,
        Some(200),
    );
}

/// The single host after the users switch moves to the image.
#[tokio::test]
async fn single_host_local_user_delivery_image() {
    let app = app(e2e_presets::single_host());
    op(
        &app,
        TimelineEntry::Op(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        }),
    )
    .await;
    record(
        "sequences/local-user-delivery/01-after-image.json",
        view(&app).await,
        None,
    );
}

fn kernel_argument(name: &str) -> ItemId {
    ItemId::KernelArgument { name: name.into() }
}

fn kernel_argument_edit(name: &str, content: &str) -> TimelineEntry {
    TimelineEntry::Op(RefinementOp::EditVariant {
        item_id: kernel_argument(name),
        content: content.into(),
        based_on: None,
        acknowledged: false,
    })
}

/// The kernel arguments preset and the keyboard flow
/// `e2e/kernel-arguments.spec.ts` drives: `nosmt` excluded, `hugepages`
/// typed, `isolcpus`'s typed value discarded, then undone; and the
/// refusal of an edit that names another argument.
#[tokio::test]
async fn kernel_arguments_preset_and_its_ops() {
    let app = app(e2e_presets::kernel_arguments());
    let scanned = view(&app).await;
    record(
        "single-host/view-kernel-arguments.json",
        scanned.clone(),
        None,
    );

    op(&app, set_include(kernel_argument("nosmt"), false)).await;
    record(
        "sequences/kernel-arguments/01-after-exclude.json",
        view(&app).await,
        None,
    );

    let answer = op(
        &app,
        kernel_argument_edit("hugepages", "hugepages=8 hugepages=1500"),
    )
    .await;
    record(
        "post-responses/op/kernel-argument-edit.json",
        answer,
        Some(200),
    );
    record(
        "sequences/kernel-arguments/02-after-edit.json",
        view(&app).await,
        None,
    );

    let typed = scanned["kernel_arguments"]
        .as_array()
        .expect("kernel_arguments")
        .iter()
        .find(|row| row["name"] == "isolcpus")
        .expect("an isolcpus row")["selected"]["hash"]
        .as_str()
        .expect("a hash")
        .to_owned();
    op(
        &app,
        TimelineEntry::Op(RefinementOp::DiscardVariant {
            item_id: kernel_argument("isolcpus"),
            variant: inspectah_core::types::hash::ContentHash::new(typed).expect("a content hash"),
            acknowledged: false,
        }),
    )
    .await;
    record(
        "sequences/kernel-arguments/03-after-discard.json",
        view(&app).await,
        None,
    );

    step(&app, "/api/undo").await;
    record(
        "sequences/kernel-arguments/04-after-undo.json",
        view(&app).await,
        None,
    );

    let body = serde_json::to_value(kernel_argument_edit("hugepages", "nosmt"))
        .expect("the entry serializes");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/op")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).expect("a body")))
                .expect("a request"),
        )
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    record(
        "post-responses/op/kernel-argument-refused.json",
        serde_json::from_slice(&bytes).expect("a JSON refusal"),
        Some(422),
    );
}

/// The kernel arguments fleet and the keyboard flow
/// `e2e/kernel-arguments.spec.ts` drives on it: `nosmt` excluded, the
/// one-host `memmap` value selected, a value typed, the typed value
/// discarded, then undone; and the refusal of an edit that names another
/// argument.
#[tokio::test]
async fn kernel_arguments_fleet_and_its_ops() {
    const DIR: &str = "sequences/kernel-arguments-fleet";
    let app = app(fleet(e2e_presets::kernel_arguments_fleet_hosts()));
    let view = aggregate_view(&app).await;
    let memmap = |view: &Value| -> Value {
        aggregate_rows(view, "system_tuning")
            .into_iter()
            .find(|r| r["item_id"] == json!({"kind": "KernelArgument", "key": {"name": "memmap"}}))
            .expect("a memmap row")
            .clone()
    };
    let options = memmap(&view)["variants"]["options"].clone();
    assert_eq!(
        options[0]["value"],
        e2e_presets::KERNEL_ARGUMENTS_FLEET_MEMMAP,
        "{options}"
    );
    assert!(e2e_presets::KERNEL_ARGUMENTS_FLEET_MEMMAP.len() > 120);
    assert_eq!(options[0]["host_count"], 40, "{options}");
    assert_eq!(
        options[1]["value"],
        e2e_presets::KERNEL_ARGUMENTS_FLEET_MEMMAP_ODD,
        "{options}"
    );
    record("aggregate/kernel-arguments-aggregate-view.json", view, None);

    op(&app, set_include(kernel_argument("nosmt"), false)).await;
    record(
        &format!("{DIR}/01-after-exclude.json"),
        aggregate_view(&app).await,
        None,
    );

    op(
        &app,
        select_variant(kernel_argument("memmap"), &options[1]["hash"]),
    )
    .await;
    record(
        &format!("{DIR}/02-after-select.json"),
        aggregate_view(&app).await,
        None,
    );

    op(
        &app,
        kernel_argument_edit("memmap", "memmap=64M!0x100000000 memmap=32M!0x700000000"),
    )
    .await;
    let edited = aggregate_view(&app).await;
    let typed = memmap(&edited)["variants"]["selected"].clone();
    record(&format!("{DIR}/03-after-edit.json"), edited, None);

    op(
        &app,
        TimelineEntry::Op(RefinementOp::DiscardVariant {
            item_id: kernel_argument("memmap"),
            variant: inspectah_core::types::hash::ContentHash::new(
                typed.as_str().expect("a hash").to_owned(),
            )
            .expect("a content hash"),
            acknowledged: false,
        }),
    )
    .await;
    record(
        &format!("{DIR}/04-after-discard.json"),
        aggregate_view(&app).await,
        None,
    );

    step(&app, "/api/undo").await;
    record(
        &format!("{DIR}/05-after-undo.json"),
        aggregate_view(&app).await,
        None,
    );

    let body = serde_json::to_value(kernel_argument_edit("memmap", "nosmt"))
        .expect("the entry serializes");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/op")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).expect("a body")))
                .expect("a request"),
        )
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    record(
        "post-responses/op/kernel-argument-fleet-refused.json",
        serde_json::from_slice(&bytes).expect("a JSON refusal"),
        Some(422),
    );
}

/// The kernel arguments fleet after the edit `e2e/kernel-arguments.spec.ts`
/// makes from the disclosure of `nosmt`, the value every host holds.
#[tokio::test]
async fn kernel_arguments_fleet_one_value_edit() {
    let app = app(fleet(e2e_presets::kernel_arguments_fleet_hosts()));
    op(&app, kernel_argument_edit("nosmt", "nosmt=force")).await;
    record(
        "sequences/kernel-arguments-fleet-one-value/01-after-edit.json",
        aggregate_view(&app).await,
        None,
    );
}

/// The groups preset, the group excluded and then its optional member,
/// and the group ungrouped.
#[tokio::test]
async fn groups_preset_and_its_ops() {
    let app = app(e2e_presets::with_groups());
    record("single-host/view-with-groups.json", view(&app).await, None);
    let group = ItemId::Group {
        name: "Web Server".into(),
    };
    op(&app, set_include(group, false)).await;
    record(
        "sequences/group-exclude/01-after-group-exclude.json",
        view(&app).await,
        None,
    );
    op(&app, set_include(package("custom-agent"), false)).await;
    record(
        "sequences/group-exclude/02-after-optional-exclude.json",
        view(&app).await,
        None,
    );

    let app = self::app(e2e_presets::with_groups());
    op(
        &app,
        TimelineEntry::View(ViewDirective::UngroupGroup {
            group_name: "Web Server".into(),
        }),
    )
    .await;
    record(
        "sequences/group-ungroup/01-after-ungroup.json",
        view(&app).await,
        None,
    );
}

/// The vendor repo kept while its two packages are excluded by hand; the
/// repo switch turns it off; undo; redo.
#[tokio::test]
async fn vendor_repo_kept_with_members_excluded() {
    const DIR: &str = "sequences/repo-disagree-single-host";
    let app = app(e2e_presets::vendor_repo());
    for name in ["vendor-agent", "vendor-tools"] {
        op(&app, set_include(package(name), false)).await;
    }
    record(
        &format!("{DIR}/00-enabled-all-excluded.json"),
        view(&app).await,
        None,
    );
    op(&app, set_include(repo("vendor"), false)).await;
    record(
        &format!("{DIR}/01-after-exclude.json"),
        view(&app).await,
        None,
    );
    step(&app, "/api/undo").await;
    record(&format!("{DIR}/02-after-undo.json"), view(&app).await, None);
    step(&app, "/api/redo").await;
    record(&format!("{DIR}/03-after-redo.json"), view(&app).await, None);
}

/// The vendor repo excluded in refine while its two packages were included
/// by hand; the repo switch keeps it again; undo; redo.
#[tokio::test]
async fn vendor_repo_excluded_with_members_included() {
    const DIR: &str = "sequences/repo-disagree-single-host";
    let app = app(e2e_presets::vendor_repo());
    op(&app, set_include(repo("vendor"), false)).await;
    for name in ["vendor-agent", "vendor-tools"] {
        op(&app, set_include(package(name), true)).await;
    }
    record(
        &format!("{DIR}/10-disabled-all-included.json"),
        view(&app).await,
        None,
    );
    op(&app, set_include(repo("vendor"), true)).await;
    record(
        &format!("{DIR}/11-after-include.json"),
        view(&app).await,
        None,
    );
    step(&app, "/api/undo").await;
    record(&format!("{DIR}/12-after-undo.json"), view(&app).await, None);
    step(&app, "/api/redo").await;
    record(&format!("{DIR}/13-after-redo.json"), view(&app).await, None);
}

/// Decision 56: the vendor repo excluded while its members held a mixed
/// selection (`vendor-agent` included, `vendor-tools` excluded by hand),
/// then included again, which restores that selection rather than
/// including every member; undo; redo.
#[tokio::test]
async fn vendor_repo_restores_a_mixed_selection() {
    const DIR: &str = "sequences/repo-restore-single-host";
    let app = app(e2e_presets::vendor_repo());
    op(&app, set_include(package("vendor-tools"), false)).await;
    op(&app, set_include(repo("vendor"), false)).await;
    record(
        &format!("{DIR}/00-excluded-mixed.json"),
        view(&app).await,
        None,
    );
    op(&app, set_include(repo("vendor"), true)).await;
    record(
        &format!("{DIR}/01-after-include.json"),
        view(&app).await,
        None,
    );
    step(&app, "/api/undo").await;
    record(&format!("{DIR}/02-after-undo.json"), view(&app).await, None);
    step(&app, "/api/redo").await;
    record(&format!("{DIR}/03-after-redo.json"), view(&app).await, None);
}

/// EPEL on a default scan, turned off and on again. It is on at load with
/// its dependencies left to dnf, and the two ops give back every package's
/// state and the same Containerfile.
#[tokio::test]
async fn epel_turned_off_and_on_restores_the_scan() {
    const DIR: &str = "sequences/repo-epel-single-host";
    let counts = |view: &Value| {
        let row = view["repo_groups"]
            .as_array()
            .expect("repo_groups")
            .iter()
            .find(|r| r["section_id"] == "epel")
            .expect("the epel row")
            .clone();
        [
            "kept",
            "listed_count",
            "listed_included",
            "dependency_count",
            "carriage_count",
            "carriage_included",
        ]
        .map(|key| row[key].clone())
    };
    let app = app(e2e_presets::epel_host());
    let scanned = view(&app).await;
    assert_eq!(
        json!(counts(&scanned)),
        json!([true, 3, 3, e2e_presets::EPEL_DEPENDENCIES.len(), 2, 2])
    );
    record(&format!("{DIR}/00-scanned.json"), scanned.clone(), None);

    op(&app, set_include(repo("epel"), false)).await;
    let off = view(&app).await;
    assert_eq!(
        json!(counts(&off)),
        json!([false, 3, 0, e2e_presets::EPEL_DEPENDENCIES.len(), 2, 0])
    );
    record(&format!("{DIR}/01-after-exclude.json"), off, None);

    op(&app, set_include(repo("epel"), true)).await;
    let on = view(&app).await;
    for key in ["packages", "repo_groups", "containerfile_preview"] {
        assert!(!scanned[key].is_null(), "{key}");
        assert_eq!(on[key], scanned[key], "{key}");
    }
    let containerfile = on["containerfile_preview"].as_str().expect("a preview");
    assert!(containerfile.contains("    certbot \\"), "{containerfile}");
    for name in e2e_presets::EPEL_DEPENDENCIES {
        assert!(
            !containerfile.contains(&format!("    {name} ")),
            "{name}: {containerfile}"
        );
    }
    record(&format!("{DIR}/02-after-include.json"), on, None);
}

/// The fleet merge stamps the wall clock into `merged_at`, which the
/// health body reports; the aggregate presets pin it so the recordings are
/// the same on every run.
const FIXED_MERGED_AT: &str = "2026-11-11T00:00:00+00:00";

/// A snapshot written and read back, as a tarball carries it.
fn written_and_read(snap: &InspectionSnapshot) -> InspectionSnapshot {
    let json = crate::own_base::with_own_base(snap.clone())
        .to_validated_json()
        .expect("the snapshot writes");
    InspectionSnapshot::load(&json).expect("the snapshot reads back")
}

/// `hosts` merged and decided as `inspectah aggregate` writes them.
pub(crate) fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let hosts = hosts.iter().map(written_and_read).collect();
    let (facts, _) =
        inspectah_pipeline::defaults::merge_fleet(hosts, None, None).expect("the hosts merge");
    let mut merged = inspectah_pipeline::defaults::decide_fleet(facts);
    merged
        .aggregate_meta
        .as_mut()
        .expect("a merge records aggregate meta")
        .merged_at = FIXED_MERGED_AT.into();
    written_and_read(&merged)
}

pub(crate) async fn aggregate_view(app: &axum::Router) -> Value {
    send(app, "GET", "/api/aggregate/view", None).await
}

/// Every row of `section` in the aggregate view, flat or by zone.
pub(crate) fn aggregate_rows<'a>(view: &'a Value, section: &str) -> Vec<&'a Value> {
    let s = view["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|s| s["id"] == section)
        .unwrap_or_else(|| panic!("no {section} section"));
    let zoned = ["consensus", "near_consensus", "divergent"]
        .into_iter()
        .flat_map(|z| s["zones"][z]["items"].as_array().into_iter().flatten());
    s["items"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(zoned)
        .collect()
}

/// The `aggregate-3` preset (health, sections and aggregate view of a
/// three-host fleet), the diff of its two chrony versions, and the
/// include, undo of `vim-enhanced`, which one host has.
#[tokio::test]
async fn aggregate_preset_and_its_package_include() {
    let app = app(fleet(e2e_presets::aggregate_hosts()));
    record(
        "aggregate/health.json",
        send(&app, "GET", "/api/health", None).await,
        None,
    );
    record(
        "aggregate/sections.json",
        send(&app, "GET", "/api/snapshot/sections", None).await,
        None,
    );
    let initial = aggregate_view(&app).await;
    record("aggregate/aggregate-view.json", initial.clone(), None);

    let chrony = aggregate_rows(&initial, "config")
        .into_iter()
        .find(|r| r["item_id"]["key"]["path"] == "/etc/chrony.conf")
        .expect("a chrony row");
    let selected = chrony["variants"]["selected"].clone();
    let other = chrony["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["hash"] != selected)
        .expect("a second version")["hash"]
        .clone();
    let diff = send(
        &app,
        "POST",
        "/api/aggregate/diff",
        Some(json!({"item_id": chrony["item_id"], "base": selected, "target": other})),
    )
    .await;
    record(
        "post-responses/aggregate-diff/success.json",
        diff,
        Some(200),
    );

    const DIR: &str = "sequences/aggregate-toggle-undo";
    op(&app, set_include(package("vim-enhanced"), true)).await;
    record(
        &format!("{DIR}/01-after-toggle.json"),
        aggregate_view(&app).await,
        None,
    );
    step(&app, "/api/undo").await;
    record(
        &format!("{DIR}/02-after-undo.json"),
        aggregate_view(&app).await,
        None,
    );
}

/// A three-host fleet's language environments and unmanaged files, as the
/// aggregate view sends their section metadata (spec § 9.4: the detail
/// pane's tests read the server's metadata, not a hand-built copy).
#[tokio::test]
async fn aggregate_software_preset() {
    let app = app(fleet(e2e_presets::software_hosts()));
    record(
        "aggregate/software-aggregate-view.json",
        aggregate_view(&app).await,
        None,
    );
}

/// A twenty-host fleet's rows whose host counts, level and shadow the
/// aggregate row and the fleet package list read (spec § 9.3 "On an
/// aggregate row"): `jq` on 20/20, included on 15, 3 by an edit; a
/// drop-in file the units section decides; `localtool`, from no repo, at
/// `warn`; `tmux`, whose hosts disagree on its repo; and a compose file
/// with two versions.
#[tokio::test]
async fn aggregate_fleet_rows_preset() {
    let app = app(fleet(e2e_presets::fleet_rows_hosts()));
    let view = aggregate_view(&app).await;
    let jq = aggregate_rows(&view, "packages")
        .into_iter()
        .find(|r| r["item_id"]["key"]["name"] == "jq")
        .expect("a jq row");
    assert_eq!(jq["prevalence"]["count"], 20, "{jq}");
    assert_eq!(jq["prevalence"]["total"], 20, "{jq}");
    assert_eq!(jq["prevalence"]["included_on"], 15, "{jq}");
    assert_eq!(jq["prevalence"]["edited_on"], 3, "{jq}");
    let localtool = aggregate_rows(&view, "packages")
        .into_iter()
        .find(|r| r["item_id"]["key"]["name"] == "localtool")
        .expect("a localtool row");
    assert_eq!(localtool["level"], "warn", "{localtool}");
    let tmux = aggregate_rows(&view, "packages")
        .into_iter()
        .find(|r| r["item_id"]["key"]["name"] == "tmux")
        .expect("a tmux row");
    assert!(tmux["repo_conflict"].is_array(), "{tmux}");
    let compose = aggregate_rows(&view, "containers")
        .into_iter()
        .find(|r| r["item_id"]["kind"] == "Compose")
        .expect("a compose row");
    assert_eq!(compose["variants"]["count"], 2, "{compose}");
    let drop_in = aggregate_rows(&view, "config")
        .into_iter()
        .find(|r| r["shadowed_by"] == "units")
        .expect("a drop-in row the units section decides");
    assert_eq!(drop_in["disposition"]["kind"], "informational", "{drop_in}");
    record(
        "aggregate/fleet-rows-aggregate-view.json",
        view.clone(),
        None,
    );
    let options = &compose["variants"]["options"];
    let diff = send(
        &app,
        "POST",
        "/api/aggregate/diff",
        Some(json!({
            "item_id": compose["item_id"],
            "base": options[0]["hash"],
            "target": options[1]["hash"],
        })),
    )
    .await;
    record(
        "post-responses/aggregate-diff/compose.json",
        diff,
        Some(200),
    );
}

/// A four-host fleet with a variant or a payload of every kind of spec
/// § 9.2's table on one host, `var-d`: the variant view's recording.
#[tokio::test]
async fn aggregate_variant_kinds_preset() {
    let app = app(fleet(e2e_presets::variant_kinds_hosts()));
    let view = aggregate_view(&app).await;

    // One row per unmanaged path, its entries the row's variants and
    // observations; the observation a path with no other offered entry
    // keeps is marked selected only when it is the winner.
    let unmanaged = aggregate_rows(&view, "unmanaged_files");
    assert_eq!(unmanaged.len(), 3, "one row per path: {unmanaged:?}");
    let bin = unmanaged
        .iter()
        .find(|r| r["item_id"]["key"]["path"] == "/opt/tool/bin")
        .expect("a /opt/tool/bin row");
    assert_eq!(bin["variants"]["count"], 2, "{bin}");
    assert_eq!(
        bin["variant_payload"]["unshipped"],
        json!([{"file_type": "symlink", "hosts": ["var-d.example.com"], "host_count": 1, "selected": false,
                "entry": {"kind": "link_to", "target": "/usr/local/bin/tool"}}])
    );

    // One row per language environment, the included version's.
    let envs = aggregate_rows(&view, "language_packages");
    assert_eq!(envs.len(), 1, "one row per environment: {envs:?}");
    assert_eq!(envs[0]["variants"]["count"], 2, "{}", envs[0]);

    // A path with no offered entry lists every entry, the winner kept.
    let current = unmanaged
        .iter()
        .find(|r| r["item_id"]["key"]["path"] == "/opt/tool/current")
        .expect("a /opt/tool/current row");
    assert!(current["variants"].is_null(), "{current}");
    let kept: Vec<bool> = current["variant_payload"]["unshipped"]
        .as_array()
        .expect("unshipped entries")
        .iter()
        .map(|e| e["selected"].as_bool().expect("selected"))
        .collect();
    assert_eq!(kept, [true, false], "{current}");
    // Each entry names what it holds, so the two links read apart.
    let targets: Vec<&Value> = current["variant_payload"]["unshipped"]
        .as_array()
        .expect("unshipped entries")
        .iter()
        .map(|e| &e["entry"]["target"])
        .collect();
    assert_eq!(
        targets,
        [
            &json!("/opt/tool/releases/1"),
            &json!("/opt/tool/releases/2")
        ]
    );

    // One Non-RPM row per merged item: the `venv` environment's two
    // versions are one row, and the two binaries named `tool`, at two
    // paths, are two, each with its own id (the merge's identity, not the
    // name).
    let nonrpm = aggregate_rows(&view, "non_rpm_software");
    let mut ids: Vec<&Value> = nonrpm.iter().map(|r| &r["item_id"]).collect();
    ids.sort_by_key(|id| id["key"]["path"].as_str().unwrap_or_default().to_owned());
    assert_eq!(
        ids,
        [
            &json!({"kind": "NonRpm", "key": {"by": "path", "ecosystem": "other", "path": "/opt/a/tool"}}),
            &json!({"kind": "NonRpm", "key": {"by": "path", "ecosystem": "pip", "path": "/opt/app/venv"}}),
            &json!({"kind": "NonRpm", "key": {"by": "path", "ecosystem": "other", "path": "/opt/b/tool"}}),
        ],
        "{nonrpm:?}"
    );
    assert_eq!(
        view["stats"]["non_rpm_software"]["total"], 3,
        "{}",
        view["stats"]
    );

    // The carriable machine-state file whose hosts differ offers its
    // versions, each with its hosts.
    let syspurpose = view["machine_state"]
        .as_array()
        .expect("machine-state rows")
        .iter()
        .find(|r| r["path"] == "/etc/rhsm/syspurpose/syspurpose.json")
        .expect("a syspurpose row");
    assert_eq!(
        syspurpose["disposition"]["reason"]["kind"], "machine_state_varies",
        "{syspurpose}"
    );
    let hosts: Vec<usize> = syspurpose["variants"]["options"]
        .as_array()
        .expect("versions")
        .iter()
        .map(|o| o["host_count"].as_u64().expect("a count") as usize)
        .collect();
    assert_eq!(hosts, [3, 1], "{syspurpose}");

    // A unit's state row carries the kept state and its hosts.
    let chronyd = aggregate_rows(&view, "units")
        .into_iter()
        .find(|r| r["item_id"]["kind"] == "Unit")
        .expect("a chronyd row");
    assert_eq!(
        chronyd["variant_payload"],
        json!({"kind": "unit_state", "state": "enabled",
               "kept_hosts": ["var-a.example.com", "var-b.example.com", "var-c.example.com"],
               "other_states": [{"state": "disabled", "hosts": ["var-d.example.com"]}]})
    );

    // A row with no picker whose hosts hold two payloads lists both.
    let port = aggregate_rows(&view, "selinux")
        .into_iter()
        .find(|r| r["item_id"]["key"]["protocol_port"] == "tcp:8080")
        .expect("a port label row");
    assert_eq!(
        port["variant_payload"],
        json!({"kind": "payloads",
               "kept_hosts": ["var-a.example.com", "var-b.example.com", "var-c.example.com"],
               "other_hosts": ["var-d.example.com"], "other_counts": [1]})
    );

    // Each repo file's two versions, which its picker selects and diffs.
    let repo_files = view["repo_files"].as_array().expect("repo files");
    let paths: Vec<&str> = repo_files
        .iter()
        .map(|f| f["item_id"]["key"]["path"].as_str().expect("a path"))
        .collect();
    assert_eq!(
        paths,
        [
            "/etc/yum.repos.d/archive.repo",
            "/etc/yum.repos.d/extra.repo",
            "/etc/yum.repos.d/redhat.repo",
            "/etc/yum.repos.d/vendor.repo"
        ]
    );
    // `redhat.repo`, the distro's default file, has no repo switch: no
    // group owns it, so the picker needs a place of its own.
    let owned: Vec<&Value> = view["repo_groups"]
        .as_array()
        .expect("repo groups")
        .iter()
        .flat_map(|g| g["owns"].as_array().expect("owns"))
        .collect();
    assert!(
        !owned.contains(&&json!("/etc/yum.repos.d/redhat.repo")),
        "{owned:?}"
    );
    let repo_file = &repo_files[3];
    assert_eq!(repo_file["variants"]["count"], 2, "{repo_file}");
    record(
        "aggregate/variant-kinds-aggregate-view.json",
        view.clone(),
        None,
    );

    let selected = repo_file["variants"]["selected"].clone();
    let other = repo_file["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["hash"] != selected)
        .expect("a second version")["hash"]
        .clone();
    let diff = send(
        &app,
        "POST",
        "/api/aggregate/diff",
        Some(json!({"item_id": repo_file["item_id"], "base": selected, "target": other})),
    )
    .await;
    record(
        "post-responses/aggregate-diff/repo-file.json",
        diff,
        Some(200),
    );
    let item_id: ItemId =
        serde_json::from_value(repo_file["item_id"].clone()).expect("a repo file id");
    op(&app, select_variant(item_id, &other)).await;
    let after = aggregate_view(&app).await;
    assert_eq!(
        after["repo_files"][3]["variants"]["selected"], other,
        "{after}"
    );
}

/// A three-host fleet whose hosts hold one unit enabled, disabled and
/// masked: the unit state row keeps the enabled host and names each other
/// state with its own host (spec § 6.4, § 9.2).
#[tokio::test]
async fn aggregate_unit_states_preset() {
    let app = app(fleet(e2e_presets::unit_states_hosts()));
    let view = aggregate_view(&app).await;
    let chronyd = aggregate_rows(&view, "units")
        .into_iter()
        .find(|r| r["item_id"]["kind"] == "Unit")
        .expect("a chronyd row");
    assert_eq!(
        chronyd["variant_payload"],
        json!({"kind": "unit_state", "state": "enabled",
        "kept_hosts": ["us-a.example.com"],
        "other_states": [
            {"state": "disabled", "hosts": ["us-b.example.com"]},
            {"state": "masked", "hosts": ["us-c.example.com"]}
        ]})
    );
    record("aggregate/unit-states-aggregate-view.json", view, None);
}

/// A two-host fleet that leaves out `rhc`, the owner of a unit enabled on
/// one host: the served view carries the not-carried rows and the notice
/// the export carries (spec § 10), which the fleet page's export dialog
/// and its Packages section show. Including it ends both.
#[tokio::test]
async fn aggregate_not_carried_preset() {
    let app = app(fleet(e2e_presets::not_carried_hosts()));
    let view = aggregate_view(&app).await;
    let names: Vec<&str> = view["not_carried_packages"]
        .as_array()
        .expect("not_carried_packages")
        .iter()
        .map(|r| r["display_name"].as_str().expect("a name"))
        .collect();
    assert_eq!(names, ["rhc"], "{}", view["not_carried_packages"]);
    assert!(
        view["not_carried_notice"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("rhc")),
        "the notice names rhc: {}",
        view["not_carried_notice"]
    );
    record("aggregate/not-carried-aggregate-view.json", view, None);

    op(&app, set_include(package("rhc"), true)).await;
    let after = aggregate_view(&app).await;
    assert_eq!(after["not_carried_packages"], json!([]));
    assert_eq!(after["not_carried_notice"], Value::Null);
    record(
        "sequences/not-carried-fleet/01-after-include.json",
        after,
        None,
    );
}

/// A two-host fleet carrying a tmpfiles.d line whose user and group the
/// image lacks: the view sends the line, and no display text for it.
#[tokio::test]
async fn aggregate_tmpfiles_owner_preset() {
    let app = app(fleet(e2e_presets::tmpfiles_owner_hosts()));
    let view = aggregate_view(&app).await;
    assert_eq!(
        view["tmpfiles_missing_owners"],
        json!([{
            "file": e2e_presets::TMPFILES_OWNER_FRAGMENT,
            "path": "/var/lib/appone/cache",
            "user": "appuser",
            "group": "appgroup",
        }])
    );
    record("aggregate/tmpfiles-owner-aggregate-view.json", view, None);

    // Excluded, the fragment is not carried, so nothing names its line.
    let fragment = ItemId::Config {
        path: e2e_presets::TMPFILES_OWNER_FRAGMENT.into(),
    };
    op(&app, set_include(fragment, false)).await;
    let after = aggregate_view(&app).await;
    assert!(
        after.get("tmpfiles_missing_owners").is_none(),
        "absent when no carried line names a missing account: {after}"
    );
}

/// The RPM fields the fleet view's row for the package `name` carries.
fn rpm_fields(view: &Value, name: &str) -> Value {
    let sections = view["sections"].as_array().expect("sections");
    let packages = sections
        .iter()
        .find(|s| s["id"] == "packages")
        .expect("a packages section");
    let row = packages["zones"]
        .as_object()
        .expect("zones")
        .values()
        .flat_map(|zone| zone["items"].as_array().expect("items"))
        .find(|row| row["item_id"]["key"]["name"] == name)
        .unwrap_or_else(|| panic!("no row for {name}"));
    present_rpm_fields(row)
}

/// The RPM fields of `row` that the server sent.
fn present_rpm_fields(row: &Value) -> Value {
    let fields = [
        "repoless_annotation",
        "repoless_cached",
        "uploaded",
        "uploaded_version",
        "scanned_version",
    ];
    fields
        .into_iter()
        .filter_map(|f| Some((f.to_string(), row.get(f)?.clone())))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The annotation the scan writes for a local install with no cached RPM.
const NEEDED_ANNOTATION: &str =
    "No repo source: repo '@commandline' not in enabled repos, manual resolution needed";

/// The annotation the scan writes for the package from the disabled repo.
const DISABLED_REPO_ANNOTATION: &str =
    "No repo source: repo 'epel-cisco-openh264' not in enabled repos, manual resolution needed";

/// A three-host fleet with packages no enabled repo provides. A row says
/// an RPM is needed, or that the scan captured one, only when that is what
/// the export does: a package the export installs from its disabled repo
/// says neither, until that repo is excluded.
#[tokio::test]
async fn aggregate_rpm_needed_preset() {
    let app = app(fleet(e2e_presets::rpm_needed_hosts()));
    let view = aggregate_view(&app).await;
    assert_eq!(rpm_fields(&view, "httpd"), json!({}));
    assert_eq!(
        rpm_fields(&view, "vendor-tool"),
        json!({ "repoless_annotation": NEEDED_ANNOTATION })
    );
    assert_eq!(
        rpm_fields(&view, "vendor-agent"),
        json!({
            "repoless_annotation": "No repo source: repo '@commandline' not in enabled \
                repos, cached RPM bundled (pre-excluded, no GPG verification)",
            "repoless_cached": true,
        })
    );
    assert_eq!(rpm_fields(&view, "openh264"), json!({}));
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(
        preview.contains("--enablerepo=epel-cisco-openh264"),
        "{preview}"
    );
    record("aggregate/rpm-needed-aggregate-view.json", view, None);

    // Included, a package whose RPM is needed is a comment in the
    // Containerfile: the build runs without it.
    for name in ["vendor-tool", "vendor-agent"] {
        let include = TimelineEntry::Op(RefinementOp::SetInclude {
            item_id: package(name),
            include: true,
            acknowledged: true,
        });
        op(&app, include).await;
    }
    let included = aggregate_view(&app).await;
    let preview = included["containerfile_preview"]
        .as_str()
        .expect("a preview");
    let tool_lines: Vec<&str> = preview
        .lines()
        .filter(|l| l.contains("vendor-tool"))
        .collect();
    assert_eq!(
        tool_lines.first(),
        Some(&"# MANUAL: vendor-tool (no repo source, RPM not in cache)"),
        "{preview}"
    );
    assert!(tool_lines.iter().all(|l| l.starts_with('#')), "{preview}");
    assert!(
        preview.contains("\nCOPY repoless-packages/vendor-agent-1.0-1.el9.x86_64.rpm /tmp/"),
        "{preview}"
    );
    record(
        "sequences/rpm-needed-fleet/01-after-include.json",
        included,
        None,
    );

    op(&app, set_include(repo(e2e_presets::DISABLED_REPO), false)).await;
    let excluded = aggregate_view(&app).await;
    assert_eq!(
        rpm_fields(&excluded, "openh264"),
        json!({ "repoless_annotation": DISABLED_REPO_ANNOTATION })
    );
    record(
        "sequences/rpm-needed-fleet/02-after-repo-exclude.json",
        excluded,
        None,
    );
}

/// The RPM fields the single-host view's row for the package `name` carries.
fn host_rpm_fields(view: &Value, name: &str) -> Value {
    let row = view["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .find(|row| row["entry"]["name"] == name)
        .unwrap_or_else(|| panic!("no row for {name}"));
    present_rpm_fields(&row["entry"])
}

/// One host with the packages of [`e2e_presets::rpm_needed_hosts`]: its
/// rows follow the export's route as a fleet's do. A package the export
/// installs from the repo the host keeps disabled needs no RPM until that
/// repo is excluded, which then leaves it out of the image while it is
/// still included.
#[tokio::test]
async fn single_host_rpm_needed() {
    const DIR: &str = "sequences/rpm-needed-single-host";
    let mut hosts = e2e_presets::rpm_needed_hosts();
    let app = app(crate::scanned(hosts.swap_remove(1)));
    let scanned = view(&app).await;
    let preview = scanned["containerfile_preview"].as_str().expect("preview");
    assert!(
        preview.contains("--enablerepo=epel-cisco-openh264"),
        "{preview}"
    );
    assert_eq!(host_rpm_fields(&scanned, "openh264"), json!({}));
    assert_eq!(
        host_rpm_fields(&scanned, "vendor-tool"),
        json!({ "repoless_annotation": NEEDED_ANNOTATION })
    );
    assert_eq!(
        host_rpm_fields(&scanned, "vendor-agent")["repoless_cached"],
        json!(true)
    );
    record(&format!("{DIR}/00-scanned.json"), scanned, None);

    op(&app, set_include(repo(e2e_presets::DISABLED_REPO), false)).await;
    let excluded = view(&app).await;
    let preview = excluded["containerfile_preview"].as_str().expect("preview");
    assert!(preview.contains("# MANUAL: openh264"), "{preview}");
    assert_eq!(
        host_rpm_fields(&excluded, "openh264"),
        json!({ "repoless_annotation": DISABLED_REPO_ANNOTATION })
    );
    record(&format!("{DIR}/01-after-repo-exclude.json"), excluded, None);
}

/// A fleet's packages from a repo excluded in refine: each says it needs
/// an RPM, included or not, in the words the export's own demotion uses.
#[tokio::test]
async fn aggregate_packages_of_an_excluded_repo_need_an_rpm() {
    let app = app(fleet(e2e_presets::vendor_repo_hosts(true)));
    op(&app, set_include(repo("vendor"), false)).await;
    op(&app, set_include(package("vendor-tools"), true)).await;
    let view = aggregate_view(&app).await;
    let included = |name: &str| {
        aggregate_rows(&view, "packages")
            .into_iter()
            .find(|row| row["item_id"]["key"]["name"] == name)
            .expect("a row")["disposition"]["include"]
            .clone()
    };
    assert_eq!(included("vendor-agent"), json!(false));
    assert_eq!(included("vendor-tools"), json!(true));
    for name in ["vendor-agent", "vendor-tools"] {
        assert_eq!(
            rpm_fields(&view, name),
            json!({
                "repoless_annotation": format!(
                    "No repo source: the repo that served {name} (vendor) is not carried by \
                     this export"
                ),
            }),
            "{name}"
        );
    }
    record(
        "sequences/repo-disagree/20-disabled-one-included.json",
        view,
        None,
    );
}

/// The rpm-needed fleet with its two local installs included, then an RPM
/// uploaded for the one that needs it, then that upload removed.
#[tokio::test]
async fn a_fleet_row_carries_its_upload() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut session = RefineSession::new(fleet(e2e_presets::rpm_needed_hosts()));
    session.set_upload_dir(tmp.path().join("uploads"));
    let app = router(session);
    for name in ["vendor-tool", "vendor-agent"] {
        let include = TimelineEntry::Op(RefinementOp::SetInclude {
            item_id: package(name),
            include: true,
            acknowledged: true,
        });
        op(&app, include).await;
    }
    let rpm = TestRpm::new("vendor-tool", "2.0", "1.el9", "x86_64");
    let (status, answer) = post_upload(&app, &[file_part(&rpm.filename(), &rpm.bytes())]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    record(
        "post-responses/upload-rpm/fleet-matched.json",
        answer,
        Some(200),
    );
    let view = aggregate_view(&app).await;
    assert_eq!(
        rpm_fields(&view, "vendor-tool"),
        json!({
            "repoless_annotation": NEEDED_ANNOTATION,
            "repoless_cached": true,
            "uploaded": true,
            "uploaded_version": "2.0-1.el9",
            "scanned_version": "1.0-1.el9",
        })
    );
    record(
        "sequences/rpm-needed-fleet/03-after-upload.json",
        view,
        None,
    );

    let answer = send(&app, "DELETE", "/api/upload-rpm/vendor-tool/x86_64", None).await;
    assert_eq!(answer["status"], "removed");
    let view = aggregate_view(&app).await;
    assert_eq!(
        rpm_fields(&view, "vendor-tool"),
        json!({ "repoless_annotation": NEEDED_ANNOTATION })
    );
    record(
        "sequences/rpm-needed-fleet/04-after-remove.json",
        view,
        None,
    );
}

/// The section ids of the registry the groups endpoint serves.
fn registry_section_ids() -> Vec<&'static str> {
    use inspectah_pipeline::section_group::SectionGroup;
    SectionGroup::all_in_order()
        .iter()
        .flat_map(|g| g.member_sections().iter().map(|s| s.id))
        .collect()
}

/// Every section id the aggregate view sends, in `sections`, in `stats`,
/// in the banner's `actionable_variant_items` and in
/// `variants_without_picker`, is one the groups
/// endpoint names, so the fleet sidebar joins the two by id (spec § 9.3
/// item 3). Each preset fleet, and a fleet given one row of every kind no
/// preset holds (a quadlet, a network connection, an fstab entry, a cron
/// job), is checked; the compose rows are sent in `containers`.
#[tokio::test]
async fn every_aggregate_section_id_is_a_registry_id() {
    use inspectah_core::types::containers::{ComposeFile, ContainerSection, QuadletUnit};
    use inspectah_core::types::network::{NMConnection, NetworkSection};
    use inspectah_core::types::scheduled::{CronJob, ScheduledTaskSection};
    use inspectah_core::types::storage::{FstabEntry, StorageSection};

    let mut every_kind = fleet(e2e_presets::variant_kinds_hosts());
    every_kind.containers = Some(ContainerSection {
        quadlet_units: vec![QuadletUnit {
            path: "/etc/containers/systemd/web.container".into(),
            name: "web.container".into(),
            ..Default::default()
        }],
        compose_files: vec![ComposeFile {
            path: "/srv/web/compose.yaml".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    every_kind.network = Some(NetworkSection {
        connections: vec![NMConnection {
            path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
            name: "eth0".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    every_kind.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "/dev/vdb1".into(),
            mount_point: "/srv/data".into(),
            fstype: "xfs".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    every_kind.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "/etc/cron.d/backup".into(),
            source: "0 2 * * * root /usr/local/bin/backup.sh".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    let registry = registry_section_ids();
    let fleets = [
        fleet(e2e_presets::aggregate_hosts()),
        fleet(e2e_presets::software_hosts()),
        fleet(e2e_presets::fleet_rows_hosts()),
        fleet(e2e_presets::unit_states_hosts()),
        every_kind,
    ];
    let mut seen: Vec<String> = Vec::new();
    for snap in fleets {
        let view = aggregate_view(&app(snap)).await;
        let sections: Vec<&str> = view["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .map(|s| s["id"].as_str().expect("a section id"))
            .collect();
        let stats: Vec<&str> = view["stats"]
            .as_object()
            .expect("stats")
            .keys()
            .map(String::as_str)
            .collect();
        let banner: Vec<&str> = view["summary"]["actionable_variant_items"]
            .as_array()
            .expect("actionable items")
            .iter()
            .map(|i| i["section_id"].as_str().expect("a section id"))
            .collect();
        let no_picker: Vec<&str> = view["summary"]["variants_without_picker"]
            .as_object()
            .expect("no-picker counts")
            .keys()
            .map(String::as_str)
            .collect();
        for id in sections
            .iter()
            .chain(&stats)
            .chain(&banner)
            .chain(&no_picker)
        {
            assert!(
                registry.contains(id),
                "aggregate section id {id:?} is not a registry id {registry:?}"
            );
        }
        let mut unique = sections.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            sections.len(),
            "one section per id: {sections:?}"
        );
        seen.extend(sections.iter().map(|s| s.to_string()));
    }
    for id in [
        "packages",
        "config",
        "units",
        "containers",
        "system_tuning",
        "network",
        "storage",
        "scheduled_tasks",
        "selinux",
        "non_rpm_software",
        "language_packages",
        "unmanaged_files",
    ] {
        assert!(seen.iter().any(|s| s == id), "no fleet sent {id}: {seen:?}");
    }
}

/// The compose rows are sent in `containers`, beside the quadlets, which
/// is where the single host shows them (spec § 9.3 item 3).
#[tokio::test]
async fn aggregate_compose_rows_are_in_containers() {
    let view = aggregate_view(&app(fleet(e2e_presets::fleet_rows_hosts()))).await;
    let compose: Vec<&Value> = aggregate_rows(&view, "containers")
        .into_iter()
        .filter(|r| r["item_id"]["kind"] == "Compose")
        .collect();
    assert_eq!(compose.len(), 1, "{compose:?}");
}

/// The banner preset: two hosts, flat, whose one actionable variant item
/// (`/etc/app/z.conf`) is listed after another file, and whose drop-in has
/// versions and no picker (`variants_without_picker`).
#[tokio::test]
async fn aggregate_banner_preset() {
    let view = aggregate_view(&app(fleet(e2e_presets::banner_hosts()))).await;
    let config: Vec<&Value> = aggregate_rows(&view, "config");
    let paths: Vec<&Value> = config
        .iter()
        .map(|r| &r["item_id"]["key"]["path"])
        .collect();
    assert_eq!(
        paths,
        [
            &json!("/etc/app/a.conf"),
            &json!("/etc/app/z.conf"),
            &json!("/etc/systemd/system/httpd.service.d/override.conf")
        ],
        "{config:?}"
    );
    let actionable: Vec<&Value> = view["summary"]["actionable_variant_items"]
        .as_array()
        .expect("actionable items")
        .iter()
        .map(|i| &i["item_id"]["key"]["path"])
        .collect();
    assert_eq!(
        actionable,
        [&json!("/etc/app/z.conf")],
        "{}",
        view["summary"]
    );
    assert_eq!(
        view["summary"]["variants_without_picker"],
        json!({"config": 1}),
        "{}",
        view["summary"]
    );
    record("aggregate/banner-aggregate-view.json", view, None);
}

/// The `machine-state` fleet (spec § 6.9, § 9.2): a machine-identity file
/// captured on one host, unread on a second and absent from the third, at
/// `warn` with its three host lists; `/etc/hostname`, locked with each
/// host's value; and an account whose ids differ. Then the acknowledged
/// include of the identity file, as the confirmation sends it.
#[tokio::test]
async fn aggregate_machine_state_preset() {
    const ISCSI: &str = "/etc/iscsi/initiatorname.iscsi";
    const SYSPURPOSE: &str = "/etc/rhsm/syspurpose/syspurpose.json";
    let [a, b, c] = e2e_presets::MACHINE_STATE_HOSTS;
    let app = app(fleet(e2e_presets::machine_state_hosts()));
    let view = aggregate_view(&app).await;
    let row = |view: &Value, path: &str| -> Value {
        view["machine_state"]
            .as_array()
            .expect("machine-state rows")
            .iter()
            .find(|r| r["path"] == path)
            .unwrap_or_else(|| panic!("a {path} row: {}", view["machine_state"]))
            .clone()
    };

    let iscsi = row(&view, ISCSI);
    assert_eq!(iscsi["names_machine"], true, "{iscsi}");
    assert_eq!(
        iscsi["override"], "warn",
        "a member that names the machine: {iscsi}"
    );
    assert_eq!(
        iscsi["item_id"],
        json!({"kind": "Config", "key": {"path": ISCSI}})
    );
    assert_eq!(iscsi["hosts"], json!([a, b]), "presence: {iscsi}");
    assert_eq!(iscsi["unread_hosts"], json!([b]), "{iscsi}");
    assert_eq!(iscsi["absent_hosts"], json!([c]), "{iscsi}");
    assert!(
        iscsi.get("values").is_none(),
        "values only on a locked row: {iscsi}"
    );
    assert_eq!(iscsi["prevalence"]["count"], 2, "{iscsi}");
    assert_eq!(iscsi["prevalence"]["total"], 3, "{iscsi}");
    // The captured copy's untouched exclusion, with its host; the unread
    // copy records no decision.
    assert_eq!(
        iscsi["prevalence"]["reasons"],
        json!([{"reason": {"kind": "machine_state", "member": "iscsi_initiator_name"}, "hosts": [a]}]),
        "{iscsi}"
    );
    let advisories: Vec<&Value> = iscsi["advisories"]
        .as_array()
        .expect("advisories")
        .iter()
        .map(|a| &a["key"])
        .collect();
    assert!(
        advisories.contains(&&json!("content_not_read")),
        "the fleet's advisories: {iscsi}"
    );

    let hostname = row(&view, "/etc/hostname");
    assert_eq!(hostname["names_machine"], true, "{hostname}");
    assert_eq!(hostname["override"], "locked", "{hostname}");
    assert_eq!(hostname["disposition"]["kind"], "locked", "{hostname}");
    assert!(
        hostname.get("item_id").is_none(),
        "no op names a locked row: {hostname}"
    );
    let mut values: Vec<(Value, Value)> = hostname["values"]
        .as_array()
        .expect("each host's value")
        .iter()
        .map(|v| (v["hosts"].clone(), v["content"].clone()))
        .collect();
    values.sort_by_key(|(hosts, _)| hosts.to_string());
    assert_eq!(
        values,
        [a, b, c].map(|h| (json!([h]), json!(format!("{h}\n")))),
        "{hostname}"
    );
    assert_eq!(hostname["hosts"], json!([a, b, c]), "{hostname}");
    assert_eq!(hostname["absent_hosts"], json!([]), "{hostname}");
    assert_eq!(hostname["unread_hosts"], json!([]), "{hostname}");

    assert_eq!(
        view["users_groups"],
        json!([{"namespace": "user", "name": "appsvc", "pinned_id": 1001,
                "other_ids": [{"id": 2001, "hosts": [c]}],
                "directories": ["/var/lib/appsvc"], "source": "local_files"}]),
        "{}",
        view["users_groups"]
    );
    record(
        "aggregate/machine-state-aggregate-view.json",
        view.clone(),
        None,
    );

    // The confirmation's include, acknowledged.
    let include = TimelineEntry::Op(RefinementOp::SetInclude {
        item_id: ItemId::Config { path: ISCSI.into() },
        include: true,
        acknowledged: true,
    });
    let answer = op(&app, include).await;
    record(
        "post-responses/op/machine-state-include.json",
        answer,
        Some(200),
    );
    let after = aggregate_view(&app).await;
    let iscsi = row(&after, ISCSI);
    assert_eq!(iscsi["disposition"]["include"], true, "{iscsi}");
    record("sequences/machine-state/01-after-include.json", after, None);

    // The configuration file whose hosts differ, included with the
    // version most hosts hold: at `warn`, so a later choice of version
    // needs the acknowledgement too (spec § 9.1).
    let syspurpose = row(&view, SYSPURPOSE);
    assert_eq!(syspurpose["names_machine"], false, "{syspurpose}");
    assert_eq!(syspurpose["override"], "warn", "{syspurpose}");
    assert_eq!(
        syspurpose["disposition"]["reason"]["kind"], "machine_state_varies",
        "{syspurpose}"
    );
    assert!(syspurpose.get("values").is_none(), "{syspurpose}");
    // Each host's own decision is counted (spec § 9.2): `ms-b`'s edited
    // include, and the untouched exclusions with their reason.
    assert_eq!(syspurpose["prevalence"]["included_on"], 1, "{syspurpose}");
    assert_eq!(syspurpose["prevalence"]["edited_on"], 1, "{syspurpose}");
    assert_eq!(
        syspurpose["prevalence"]["reasons"],
        json!([{"reason": {"kind": "machine_state", "member": "syspurpose"}, "hosts": [a, c]}]),
        "{syspurpose}"
    );
    assert_eq!(syspurpose["variants"]["count"], 2, "{syspurpose}");
    let include = TimelineEntry::Op(RefinementOp::SetInclude {
        item_id: ItemId::Config {
            path: SYSPURPOSE.into(),
        },
        include: true,
        acknowledged: true,
    });
    op(&app, include).await;
    let after = aggregate_view(&app).await;
    let syspurpose = row(&after, SYSPURPOSE);
    assert_eq!(syspurpose["disposition"]["include"], true, "{syspurpose}");
    record(
        "sequences/machine-state/02-after-syspurpose-include.json",
        after,
        None,
    );
}

/// A fleet with no account whose ids differ sends no account.
#[tokio::test]
async fn aggregate_users_groups_is_empty_without_differing_ids() {
    let app = app(fleet(e2e_presets::aggregate_hosts()));
    let view = aggregate_view(&app).await;
    assert_eq!(view["users_groups"], json!([]), "{}", view["users_groups"]);
}

/// A `SelectVariant` naming `hash`, as the variant picker sends it.
fn select_variant(item_id: ItemId, hash: &Value) -> TimelineEntry {
    TimelineEntry::Op(RefinementOp::SelectVariant {
        item_id,
        target: inspectah_refine::types::ContentHash::new(
            hash.as_str().expect("a hash").to_string(),
        )
        .expect("a content hash"),
        acknowledged: false,
    })
}

/// The variant-kinds fleet's value rows through real ops (spec § 9.2,
/// § 9.3): the tuned profile's other value, as its option offers it, is
/// selected while the row is excluded, which keeps it excluded and its
/// reason and sets `edited`; then the `/srv/www` file-context rule, whose
/// hosts differ, is included with the acknowledgement. Each answer and the
/// view after it are recorded for the Playwright sequence.
#[tokio::test]
async fn aggregate_value_rows_sequence() {
    const DIR: &str = "sequences/value-rows";
    let app = app(fleet(e2e_presets::variant_kinds_hosts()));
    let view = aggregate_view(&app).await;
    let tuned = aggregate_rows(&view, "system_tuning")[0].clone();
    assert_eq!(tuned["item_id"], json!({"kind": "TunedSelection"}));
    assert_eq!(
        tuned["advisories"],
        json!([{"key": "payload_differs", "winner_hosts": 3, "total": 4}]),
        "the most prevalent value ships: {tuned}"
    );
    // The SELinux stats count the file-context rows: the two included
    // port labels and `/srv/home`, the excluded `/srv/www`, and the
    // unparsed line as informational.
    assert_eq!(
        view["stats"]["selinux"],
        json!({"total": 5, "included": 3, "excluded": 1, "informational": 1}),
        "{}",
        view["stats"]
    );
    let other = tuned["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["value"] == "virtual-guest")
        .expect("the other profile is offered")
        .clone();

    let answer = op(&app, select_variant(ItemId::TunedSelection, &other["hash"])).await;
    record("post-responses/op/value-row-select.json", answer, Some(200));
    let after = aggregate_view(&app).await;
    let tuned = aggregate_rows(&after, "system_tuning")[0].clone();
    assert_eq!(tuned["variants"]["selected"], other["hash"], "{tuned}");
    assert_eq!(
        tuned["disposition"],
        json!({"kind": "decided", "include": false,
               "reason": {"kind": "stock_tuned_profile"}, "edited": true}),
        "{tuned}"
    );
    // The advisories follow the selected value, held by 1 host of 4; the
    // merged counts stay the hosts' facts.
    assert_eq!(
        tuned["advisories"],
        json!([{"key": "minority_winner", "winner_hosts": 1, "total": 4},
               {"key": "payload_differs", "winner_hosts": 1, "total": 4}]),
        "{tuned}"
    );
    assert_eq!(
        tuned["prevalence"],
        aggregate_rows(&view, "system_tuning")[0]["prevalence"]
    );
    record(
        &format!("{DIR}/01-after-tuned-select.json"),
        after.clone(),
        None,
    );

    let rule = after["fcontext_rules"][0].clone();
    assert_eq!(rule["level"], "warn", "{rule}");
    let include = TimelineEntry::Op(RefinementOp::SetInclude {
        item_id: serde_json::from_value(rule["item_id"].clone()).expect("the row's id"),
        include: true,
        acknowledged: true,
    });
    let answer = op(&app, include).await;
    record("post-responses/op/fcontext-include.json", answer, Some(200));
    let after = aggregate_view(&app).await;
    assert_eq!(
        after["fcontext_rules"][0]["disposition"]["include"], true,
        "{}",
        after["fcontext_rules"][0]
    );
    assert_eq!(
        after["stats"]["selinux"],
        json!({"total": 5, "included": 4, "excluded": 0, "informational": 1}),
        "the include moves the SELinux stats: {}",
        after["stats"]
    );
    record(
        &format!("{DIR}/02-after-fcontext-include.json"),
        after,
        None,
    );
}

/// The items a fleet view lists for review, as `(kind, section, picked)`.
fn reviewable(view: &Value) -> Vec<(&str, &str, bool)> {
    view["summary"]["actionable_variant_items"]
        .as_array()
        .expect("actionable items")
        .iter()
        .map(|item| {
            assert!(
                item["versions"].as_array().expect("versions").len() > 1,
                "{item}"
            );
            (
                item["item_id"]["kind"].as_str().expect("a kind"),
                item["section_id"].as_str().expect("a section"),
                item["picked"].as_bool().expect("a flag"),
            )
        })
        .collect()
}

/// The item of `kind` in the review list, with its versions.
fn reviewed_item(view: &Value, kind: &str) -> Value {
    view["summary"]["actionable_variant_items"]
        .as_array()
        .expect("actionable items")
        .iter()
        .find(|item| item["item_id"]["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} to review"))
        .clone()
}

/// Every item with a version picker is listed for review once, whatever
/// its kind. A kernel argument with one value has nothing to compare.
#[tokio::test]
async fn every_kind_with_a_version_picker_is_listed_for_review() {
    let kinds = aggregate_view(&app(fleet(e2e_presets::variant_kinds_hosts()))).await;
    let mut listed = reviewable(&kinds);
    listed.sort();
    assert_eq!(
        listed,
        [
            ("Config", "config", false),
            ("Config", "config", false),
            ("DefaultTarget", "units", false),
            ("KernelArgument", "system_tuning", false),
            ("LanguageEnv", "language_packages", false),
            ("RepoFile", "packages", false),
            ("RepoFile", "packages", false),
            ("RepoFile", "packages", false),
            ("RepoFile", "packages", false),
            ("TunedSelection", "system_tuning", false),
            ("UnmanagedFile", "unmanaged_files", false),
        ]
    );
    let compose = aggregate_view(&app(fleet(e2e_presets::fleet_rows_hosts()))).await;
    assert_eq!(reviewable(&compose), [("Compose", "containers", false)]);
    let arguments = aggregate_view(&app(fleet(e2e_presets::kernel_arguments_fleet_hosts()))).await;
    assert_eq!(
        reviewable(&arguments),
        [("KernelArgument", "system_tuning", false)]
    );
}

/// A picked or edited version is `picked` while its step is in effect, and
/// an edit adds no version to the ones the hosts hold.
#[tokio::test]
async fn a_picked_version_is_reported_until_it_is_undone() {
    let app = app(fleet(e2e_presets::aggregate_hosts()));
    let view = aggregate_view(&app).await;
    let before = reviewed_item(&view, "Config");
    assert_eq!(before["picked"], false);
    let id: ItemId = serde_json::from_value(before["item_id"].clone()).expect("an id");

    let edited = "# edited\n";
    let edit = |content: &str| {
        TimelineEntry::Op(RefinementOp::EditVariant {
            item_id: id.clone(),
            content: content.into(),
            based_on: None,
            acknowledged: false,
        })
    };
    op(&app, edit(edited)).await;
    let after = reviewed_item(&aggregate_view(&app).await, "Config");
    assert_eq!(after["picked"], true);
    assert_eq!(after["versions"], before["versions"]);

    step(&app, "/api/undo").await;
    assert_eq!(reviewed_item(&aggregate_view(&app).await, "Config"), before);
    step(&app, "/api/redo").await;
    assert_eq!(reviewed_item(&aggregate_view(&app).await, "Config"), after);

    let discard = TimelineEntry::Op(RefinementOp::DiscardVariant {
        item_id: id.clone(),
        variant: inspectah_refine::types::ContentHash::from_content(edited.as_bytes()),
        acknowledged: false,
    });
    op(&app, discard).await;
    assert_eq!(reviewed_item(&aggregate_view(&app).await, "Config"), before);

    op(&app, select_variant(id.clone(), &before["versions"][0])).await;
    assert_eq!(
        reviewed_item(&aggregate_view(&app).await, "Config")["picked"],
        true
    );
}

/// The `aggregate-3` fleet's chrony file moved to its other version, then
/// reset: the views the Playwright reset sequence shows. The view after is
/// the opened one but for its generation.
#[tokio::test]
async fn aggregate_reset_sequence() {
    const DIR: &str = "sequences/fleet-reset";
    let app = app(fleet(e2e_presets::aggregate_hosts()));
    let opened = aggregate_view(&app).await;
    let row = aggregate_rows(&opened, "config")
        .into_iter()
        .find(|r| r["item_id"]["key"]["path"] == "/etc/chrony.conf")
        .expect("a chrony row");
    let other = row["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["selected"] == false)
        .expect("a second version")["hash"]
        .clone();
    let id: ItemId = serde_json::from_value(row["item_id"].clone()).expect("an id");
    op(&app, select_variant(id, &other)).await;
    record(
        &format!("{DIR}/01-after-select.json"),
        aggregate_view(&app).await,
        None,
    );
    step(&app, "/api/reset").await;
    let mut after = aggregate_view(&app).await;
    record(&format!("{DIR}/02-after-reset.json"), after.clone(), None);
    after["generation"] = opened["generation"].clone();
    assert_eq!(after, opened);
}

/// "Exclude all" on the `aggregate-3` fleet's Configuration Files, its
/// undo, then "Exclude all" on Packages: the views the Playwright test of
/// it shows. The menu is still offered on an excluded section, as the
/// count does not depend on the include.
#[tokio::test]
async fn aggregate_exclude_all_sequence() {
    const DIR: &str = "sequences/fleet-exclude-all";
    let app = app(fleet(e2e_presets::aggregate_hosts()));
    let opened = aggregate_view(&app).await;
    let exclude_all = async |slug: &str| {
        let path = format!("/api/batch-toggle/{slug}");
        send(&app, "POST", &path, Some(json!({"include": false}))).await;
        aggregate_view(&app).await
    };

    let excluded = exclude_all("config").await;
    assert_eq!(excluded["stats"]["config"]["included"], 0);
    assert_eq!(
        excluded["batch_exclude_targets"],
        opened["batch_exclude_targets"]
    );
    record(&format!("{DIR}/01-after-config.json"), excluded, None);
    step(&app, "/api/undo").await;
    let undone = aggregate_view(&app).await;
    assert_eq!(undone["stats"], opened["stats"]);
    record(&format!("{DIR}/02-after-undo.json"), undone, None);
    let excluded = exclude_all("packages").await;
    assert_eq!(excluded["stats"]["packages"]["included"], 0);
    record(&format!("{DIR}/03-after-packages.json"), excluded, None);
}

/// Reset on a fleet returns every kind of choice to what the merge chose,
/// from a state with redo steps only too, and is refused when there is
/// nothing left to undo.
#[tokio::test]
async fn a_reset_clears_every_fleet_choice() {
    /// The view without what counts the session's steps.
    fn settled(mut view: Value) -> Value {
        view["generation"] = Value::Null;
        view
    }
    for (hosts, kinds) in [
        (
            e2e_presets::variant_kinds_hosts(),
            &["Config", "RepoFile", "TunedSelection", "DefaultTarget"][..],
        ),
        (e2e_presets::fleet_rows_hosts(), &["Compose"][..]),
    ] {
        let app = app(fleet(hosts));
        let opened = aggregate_view(&app).await;
        let choose = async || {
            for kind in kinds {
                let item = reviewed_item(&opened, kind);
                let id: ItemId = serde_json::from_value(item["item_id"].clone()).expect("an id");
                for version in item["versions"].as_array().expect("versions") {
                    op(&app, select_variant(id.clone(), version)).await;
                }
                if let ItemId::Config { .. } = id {
                    let edit = TimelineEntry::Op(RefinementOp::EditVariant {
                        item_id: id,
                        content: "edited = true\n".into(),
                        based_on: None,
                        acknowledged: true,
                    });
                    op(&app, edit).await;
                }
            }
        };
        choose().await;
        assert_ne!(
            settled(aggregate_view(&app).await),
            settled(opened.clone()),
            "{kinds:?}"
        );
        step(&app, "/api/reset").await;
        assert_eq!(settled(aggregate_view(&app).await), settled(opened.clone()));

        choose().await;
        while aggregate_view(&app).await["can_undo"] == true {
            step(&app, "/api/undo").await;
        }
        assert_eq!(aggregate_view(&app).await["can_redo"], true);
        step(&app, "/api/reset").await;
        assert_eq!(settled(aggregate_view(&app).await), settled(opened.clone()));
    }
}

/// The compose file's other version, as the picker offers it, is one the
/// server accepts: the option's hash is the key `SelectVariant` checks.
#[tokio::test]
async fn a_compose_option_the_view_offers_is_selectable() {
    let app = app(fleet(e2e_presets::fleet_rows_hosts()));
    let view = aggregate_view(&app).await;
    let compose = aggregate_rows(&view, "containers")
        .into_iter()
        .find(|r| r["item_id"]["kind"] == "Compose")
        .expect("a compose row")
        .clone();
    let other = compose["variants"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["selected"] == false)
        .expect("an unselected version")["hash"]
        .clone();
    let item_id: ItemId = serde_json::from_value(compose["item_id"].clone()).expect("an id");
    op(&app, select_variant(item_id, &other)).await;
    let after = aggregate_view(&app).await;
    let compose = aggregate_rows(&after, "containers")
        .into_iter()
        .find(|r| r["item_id"]["kind"] == "Compose")
        .expect("a compose row");
    assert_eq!(compose["variants"]["selected"], other, "{compose}");
}

/// The fleet's `vendor` repo kept while its two packages, on two of three
/// hosts, are excluded; the repo switch turns it off; undo; redo.
#[tokio::test]
async fn aggregate_vendor_repo_kept_with_members_excluded() {
    const DIR: &str = "sequences/repo-disagree";
    let app = app(fleet(e2e_presets::vendor_repo_hosts(false)));
    record(
        &format!("{DIR}/00-enabled-all-excluded.json"),
        aggregate_view(&app).await,
        None,
    );
    op(&app, set_include(repo("vendor"), false)).await;
    record(
        &format!("{DIR}/01-after-exclude.json"),
        aggregate_view(&app).await,
        None,
    );
    step(&app, "/api/undo").await;
    record(
        &format!("{DIR}/02-after-undo.json"),
        aggregate_view(&app).await,
        None,
    );
    step(&app, "/api/redo").await;
    record(
        &format!("{DIR}/03-after-redo.json"),
        aggregate_view(&app).await,
        None,
    );
}

/// A fleet whose third host has no `vendor.repo`: the merge leaves the
/// file out, so the repo is off with nothing remembered. The first include
/// carries the file and moves no package's state or reason.
#[tokio::test]
async fn a_fleet_repo_file_missing_on_a_host_is_carried_by_the_first_include() {
    let mut hosts = e2e_presets::vendor_repo_file_missing_hosts();
    // A package from the repo on two hosts, so one row has a default
    // reason.
    for host in &mut hosts[..2] {
        let rpm = host.rpm.as_mut().expect("rpm");
        let mut partial = rpm.packages_added[0].clone();
        partial.name = "vendor-partial".into();
        rpm.packages_added.push(partial);
        rpm.leaf_packages
            .as_mut()
            .expect("leaves")
            .push("vendor-partial.x86_64".into());
    }
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(hosts)))),
    });
    let app = inspectah_web::router(state.clone(), "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host));
    let read = || {
        let session = state.session.lock().unwrap();
        let rpm = session.snapshot_projected().rpm.expect("rpm");
        let packages: Vec<_> = rpm
            .packages_added
            .iter()
            .map(|p| (p.name.clone(), p.disposition.clone()))
            .collect();
        (
            session.repo_state("vendor"),
            rpm.repo_files[0].disposition.clone(),
            packages,
        )
    };

    let (state_before, file, packages) = read();
    assert!(
        state_before.kept && !state_before.carried(),
        "{state_before:?}"
    );
    assert!(!file.is_included(), "{file:?}");
    let default_of = |name: &str| {
        let (_, disposition) = packages.iter().find(|(n, _)| n == name).expect("a row");
        disposition.clone()
    };
    assert_eq!(
        default_of("vendor-partial"),
        Disposition::decided(false, Some(DefaultReason::NotOnEveryHost))
    );

    op(&app, set_include(repo("vendor"), true)).await;
    let (state_after, file, after) = read();
    assert!(state_after.carried(), "{state_after:?}");
    assert!(file.is_included(), "{file:?}");
    assert_eq!(after, packages, "no package moved");
}

/// The fleet's `vendor` repo excluded in refine while its two packages,
/// on every host, are included by hand; the repo switch keeps it again;
/// undo; redo.
#[tokio::test]
async fn aggregate_vendor_repo_excluded_with_members_included() {
    const DIR: &str = "sequences/repo-disagree";
    let app = app(fleet(e2e_presets::vendor_repo_hosts(true)));
    op(&app, set_include(repo("vendor"), false)).await;
    for name in ["vendor-agent", "vendor-tools"] {
        op(&app, set_include(package(name), true)).await;
    }
    record(
        &format!("{DIR}/10-disabled-all-included.json"),
        aggregate_view(&app).await,
        None,
    );
    op(&app, set_include(repo("vendor"), true)).await;
    record(
        &format!("{DIR}/11-after-include.json"),
        aggregate_view(&app).await,
        None,
    );
    step(&app, "/api/undo").await;
    record(
        &format!("{DIR}/12-after-undo.json"),
        aggregate_view(&app).await,
        None,
    );
    step(&app, "/api/redo").await;
    record(
        &format!("{DIR}/13-after-redo.json"),
        aggregate_view(&app).await,
        None,
    );
}

/// The six fields of a view the units section reads, as the Vitest units
/// fixtures hold them.
const UNIT_FIELDS: [&str; 6] = [
    "unit_states",
    "unit_dropins",
    "default_target",
    "mount_findings",
    "manual_links",
    "undetermined_installs",
];

/// The units fields of `view`.
fn unit_fields(view: &Value) -> serde_json::Map<String, Value> {
    UNIT_FIELDS
        .iter()
        .filter_map(|key| view.get(*key).map(|v| (key.to_string(), v.clone())))
        .collect()
}

/// Compare (or write) `fields` as
/// `ui/src/__tests__/fixtures/systemd-units/<name>.units.json`.
fn record_unit_fields(name: &str, fields: serde_json::Map<String, Value>) {
    record(
        &format!("../../src/__tests__/fixtures/systemd-units/{name}.units.json"),
        Value::Object(fields),
        None,
    );
}

/// Compare (or write) the units fields of `view` as the units fixture
/// `name`.
fn record_units(name: &str, view: &Value) {
    record_unit_fields(name, unit_fields(view));
}

/// Stock RHEL 10 and RHEL 9 hosts: a target-only units section, and one
/// carried service besides.
#[tokio::test]
async fn stock_unit_hosts() {
    let app = app(e2e_presets::stock_units(false));
    let stock10 = view(&app).await;
    record("single-host/view-units-stock10.json", stock10.clone(), None);
    record_units("stock10", &stock10);
    let app = self::app(e2e_presets::stock_units(true));
    record_units("stock9", &view(&app).await);
}

fn unit(name: &str) -> ItemId {
    ItemId::Unit {
        unit: name.to_owned().try_into().expect("a unit name"),
    }
}

/// The kitchen-sink units scenario: the view, its units fields, and the
/// view after `tmp.mount` is excluded.
#[tokio::test]
async fn kitchen_sink_units() {
    let app = app(units_presets::kitchen_sink());
    let before = view(&app).await;
    record(
        "single-host/view-units-kitchen-sink.json",
        before.clone(),
        None,
    );
    record_units("kitchen-sink", &before);
    op(&app, set_include(unit("tmp.mount"), false)).await;
    record(
        "sequences/units-exclude-tmp-mount/01-after-exclude.json",
        view(&app).await,
        None,
    );
}

/// planted.units.json's extra key: the view after the include.
const AFTER_INCLUDE_KEY: &str = "u8_after_include";

/// The planted units scenario's units fields, and under
/// [`AFTER_INCLUDE_KEY`] the same fields after the excluded `[Install]`
/// drop-in is included.
#[tokio::test]
async fn planted_units() {
    let app = app(units_presets::planted());
    let mut fields = unit_fields(&view(&app).await);
    let drop_in = ItemId::DropIn {
        path: units_presets::INSTALL_DROP_IN.into(),
    };
    op(&app, set_include(drop_in, true)).await;
    let after = unit_fields(&view(&app).await);
    fields.insert(AFTER_INCLUDE_KEY.to_owned(), Value::Object(after));
    record_unit_fields("planted", fields);
}
