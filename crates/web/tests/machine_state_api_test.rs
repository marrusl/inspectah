//! The machine-state class's refine API contract (spec § 8), through the
//! real router: each refused op is a 422 that records nothing, on
//! sessions built from collector output by the scan tests' harness.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::inspector::Inspector;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinementOp, TimelineEntry};
use inspectah_web::handlers::AppState;
use tower::ServiceExt;

use crate::sysctl_hosts::{SysctlHost, reload, scan_exec, scan_with};

const IQN: &str = "/etc/iscsi/initiatorname.iscsi";
const KEYTAB: &str = "/etc/krb5.keytab";
const KEY: &str = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIFapikeymarker\n\
                   -----END ENCRYPTED PRIVATE KEY-----\n";

fn inspectors() -> Vec<Box<dyn Inspector>> {
    vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
    ]
}

fn app(snap: InspectionSnapshot) -> axum::Router {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    inspectah_web::router(state, "http://localhost:8642")
}

async fn send(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(axum::http::header::HOST, "localhost:8642")
        .header("content-type", "application/json");
    let body = body.map_or_else(Body::empty, |b| Body::from(serde_json::to_vec(&b).unwrap()));
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// `POST /api/op` with `op`, and `/api/ops` before and after.
async fn post_op(
    app: &axum::Router,
    op: RefinementOp,
) -> (
    StatusCode,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
) {
    let (_, before) = send(app, "GET", "/api/ops", None).await;
    assert!(before.is_array(), "{before}");
    let body = serde_json::to_value(TimelineEntry::Op(op)).unwrap();
    let (status, json) = send(app, "POST", "/api/op", Some(body)).await;
    let (_, after) = send(app, "GET", "/api/ops", None).await;
    (status, json, before, after)
}

fn set_include(item_id: ItemId, include: bool) -> RefinementOp {
    RefinementOp::SetInclude {
        item_id,
        include,
        acknowledged: false,
    }
}

fn config(path: &str) -> ItemId {
    ItemId::Config { path: path.into() }
}

/// 422 with an `error` starting `prefix`, and `/api/ops` unchanged.
async fn assert_refused(app: &axum::Router, op: RefinementOp, prefix: &str) {
    let (status, json, before, after) = post_op(app, op.clone()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{op:?}: {json}");
    let error = json["error"].as_str().unwrap_or_default();
    assert!(error.starts_with(prefix), "{op:?}: {error}");
    assert!(!error.contains("apikeymarker"), "{op:?}: {error}");
    assert_eq!(before, after, "{op:?}: nothing recorded");
}

fn fleet_host(hostname: &str, path: &str, content: &str) -> InspectionSnapshot {
    reload(&scan_with(
        SysctlHost::new()
            .file("/etc/hostname", &format!("{hostname}\n"))
            .file(path, content),
        inspectors(),
    ))
}

fn aggregate(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    reload(&inspectah_pipeline::defaults::decide_fleet(
        merge_snapshots(hosts, None, None)
            .expect("the hosts merge")
            .0,
    ))
}

/// Collect case 17 over HTTP: a credential's include is refused with
/// `not carried:`, and its view row is `never` with no `item_id`.
#[tokio::test]
async fn a_credential_include_is_refused_over_http() {
    let snap = scan_with(
        SysctlHost::new().file_bytes(KEYTAB, &[0x05, 0x02, 0x00, 0xff]),
        inspectors(),
    );
    let app = app(snap);
    assert_refused(&app, set_include(config(KEYTAB), true), "not carried:").await;
    let (_, view) = send(&app, "GET", "/api/view", None).await;
    let row = view["machine_state"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == KEYTAB)
        .expect("a view row");
    assert_eq!(row["override"], "never");
    assert!(
        row.get("item_id").is_none_or(serde_json::Value::is_null),
        "{row}"
    );
}

/// A carriable row's decision is refused with `nothing to change` when
/// it already holds, before and after an include, and an include that
/// changes it records one op. The IQN is at `warn`, so its include
/// carries the acknowledgement, and is refused without it.
#[tokio::test]
async fn a_redundant_carriable_decision_is_refused_over_http() {
    let snap = scan_with(
        SysctlHost::new()
            .rpm_owned(IQN, "iscsi-initiator-utils")
            .rpm_va("S.5....T.", IQN)
            .file(IQN, "InitiatorName=iqn.1994-05.com.redhat:api\n"),
        inspectors(),
    );
    let app = app(snap);
    assert_refused(&app, set_include(config(IQN), false), "nothing to change:").await;
    assert_refused(&app, set_include(config(IQN), true), "warn_unacknowledged").await;
    let acknowledged = RefinementOp::SetInclude {
        item_id: config(IQN),
        include: true,
        acknowledged: true,
    };
    let (status, json, before, after) = post_op(&app, acknowledged).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        after.as_array().map(Vec::len),
        before.as_array().map(|ops| ops.len() + 1),
        "one op recorded: {after}"
    );
    assert_refused(&app, set_include(config(IQN), true), "nothing to change:").await;
}

/// Collect case 31 over HTTP: an include of a collected withheld
/// unmanaged row is refused with `not carried:`.
#[tokio::test]
async fn a_withheld_unmanaged_include_is_refused_over_http() {
    let exec = SysctlHost::new()
        .file_bytes("/opt/app/client.kt", &[0x05, 0x02, 0x00, 0xff])
        .file("/opt/app/app.conf", "a = 1\n")
        .build();
    let mut snap = scan_exec(&exec, inspectors());
    snap.unmanaged_files = Some(inspectah_collect::inspectors::nonrpm::scan_unmanaged_files(
        &ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    ));
    let snap = reload(&snap);
    let withheld = &snap.unmanaged_files.as_ref().unwrap().withheld;
    assert_eq!(withheld.len(), 1, "{withheld:?}");
    let app = app(snap);
    assert_refused(
        &app,
        set_include(
            ItemId::UnmanagedFile {
                path: "/opt/app/client.kt".into(),
            },
            true,
        ),
        "not carried:",
    )
    .await;
}

/// Collect cases 21 and 27 over HTTP, on fleet aggregates: an include of
/// a withheld class row (every host's read failed) is refused as not
/// carried, an include of an identity member whose hosts differ is
/// refused as locked (spec § 6.9), and an edit whose content is a key is
/// refused.
#[tokio::test]
async fn fleet_class_rows_and_key_edits_are_refused_over_http() {
    let unread = |hostname: &str| {
        reload(&scan_with(
            SysctlHost::new()
                .file("/etc/hostname", &format!("{hostname}\n"))
                .file_error(IQN, std::io::ErrorKind::PermissionDenied),
            inspectors(),
        ))
    };
    let withheld = aggregate(vec![unread("host-a"), unread("host-b")]);
    assert_refused(
        &app(withheld),
        set_include(config(IQN), true),
        "not carried:",
    )
    .await;
    let iqns = aggregate(vec![
        fleet_host("host-a", IQN, "InitiatorName=iqn.2000-01.com.example:a\n"),
        fleet_host("host-b", IQN, "InitiatorName=iqn.2000-01.com.example:b\n"),
    ]);
    assert_refused(&app(iqns), set_include(config(IQN), true), "row_locked").await;

    let cert = |n: u8| format!("-----BEGIN CERTIFICATE-----\nMIIB{n}\n-----END CERTIFICATE-----\n");
    let certs = aggregate(vec![
        fleet_host("host-a", "/etc/myapp/server.pem", &cert(1)),
        fleet_host("host-b", "/etc/myapp/server.pem", &cert(2)),
    ]);
    assert_refused(
        &app(certs),
        RefinementOp::EditVariant {
            item_id: config("/etc/myapp/server.pem"),
            content: KEY.into(),
            based_on: None,
            acknowledged: false,
        },
        "not carried:",
    )
    .await;
}

/// The scan of a RHEL `version_id` host holding the NVMe host id and the
/// IQN, compared with a base of that release, with that release's
/// `rhel-bootc` image as the base the Containerfile builds on.
fn nvme_snap(version_id: &str) -> InspectionSnapshot {
    let mut snap = scan_with(
        SysctlHost::new()
            .rpm_owned(IQN, "iscsi-initiator-utils")
            .rpm_va("S.5....T.", IQN)
            .file(IQN, "InitiatorName=iqn.1994-05.com.redhat:api\n")
            .rpm_owned(HOSTNQN, "nvme-cli")
            .rpm_va("S.5....T.", HOSTNQN)
            .file(HOSTNQN, "nqn.2014-08.org.nvmexpress:uuid:api\n"),
        inspectors(),
    );
    let release = inspectah_core::test_support::rhel_release(version_id);
    let major = release.major().expect("a RHEL release");
    snap.target_image = inspectah_core::baseline::TargetImageIdentity {
        image_ref: format!("registry.redhat.io/rhel{major}/rhel-bootc:{version_id}"),
        strategy: inspectah_core::baseline::ResolutionStrategy::CliOverride,
    };
    snap.baseline.release = release.clone();
    snap.os_release = Some(release);
    snap
}

const HOSTNQN: &str = "/etc/nvme/hostnqn";

/// The view's machine-state row for `path`.
fn view_row(view: &serde_json::Value, path: &str) -> serde_json::Value {
    view["machine_state"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == path)
        .unwrap_or_else(|| panic!("a view row for {path}: {view}"))
        .clone()
}

/// On a RHEL 9 base the NVMe host id row owes the regenerate step, as the
/// audit report says, and the view's step list carries it; the IQN row
/// keeps its first-boot notice.
#[tokio::test]
async fn the_nvme_host_id_row_is_owed_on_a_rhel_9_base() {
    let snap = nvme_snap("9.8");
    let (_, view) = send(&app(snap), "GET", "/api/view", None).await;
    let nvme = view_row(&view, HOSTNQN);
    assert_eq!(nvme["notice"]["kind"], "owed", "{nvme}");
    assert_eq!(nvme["notice"]["step"], "regenerate_nvme_host_id", "{nvme}");
    assert!(
        nvme["notice"]["command"]
            .as_str()
            .is_some_and(|c| c.starts_with("nvme gen-hostnqn") && c.contains("rd.nvmf.hostid=")),
        "{nvme}"
    );
    let steps = view["machine_state_steps"]
        .as_array()
        .expect("the step list");
    assert!(
        steps
            .iter()
            .any(|s| s["step"] == "regenerate_nvme_host_id" && s["paths"][0] == HOSTNQN),
        "{steps:?}"
    );
    let iqn = view_row(&view, IQN);
    assert_eq!(iqn["notice"]["by"], "first_boot", "{iqn}");
}

/// Refine reads the release from the same target the audit report does,
/// so a RHEL 10 base derives the id and the view owes no step for it.
#[tokio::test]
async fn the_nvme_host_id_row_follows_the_target_base() {
    let snap = nvme_snap("10.2");
    assert!(
        inspectah_pipeline::render::machine_state::provisioning_steps(&snap).is_empty(),
        "the audit report owes nothing"
    );
    let (_, view) = send(&app(snap), "GET", "/api/view", None).await;
    let nvme = view_row(&view, HOSTNQN);
    assert_eq!(nvme["notice"]["kind"], "automatic", "{nvme}");
    assert_eq!(nvme["notice"]["by"], "firmware_uuid", "{nvme}");
    let steps = view["machine_state_steps"].as_array();
    assert!(
        steps.is_none_or(|s| s.iter().all(|s| s["step"] != "regenerate_nvme_host_id")),
        "{steps:?}"
    );
}

const NSSWITCH: &str = "/etc/nsswitch.conf";

/// The keys of the carry advisories on a view's row for [`NSSWITCH`].
fn nsswitch_advisories(view: &serde_json::Value) -> Vec<String> {
    let row = match view["config_files"].as_array() {
        Some(rows) => rows
            .iter()
            .find(|r| r["entry"]["path"] == NSSWITCH)
            .cloned(),
        None => crate::e2e_fixtures_test::aggregate_rows(view, "config")
            .into_iter()
            .find(|r| r["item_id"]["key"]["path"] == NSSWITCH)
            .cloned(),
    }
    .expect("an nsswitch.conf row");
    row["advisories"]
        .as_array()
        .expect("advisories")
        .iter()
        .map(|a| a["key"].as_str().expect("a key").to_string())
        .filter(|key| key.starts_with("nsswitch_"))
        .collect()
}

/// The row of a carried `nsswitch.conf` with no `altfiles` source says so,
/// on a single host and in a fleet, while it is included, and no longer
/// once the operator's version has the source.
#[tokio::test]
async fn an_nsswitch_conf_without_altfiles_is_named_on_its_row() {
    let host = |name: &str| fleet_host(name, NSSWITCH, "passwd: files sss\n");
    let named = ["nsswitch_without_altfiles", "nsswitch_line_missing"];
    for (snap, path) in [
        (host("web-01"), "/api/view"),
        (
            aggregate(vec![host("web-01"), host("web-02")]),
            "/api/aggregate/view",
        ),
    ] {
        let app = app(snap);
        let view = || async { send(&app, "GET", path, None).await.1 };
        assert_eq!(nsswitch_advisories(&view().await), named, "{path}");

        for (include, want) in [(false, &[][..]), (true, &named[..])] {
            let (status, json, ..) = post_op(&app, set_include(config(NSSWITCH), include)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {json}");
            assert_eq!(nsswitch_advisories(&view().await), want, "{path} {include}");
        }

        let edit = RefinementOp::EditVariant {
            item_id: config(NSSWITCH),
            content: "passwd: files altfiles sss\ngroup: files altfiles\n".into(),
            based_on: None,
            acknowledged: false,
        };
        let (status, json, ..) = post_op(&app, edit).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
        assert!(nsswitch_advisories(&view().await).is_empty(), "{path}");
    }
}

/// An included authselect selection writes `nsswitch.conf` in the image,
/// so the copied file's content is not what the image has.
#[tokio::test]
async fn an_nsswitch_conf_authselect_writes_again_is_not_named() {
    const SELECTION: &str = "/etc/authselect/authselect.conf";
    let snap = reload(&scan_with(
        SysctlHost::new()
            .file(NSSWITCH, "passwd: files\n")
            .file(SELECTION, "sssd\n"),
        inspectors(),
    ));
    let app = app(snap);
    let (_, view) = send(&app, "GET", "/api/view", None).await;
    assert!(nsswitch_advisories(&view).is_empty());
    let (status, json, ..) = post_op(&app, set_include(config(SELECTION), false)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let (_, view) = send(&app, "GET", "/api/view", None).await;
    assert_eq!(nsswitch_advisories(&view).len(), 2);
}

/// Both views say that the default `httpd` certificate was left out, and
/// omit the field on a host without one.
#[tokio::test]
async fn the_views_say_the_default_certificate_was_left_out() {
    const CERTIFICATE: &str = "/etc/pki/tls/certs/localhost.crt";
    let with = || fleet_host("web-01", CERTIFICATE, "certificate\n");
    let without = || fleet_host("web-02", "/etc/app.conf", "a=1\n");
    for (snap, path, left_out) in [
        (with(), "/api/view", true),
        (without(), "/api/view", false),
        (
            aggregate(vec![with(), without()]),
            "/api/aggregate/view",
            true,
        ),
    ] {
        let (_, view) = send(&app(snap), "GET", path, None).await;
        assert_eq!(
            view.get("default_certificate_left_out"),
            left_out.then_some(&serde_json::Value::Bool(true)),
            "{path}"
        );
    }
}
