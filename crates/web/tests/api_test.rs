use crate::unit_hosts;

use crate::scanned;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::test_support::rpm::TestRpm;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::containers::{
    ComposeFile, ComposeService, ContainerSection, FlatpakApp, QuadletUnit, RunningContainer,
};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::network::{
    FirewallDirectRule, FirewallZone, NMConnection, NetworkSection, ProxyEntry,
};
use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection, PipPackage};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};
use inspectah_core::types::scheduled::{CronJob, ScheduledTaskSection, SystemdTimer};
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, SelinuxContext, SelinuxSection,
};
use inspectah_core::types::storage::{FstabEntry, StorageSection};
use inspectah_core::types::units::{
    PresetDefault, SystemdDropIn, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
};
use inspectah_core::types::users::UserGroupSection;
use inspectah_core::types::warnings::{Warning, WarningSeverity};
use inspectah_core::types::{Disposition, ReportAdvisory};
use inspectah_refine::session::RefineSession;
use inspectah_web::adapter::build_web_sections;
use inspectah_web::handlers::AppState;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

fn test_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "httpd".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            disposition: Disposition::included(),
            ..Default::default()
        }],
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
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(scanned(snap)))),
    })
}

fn app(state: Arc<AppState>) -> axum::Router {
    inspectah_web::router(state, "http://localhost:8642")
        .layer(axum::middleware::map_request(with_loopback_host))
}

/// A `oneshot` request carries no `Host` unless the test sets one, and the
/// router refuses a request without a loopback `Host`. A real client
/// always sends one, so the helper supplies it unless the test chose its
/// own.
async fn with_loopback_host(mut req: Request<Body>) -> Request<Body> {
    req.headers_mut()
        .entry(axum::http::header::HOST)
        .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
    req
}

async fn status_with_host(app: axum::Router, method: &str, path: &str, host: &str) -> StatusCode {
    app.oneshot(
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

/// DNS rebinding: a page on `attacker.example:8642` whose name now
/// resolves to 127.0.0.1 is same-origin with the server as far as the
/// browser is concerned, and its `Host` header is the only thing that
/// still names the attacker. The static-asset fallback is covered too:
/// it is installed after the API layers, so a guard placed with them
/// would not reach it.
#[tokio::test]
async fn a_foreign_host_is_refused_on_api_routes_and_the_fallback() {
    for path in ["/api/view", "/api/health", "/", "/assets/x.js", "/api/nope"] {
        let status =
            status_with_host(app(test_state()), "GET", path, "attacker.example:8642").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "GET {path}");
    }
    let status = status_with_host(app(test_state()), "POST", "/api/undo", "attacker.example").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "POST /api/undo");
}

#[tokio::test]
async fn loopback_hosts_pass_on_any_port() {
    for host in [
        "127.0.0.1:8642",
        "localhost:8642",
        "127.0.0.1:9000",
        "[::1]:8642",
        "LocalHost:8642",
        "localhost",
        "127.0.0.1",
        "[::1]",
    ] {
        let status = status_with_host(app(test_state()), "GET", "/api/health", host).await;
        assert_eq!(status, StatusCode::OK, "Host: {host}");
    }
}

#[tokio::test]
async fn loopback_lookalike_hosts_are_refused() {
    for host in [
        "localhost.attacker.example",
        "localhost.attacker.example:8642",
        "127.0.0.1.nip.io:8642",
        "attacker.example:8642@127.0.0.1",
        "[::1].attacker.example",
        "[::1]x:8642",
        "127.0.0.1:86x2",
        "127.0.0.1:",
        "localhost.",
        "",
    ] {
        let status = status_with_host(app(test_state()), "GET", "/api/health", host).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "Host: {host:?}");
    }
}

#[tokio::test]
async fn a_request_without_host_is_refused() {
    // The raw router, without the helper that supplies a Host.
    let response = inspectah_web::router(test_state(), "http://localhost:8642")
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// Sends `req` to the raw router, without the helper that supplies a Host,
/// so the test controls every Host field and the HTTP version.
async fn raw_status(req: Request<Body>) -> StatusCode {
    inspectah_web::router(test_state(), "http://localhost:8642")
        .oneshot(req)
        .await
        .unwrap()
        .status()
}

async fn status_with_two_hosts(first: &str, second: &str) -> StatusCode {
    raw_status(
        Request::builder()
            .uri("/api/health")
            .header("host", first)
            .header("host", second)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

/// HTTP/1.1 requires exactly one Host field (RFC 9112 §3.2). A foreign
/// second value must not hide behind a loopback first one.
#[tokio::test]
async fn a_foreign_second_host_field_is_refused() {
    let status = status_with_two_hosts("127.0.0.1:8642", "attacker.example:8642").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Two Host fields are refused even when both name the loopback, rather
/// than picking one.
#[tokio::test]
async fn two_loopback_host_fields_are_refused() {
    let status = status_with_two_hosts("127.0.0.1:8642", "localhost:8642").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// An HTTP/1.1 absolute-form target still needs its Host field; the
/// target's own authority does not stand in for it.
#[tokio::test]
async fn an_http1_absolute_form_target_without_host_is_refused() {
    let status = raw_status(
        Request::builder()
            .uri("http://127.0.0.1:8642/api/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// HTTP/2 carries the authority in `:authority`, which hyper maps into the
/// request URI, and a client need not send Host as well (RFC 9113 §8.3.1).
/// That authority is still checked.
#[tokio::test]
async fn an_http2_request_with_only_an_authority_is_checked_on_it() {
    for (authority, expected) in [
        ("127.0.0.1:8642", StatusCode::OK),
        ("attacker.example:8642", StatusCode::FORBIDDEN),
    ] {
        let status = raw_status(
            Request::builder()
                .version(axum::http::Version::HTTP_2)
                .uri(format!("http://{authority}/api/health"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, expected, ":authority {authority}");
    }
}

/// An absolute-form request target names its own authority, which takes
/// precedence over `Host`; a loopback `Host` must not launder it.
#[tokio::test]
async fn an_absolute_form_target_with_a_foreign_authority_is_refused() {
    let status = status_with_host(
        app(test_state()),
        "GET",
        "http://attacker.example:8642/api/health",
        "127.0.0.1:8642",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// A host where `apr` is a non-leaf package the operator starts with
/// excluded. Re-including it is a decision only `original_includes` can
/// carry into the Containerfile: the leaf filter drops every package not
/// in `leaf_packages`, and the bypass for an operator-changed disposition
/// is the one thing that keeps `apr` in the install list.
fn non_leaf_reinclude_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "apr".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::excluded(),
                // Without a repo source the renderer emits a TODO comment
                // instead of an install, and the assertion below could not
                // tell the two apart.
                source_repo: "appstream".into(),
                ..Default::default()
            },
        ],
        // `apr` is deliberately absent, so only the original-includes
        // bypass can keep it.
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// The arguments `POST /api/tarball` renders with are pinned by the
/// artifact it returns, not by a second copy of the argument list.
///
/// **This test exists because there was no such pin.** Until 2026-11-04
/// the route assembled its own argument list and the only test that
/// exercised the same render reimplemented that list rather than driving
/// the route, so the two could never disagree in a way a test could see.
/// A mutation that made the route pass `None` for `original_includes`
/// passed the entire workspace suite. It fails here: dropping that
/// argument lets the leaf filter remove `apr`, and the operator's
/// re-inclusion never reaches the image they download.
#[tokio::test]
async fn the_download_carries_the_operators_decision_not_just_the_leaf_set() {
    let app = app(non_leaf_reinclude_state());

    let (status, _) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Package", "key": {"name": "apr", "arch": "x86_64"}},
                "include": true
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "re-including apr must succeed");

    let (status, _headers, body) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK, "the download must succeed");

    let containerfile =
        String::from_utf8(tarball_member(&body, "Containerfile").expect("Containerfile")).unwrap();
    // Only the active install block counts. A package the renderer drops
    // still appears as a `# TODO:` follow-up comment, so a substring
    // search over the whole file cannot tell "installed" from "mentioned".
    let installed: Vec<&str> = containerfile
        .lines()
        .skip_while(|l| !l.starts_with("RUN dnf install -y"))
        .skip(1)
        .take_while(|l| l.starts_with("    "))
        .map(|l| l.trim().trim_end_matches(" \\"))
        .collect();

    assert!(
        installed.contains(&"apr"),
        "the operator re-included `apr`, so the downloaded Containerfile must \
         install it. Its absence means the route rendered without \
         `original_includes` and the leaf filter silently discarded the \
         decision.\nactive install list: {installed:?}\n{containerfile}"
    );
}

const CONTAINER_GROUP: &str = "Container Management";

/// A host with the group `Container Management` installed: two present
/// non-leaf members and one declared member the baseline already
/// carries. `vim` is a leaf non-member, so the individual install block
/// is never empty.
fn container_group_state() -> Arc<AppState> {
    let pkg = |name: &str| PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "appstream".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.baseline = inspectah_core::baseline::BaselineData {
        image_digest: "sha256:test".into(),
        packages: std::collections::BTreeMap::new(),
        extracted_at: "2026-05-17T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            pkg("buildah"),
            pkg("containernetworking-plugins"),
            pkg("vim"),
        ],
        leaf_packages: Some(vec!["vim.x86_64".into()]),
        auto_packages: Some(vec![
            "buildah.x86_64".into(),
            "containernetworking-plugins.x86_64".into(),
        ]),
        baseline_suppressed: Some(vec!["podman.x86_64".into()]),
        installed_groups: Some(vec![InstalledGroup {
            name: CONTAINER_GROUP.into(),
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
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(scanned(snap)))),
    })
}

/// The Containerfile a user downloads is the one the preview showed
/// them, byte for byte, with a `Renderable` group in the session.
///
/// The download used to render with no `RenderContext`, which is where a
/// group's `Renderable` verdict lives, so it named no `dnf group install`
/// and installed the members one by one while the preview showed the
/// group install. Only a test that drives the route sees that: the
/// route's own render call is the thing that diverged.
#[tokio::test]
async fn the_download_installs_a_renderable_group_as_the_preview_shows() {
    let app = app(container_group_state());

    let op = serde_json::to_value(inspectah_refine::types::TimelineEntry::Op(
        inspectah_refine::types::RefinementOp::SetInclude {
            item_id: inspectah_refine::types::ItemId::Group {
                name: CONTAINER_GROUP.to_string(),
            },
            include: true,
            acknowledged: false,
        },
    ))
    .unwrap();
    let (status, body) = post_json(&app, "/api/op", op).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "including the group must succeed: {body}"
    );

    let view = view(&app).await;
    let group = view["package_groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == CONTAINER_GROUP)
        .expect("the group is in the view");
    assert_eq!(group["render_state"], "renderable");
    let preview = view["containerfile_preview"].as_str().expect("a preview");

    let (status, _headers, tarball) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK, "the download must succeed");
    let containerfile =
        String::from_utf8(tarball_member(&tarball, "Containerfile").expect("Containerfile"))
            .unwrap();

    let group_line = format!("    \"{CONTAINER_GROUP}\" \\");
    let installs_group = containerfile
        .lines()
        .skip_while(|l| !l.starts_with("RUN dnf group install -y"))
        .skip(1)
        .take_while(|l| l.starts_with("    \""))
        .any(|l| l == group_line);
    assert!(
        installs_group,
        "the group is renderable, so the downloaded Containerfile must \
         install it with `dnf group install`\n{containerfile}"
    );
    assert_eq!(
        containerfile, preview,
        "the downloaded Containerfile must be the one the preview showed"
    );
}

/// A host where the one leaf, `httpd`, needs nothing, so the auto package
/// `firewalld`, which owns the enabled `firewalld.service`, is carried
/// only for its unit, and is not carried once excluded.
fn not_carried_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    let pkg = |name: &str, arch: &str, repo: &str| PackageEntry {
        name: name.into(),
        arch: arch.into(),
        state: PackageState::Added,
        source_repo: repo.into(),
        ..Default::default()
    };
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            pkg("httpd", "x86_64", "appstream"),
            pkg("firewalld", "noarch", "baseos"),
        ],
        leaf_packages: Some(vec!["httpd.x86_64".into()]),
        auto_packages: Some(vec!["firewalld.noarch".into()]),
        leaf_dep_tree: serde_json::json!({ "httpd.x86_64": [] }),
        file_ownership: vec![inspectah_core::types::rpm::FileOwnershipEntry {
            package_name: "firewalld".into(),
            paths: vec!["/usr/lib/systemd/system/firewalld.service".into()],
        }],
        ..Default::default()
    });
    snap.units = Some(UnitSection {
        inventory: vec![UnitInventoryEntry {
            unit: "firewalld.service"
                .to_owned()
                .try_into()
                .expect("valid unit name"),
            state: UnitState::Enabled,
            preset: None,
        }],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(scanned(snap)))),
    })
}

/// `POST /api/op` for a package `SetInclude`, as the packages view sends it.
async fn set_package_include(app: &axum::Router, name: &str, arch: &str, include: bool) {
    let (status, json) = post_json(
        app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Package", "key": {"name": name, "arch": arch}},
                "include": include
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
}

/// The view carries the not-carried rows and the notice the export's
/// header will carry, and both follow an exclude, an include and a
/// re-exclude.
#[tokio::test]
async fn the_view_carries_the_not_carried_rows_and_notice() {
    let app = app(not_carried_state());
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(json["not_carried_packages"], serde_json::json!([]));
    set_package_include(&app, "firewalld", "noarch", false).await;

    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json["not_carried_packages"],
        serde_json::json!([{
            "item_id": {"kind": "Package", "key": {"name": "firewalld", "arch": "noarch"}},
            "display_name": "firewalld",
            "source_repo": "baseos",
            "enabled_units": ["firewalld.service"],
            "owns_enabled_unit": true,
            "changed_files": false,
            "notable": true
        }])
    );
    let notice = json["not_carried_notice"].clone();
    assert_eq!(notice["kind"], "notice", "{notice}");
    assert!(
        notice["text"].as_str().unwrap().contains("firewalld"),
        "{notice}"
    );

    // The view's notice is the header's notice, byte for byte, so the
    // Export dialog can recognise the one it already showed.
    let (status, headers, _) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let header: serde_json::Value =
        serde_json::from_str(headers["x-export-warnings"].to_str().unwrap()).unwrap();
    assert_eq!(header, serde_json::json!([notice.clone()]));

    set_package_include(&app, "firewalld", "noarch", true).await;
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(json["not_carried_packages"], serde_json::json!([]));
    assert_eq!(json["not_carried_notice"], serde_json::Value::Null);

    set_package_include(&app, "firewalld", "noarch", false).await;
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(json["not_carried_packages"].as_array().unwrap().len(), 1);
    assert_eq!(json["not_carried_notice"], notice);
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
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    (status, json)
}

#[tokio::test]
async fn health_returns_ok() {
    let app = app(test_state());
    let (status, json) = get_json(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "ok");
}

#[tokio::test]
async fn view_returns_refined_view() {
    let app = app(test_state());
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("packages").is_some());
    assert!(json.get("stats").is_some());
    assert!(json.get("generation").is_some());
    assert_eq!(json["generation"], 0);
}

#[tokio::test]
async fn apply_valid_op() {
    let app = app(test_state());
    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Package", "key": {"name": "httpd", "arch": "x86_64"}},
                "include": true
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["generation"], 1);
    // Package stats are now in sections array
    let pkg_stats = json["stats"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "package")
        .expect("package section should exist");
    assert_eq!(pkg_stats["included"], 1);
}

/// Path of the full-shadow unit file in [`units_view_state`].
const FULL_SHADOW_PATH: &str = "/etc/systemd/system/sshd.service";

/// A unit whose state differs from its preset, with a drop-in, and an
/// enabled unit at its preset whose only finding is a full shadow. The
/// collector writes no state change for the second one, and the config
/// entry at the shadow's path is owned by the drop-in.
fn units_view_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(
                test_carried_unit(
                    "kdump.service".to_owned().try_into().unwrap(),
                    Some("kexec-tools".into()),
                ),
                UnitState::Disabled,
                Some(PresetDefault::Enable),
            )
            .unwrap(),
        ],
        drop_ins: vec![
            SystemdDropIn {
                unit: "kdump.service".into(),
                path: "/etc/systemd/system/kdump.service.d/override.conf".into(),
                content: "[Service]\nTimeoutSec=600\n".into(),
                disposition: Disposition::included(),
                shadow_type: Some(inspectah_core::types::ShadowType::DropIn),
                ..Default::default()
            },
            SystemdDropIn {
                unit: "sshd.service".into(),
                path: FULL_SHADOW_PATH.into(),
                content: "[Service]\nExecStart=/usr/sbin/sshd -D\n".into(),
                disposition: Disposition::included(),
                shadow_type: Some(inspectah_core::types::ShadowType::FullShadow),
                ..Default::default()
            },
        ],
        inventory: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: FULL_SHADOW_PATH.into(),
            kind: ConfigFileKind::Unowned,
            disposition: Disposition::informational(),
            shadowed_by: Some(inspectah_core::types::config::ConfigShadow::Units),
            ..Default::default()
        }],
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// T3 and T4 through the production handlers: the view names the unit
/// rows `unit_states` and `unit_dropins`, a full shadow on a unit at its
/// preset is a drop-in row and not a state row, and the old keys are gone.
#[tokio::test]
async fn the_view_carries_unit_fields_and_no_service_fields() {
    let app = app(units_view_state());
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);

    let states = json["unit_states"]
        .as_array()
        .expect("the view carries unit_states");
    let state_units: Vec<&str> = states.iter().filter_map(|s| s["unit"].as_str()).collect();
    assert_eq!(state_units, ["kdump.service"], "{json}");
    assert!(
        states[0].get("shadow_type").is_none(),
        "a state row carries no shadow: {}",
        states[0]
    );

    let dropins = json["unit_dropins"]
        .as_array()
        .expect("the view carries unit_dropins");
    assert_eq!(dropins.len(), 2, "{json}");
    let full_shadows: Vec<&str> = dropins
        .iter()
        .filter(|d| d["shadow_type"] == "full_shadow")
        .filter_map(|d| d["path"].as_str())
        .collect();
    assert_eq!(full_shadows, [FULL_SHADOW_PATH]);

    let shadowed = json["config_files"]
        .as_array()
        .expect("config_files")
        .iter()
        .find(|c| c["entry"]["path"] == FULL_SHADOW_PATH)
        .expect("the shadowed config entry is in the view");
    assert_eq!(shadowed["entry"]["shadowed_by"], "units");

    // The new keys are present with content above; the old ones are gone.
    assert!(json.get("service_states").is_none(), "{json}");
    assert!(json.get("service_dropins").is_none(), "{json}");
}

/// The context section list names the unit section `units`.
#[tokio::test]
async fn the_context_sections_name_the_unit_section_units() {
    let app = app(rich_state());
    let (status, json) = get_json(&app, "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = json
        .as_array()
        .expect("sections is an array")
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(ids.contains(&"units"), "{ids:?}");
    assert!(!ids.contains(&"services"), "{ids:?}");
}

/// Path of the cron job in [`scheduled_timer_state`].
const TIMER_CRON_PATH: &str = "/etc/cron.d/backup";

/// A host with two collected timers and a cron job. `backup.timer` has a
/// state change, so a row in `unit_states`; `cleanup.timer` has none.
fn scheduled_timer_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(
                test_carried_unit("backup.timer".to_owned().try_into().unwrap(), None),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap(),
        ],
        drop_ins: vec![],
        inventory: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: TIMER_CRON_PATH.into(),
            source: "0 2 * * * root /usr/local/bin/backup.sh".into(),
            ..Default::default()
        }],
        // The unit the cron job generates, which its operation carries.
        generated_timer_units: vec![generated_backup()],
        systemd_timers: vec![
            SystemdTimer {
                name: "backup".into(),
                on_calendar: "daily".into(),
                exec_start: "/usr/local/bin/backup.sh".into(),
                ..Default::default()
            },
            SystemdTimer {
                name: "cleanup".into(),
                on_calendar: "weekly".into(),
                exec_start: "/usr/local/bin/cleanup.sh".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// The unit the scheduled inspector generates from [`TIMER_CRON_PATH`].
fn generated_backup() -> inspectah_core::types::scheduled::GeneratedTimerUnit {
    inspectah_core::types::scheduled::GeneratedTimerUnit {
        name: "cron-backup".into(),
        cron_expr: "0 2 * * *".into(),
        source_path: TIMER_CRON_PATH.into(),
        timer_content: "[Timer]\nOnCalendar=*-*-* 02:00:00\n[Install]\nWantedBy=timers.target\n"
            .into(),
        service_content: "[Service]\nType=oneshot\nExecStart=/usr/local/bin/backup.sh\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// T20 through the production handlers: a scheduled timer row names its
/// unit and whether that unit has a row, and offers no include flag; the
/// timer's unit row keeps its own.
#[tokio::test]
async fn a_scheduled_timer_row_names_its_unit_and_offers_no_include() {
    let app = app(scheduled_timer_state());
    let (status, sections) = get_json(&app, "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);
    let items = sections
        .as_array()
        .expect("sections is an array")
        .iter()
        .find(|s| s["id"] == "scheduled_tasks")
        .expect("a scheduled_tasks section")["items"]
        .as_array()
        .expect("scheduled items")
        .clone();
    let row = |id: &str| {
        items
            .iter()
            .find(|i| i["id"] == id)
            .unwrap_or_else(|| panic!("no scheduled row {id}: {items:?}"))
            .clone()
    };

    let backup = row("timer:backup");
    assert_eq!(backup["unit"], "backup.timer", "{backup}");
    assert_eq!(backup["unit_row"], true, "{backup}");
    let cleanup = row("timer:cleanup");
    assert_eq!(cleanup["unit"], "cleanup.timer", "{cleanup}");
    assert_eq!(cleanup["unit_row"], false, "{cleanup}");
    for timer in [&backup, &cleanup] {
        assert!(timer.get("include").is_none(), "{timer}");
        assert!(timer.get("decision").is_none(), "{timer}");
    }
    // A cron row is not a unit and names none.
    let cron = row(&format!("cron:{TIMER_CRON_PATH}"));
    assert!(cron.get("unit").is_none(), "{cron}");
    assert!(cron.get("unit_row").is_none(), "{cron}");

    // The positive control: the timer's unit row carries the flag.
    let (status, view) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let unit_row = view["unit_states"]
        .as_array()
        .expect("unit_states")
        .iter()
        .find(|s| s["unit"] == "backup.timer")
        .unwrap_or_else(|| panic!("no unit row for backup.timer: {view}"));
    assert_eq!(unit_row["disposition"]["include"], true, "{unit_row}");
    assert!(
        !view.to_string().contains("SystemdTimer"),
        "the view names no timer operation"
    );
}

/// The services and scheduling group toggle reaches the cron job and the
/// timer's unit row, and emits no timer operation.
#[tokio::test]
async fn the_scheduling_group_toggle_emits_no_timer_operation() {
    let state = scheduled_timer_state();
    let (status, body) = post_json(
        &app(state.clone()),
        "/api/batch-toggle/services-scheduling",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = timeline_items(&state);
    assert!(
        items.contains(&inspectah_refine::types::ItemId::CronJob {
            path: TIMER_CRON_PATH.into()
        }),
        "{items:?}"
    );
    assert!(
        items.contains(&inspectah_refine::types::ItemId::Unit {
            unit: "backup.timer".to_owned().try_into().unwrap()
        }),
        "{items:?}"
    );
    let kinds: Vec<serde_json::Value> = items
        .iter()
        .map(|item| serde_json::to_value(item).expect("an item id serializes")["kind"].clone())
        .collect();
    assert!(
        !kinds.contains(&serde_json::json!("SystemdTimer")),
        "{kinds:?}"
    );
}

/// A scheduled section with the cron job of [`scheduled_timer_state`] and
/// its generated unit, a cron job whose file holds no entry, and an at job.
fn scheduled_bulk_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![
            CronJob {
                path: TIMER_CRON_PATH.into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            CronJob {
                path: QUIET_CRON_PATH.into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        generated_timer_units: vec![generated_backup()],
        at_jobs: vec![inspectah_core::types::scheduled::AtJob {
            file: "var/spool/at/a0000101b2c3d4".into(),
            command: "/usr/local/bin/one-off".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// A second "Exclude all" on a section already excluded changes nothing:
/// refused with 422 and recorded nowhere, so the undo cursor stays on the
/// first and the next Undo reverts it.
#[tokio::test]
async fn an_exclude_all_that_changes_nothing_is_422_and_not_recorded() {
    let state = scheduled_bulk_state();
    let api = app(state.clone());
    let exclude_all = || {
        post_json(
            &api,
            "/api/batch-toggle/services-scheduling",
            serde_json::json!({"include": false}),
        )
    };
    let (status, body) = exclude_all().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ops = ops_len(&api).await;
    let cursor = state.session.lock().unwrap().cursor();
    assert_eq!(cursor, 1, "the batch is one step");

    let (status, body) = exclude_all().await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("nothing to change:")),
        "{body}"
    );
    assert_eq!(ops_len(&api).await, ops, "nothing recorded");
    assert_eq!(state.session.lock().unwrap().cursor(), cursor);
}

/// A cron job whose file holds no entry, so it generates no unit.
const QUIET_CRON_PATH: &str = "/etc/cron.d/quiet";

/// What the projected snapshot of `state` exports of `cron-backup`: whether
/// its timer and service are staged, and whether the plan enables the
/// timer from the scheduled section.
fn generated_backup_exported(state: &AppState) -> (bool, bool, bool) {
    use inspectah_pipeline::render::configtree::staged_writes;
    use inspectah_pipeline::render::unit_plan::plan_units;
    let snap = state.session.lock().unwrap().snapshot_projected();
    let staged = staged_writes(&snap);
    let at = |name: &str| {
        staged
            .writes
            .keys()
            .any(|d| d.as_str() == format!("/etc/systemd/system/{name}"))
    };
    let enabled = plan_units(&snap, &staged, &Default::default())
        .scheduled
        .iter()
        .any(|p| p.name().as_str() == "cron-backup.timer");
    (at("cron-backup.timer"), at("cron-backup.service"), enabled)
}

/// § 8 through the production handler: the services and scheduling group
/// toggle emits the operations that change the export, a cron job that
/// generates a unit and the generated-timer row, and none that would be
/// refused, the at job and the cron job that generates nothing. Excluding
/// drops the generated pair and its enable from what the export stages and
/// plans; including again restores them. Presence first.
#[tokio::test]
async fn the_scheduling_group_toggle_carries_and_drops_generated_units() {
    use inspectah_refine::types::ItemId;
    let state = scheduled_bulk_state();
    assert_eq!(generated_backup_exported(&state), (true, true, true));

    let (status, body) = post_json(
        &app(state.clone()),
        "/api/batch-toggle/services-scheduling",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = timeline_items(&state);
    assert_eq!(
        items,
        [
            ItemId::CronJob {
                path: TIMER_CRON_PATH.into()
            },
            ItemId::GeneratedTimer {
                name: "cron-backup".into()
            },
        ],
        "{items:?}"
    );
    assert_eq!(generated_backup_exported(&state), (false, false, false));

    // One undo step carries all three again.
    let (status, body) = post_json(&app(state.clone()), "/api/undo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(generated_backup_exported(&state), (true, true, true));
}

/// A request naming the removed timer operation is refused with the
/// variant named; the same request on the cron job is applied.
#[tokio::test]
async fn api_op_refuses_the_removed_timer_operation() {
    let op = |item_id: serde_json::Value| {
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {"item_id": item_id, "include": false}
        })
    };
    let app = app(scheduled_timer_state());
    let (status, json) = post_json(
        &app,
        "/api/op",
        op(serde_json::json!({"kind": "CronJob", "key": {"path": TIMER_CRON_PATH}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");

    let (status, json) = post_json(
        &app,
        "/api/op",
        op(serde_json::json!({"kind": "SystemdTimer", "key": {"name": "backup"}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert!(
        json["error"]
            .as_str()
            .is_some_and(|e| e.contains("unknown variant `SystemdTimer`")),
        "{json}"
    );
}

/// The generated cron timer in [`generated_collision_state`].
const GENERATED_TIMER: &str = "cron-backup";
/// The flatpak provisioning service inspectah generates.
const FLATPAK_PROVISION: &str = "flatpak-provision.service";

/// A host with a generated cron timer `cron-backup` and an included
/// flatpak application. With `collected`, the host also has a collected
/// unit of each generated unit's name, `cron-backup.timer` and
/// `flatpak-provision.service`, both enabled against a `disable` preset,
/// so both generated requests are declined for the name collision, and a
/// collected `cron-backup` timer row in the scheduled section.
fn generated_collision_state(collected: bool) -> Arc<AppState> {
    use inspectah_core::types::scheduled::GeneratedTimerUnit;
    let mut snap = InspectionSnapshot::new();
    if collected {
        let change = |unit: &str| {
            UnitStateChange::new(
                test_carried_unit(unit.to_owned().try_into().unwrap(), None),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap()
        };
        snap.units = Some(UnitSection {
            state_changes: vec![
                change(&format!("{GENERATED_TIMER}.timer")),
                change(FLATPAK_PROVISION),
            ],
            drop_ins: vec![],
            inventory: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
    }
    // With `collected`, the host's own timer of the generated name is a
    // collected timer row in the scheduled section too.
    let systemd_timers = if collected {
        vec![SystemdTimer {
            name: GENERATED_TIMER.into(),
            on_calendar: "daily".into(),
            exec_start: "/usr/bin/vendor-backup".into(),
            ..Default::default()
        }]
    } else {
        vec![]
    };
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        systemd_timers,
        generated_timer_units: vec![GeneratedTimerUnit {
            name: GENERATED_TIMER.into(),
            cron_expr: "0 2 * * *".into(),
            timer_content: "[Timer]\nOnCalendar=daily\n".into(),
            service_content: "[Service]\nExecStart=/usr/bin/backup\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.containers = Some(ContainerSection {
        flatpak_apps: vec![FlatpakApp {
            app_id: "org.gimp.GIMP".into(),
            origin: "flathub".into(),
            branch: "stable".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// The view's `declined` for a generated `unit` declined for the name
/// collision: the plan's own marker, reason name and text.
fn collision_declined(unit: &str) -> serde_json::Value {
    use inspectah_core::types::units::UnitAction;
    use inspectah_pipeline::render::unit_plan::{OmissionReason, Reservation, declined_line};
    let reason = OmissionReason::GeneratedNameCollision {
        name: unit.to_owned().try_into().unwrap(),
        reserved_by: Reservation::Row,
    };
    let line = declined_line(
        &unit.to_owned().try_into().unwrap(),
        UnitAction::Enable,
        &reason,
    );
    serde_json::json!({
        "renders": "fixme",
        "reason": "GeneratedNameCollision",
        "text": line.text,
    })
}

/// § 11.1 and T21's refine half through the production handlers: a
/// generated cron timer and the flatpak provisioning service, each named
/// for a collected unit, are declined on the scheduled row and on the
/// flatpak row that asked for them, with the plan's reason and text.
/// Control: without the collected units nothing is declined.
#[tokio::test]
async fn a_declined_generated_unit_is_carried_for_its_row() {
    let (status, view) = get_json(&app(generated_collision_state(true)), "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let timer = format!("{GENERATED_TIMER}.timer");
    assert_eq!(
        view["declined_generated"],
        serde_json::json!([
            {
                "row": {"row": "scheduled", "name": GENERATED_TIMER},
                "unit": timer,
                "declined": collision_declined(&timer),
            },
            {
                "row": {"row": "flatpak"},
                "unit": FLATPAK_PROVISION,
                "declined": collision_declined(FLATPAK_PROVISION),
            },
        ]),
        "{view}"
    );
    let text = view["declined_generated"][0]["declined"]["text"]
        .as_str()
        .expect("a text");
    assert!(
        text.starts_with("cron-backup.timer (inspectah generates this unit"),
        "{text}"
    );

    let (status, control) = get_json(&app(generated_collision_state(false)), "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        control["declined_generated"],
        serde_json::json!([]),
        "{control}"
    );
}

/// Every scheduled row of [`scheduled_identity_state`]'s sections
/// response, as `(id, generated_timer)`.
async fn scheduled_rows(state: Arc<AppState>) -> Vec<(String, Option<String>)> {
    let (status, sections) = get_json(&app(state), "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);
    sections
        .as_array()
        .expect("sections is an array")
        .iter()
        .find(|s| s["id"] == "scheduled_tasks")
        .expect("a scheduled_tasks section")["items"]
        .as_array()
        .expect("scheduled items")
        .iter()
        .map(|i| {
            (
                i["id"].as_str().expect("an id").to_owned(),
                i["generated_timer"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

/// A host whose scheduled section holds every pair of rows that once
/// shared an id: a shadowed timer's `/etc` and vendor descriptions, a
/// collected timer named `generated:cron-backup.timer` beside the
/// generated `cron-backup` row, and two generated rows of one name from
/// two lines of one cron file.
fn scheduled_identity_state() -> Arc<AppState> {
    use inspectah_core::types::scheduled::{AtJob, GeneratedTimerUnit};
    let timer = |name: &str, path: &str| SystemdTimer {
        name: name.into(),
        path: path.into(),
        on_calendar: "daily".into(),
        ..Default::default()
    };
    let generated = |command: &str| GeneratedTimerUnit {
        name: "cron-backup".into(),
        cron_expr: "0 2 * * *".into(),
        source_path: "etc/cron.d/backup".into(),
        command: command.into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "/etc/cron.d/backup".into(),
            ..Default::default()
        }],
        systemd_timers: vec![
            timer("backup", "/etc/systemd/system/backup.timer"),
            timer("backup", "/usr/lib/systemd/system/backup.timer"),
            timer(
                "generated:cron-backup",
                "/etc/systemd/system/generated:cron-backup.timer",
            ),
        ],
        at_jobs: vec![AtJob {
            file: "a00001".into(),
            ..Default::default()
        }],
        generated_timer_units: vec![generated("/usr/bin/backup"), generated("/usr/bin/prune")],
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// Each scheduled row's id is its kind and its source: the cron file, the
/// timer file's path, the at job's file, and the generated row's place in
/// the section. No two rows share an id, and only a generated row names
/// the generated unit it is, which is what a decline and the row's
/// control join on.
#[tokio::test]
async fn each_scheduled_row_has_its_own_id() {
    let rows = scheduled_rows(scheduled_identity_state()).await;
    let none = None::<String>;
    let generated = Some("cron-backup".to_owned());
    assert_eq!(
        rows,
        [
            ("cron:/etc/cron.d/backup".to_owned(), none.clone()),
            (
                "timer:/etc/systemd/system/backup.timer".to_owned(),
                none.clone()
            ),
            (
                "timer:/usr/lib/systemd/system/backup.timer".to_owned(),
                none.clone()
            ),
            (
                "timer:/etc/systemd/system/generated:cron-backup.timer".to_owned(),
                none.clone()
            ),
            ("at:a00001".to_owned(), none.clone()),
            ("generated:0:cron-backup".to_owned(), generated.clone()),
            ("generated:1:cron-backup".to_owned(), generated),
        ]
    );
    let mut ids: Vec<&String> = rows.iter().map(|(id, _)| id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), rows.len(), "{rows:?}");
}

/// A timer recorded without its file's path, as an imported snapshot may
/// be, is identified by its name.
#[tokio::test]
async fn a_scheduled_timer_without_a_path_is_identified_by_name() {
    let rows = scheduled_rows(scheduled_timer_state()).await;
    let ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "cron:/etc/cron.d/backup",
            "timer:backup",
            "timer:cleanup",
            "generated:0:cron-backup"
        ]
    );
}

/// A timer template whose instances `a` and `b` are enabled by their links.
fn worker_instances_host() -> unit_hosts::UnitHost {
    let mut host = unit_hosts::UnitHost::new()
        .base_package("glibc")
        .unit("worker@.timer", "indirect")
        .unit("worker@.service", "static")
        .preset("disable *")
        .etc_unit(
            "worker@.timer",
            "[Unit]\nDescription=Worker %i\n[Timer]\nOnCalendar=daily\n\
             [Install]\nWantedBy=timers.target\n",
        )
        .etc_unit(
            "worker@.service",
            "[Service]\nType=oneshot\nExecStart=/usr/local/bin/worker %i\n",
        );
    for instance in ["a", "b"] {
        host = host.link(
            &format!("/etc/systemd/system/timers.target.wants/worker@{instance}.timer"),
            "/etc/systemd/system/worker@.timer",
        );
    }
    host
}

/// An instance timer is described from its template's file, so the
/// template's row and both instances' rows record one `path`. Through the
/// production sections handler each row still has its own id: the
/// template's row, which describes its own file, keeps `timer:<path>`, and
/// an instance's row is identified by that path and its own name.
#[tokio::test]
async fn a_timer_template_and_its_instances_have_their_own_ids() {
    const TEMPLATE_PATH: &str = "etc/systemd/system/worker@.timer";
    let snap = unit_hosts::scan(worker_instances_host());
    let described: Vec<(&str, &str)> = snap
        .scheduled_tasks
        .as_ref()
        .expect("a scheduled section")
        .systemd_timers
        .iter()
        .map(|t| (t.name.as_str(), t.path.as_str()))
        .collect();
    assert_eq!(
        described,
        [
            ("worker@", TEMPLATE_PATH),
            ("worker@a", TEMPLATE_PATH),
            ("worker@b", TEMPLATE_PATH),
        ],
        "presence: the collector records the template's path for each"
    );
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(unit_hosts::session(&snap))),
    });
    let ids: Vec<String> = scheduled_rows(state)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        ids,
        [
            format!("timer:{TEMPLATE_PATH}"),
            format!(r#"timer-instance:["{TEMPLATE_PATH}","worker@a"]"#),
            format!(r#"timer-instance:["{TEMPLATE_PATH}","worker@b"]"#),
        ]
    );
}

/// A `SetInclude` on `item_id` through `/api/op`.
async fn set_include(
    app: &axum::Router,
    item_id: serde_json::Value,
    include: bool,
) -> (StatusCode, serde_json::Value) {
    post_json(
        app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {"item_id": item_id, "include": include}
        }),
    )
    .await
}

/// D1 through the production handlers: a generated timer row is decided
/// on its own row. The view carries its state, excluding it takes its
/// enable out of the export preview, and including it again brings the
/// enable back. Excluding its cron job excludes it with the job, and the
/// view names that job; including the generated row is then refused.
#[tokio::test]
async fn a_generated_timer_row_is_decided_on_its_row() {
    let app = app(scheduled_timer_state());
    let generated = serde_json::json!({"kind": "GeneratedTimer", "key": {"name": "cron-backup"}});
    let enable = "cron-backup.timer";

    let (status, view) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        view["generated_timers"],
        serde_json::json!([{
            "name": "cron-backup",
            "disposition": {"kind": "decided", "include": true, "edited": false},
            "level": "plain",
            "advisories": []
        }])
    );
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(preview.contains(enable), "{preview}");

    let (status, view) = set_include(&app, generated.clone(), false).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view["generated_timers"][0]["disposition"]["include"], false,
        "{view}"
    );
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(!preview.contains(enable), "{preview}");

    let (status, view) = set_include(&app, generated.clone(), true).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view["generated_timers"][0]["disposition"]["include"], true,
        "{view}"
    );
    let preview = view["containerfile_preview"].as_str().expect("a preview");
    assert!(preview.contains(enable), "{preview}");

    let cron = serde_json::json!({"kind": "CronJob", "key": {"path": TIMER_CRON_PATH}});
    let (status, view) = set_include(&app, cron, false).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view["generated_timers"],
        serde_json::json!([{
            "name": "cron-backup",
            "disposition": {
                "kind": "decided",
                "include": false,
                "reason": {"kind": "cron_job_excluded", "cron_job": TIMER_CRON_PATH},
                "edited": true
            },
            "level": "plain",
            "advisories": [],
            "cron_job_excluded": TIMER_CRON_PATH
        }])
    );
    let (status, json) = set_include(&app, generated, true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
}

/// D4 through the production handlers: an included unmanaged file under
/// `/etc/systemd/system` carries the stager's `withheld` on its row, by the
/// row's own path as recorded. Controls: an unmanaged file elsewhere is
/// written and has none, and an excluded file at a unit path offers
/// nothing to withhold.
#[tokio::test]
async fn an_unmanaged_file_at_a_unit_path_is_withheld_on_its_row() {
    use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
    const UNIT_PATH: &str = "/etc/systemd/system/backup.service";
    // The same directory spelled with an interior `.`, as an imported
    // snapshot may record it: the row keeps that spelling.
    const DOTTED_UNIT_PATH: &str = "/etc/systemd/./system/report.service";
    const EXCLUDED_UNIT_PATH: &str = "/etc/systemd/system/other.service";
    const OPT_PATH: &str = "/opt/app/bin/run";
    let file = |path: &str, disposition: Disposition| UnmanagedFile {
        path: path.into(),
        size: 10,
        disposition,
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        withheld: Vec::new(),
        items: vec![
            file(UNIT_PATH, Disposition::included()),
            file(DOTTED_UNIT_PATH, Disposition::included()),
            file(EXCLUDED_UNIT_PATH, Disposition::excluded()),
            file(OPT_PATH, Disposition::included()),
        ],
        usr_entries: Vec::new(),
        total_size: 40,
        total_count: 4,
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));
    let (status, view) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let rows: Vec<&serde_json::Value> = view["unmanaged_files"]
        .as_array()
        .expect("unmanaged_files")
        .iter()
        .flat_map(|g| g["items"].as_array().expect("group items").iter())
        .collect();
    let row = |path: &str| {
        *rows
            .iter()
            .find(|r| r["path"] == path)
            .unwrap_or_else(|| panic!("no unmanaged row {path}: {view}"))
    };

    let withheld = &row(UNIT_PATH)["withheld"];
    assert_eq!(withheld["outcome"], "withheld", "{withheld}");
    assert_eq!(withheld["why"], "UnmanagedUnitPath", "{withheld}");
    assert!(
        withheld["text"].as_str().is_some_and(
            |t| t.contains("an unmanaged file is not written under /etc/systemd/system")
        ),
        "{withheld}"
    );
    assert_eq!(
        row(DOTTED_UNIT_PATH)["withheld"]["why"],
        "UnmanagedUnitPath",
        "{}",
        row(DOTTED_UNIT_PATH)
    );
    assert!(row(OPT_PATH).get("withheld").is_none(), "{}", row(OPT_PATH));
    assert!(
        row(EXCLUDED_UNIT_PATH).get("withheld").is_none(),
        "{}",
        row(EXCLUDED_UNIT_PATH)
    );
}

/// Two cron sources that generate one name, `/etc/cron.d/crontab` and
/// `/etc/crontab`, in the given order. Both generated records are
/// included.
fn two_source_generated_state(first: &str, second: &str) -> Arc<AppState> {
    use inspectah_core::types::scheduled::GeneratedTimerUnit;
    let generated = |source: &str| GeneratedTimerUnit {
        name: "cron-crontab".into(),
        cron_expr: "0 2 * * *".into(),
        source_path: source.trim_start_matches('/').into(),
        timer_content: "[Timer]\nOnCalendar=*-*-* 02:00:00\n[Install]\nWantedBy=timers.target\n"
            .into(),
        service_content: "[Service]\nType=oneshot\nExecStart=/usr/local/bin/job.sh\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    let cron = |path: &str| CronJob {
        path: path.into(),
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![cron(first), cron(second)],
        generated_timer_units: vec![generated(first), generated(second)],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// Two cron sources generate `cron-crontab`; only `/etc/cron.d/crontab` is
/// excluded. The other record still exports the timer's files and enable,
/// so the row says included and offers exclude, whichever record comes
/// first. Excluding the name takes the enable out; including it again is
/// refused while the one source is excluded.
#[tokio::test]
async fn a_generated_name_with_one_included_source_shows_included() {
    const EXCLUDED: &str = "/etc/cron.d/crontab";
    const INCLUDED: &str = "/etc/crontab";
    let enable = "cron-crontab.timer";
    let generated = serde_json::json!({"kind": "GeneratedTimer", "key": {"name": "cron-crontab"}});
    for (first, second) in [(EXCLUDED, INCLUDED), (INCLUDED, EXCLUDED)] {
        let app = app(two_source_generated_state(first, second));
        let cron = serde_json::json!({"kind": "CronJob", "key": {"path": EXCLUDED}});
        let (status, view) = set_include(&app, cron, false).await;
        assert_eq!(status, StatusCode::OK, "{view}");

        let row = &view["generated_timers"];
        assert_eq!(row.as_array().map(Vec::len), Some(1), "{row}");
        assert_eq!(
            row[0]["disposition"]["include"], true,
            "order {first} then {second}: {row}"
        );
        assert_eq!(row[0]["cron_job_excluded"], EXCLUDED, "{row}");
        let preview = view["containerfile_preview"].as_str().expect("a preview");
        assert!(
            preview.contains(enable),
            "the export still enables it: {preview}"
        );
        assert!(
            preview.contains("COPY config/etc/systemd/system/ /etc/systemd/system/"),
            "the export still copies its files: {preview}"
        );

        let (status, view) = set_include(&app, generated.clone(), false).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(
            view["generated_timers"][0]["disposition"]["include"], false,
            "{view}"
        );
        let preview = view["containerfile_preview"].as_str().expect("a preview");
        assert!(!preview.contains(enable), "{preview}");

        let (status, json) = set_include(&app, generated.clone(), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    }
}

/// Path of the advisory config entry in [`advisory_state`].
const ADVISORY_CONFIG_PATH: &str = "/etc/init.d/legacy-app";

/// Session state carrying one modernization advisory config entry.
fn advisory_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: ADVISORY_CONFIG_PATH.into(),
            kind: ConfigFileKind::Unowned,
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    inspectah_core::types::AdvisoryType::Modernization,
                    "sysvinit script — port to a systemd unit",
                )),
            },
            ..Default::default()
        }],
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// A refused toggle is a client-side contract violation, not a server fault.
/// Both non-toggleable dispositions must say so with a status the frontend
/// can branch on — 500 reads as "inspectah broke" and hides the reason.
#[tokio::test]
async fn set_include_on_advisory_returns_422() {
    let app = app(advisory_state());
    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Config", "key": {"path": ADVISORY_CONFIG_PATH}},
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let message = json["error"]
        .as_str()
        .expect("error body carries a message");
    assert!(
        message.contains(ADVISORY_CONFIG_PATH),
        "the refusal must name the item it refused: {message}"
    );
    assert!(
        message.contains("advisory"),
        "the refusal must say why the item is not toggleable: {message}"
    );
}

/// "Exclude all" on a section whose every row is advisory resolves no
/// target. It is refused with 422, as the row-level advisory op is, and
/// records nothing: a 200 here would let the sidebar announce an exclusion
/// that never happened.
#[tokio::test]
async fn batch_exclude_with_no_decided_row_returns_422() {
    let state = advisory_state();
    let api = app(state.clone());
    for slug in ["config", "system-config"] {
        let (status, json) = post_json(
            &api,
            &format!("/api/batch-toggle/{slug}"),
            serde_json::json!({"include": false}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{slug}: {json}");
        let message = json["error"]
            .as_str()
            .expect("error body carries a message");
        assert!(message.contains("advisory"), "{slug}: {message}");
        assert!(
            message.contains(slug),
            "the refusal names the slug: {message}"
        );
    }
    assert_eq!(ops_len(&api).await, 0, "nothing is recorded");
    let generation = state.session.lock().unwrap().generation();
    assert_eq!(generation, 0, "the session is unchanged");
}

/// The view sends, for every slug "Exclude all" accepts, how many rows it
/// would exclude, so the sidebar offers the action only where a row can
/// move. Reference-only groups and non-triage sections are not listed.
#[tokio::test]
async fn view_counts_the_rows_each_exclude_all_would_exclude() {
    let (status, view) = get_json(&app(advisory_state()), "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let targets = view["batch_exclude_targets"]
        .as_object()
        .expect("the view lists the batch targets");
    assert_eq!(
        targets["config"], 0,
        "an advisory row is no target: {targets:?}"
    );
    assert_eq!(targets["system-config"], 0, "{targets:?}");
    assert!(targets.contains_key("packages-group"), "{targets:?}");
    assert_eq!(
        targets["kernel_boot"], 0,
        "Kernel & Boot holds no decision row"
    );
    for absent in ["network-group", "storage-group", "secrets", "network"] {
        assert!(!targets.contains_key(absent), "{absent}: {targets:?}");
    }

    let (status, view) = get_json(&app(test_state()), "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let config = view["batch_exclude_targets"]["config"]
        .as_u64()
        .expect("a count for config");
    assert!(config > 0, "a decided config row is a target: {view}");
}

#[tokio::test]
async fn set_include_on_inventory_returns_422() {
    let app = app(test_state());
    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "NMConnection", "key": {"path": "/etc/NetworkManager/system-connections/eth0.nmconnection"}},
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let message = json["error"]
        .as_str()
        .expect("error body carries a message");
    assert!(
        message.contains("inventory"),
        "the refusal must say why the item is not toggleable: {message}"
    );
}

#[tokio::test]
async fn apply_unknown_target_returns_422() {
    let app = app(test_state());
    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Package", "key": {"name": "nonexistent", "arch": "x86_64"}},
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(json.get("error").is_some());
}

#[tokio::test]
async fn api_op_accepts_ungroup_directive() {
    use inspectah_core::types::rpm::InstalledGroup;

    // Build a snapshot with an installed group so UngroupGroup has a valid target
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "podman".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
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
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "View",
            "directive": "UngroupGroup",
            "group_name": "Container Management"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The response should include a generation bump
    assert_eq!(json["generation"], 1);
}

/// § 8.12: `SetInclude(Group, false)` on a group whose sole effective member
/// is already excluded is refused with 422, not silently accepted with 200
/// and no recorded change (item 1.9).
#[tokio::test]
async fn set_include_group_already_excluded_returns_422_and_records_nothing() {
    use inspectah_core::types::rpm::InstalledGroup;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "podman".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            disposition: Disposition::excluded(),
            ..Default::default()
        }],
        installed_groups: Some(vec![InstalledGroup {
            name: "Container Management".into(),
            members: vec!["podman".into()],
            ..Default::default()
        }]),
        ..Default::default()
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    let (_, ops_before) = get_json(&app, "/api/ops").await;

    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Group", "key": {"name": "Container Management"}},
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json["error"],
        "nothing to change: all 1 effective members of 'Container Management' are already excluded"
    );

    let (_, ops_after) = get_json(&app, "/api/ops").await;
    assert_eq!(
        ops_before, ops_after,
        "a refused op must not appear in the timeline"
    );
}

#[tokio::test]
async fn api_op_rejects_unknown_timeline_kind() {
    let app = app(test_state());
    let (status, json) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Unknown",
            "foo": "bar"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(json.get("error").is_some());
}

#[tokio::test]
async fn undo_on_fresh_session_returns_409() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/undo")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn redo_on_fresh_session_returns_409() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/redo")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn ops_returns_array() {
    let app = app(test_state());
    let (status, json) = get_json(&app, "/api/ops").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.is_array());
    assert_eq!(json.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn changes_returns_summary() {
    let app = app(test_state());
    let (status, json) = get_json(&app, "/api/changes").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["is_dirty"], false);
}

#[tokio::test]
async fn tarball_with_stale_generation_returns_409() {
    let app = app(test_state());
    let (status, json) =
        post_json(&app, "/api/tarball", serde_json::json!({"generation": 999})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The server expected its own generation, 0, and got the client's.
    assert_eq!(
        json["error"].as_str().unwrap(),
        "stale generation: expected 0, got 999"
    );
}

#[tokio::test]
async fn tarball_with_malformed_body_returns_400() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/tarball")
                .header("content-type", "application/json")
                .body(Body::from("not valid json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn tarball_with_empty_body_returns_400() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/tarball")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn apply_malformed_json_returns_400_json() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/op")
                .header("content-type", "application/json")
                .body(Body::from("not json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json.get("error").is_some(),
        "error response must be JSON with 'error' field"
    );
}

#[tokio::test]
async fn evil_origin_post_rejected() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/undo")
                .header("origin", "http://evil.example.com")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// Browsers send `Origin: null` from a sandboxed iframe, a `data:` URL or
/// after a cross-origin redirect. It is a present, foreign origin, not an
/// absent one, so it must not take the no-Origin path that `curl` uses.
#[tokio::test]
async fn null_origin_post_rejected() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/undo")
                .header("origin", "null")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// Set in the child of [`origin_guard_logs_one_line_per_refused_write`].
const ORIGIN_LOG_CHILD_ENV: &str = "INSPECTAH_ORIGIN_LOG_CHILD";

/// The origin guard writes one stderr line for each write it refuses and
/// none for a write or a read it lets through. The test harness captures
/// a test's stderr where no test can read it, so the requests run in a
/// child process of this binary and the line count is taken from its
/// stderr.
#[test]
fn origin_guard_logs_one_line_per_refused_write() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "api_test::origin_guard_logs_one_line_per_refused_write_child",
            "--ignored",
            "--nocapture",
        ])
        .env(ORIGIN_LOG_CHILD_ENV, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "the child failed:\n{stdout}\n{stderr}"
    );
    let refused: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("refused "))
        .collect();
    assert_eq!(
        refused,
        [
            "refused POST /api/undo: Origin \"http://localhost:9000\" is not this server's \
             origin; open the page at http://localhost:8642",
            "refused DELETE /api/upload-rpm/tool-a/x86_64: Origin \"null\" is not this \
             server's origin; open the page at http://localhost:8642",
        ],
        "stderr:\n{stderr}"
    );
}

/// The child of [`origin_guard_logs_one_line_per_refused_write`]: two
/// refused writes, then a write with the served origin, one with none and
/// a read with a foreign one, none of which the guard refuses.
#[tokio::test]
#[ignore = "run by origin_guard_logs_one_line_per_refused_write, which reads its stderr"]
async fn origin_guard_logs_one_line_per_refused_write_child() {
    assert!(
        std::env::var_os(ORIGIN_LOG_CHILD_ENV).is_some(),
        "run by the parent test"
    );
    let app = app(test_state());
    for (method, uri, origin, status) in [
        (
            "POST",
            "/api/undo",
            Some("http://localhost:9000"),
            StatusCode::FORBIDDEN,
        ),
        (
            "DELETE",
            "/api/upload-rpm/tool-a/x86_64",
            Some("null"),
            StatusCode::FORBIDDEN,
        ),
        (
            "POST",
            "/api/undo",
            Some("http://localhost:8642"),
            StatusCode::CONFLICT,
        ),
        ("POST", "/api/undo", None, StatusCode::CONFLICT),
        (
            "GET",
            "/api/health",
            Some("http://localhost:9000"),
            StatusCode::OK,
        ),
    ] {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        let body = if method == "GET" {
            Body::empty()
        } else {
            Body::from("{}")
        };
        let response = app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{method} {uri} from {origin:?}");
    }
}

#[tokio::test]
async fn matching_origin_post_allowed() {
    let app = app(test_state());
    // Undo on fresh session returns 409 (nothing to undo), but NOT 403.
    // This proves the origin guard passed.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/undo")
                .header("origin", "http://localhost:8642")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn undo_without_json_body_returns_400() {
    let app = app(test_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/undo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

// --- Phase 4 endpoint tests ------------------------------------------------

async fn post_raw(app: &axum::Router, path: &str, body: serde_json::Value) -> StatusCode {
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
    response.status()
}

/// Build a snapshot with representative data across all 9 context sections.
fn rich_snapshot() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();

    snap.meta.insert(
        "hostname".to_string(),
        serde_json::json!("testhost.example.com"),
    );
    snap.os_release = Some(OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version: "9.4 (Plow)".into(),
        version_id: "9.4".into(),
        id: "rhel".into(),
        pretty_name: "Red Hat Enterprise Linux 9.4 (Plow)".into(),
        ..Default::default()
    });

    snap.units = Some(UnitSection {
        state_changes: vec![{
            let mut change = UnitStateChange::new(
                test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                inspectah_core::types::units::UnitState::Enabled,
                Some(inspectah_core::types::units::PresetDefault::Disable),
            )
            .unwrap();
            change.disposition = Disposition::excluded();
            change
        }],
        drop_ins: vec![
            SystemdDropIn {
                unit: "httpd.service".into(),
                path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
                content: "[Service]\nLimitNOFILE=65535".into(),
                ..Default::default()
            },
            SystemdDropIn {
                unit: "standalone.service".into(),
                path: "/etc/systemd/system/standalone.service.d/custom.conf".into(),
                content: "[Unit]\nAfter=network.target".into(),
                ..Default::default()
            },
        ],
        inventory: vec![
            UnitInventoryEntry {
                unit: "sshd.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Enabled,
                preset: None,
            },
            UnitInventoryEntry {
                unit: "cups.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Disabled,
                preset: None,
            },
        ],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });

    snap.containers = Some(ContainerSection {
        quadlet_units: vec![QuadletUnit {
            name: "myapp.container".into(),
            image: "quay.io/myorg/myapp:latest".into(),
            path: "/etc/containers/systemd/myapp.container".into(),
            content: "[Container]\nImage=quay.io/myorg/myapp:latest".into(),
            ..Default::default()
        }],
        compose_files: vec![ComposeFile {
            path: "/opt/compose/docker-compose.yml".into(),
            images: vec![ComposeService {
                service: "web".into(),
                image: "nginx:latest".into(),
            }],
            ..Default::default()
        }],
        running_containers: vec![RunningContainer {
            id: "abc123".into(),
            name: "redis".into(),
            image: "redis:7".into(),
            status: "running".into(),
            ..Default::default()
        }],
        flatpak_apps: vec![FlatpakApp {
            app_id: "org.gimp.GIMP".into(),
            origin: "flathub".into(),
            branch: "stable".into(),
            ..Default::default()
        }],
    });

    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({"name": "admin", "uid": 1000})],
        groups: vec![serde_json::json!({"name": "wheel", "gid": 10})],
        sudoers_rules: vec!["admin ALL=(ALL) NOPASSWD:ALL".into()],
        ..Default::default()
    });

    snap.network = Some(NetworkSection {
        connections: vec![NMConnection {
            name: "eth0".into(),
            conn_type: "ethernet".into(),
            method: "auto".into(),
            ..Default::default()
        }],
        firewall_zones: vec![FirewallZone {
            name: "public".into(),
            services: vec!["ssh".into(), "http".into()],
            ports: vec!["8080/tcp".into()],
            ..Default::default()
        }],
        firewall_direct_rules: vec![FirewallDirectRule {
            ipv: "ipv4".into(),
            table: "filter".into(),
            chain: "INPUT".into(),
            priority: "0".into(),
            args: "-p tcp --dport 9090 -j ACCEPT".into(),
            ..Default::default()
        }],
        hosts_additions: vec!["192.168.1.100 myhost".into()],
        proxy: vec![ProxyEntry {
            source: "/etc/environment".into(),
            line: "HTTP_PROXY=http://proxy:8080".into(),
        }],
        ..Default::default()
    });

    snap.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: "/dev/sda1".into(),
            mount_point: "/boot".into(),
            fstype: "xfs".into(),
            options: "defaults".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: "/etc/cron.d/backup".into(),
            source: "0 2 * * * root /usr/local/bin/backup.sh".into(),
            ..Default::default()
        }],
        systemd_timers: vec![SystemdTimer {
            name: "logrotate.timer".into(),
            on_calendar: "daily".into(),
            exec_start: "/usr/sbin/logrotate".into(),
            description: "Daily log rotation".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    snap.kernel_boot = Some(KernelBootSection {
        cmdline: "quiet crashkernel=auto".into(),
        ..Default::default()
    });

    // The kernel module config is a `config.files` entry; the Kernel &
    // Boot section points at it.
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/modules-load.d/custom.conf".into(),
            kind: ConfigFileKind::Unowned,
            category: ConfigCategory::KernelModule,
            content: "br_netfilter".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });

    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![
            NonRpmItem {
                name: "myapp-venv".into(),
                path: "/opt/myapp/venv".into(),
                method: "pip".into(),
                confidence: "high".into(),
                lang: "python".into(),
                version: "3.11".into(),
                packages: vec![
                    PipPackage {
                        name: "requests".into(),
                        version: "2.31.0".into(),
                        pinned: false,
                    },
                    PipPackage {
                        name: "flask".into(),
                        version: "3.0.0".into(),
                        pinned: false,
                    },
                ],
                ..Default::default()
            },
            NonRpmItem {
                name: "node-app".into(),
                path: "/opt/node-app".into(),
                method: "binary".into(),
                confidence: "medium".into(),
                lang: "javascript".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    snap.selinux = Some(SelinuxSection {
        mode: inspectah_core::types::selinux::SelinuxModes::Host(
            inspectah_core::types::selinux::HostSelinuxMode {
                configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                ..Default::default()
            },
        ),
        fips_mode: Some(true),
        custom_modules: vec![local_module("my_policy")],
        fcontext_rules: vec![FcontextRule::Label {
            spec: "/opt/app(/.*)?".into(),
            file_type: FcontextFileType::All,
            context: SelinuxContext {
                user: "system_u".into(),
                role: "object_r".into(),
                type_: "httpd_sys_content_t".into(),
                level: Some("s0".into()),
            },
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }],
        ..Default::default()
    });

    snap
}

fn rich_state() -> Arc<AppState> {
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(rich_snapshot()))),
    })
}

#[tokio::test]
async fn sections_returns_eight_sections() {
    let app = app(rich_state());
    let (status, json) = get_json(&app, "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);

    let sections = json.as_array().expect("sections is an array");
    // Users & groups moved to ViewResponse, version_changes retired: 8
    // sections.
    assert_eq!(sections.len(), 8, "exactly 8 context sections");

    let ids: Vec<&str> = sections.iter().filter_map(|s| s["id"].as_str()).collect();
    assert!(ids.contains(&"units"));
    assert!(ids.contains(&"containers"));
    assert!(ids.contains(&"network"));
    assert!(ids.contains(&"storage"));
    assert!(ids.contains(&"scheduled_tasks"));
    assert!(ids.contains(&"non_rpm_software"));
    assert!(ids.contains(&"kernel_boot"));
    assert!(ids.contains(&"selinux"));
}

#[tokio::test]
async fn sections_items_have_required_fields() {
    let app = app(rich_state());
    let (_, json) = get_json(&app, "/api/snapshot/sections").await;

    let sections = json.as_array().unwrap();
    for section in sections {
        assert!(section.get("id").is_some(), "section must have id");
        assert!(
            section.get("display_name").is_some(),
            "section {} must have display_name",
            section["id"]
        );
        let items = section["items"].as_array().expect("items must be array");
        for item in items {
            assert!(item.get("id").is_some(), "item must have id");
            assert!(item.get("title").is_some(), "item must have title");
            assert!(
                item.get("searchable_text").is_some(),
                "item must have searchable_text"
            );
        }
    }
}

#[tokio::test]
async fn sections_empty_snapshot_returns_empty_items() {
    // A bare snapshot with no sections set — all 8 sections should exist
    // but with empty items vecs.
    let snap = InspectionSnapshot::new();
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let (status, json) = get_json(&app, "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);

    let sections = json.as_array().unwrap();
    // Users & groups moved to ViewResponse, version_changes retired: 8 sections remain.
    assert_eq!(sections.len(), 8);
    for section in sections {
        let items = section["items"].as_array().unwrap();
        assert!(
            items.is_empty(),
            "section '{}' should have no items on empty snapshot",
            section["id"]
        );
    }
}

#[tokio::test]
async fn viewed_roundtrip() {
    let state = rich_state();
    let app = app(state);

    // Initially no viewed items
    let (status, json) = get_json(&app, "/api/viewed").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["ids"].as_array().unwrap().len(), 0);

    // Mark an item as viewed
    let status = post_raw(
        &app,
        "/api/viewed",
        serde_json::json!({"id": "units:httpd.service"}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A mount row, by the JSON id the Storage section gives it.
    let mount_id = r#"storage:["fstab","/boot",0]"#;
    let status = post_raw(&app, "/api/viewed", serde_json::json!({"id": mount_id})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Verify both are returned
    let (status, json) = get_json(&app, "/api/viewed").await;
    assert_eq!(status, StatusCode::OK);
    let ids = json["ids"].as_array().unwrap();
    assert_eq!(ids.len(), 2);
    let id_strs: Vec<&str> = ids.iter().filter_map(|v| v.as_str()).collect();
    assert!(id_strs.contains(&"units:httpd.service"));
    assert!(id_strs.contains(&mount_id));
}

#[tokio::test]
async fn viewed_idempotent() {
    let state = rich_state();
    let app = app(state);

    // Mark the same item twice
    post_raw(
        &app,
        "/api/viewed",
        serde_json::json!({"id": "units:httpd.service"}),
    )
    .await;
    post_raw(
        &app,
        "/api/viewed",
        serde_json::json!({"id": "units:httpd.service"}),
    )
    .await;

    let (_, json) = get_json(&app, "/api/viewed").await;
    let ids = json["ids"].as_array().unwrap();
    assert_eq!(ids.len(), 1, "duplicate viewed marks should be idempotent");
}

#[tokio::test]
async fn viewed_malformed_body_returns_400() {
    let app = app(rich_state());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/viewed")
                .header("content-type", "application/json")
                .body(Body::from("not json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn health_extended_fields() {
    let state = rich_state();
    let app = app(state);
    let (status, json) = get_json(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "ok");

    // Host object structure
    let host = json.get("host").expect("health must have 'host' object");
    assert_eq!(host["hostname"], "testhost.example.com");
    assert_eq!(
        host["os_name"], "Red Hat Enterprise Linux 9.4 (Plow)",
        "os_name uses pretty_name"
    );
    // version_id "9.4" already appears in pretty_name, so deduplicate_version
    // returns "" to avoid redundancy in the UI.
    assert_eq!(
        host["os_version"], "",
        "os_version is empty when version_id is already in os_name"
    );
    assert_eq!(host["os_id"], "rhel");
    assert!(host.get("system_type").is_some());
    assert_eq!(
        host["schema_version"],
        inspectah_core::snapshot::SCHEMA_VERSION
    );
    assert!(json.get("completeness").is_some());
}

#[tokio::test]
async fn health_minimal_snapshot() {
    // health endpoint should work even with empty meta and no os_release
    let app = app(test_state());
    let (status, json) = get_json(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "ok");

    let host = json.get("host").expect("health must have 'host' object");
    assert_eq!(host["hostname"], "");
    assert_eq!(host["os_name"], "");
    assert_eq!(host["os_version"], "");
    assert_eq!(host["os_id"], "");
    assert_eq!(
        host["schema_version"],
        inspectah_core::snapshot::SCHEMA_VERSION
    );
}

#[tokio::test]
async fn view_response_repo_groups_include_tier() {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
            PackageEntry {
                name: "epel-release".into(),
                arch: "noarch".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "epel".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);

    let groups = json["repo_groups"]
        .as_array()
        .expect("repo_groups must be array");
    let appstream = groups
        .iter()
        .find(|g| g["section_id"] == "appstream")
        .unwrap();
    assert_eq!(appstream["tier"], "distro");

    let epel = groups.iter().find(|g| g["section_id"] == "epel").unwrap();
    assert_eq!(epel["tier"], "third_party");
}

#[tokio::test]
async fn view_response_excludes_leaf_dep_tree() {
    let app = app(test_state());
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        json.get("leaf_dep_tree").is_none(),
        "leaf_dep_tree should no longer appear in view response"
    );
}

// -- Task 7: the member-based repo no-op rule, wire-level (§ 3.2, § 8.8) -----

/// A `Verified` "vendor" repo with two actionable, unlocked members ("a",
/// "b"), included by default: against the empty base both normalize to
/// Site -> leaf -> included (no `leaf_packages` means every Site package
/// defaults to leaf).
fn vendor_repo_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = inspectah_core::baseline::BaselineData {
        image_digest: "sha256:test".into(),
        packages: std::collections::BTreeMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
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
        repo_files: vec![inspectah_core::types::rpm::RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

async fn post_set_include_pkg(
    app: &axum::Router,
    name: &str,
    arch: &str,
    include: bool,
) -> (StatusCode, serde_json::Value) {
    post_json(
        app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Package", "key": {"name": name, "arch": arch}},
                "include": include
            }
        }),
    )
    .await
}

async fn post_set_include_repo(
    app: &axum::Router,
    path: &str,
    include: bool,
) -> (StatusCode, serde_json::Value) {
    post_json(
        app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Repo", "key": {"path": path}},
                "include": include
            }
        }),
    )
    .await
}

async fn ops_len(app: &axum::Router) -> usize {
    let (_, json) = get_json(app, "/api/ops").await;
    json.as_array().expect("/api/ops is an array").len()
}

/// § 5.3 of the repo ownership spec, state (a): kept, both members
/// individually excluded. Excluding moves the decision and drops the file,
/// so it is accepted; a second exclude, with no member included and
/// nothing more to drop, is refused with its text and records nothing.
#[tokio::test]
async fn set_include_repo_state_a_accepted_and_refused() {
    let app = app(vendor_repo_state());
    post_set_include_pkg(&app, "a", "x86_64", false).await;
    post_set_include_pkg(&app, "b", "x86_64", false).await;
    let before = ops_len(&app).await;

    let (status, _) = post_set_include_repo(&app, "vendor", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ops_len(&app).await, before + 1);

    let (status, json) = post_set_include_repo(&app, "vendor", false).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json["error"],
        "nothing to change: repo 'vendor' is already excluded, with no effective member \
         included and nothing more to drop"
    );
    assert_eq!(
        ops_len(&app).await,
        before + 1,
        "a refused op must not record"
    );
}

/// State (b): excluded, both members individually included. Including
/// moves the decision and brings the file back, so it is accepted; a
/// second include is refused.
#[tokio::test]
async fn set_include_repo_state_b_accepted_and_refused() {
    let app = app(vendor_repo_state());
    post_set_include_repo(&app, "vendor", false).await;
    post_set_include_pkg(&app, "a", "x86_64", true).await;
    post_set_include_pkg(&app, "b", "x86_64", true).await;
    let before = ops_len(&app).await;

    let (status, _) = post_set_include_repo(&app, "vendor", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ops_len(&app).await, before + 1);

    let (status, json) = post_set_include_repo(&app, "vendor", true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json["error"],
        "nothing to change: repo 'vendor' is already kept, with its files and keys carried"
    );
    assert_eq!(
        ops_len(&app).await,
        before + 1,
        "a refused op must not record"
    );
}

/// Position 26 reopened: a repo whose members are all locked still decides
/// its file. Including a kept, carried repo is refused; excluding it is
/// accepted; a repo with no control at all is refused with
/// `nothing to decide`. The wire `error` is the error.rs prefix
/// ("nothing to change: ") plus the `NoopTarget` message in full.
#[tokio::test]
async fn set_include_repo_with_no_effective_member_returns_422_in_both_directions() {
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
        repo_files: vec![inspectah_core::types::rpm::RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let before = ops_len(&app).await;

    let (status, json) = post_set_include_repo(&app, "vendor", true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json["error"],
        "nothing to change: repo 'vendor' is already kept, with its files and keys carried"
    );
    assert_eq!(ops_len(&app).await, before, "a refused op must not record");

    let (status, _) = post_set_include_repo(&app, "vendor", false).await;
    assert_eq!(status, StatusCode::OK);

    for include in [true, false] {
        let (status, json) = post_set_include_repo(&app, "nosuch", include).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            json["error"],
            "nothing to change: nothing to decide in 'nosuch': no effective member and no \
             file or key the export can carry"
        );
    }
}

/// § 8.12's second API line, owned by this task: `SetInclude(Repo)` on an
/// `Incomplete` repo with at least one effective member returns 200 --
/// Task 5 made `validate_target` accept `Incomplete`, and this is the
/// wire-level proof that the new provenance value is not refused.
#[tokio::test]
async fn set_include_repo_on_incomplete_provenance_with_effective_member_returns_200() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = inspectah_core::baseline::BaselineData {
        image_digest: "sha256:test".into(),
        packages: std::collections::BTreeMap::new(),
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
            name: "a".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "vendor".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        // No baseurl/metalink/mirrorlist -> Incomplete, not Verified.
        repo_files: vec![inspectah_core::types::rpm::RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    let (status, _) = post_set_include_repo(&app, "vendor", false).await;
    assert_eq!(status, StatusCode::OK);
}

// --- build_web_sections unit tests --------------------------------------------

/// A local module named `name` with a one-line CIL.
fn local_module(name: &str) -> inspectah_core::types::selinux::LocalModule {
    inspectah_core::types::selinux::LocalModule {
        name: inspectah_core::types::selinux::ModuleName::try_from(name.to_string())
            .expect("a module name"),
        cil: format!("(type {name}_t)\n"),
        redacted: false,
        aggregate: None,
    }
}

#[test]
fn normalize_services_maps_state_changes_with_dropins() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let svc = sections.iter().find(|s| s.id == "units").unwrap();

    // httpd.service state_change (with folded drop-in detail)
    let httpd = svc.items.iter().find(|i| i.id == "httpd.service").unwrap();
    assert_eq!(httpd.title, "httpd.service");
    assert!(
        httpd.subtitle.as_ref().unwrap().contains("enabled"),
        "subtitle should contain current_state"
    );
    assert!(
        httpd
            .subtitle
            .as_ref()
            .unwrap()
            .contains("diverges from preset"),
        "subtitle should indicate preset divergence"
    );
    assert!(
        httpd.detail.is_some(),
        "httpd should have drop-in content folded in"
    );

    // standalone drop-in (no matching state_change, not in enabled/disabled)
    let standalone = svc
        .items
        .iter()
        .find(|i| i.id.contains("standalone.service"))
        .unwrap();
    assert_eq!(standalone.subtitle.as_deref(), Some("drop-in override"));

    // enabled inventory entry with no preset
    let sshd = svc.items.iter().find(|i| i.id == "sshd.service").unwrap();
    assert_eq!(sshd.subtitle.as_deref(), Some("enabled (no preset rule)"));

    // disabled inventory entry with no preset
    let cups = svc.items.iter().find(|i| i.id == "cups.service").unwrap();
    assert_eq!(cups.subtitle.as_deref(), Some("disabled (no preset rule)"));
}

#[test]
fn normalize_containers_maps_all_types() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let ctr = sections.iter().find(|s| s.id == "containers").unwrap();

    assert_eq!(ctr.items.len(), 4, "quadlet + compose + running + flatpak");

    // QuadletUnit
    let quadlet = ctr
        .items
        .iter()
        .find(|i| i.id == "myapp.container")
        .unwrap();
    assert_eq!(
        quadlet.subtitle.as_deref(),
        Some("quay.io/myorg/myapp:latest")
    );

    // ComposeFile
    let compose = ctr
        .items
        .iter()
        .find(|i| i.id == "/opt/compose/docker-compose.yml")
        .unwrap();
    assert_eq!(compose.title, "docker-compose.yml");

    // RunningContainer
    let running = ctr.items.iter().find(|i| i.id == "abc123").unwrap();
    assert_eq!(running.title, "redis");
    assert!(running.subtitle.as_ref().unwrap().contains("redis:7"));

    // FlatpakApp
    let flatpak = ctr.items.iter().find(|i| i.id == "org.gimp.GIMP").unwrap();
    assert_eq!(flatpak.subtitle.as_deref(), Some("flathub/stable"));
}

#[test]
fn build_web_sections_excludes_users_groups() {
    // Users & groups data moved to ViewResponse.users_groups_decisions.
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    assert!(
        sections.iter().all(|s| s.id != "users_groups"),
        "users_groups section should no longer appear in build_web_sections"
    );
}

#[test]
fn normalize_network_maps_connections_and_firewall() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let net = sections.iter().find(|s| s.id == "network").unwrap();

    // Top-level items should be empty (using subsections)
    assert!(net.items.is_empty());

    // Helper to find item across all subsections
    let find_item = |id: &str| {
        net.subsections
            .iter()
            .flat_map(|s| &s.items)
            .find(|i| i.id == id)
    };

    // NMConnection (in connections subsection)
    let eth0 = find_item("eth0").unwrap();
    assert!(eth0.subtitle.as_ref().unwrap().contains("ethernet"));

    // FirewallZone (in firewall subsection)
    let public = find_item("public").unwrap();
    assert!(
        public.subtitle.as_ref().unwrap().contains("ssh"),
        "zone subtitle should summarize services"
    );

    // FirewallDirectRule (in firewall subsection)
    let direct = find_item("ipv4:INPUT:0").unwrap();
    assert_eq!(direct.title, "INPUT");

    // hosts_additions (in dns_hosts subsection)
    let hosts = find_item("192.168.1.100 myhost").unwrap();
    assert_eq!(hosts.subtitle.as_deref(), Some("hosts"));

    // ProxyEntry (in proxy subsection)
    let proxy = net
        .subsections
        .iter()
        .flat_map(|s| &s.items)
        .find(|i| i.id.contains("/etc/environment"))
        .unwrap();
    assert!(proxy.subtitle.as_ref().unwrap().contains("HTTP_PROXY"));
}

#[test]
fn normalize_storage_maps_fstab() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let stor = sections.iter().find(|s| s.id == "storage").unwrap();

    let fstab = stor
        .subsections
        .iter()
        .find(|s| s.id == "fstab")
        .expect("the fstab subsection");
    let boot = fstab.items.iter().find(|i| i.title == "/boot").unwrap();
    assert!(boot.subtitle.as_ref().unwrap().contains("xfs"));
    assert_eq!(boot.detail.as_deref(), Some("defaults"));
}

#[test]
fn normalize_scheduled_tasks_maps_cron_and_timers() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let sched = sections.iter().find(|s| s.id == "scheduled_tasks").unwrap();

    assert_eq!(sched.items.len(), 2, "1 cron + 1 timer");

    let cron = sched
        .items
        .iter()
        .find(|i| i.id == "cron:/etc/cron.d/backup")
        .unwrap();
    assert_eq!(cron.title, "backup");

    let timer = sched
        .items
        .iter()
        .find(|i| i.id == "timer:logrotate.timer")
        .unwrap();
    assert_eq!(timer.subtitle.as_deref(), Some("daily"));
}

#[test]
fn normalize_selinux_includes_mode_and_modules() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let se = sections.iter().find(|s| s.id == "selinux").unwrap();

    // Mode item
    let mode = se.items.iter().find(|i| i.id == "selinux_mode").unwrap();
    assert_eq!(mode.title, "SELinux mode");
    assert_eq!(mode.subtitle.as_deref(), Some("enforcing"));

    // FIPS mode item
    let fips = se.items.iter().find(|i| i.id == "fips_mode").unwrap();
    assert_eq!(fips.subtitle.as_deref(), Some("enabled"));

    // custom_modules
    let module = se.items.iter().find(|i| i.id == "my_policy").unwrap();
    assert_eq!(module.subtitle.as_deref(), Some("custom module"));

    // fcontext_rules
    let fcontext = se.items.iter().find(|i| i.id.contains("/opt/app")).unwrap();
    assert_eq!(fcontext.subtitle.as_deref(), Some("fcontext"));
}

#[test]
fn normalize_kernel_boot_maps_cmdline_and_config_pointers() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let kb = sections.iter().find(|s| s.id == "kernel_boot").unwrap();

    // Items are now in subsections
    let defaults = kb
        .subsections
        .iter()
        .find(|s| s.id == "defaults_context")
        .unwrap();
    let customizations = kb
        .subsections
        .iter()
        .find(|s| s.id == "customizations")
        .unwrap();

    let cmdline = defaults.items.iter().find(|i| i.id == "cmdline").unwrap();
    assert_eq!(cmdline.title, "Kernel cmdline");
    assert!(cmdline.detail.as_ref().unwrap().contains("quiet"));

    // A sysctl key is not a decision: no row stands for one.
    assert!(
        !customizations.items.iter().any(|i| i.id == "kernel.sysrq"),
        "no sysctl key row: {:?}",
        customizations.items
    );

    // The modules-load.d row points at the Configuration Files row that
    // decides the file. Its title is the whole path: two files named
    // `custom.conf` read alike as basenames.
    let modload = customizations
        .items
        .iter()
        .find(|i| i.id.contains("custom.conf"))
        .unwrap();
    assert_eq!(modload.title, "/etc/modules-load.d/custom.conf");
    assert_eq!(
        modload.subtitle.as_deref(),
        Some("decided under Configuration Files")
    );
    assert!(
        modload.detail.is_none(),
        "the content belongs to the row that can be decided"
    );
}

#[test]
fn normalize_non_rpm_maps_packages_and_version() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let nrpm = sections
        .iter()
        .find(|s| s.id == "non_rpm_software")
        .unwrap();

    assert_eq!(nrpm.items.len(), 2, "2 non-rpm items");

    // Item with pip packages — detail should list packages, not path
    let venv = nrpm.items.iter().find(|i| i.id == "myapp-venv").unwrap();
    let detail = venv.detail.as_ref().unwrap();
    assert!(
        detail.contains("requests==2.31.0"),
        "detail should include pip package name+version"
    );
    assert!(
        detail.contains("flask==3.0.0"),
        "detail should include all pip packages"
    );
    // searchable_text should include version
    assert!(
        venv.searchable_text.contains("3.11"),
        "searchable_text should include version when non-empty"
    );

    // Item without packages — detail should fall back to path
    let node = nrpm.items.iter().find(|i| i.id == "node-app").unwrap();
    assert_eq!(
        node.detail.as_deref(),
        Some("/opt/node-app"),
        "detail should fall back to path when no packages"
    );
    // Empty version should not add trailing space to searchable_text
    assert!(
        !node.searchable_text.ends_with(' '),
        "no trailing space in searchable_text when version is empty"
    );
}

#[test]
fn normalize_non_rpm_empty_section() {
    // Snapshot with no non-rpm data
    let snap = InspectionSnapshot::new();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    let nrpm = sections
        .iter()
        .find(|s| s.id == "non_rpm_software")
        .unwrap();
    assert!(nrpm.items.is_empty());
}

#[test]
fn build_web_sections_section_count_and_ids() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());
    // Users & groups moved to ViewResponse, version_changes retired: 8 sections remain.
    assert_eq!(sections.len(), 8, "exactly 8 context sections");

    let expected_ids = [
        "units",
        "containers",
        "network",
        "storage",
        "scheduled_tasks",
        "non_rpm_software",
        "kernel_boot",
        "selinux",
    ];
    for (i, expected) in expected_ids.iter().enumerate() {
        assert_eq!(
            sections[i].id, *expected,
            "section {} should be '{}'",
            i, expected
        );
    }
}

#[test]
fn build_web_sections_item_counts() {
    let snap = rich_snapshot();
    let session = RefineSession::new(snap);
    let sections = build_web_sections(&session.reference());

    // Verify non-zero item counts for sections with data
    let svc = sections.iter().find(|s| s.id == "units").unwrap();
    assert!(
        !svc.items.is_empty(),
        "services should have items from rich_snapshot"
    );

    let nrpm = sections
        .iter()
        .find(|s| s.id == "non_rpm_software")
        .unwrap();
    assert_eq!(nrpm.items.len(), 2, "non_rpm_software should have 2 items");
}

#[tokio::test]
async fn health_pretty_name_fallback_to_name() {
    // When pretty_name is empty, os_name should fall back to name
    let mut snap = InspectionSnapshot::new();
    let release = OsRelease {
        name: "Fedora Linux".into(),
        pretty_name: "".into(),
        version_id: "41".into(),
        id: "fedora".into(),
        ..Default::default()
    };
    snap.target_image = inspectah_core::test_support::target_for(&release);
    snap.baseline = inspectah_core::test_support::empty_base(release.clone());
    snap.os_release = Some(release);
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);
    let (_, json) = get_json(&app, "/api/health").await;
    let host = json.get("host").unwrap();
    assert_eq!(host["os_name"], "Fedora Linux", "should fall back to name");
    assert_eq!(host["os_version"], "41");
    assert_eq!(host["os_id"], "fedora");
}

// --- Service subsection tests ------------------------------------------------

fn service_subsection_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.baseline.packages = inspectah_core::test_support::base_packages(["firewalld"]);
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "custom-app".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            disposition: Disposition::excluded(),
            source_repo: "appstream".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(
                test_carried_unit(
                    "custom-app.service".to_owned().try_into().unwrap(),
                    Some("custom-app".into()),
                ),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap(),
            UnitStateChange::new(
                test_carried_unit(
                    "sssd-kcm.service".to_owned().try_into().unwrap(),
                    Some("sssd".into()),
                ),
                UnitState::Disabled,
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
    });
    snap.warnings.push(Warning {
        inspector: "units".into(),
        message: "unit linked.service has state 'linked'".into(),
        severity: Some(WarningSeverity::Warning),
        extra: std::collections::BTreeMap::from([
            ("unit".into(), serde_json::json!("linked.service")),
            ("raw_state".into(), serde_json::json!("linked")),
        ]),
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

#[tokio::test]
async fn sections_include_service_subsections() {
    let app = app(service_subsection_state());
    let (status, json) = get_json(&app, "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);

    let sections = json.as_array().unwrap();
    let svc = sections.iter().find(|s| s["id"] == "units").unwrap();

    let subsections = svc["subsections"]
        .as_array()
        .expect("subsections must be array");
    // At minimum, omissions and warnings should be present from the fixture.
    // Advisory subsection is validated in the handler unit test (before
    // RefineSession normalization can reclassify package include flags).
    assert!(
        subsections.iter().any(|s| s["id"] == "omitted_services"),
        "omitted_services subsection must be present"
    );
    assert!(
        subsections.iter().any(|s| s["id"] == "service_warnings"),
        "service_warnings subsection must be present"
    );

    // Verify subsection items have the right shape
    for sub in subsections {
        assert!(sub.get("id").is_some(), "subsection must have id");
        assert!(
            sub.get("display_name").is_some(),
            "subsection must have display_name"
        );
        let sub_items = sub["items"]
            .as_array()
            .expect("subsection items must be array");
        for item in sub_items {
            assert!(item.get("id").is_some(), "subsection item must have id");
            assert!(
                item.get("title").is_some(),
                "subsection item must have title"
            );
        }
    }
}

/// An omitted service is found by the reason its subtitle gives, so a
/// search for "excluded" finds a unit omitted because its package was.
#[tokio::test]
async fn an_omitted_service_is_searchable_by_its_reason() {
    let app = app(service_subsection_state());
    let (status, json) = get_json(&app, "/api/snapshot/sections").await;
    assert_eq!(status, StatusCode::OK);

    let svc = json
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "units")
        .expect("units section");
    let omitted = svc["subsections"]
        .as_array()
        .expect("subsections must be array")
        .iter()
        .find(|s| s["id"] == "omitted_services")
        .expect("omitted_services subsection");
    let item = omitted["items"]
        .as_array()
        .expect("items must be array")
        .iter()
        .find(|i| i["title"] == "custom-app.service")
        .expect("custom-app.service is omitted");
    let subtitle = item["subtitle"].as_str().expect("subtitle");
    let searchable = item["searchable_text"].as_str().expect("searchable_text");
    assert!(
        subtitle.contains("excluded"),
        "fixture: the reason is the package's exclusion, got {subtitle:?}"
    );
    assert!(
        searchable.contains(subtitle),
        "search text {searchable:?} must carry the reason {subtitle:?}"
    );
}

// --- Embedded asset resolution tests -----------------------------------------

#[test]
fn embedded_assets_include_prefixed_files() {
    use inspectah_web::assets::StaticAssets;

    let asset_files: Vec<String> = StaticAssets::iter()
        .filter(|path| path.starts_with("assets/"))
        .map(|path| path.to_string())
        .collect();

    assert!(
        !asset_files.is_empty(),
        "rust-embed must include files under the assets/ prefix"
    );

    // Every assets/* file must be resolvable via StaticAssets::get with the
    // full prefix — this is the invariant the fallback handler relies on.
    for file in &asset_files {
        assert!(
            StaticAssets::get(file).is_some(),
            "StaticAssets::get({:?}) must resolve",
            file
        );
    }
}

#[test]
fn embedded_assets_include_index_html() {
    use inspectah_web::assets::StaticAssets;

    assert!(
        StaticAssets::get("index.html").is_some(),
        "index.html must be embedded at the root of ui/dist/"
    );
}

#[tokio::test]
async fn fallback_serves_asset_files() {
    use inspectah_web::assets::StaticAssets;

    // Dynamically discover a JS asset — Vite hashes change every build.
    let js_asset = StaticAssets::iter()
        .find(|path| path.starts_with("assets/") && path.ends_with(".js"))
        .expect("at least one assets/*.js file must be embedded");

    let app = app(test_state());

    // Request the discovered JS asset via /assets/ path.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/{}", js_asset))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "/assets/<file> must resolve via fallback"
    );

    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("javascript"),
        "JS asset must have a javascript content-type, got: {}",
        content_type
    );
}

#[tokio::test]
async fn fallback_serves_spa_for_unknown_paths() {
    let app = app(test_state());

    // A path that is neither an API route nor an embedded file should get
    // index.html (SPA client-side routing).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/some/client/route")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "unknown paths should fall back to index.html"
    );

    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("text/html"),
        "SPA fallback must serve text/html, got: {}",
        content_type
    );
}

/// An unknown API path answers 404 with the API's JSON error, whatever the
/// method, so a client that reads only the status sees the miss. Only page
/// requests fall back to the app.
#[tokio::test]
async fn unknown_api_paths_return_json_404_not_the_app() {
    for (method, path) in [
        ("GET", "/api/nope"),
        ("DELETE", "/api/upload-rpm/only-one-segment"),
        ("POST", "/api/nope/deeper"),
        ("GET", "/api"),
    ] {
        let response = app(test_state())
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            content_type.contains("application/json"),
            "{method} {path} must answer JSON, got: {content_type}"
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json["error"].is_string(), "{method} {path}: {json}");
    }

    // A page path that only starts with the same letters is still a page.
    let response = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/apiary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "/apiary is a page path");
}

// --- Locked-item API contract test -------------------------------------------

/// Build an AppState with an anaconda-sourced platform-plumbing package,
/// which the scan's defaults lock as `installer_platform`.
fn locked_package_state() -> Arc<AppState> {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "grub2-efi-aa64-cdboot".into(),
            arch: "aarch64".into(),
            state: PackageState::Added,
            source_repo: "anaconda".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.units = Some(UnitSection {
        state_changes: vec![],
        inventory: vec![],
        drop_ins: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![],
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(scanned(snap)))),
    })
}

/// Every op on a locked row is refused with 422 and
/// `{"error": "row_locked", "item_id": ...}`, and changes nothing:
/// `SetInclude` either way and the three variant ops (spec § 9.1).
#[tokio::test]
async fn op_on_locked_row_is_422() {
    let item_id = serde_json::json!({
        "kind": "Package",
        "key": {"name": "grub2-efi-aa64-cdboot", "arch": "aarch64"}
    });
    let hash = "0".repeat(64);
    let ops = [
        serde_json::json!({"op": "SetInclude", "target": {"item_id": item_id, "include": true}}),
        serde_json::json!({"op": "SetInclude", "target": {"item_id": item_id, "include": false}}),
        serde_json::json!({"op": "SelectVariant", "target": {"item_id": item_id, "target": hash}}),
        serde_json::json!({
            "op": "EditVariant",
            "target": {"item_id": item_id, "content": "x\n", "based_on": null}
        }),
        serde_json::json!({"op": "DiscardVariant", "target": {"item_id": item_id, "variant": hash}}),
    ];
    for op in ops {
        let state = locked_package_state();
        let app = app(state.clone());
        let mut entry = op.clone();
        entry["kind"] = "Op".into();
        let (status, json) = post_json(&app, "/api/op", entry).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{op}: {json}");
        assert_eq!(
            json,
            serde_json::json!({"error": "row_locked", "item_id": item_id}),
            "{op}"
        );

        let (_, view) = get_json(&app, "/api/view").await;
        assert_eq!(view["generation"], 0, "{op}: nothing changed");
        let session = state.session.lock().unwrap();
        let projected = session.snapshot_projected();
        let pkg = &projected.rpm.as_ref().unwrap().packages_added[0];
        assert!(pkg.disposition.is_locked(), "{op}: the lock stands");
    }
}

// --- Package group and provenance API tests ---------------------------------

#[tokio::test]
async fn api_view_includes_package_groups() {
    use inspectah_core::types::rpm::InstalledGroup;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "gcc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "make".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::Locked {
                    reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
                },
                ..Default::default()
            },
            // An optional member the export installs by name, from the
            // repo that served it, so it is counted.
            PackageEntry {
                name: "valgrind".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            },
        ],
        installed_groups: Some(vec![InstalledGroup {
            name: "Development Tools".into(),
            members: vec!["gcc".into(), "make".into()],
            optional_installed: vec!["valgrind".into()],
            membership: inspectah_core::types::rpm::GroupMembership::Verified { missing: vec![] },
        }]),
        ..Default::default()
    });
    // Include the optional member so the count has one to find.
    let mut session = RefineSession::new(snap);
    session
        .apply(inspectah_refine::types::RefinementOp::SetInclude {
            item_id: inspectah_refine::types::ItemId::Package {
                name: "valgrind".into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: false,
        })
        .unwrap();
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    });
    let app = app(state);

    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);

    let groups = json["package_groups"]
        .as_array()
        .expect("package_groups must be array");
    assert_eq!(groups.len(), 1, "one installed group");
    assert_eq!(groups[0]["name"], "Development Tools");
    assert_eq!(groups[0]["member_count"], 2);
    assert_eq!(groups[0]["optional_spillover_count"], 1);

    // Render state reflects the session's classification of members.
    let state = groups[0]["render_state"].as_str().unwrap();
    assert!(
        ["renderable", "excluded", "ungrouped", "degraded"].contains(&state),
        "render_state must be a known state, got: {state}"
    );

    let members = groups[0]["members"].as_array().expect("members array");
    assert_eq!(members.len(), 2);
    // Each member has the expected shape
    for m in members {
        assert!(m.get("name").is_some());
        assert!(m.get("locked").is_some());
        assert!(m["overlap_groups"].is_array());
    }
}

#[tokio::test]
async fn api_view_populates_optional_spillover_provenance() {
    use inspectah_core::types::rpm::InstalledGroup;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "gcc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "valgrind".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        installed_groups: Some(vec![InstalledGroup {
            name: "Development Tools".into(),
            members: vec!["gcc".into()],
            optional_installed: vec!["valgrind".into()],
            membership: inspectah_core::types::rpm::GroupMembership::Verified { missing: vec![] },
        }]),
        ..Default::default()
    });
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);

    let provenances = json
        .get("package_provenances")
        .expect("package_provenances field");
    let valgrind_prov = provenances
        .get("valgrind.x86_64")
        .expect("valgrind should have provenance");
    assert_eq!(valgrind_prov["kind"], "optional_spillover");
    assert_eq!(valgrind_prov["group_name"], "Development Tools");
}

#[tokio::test]
async fn api_view_populates_ungrouped_member_provenance() {
    use inspectah_core::types::rpm::InstalledGroup;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "podman".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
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
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    // Apply UngroupGroup directive
    let (status, _) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "View",
            "directive": "UngroupGroup",
            "group_name": "Container Management"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Now GET /api/view — podman should have ungrouped_member provenance
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);

    let provenances = json
        .get("package_provenances")
        .expect("package_provenances field");
    let podman_prov = provenances
        .get("podman.x86_64")
        .expect("podman should have provenance after ungroup");
    assert_eq!(podman_prov["kind"], "ungrouped_member");
    assert_eq!(podman_prov["group_name"], "Container Management");

    // Verify group render_state is ungrouped
    let groups = json["package_groups"].as_array().unwrap();
    let cm = groups
        .iter()
        .find(|g| g["name"] == "Container Management")
        .unwrap();
    assert_eq!(cm["render_state"], "ungrouped");
}

#[tokio::test]
async fn api_ops_returns_timeline_entries_with_active_flag() {
    use inspectah_core::types::rpm::InstalledGroup;

    // Build a snapshot with a package and a group
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "podman".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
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
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    let app = app(state);

    // Apply an op
    let (status, _) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {
                    "kind": "Package",
                    "key": {"name": "podman", "arch": "x86_64"}
                },
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Apply a view directive
    let (status, _) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "View",
            "directive": "UngroupGroup",
            "group_name": "Container Management"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // GET /api/ops — should return timeline entries with active: true
    let (status, json) = get_json(&app, "/api/ops").await;
    assert_eq!(status, StatusCode::OK);

    let entries = json.as_array().expect("ops should be an array");
    assert!(
        !entries.is_empty(),
        "timeline should have at least one entry"
    );

    // Verify the View directive entry has correct structure
    let view_entry = entries.iter().find(|e| e["kind"] == "View");
    assert!(view_entry.is_some(), "timeline should contain a View entry");
    let view_entry = view_entry.unwrap();
    assert_eq!(view_entry["directive"], "UngroupGroup");
    assert_eq!(view_entry["group_name"], "Container Management");
    assert_eq!(view_entry["active"], true);

    // Undo the directive
    let (status, _) = post_json(&app, "/api/undo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);

    // GET /api/ops again — the entry should now have active: false
    let (status, json) = get_json(&app, "/api/ops").await;
    assert_eq!(status, StatusCode::OK);

    let entries = json.as_array().expect("ops should be an array");
    let view_entry = entries.iter().find(|e| e["kind"] == "View").unwrap();

    // Entry now inactive (in redo tail)
    assert_eq!(view_entry["active"], false);
}

// -- /api/upload-rpm -------------------------------------------------------

const UPLOAD_BOUNDARY: &str = "inspectah-test-boundary";

/// The upload directory's name under the test's temporary directory. It is
/// a subdirectory so a test can prove nothing escaped into the parent.
const UPLOAD_SUBDIR: &str = "snap-uploads";

/// One repo-less `epel-release` at 9-11.el9 and one repo-less
/// `custom-tool`, staging into a directory that does not exist yet.
fn upload_state() -> (Arc<AppState>, tempfile::TempDir) {
    upload_state_for(vec![
        PackageEntry {
            name: "epel-release".into(),
            version: "9".into(),
            release: "11.el9".into(),
            arch: "noarch".into(),
            disposition: Disposition::included(),
            repoless_annotation: "No repo source".into(),
            ..Default::default()
        },
        PackageEntry {
            name: "custom-tool".into(),
            version: "1.0".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            disposition: Disposition::included(),
            repoless_annotation: "No repo source".into(),
            ..Default::default()
        },
    ])
}

/// `packages_added`, staging into a directory that does not exist yet.
fn upload_state_for(packages_added: Vec<PackageEntry>) -> (Arc<AppState>, tempfile::TempDir) {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added,
        ..Default::default()
    });
    let tmp = tempfile::tempdir().unwrap();
    let mut session = RefineSession::new(snap);
    session.set_upload_dir(tmp.path().join(UPLOAD_SUBDIR));
    (
        Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        }),
        tmp,
    )
}

/// One multipart part: the `Content-Disposition` value verbatim, and the
/// body bytes.
type MultipartPart = (Vec<u8>, Vec<u8>);

fn part(disposition: &str, content: &[u8]) -> MultipartPart {
    (disposition.as_bytes().to_vec(), content.to_vec())
}

/// A `file` part whose filename is `name`, quoted as a browser sends it.
fn file_part(name: &str, content: &[u8]) -> MultipartPart {
    part(
        &format!("form-data; name=\"file\"; filename=\"{name}\""),
        content,
    )
}

/// A test RPM whose header is the package `filename` names, with
/// `payload` after the header so two uploads of one package can differ.
/// A NEVRA filename names its own package; the permalink filename
/// `epel-release-latest-9.noarch.rpm`, in either case, carries
/// `epel-release-9-12.el9`.
fn rpm(filename: &str, payload: &[u8]) -> Vec<u8> {
    let package = if filename.eq_ignore_ascii_case("epel-release-latest-9.noarch.rpm") {
        TestRpm::new("epel-release", "9", "12.el9", "noarch")
    } else {
        let parsed = inspectah_core::rpm_filename::RpmFilename::parse_untrusted(filename)
            .unwrap_or_else(|| panic!("{filename} is no NEVRA"));
        let version_release = parsed
            .version_release
            .unwrap_or_else(|| panic!("{filename} carries no version"));
        let (version, release) = version_release
            .rsplit_once('-')
            .unwrap_or_else(|| panic!("{filename} carries no release"));
        TestRpm::new(&parsed.name, version, release, &parsed.arch)
    };
    package.payload(payload).bytes()
}

fn multipart_body(parts: &[MultipartPart]) -> Vec<u8> {
    let mut body = Vec::new();
    for (disposition, content) in parts {
        body.extend_from_slice(format!("--{UPLOAD_BOUNDARY}\r\nContent-Disposition: ").as_bytes());
        body.extend_from_slice(disposition);
        body.extend_from_slice(b"\r\nContent-Type: application/x-rpm\r\n\r\n");
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{UPLOAD_BOUNDARY}--\r\n").as_bytes());
    body
}

fn upload_request(body: Body) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/upload-rpm")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={UPLOAD_BOUNDARY}"),
        )
        .body(body)
        .unwrap()
}

async fn post_upload_body(app: &axum::Router, body: Body) -> (StatusCode, serde_json::Value) {
    let response = app.clone().oneshot(upload_request(body)).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

async fn post_upload(
    app: &axum::Router,
    parts: &[MultipartPart],
) -> (StatusCode, serde_json::Value) {
    post_upload_body(app, Body::from(multipart_body(parts))).await
}

/// Every entry in `dir`, sorted. Empty when the directory does not exist.
fn dir_entries(dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn part_files(dir: &std::path::Path) -> Vec<String> {
    dir_entries(dir)
        .into_iter()
        .filter(|n| n.starts_with(".upload-") && n.ends_with(".part"))
        .collect()
}

async fn view(app: &axum::Router) -> serde_json::Value {
    let (status, body) = get_json(app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    body
}

/// The `PackageEntry` the view carries for a package name.
fn view_package(view: &serde_json::Value, name: &str) -> serde_json::Value {
    view["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["entry"]["name"] == name)
        .unwrap_or_else(|| panic!("no package {name} in the view"))["entry"]
        .clone()
}

#[tokio::test]
async fn upload_filename_rule_at_the_handler() {
    // § 8.2: each name is refused with 400 naming the rule, with nothing
    // in the upload directory and the view generation unchanged.
    let over_long = format!("{}.rpm", "a".repeat(197)); // 201 bytes
    let rejected = [
        "epel-release-9$(id)-1.noarch.rpm",
        "epel-release 9-1.noarch.rpm",
        "epel-release-9-1.noarch (1).rpm",
        "../x.rpm",
        "..\\x.rpm",
        "/etc/x.rpm",
        ".epel-release-9-1.noarch.rpm",
        over_long.as_str(),
    ];
    for name in rejected {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);
        let generation_before = view(&app).await["generation"].clone();

        let (status, body) = post_upload(&app, &[file_part(name, b"an rpm")]).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .starts_with("filename rejected: staged filename "),
            "{name}: {body}"
        );
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "{name}");
        assert_eq!(view(&app).await["generation"], generation_before, "{name}");
    }

    // The header forms a browser can send that carry no usable filename,
    // and the field-count and field-name rules. Each is 400 with nothing
    // staged; the reason differs, so only the status and the filesystem
    // are asserted here.
    let mut invalid_utf8 = b"form-data; name=\"file\"; filename=\"a".to_vec();
    invalid_utf8.push(0xFF);
    invalid_utf8.extend_from_slice(b"-1-1.noarch.rpm\"");
    let malformed: Vec<(&str, Vec<MultipartPart>)> = vec![
        (
            "a percent-encoded newline",
            vec![part(
                "form-data; name=\"file\"; filename*=UTF-8''epel-release-9-1%0ARUN%20id.noarch.rpm",
                b"an rpm",
            )],
        ),
        (
            "a percent-encoded carriage return",
            vec![part(
                "form-data; name=\"file\"; filename*=UTF-8''epel-release-9-1%0D.noarch.rpm",
                b"an rpm",
            )],
        ),
        (
            "an invalid UTF-8 filename",
            vec![(invalid_utf8, b"an rpm".to_vec())],
        ),
        (
            "two fields",
            vec![
                file_part(
                    "epel-release-9-12.el9.noarch.rpm",
                    &rpm("epel-release-9-12.el9.noarch.rpm", b"first"),
                ),
                file_part(
                    "epel-release-latest-9.noarch.rpm",
                    &rpm("epel-release-latest-9.noarch.rpm", b"second"),
                ),
            ],
        ),
        (
            "a field not named file",
            vec![part(
                "form-data; name=\"rpm\"; filename=\"epel-release-9-12.el9.noarch.rpm\"",
                b"an rpm",
            )],
        ),
        (
            "a file field with no filename",
            vec![part("form-data; name=\"file\"", b"an rpm")],
        ),
        ("no field at all", vec![]),
    ];
    for (label, parts) in malformed {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);
        let generation_before = view(&app).await["generation"].clone();

        let (status, body) = post_upload(&app, &parts).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "{label}");
        assert_eq!(view(&app).await["generation"], generation_before, "{label}");
    }

    // Accepted (200): the seven names of § 8.2, each staged under the name
    // it was sent with.
    let accepted = [
        "epel-release-9-12.el9.noarch.rpm",
        "epel-release-latest-9.noarch.rpm",
        "google-chrome-stable_current_x86_64.rpm",
        "libstdc++-devel-11-1.el9.x86_64.rpm",
        "foo-1.0~rc1-1.fc40.x86_64.rpm",
        "foo-1.2^20240101git1-1.fc40.x86_64.rpm",
        "X-1-1.noarch.RPM",
    ];
    for name in accepted {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);
        // A name that names a package carries that package; the rest
        // carry one no fixture package is.
        let bytes = if name.starts_with("epel-release") {
            rpm("epel-release-latest-9.noarch.rpm", b"")
        } else {
            TestRpm::new("units", "2.21", "5.el9", "noarch").bytes()
        };

        let (status, body) = post_upload(&app, &[file_part(name, &bytes)]).await;

        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body["staged_as"], name, "{name}");
        assert_eq!(dir_entries(&dir), vec![name.to_string()], "{name}");
    }
}

#[tokio::test]
async fn rejected_name_reaches_neither_the_filesystem_nor_the_containerfile() {
    // The assertion at the staging boundary: a name the allowlist refuses
    // must not reach disk by any route, and must leave the Containerfile
    // naming nothing. `commit` takes a `StagedName`, so the rename cannot
    // be reached with an unvalidated name at all; this proves it through
    // the one route a real rejected name arrives by.
    for name in ["epel-release-9$(id)-1.noarch.rpm", "../x.rpm"] {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);
        let before = view(&app).await;

        let (status, _) = post_upload(&app, &[file_part(name, b"an rpm")]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");

        // Nothing staged, no part file, and nothing written beside the
        // directory either: `../x.rpm` is rejected, never stripped to
        // `x.rpm` and never placed one level up.
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "{name}");
        assert_eq!(
            dir_entries(tmp.path()),
            vec![UPLOAD_SUBDIR.to_string()],
            "{name}"
        );

        // Nothing recorded on the package, so nothing can render.
        let after = view(&app).await;
        assert_eq!(after["generation"], before["generation"], "{name}");
        let pkg = view_package(&after, "epel-release");
        assert_eq!(pkg["uploaded"], serde_json::Value::Null, "{name}");
        assert_eq!(pkg["cache_path"], serde_json::Value::Null, "{name}");

        let containerfile = after["containerfile_preview"].as_str().unwrap();
        assert!(
            !containerfile.contains("COPY repoless-packages/"),
            "{name}: {containerfile}"
        );
        assert!(!containerfile.contains("$("), "{name}");
        assert!(!containerfile.contains("x.rpm"), "{name}");
        assert!(
            containerfile.contains("# MANUAL: epel-release"),
            "{name}: the package is still waiting for an RPM"
        );
    }

    // The control: the same assertions against an accepted name, so the
    // Containerfile half of this test can fail. The `COPY` names the
    // staged filename, which is what makes the half above mean anything:
    // before the export verified staged names, no staged name reached a
    // `COPY` at all and "a rejected one does not" was true for free.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);
    let (status, _) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        dir_entries(&dir),
        vec!["epel-release-9-12.el9.noarch.rpm".to_string()]
    );
    include_package(&app, "epel-release", "noarch").await;
    let after = view(&app).await;
    let pkg = view_package(&after, "epel-release");
    assert_eq!(pkg["uploaded"], true);
    assert_eq!(
        pkg["cache_path"],
        dir.join("epel-release-9-12.el9.noarch.rpm")
            .to_string_lossy()
            .as_ref()
    );
    // Full-line equality, not `contains`: the pre-excluded form of this
    // same package renders `# COPY repoless-packages/... /tmp/`, which
    // contains the substring, so a substring search cannot tell a build
    // step from advice about one.
    let preview = after["containerfile_preview"].as_str().unwrap();
    assert!(
        preview
            .lines()
            .any(|l| l == "COPY repoless-packages/epel-release-9-12.el9.noarch.rpm /tmp/"),
        "{preview}"
    );
}

// -- upload header check ---------------------------------------------------
//
// The header, not the filename, says what an upload is (Mark Russell,
// 2026-12-20). `upload_state` holds `epel-release-9-11.el9.noarch` and
// `custom-tool-1.0-1.el9.x86_64`, both repo-less.

/// The preview's comment line for an uploaded package's version.
fn uploaded_version_line(preview: &str) -> Option<&str> {
    preview.lines().find(|l| l.starts_with("# uploaded "))
}

#[tokio::test]
async fn an_upload_whose_header_contradicts_its_filename_is_refused() {
    // The measured case: the right filename carrying another package.
    // Each is 422, nothing is staged, and the target shows no upload.
    let cases: [(&str, TestRpm, &str); 3] = [
        (
            "custom-tool-1.0-1.el9.x86_64.rpm",
            TestRpm::new("units", "2.21", "5.el9", "x86_64"),
            "units-2.21-5.el9.x86_64",
        ),
        (
            // Another target's bytes under this target's name.
            "epel-release-9-11.el9.noarch.rpm",
            TestRpm::new("custom-tool", "1.0", "1.el9", "x86_64"),
            "custom-tool-1.0-1.el9.x86_64",
        ),
        (
            // A noarch build does not satisfy an arch-specific target.
            "custom-tool-1.0-1.el9.x86_64.rpm",
            TestRpm::new("custom-tool", "1.0", "1.el9", "noarch"),
            "custom-tool-1.0-1.el9.noarch",
        ),
    ];
    for (filename, rpm, found) in cases {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);

        let (status, body) = post_upload(&app, &[file_part(filename, &rpm.bytes())]).await;

        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{filename}: {body}"
        );
        let error = body["error"].as_str().unwrap();
        assert!(error.contains(found), "{filename}: {error}");
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "{filename}");
        let view = view(&app).await;
        for name in ["epel-release", "custom-tool"] {
            assert_ne!(view_package(&view, name)["uploaded"], true, "{filename}");
        }
    }
}

/// A matched upload means the export can install the package, so the
/// `unknown_provenance` warning no longer applies: the row is sent at
/// `plain` with no reason, and an include needs no acknowledgement. The
/// server records that include unacknowledged, which is what tells it
/// apart from an operator's confirmation: it holds only while the upload
/// does. A refused upload keeps the warning.
#[tokio::test]
async fn a_matched_upload_clears_the_unknown_provenance_warning() {
    let (state, _tmp) = upload_state_for(vec![PackageEntry {
        name: "custom-tool".into(),
        version: "1.0".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        disposition: Disposition::decided(
            false,
            Some(inspectah_core::defaults::reasons::DefaultReason::UnknownProvenance),
        ),
        repoless_annotation: "No repo source".into(),
        ..Default::default()
    }]);
    let app = app(state);
    let row = |view: &serde_json::Value| {
        view["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["entry"]["name"] == "custom-tool")
            .expect("custom-tool row")
            .clone()
    };
    let include = ack_set_include(
        serde_json::json!({"kind": "Package", "key": {"name": "custom-tool", "arch": "x86_64"}}),
        true,
        false,
    );

    // A refused upload: the header names another package.
    let (status, _) = post_upload(
        &app,
        &[file_part(
            "custom-tool-1.0-1.el9.x86_64.rpm",
            &TestRpm::new("units", "2.21", "5.el9", "x86_64").bytes(),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let before = row(&view(&app).await);
    assert_eq!(before["level"], "warn", "{before}");
    assert_eq!(
        before["entry"]["disposition"]["reason"]["kind"], "unknown_provenance",
        "{before}"
    );
    let (status, _) = post_json(&app, "/api/op", include.clone()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A matched upload.
    let (status, body) = post_upload(
        &app,
        &[file_part(
            "custom-tool-1.0-1.el9.x86_64.rpm",
            &rpm("custom-tool-1.0-1.el9.x86_64.rpm", b"an rpm"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = row(&view(&app).await);
    assert_eq!(after["entry"]["uploaded"], true, "{after}");
    assert_eq!(after["level"], "plain", "{after}");
    assert!(after["entry"]["disposition"]["reason"].is_null(), "{after}");

    let (status, body) = post_json(&app, "/api/op", include).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let included = row(&view(&app).await);
    assert_eq!(
        included["entry"]["disposition"]["include"], true,
        "{included}"
    );
    let (_, ops) = get_json(&app, "/api/ops").await;
    let recorded = ops.as_array().unwrap().last().expect("one op").clone();
    assert!(
        recorded.to_string().contains(r#""acknowledged":false"#),
        "{recorded}"
    );
}

/// The staged file a matched upload of `custom-tool` takes.
const TOOL_RPM: &str = "custom-tool-1.0-1.el9.x86_64.rpm";

/// A repo-less `custom-tool`, excluded at `warn` with `unknown_provenance`.
fn unknown_provenance_package(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        version: "1.0".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        disposition: Disposition::decided(
            false,
            Some(inspectah_core::defaults::reasons::DefaultReason::UnknownProvenance),
        ),
        repoless_annotation: "No repo source".into(),
        ..Default::default()
    }
}

/// The view's row for `name`, `level` included.
fn package_row(view: &serde_json::Value, name: &str) -> serde_json::Value {
    view["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["entry"]["name"] == name)
        .unwrap_or_else(|| panic!("no package {name} in the view: {view}"))
        .clone()
}

fn include_op(name: &str, acknowledged: bool) -> serde_json::Value {
    ack_set_include(
        serde_json::json!({"kind": "Package", "key": {"name": name, "arch": "x86_64"}}),
        true,
        acknowledged,
    )
}

async fn upload_tool(app: &axum::Router) {
    let (status, body) = post_upload(app, &[file_part(TOOL_RPM, &rpm(TOOL_RPM, b"an rpm"))]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Remove the upload for `(name, arch)`, sent as two path segments.
async fn delete_upload(app: &axum::Router, name: &str, arch: &str) -> StatusCode {
    app.clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/upload-rpm/{name}/{arch}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// `custom-tool` still carries its warning: excluded at `warn` with
/// `unknown_provenance`, and an include without the acknowledgement is
/// refused with 422.
async fn assert_tool_warning_holds(app: &axum::Router, context: &str) {
    let row = package_row(&view(app).await, "custom-tool");
    assert_eq!(
        row["entry"]["disposition"]["include"], false,
        "{context}: {row}"
    );
    assert_eq!(row["level"], "warn", "{context}: {row}");
    assert_eq!(
        row["entry"]["disposition"]["reason"]["kind"], "unknown_provenance",
        "{context}: {row}"
    );
    let (status, body) = post_json(app, "/api/op", include_op("custom-tool", false)).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{context}: {body}"
    );
    assert_eq!(body["error"], "warn_unacknowledged", "{context}: {body}");
}

/// `uploaded` arrives with the scan, so it is a claim, not proof: a
/// snapshot that says `custom-tool` was uploaded, with no staged file
/// behind it, keeps the warning.
#[tokio::test]
async fn a_snapshot_supplied_upload_flag_does_not_settle_the_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let staged = tmp.path().join(UPLOAD_SUBDIR).join(TOOL_RPM);
    let state = upload_state_from_scan(
        &tmp,
        serde_json::json!({
            "name": "custom-tool",
            "version": "1.0",
            "release": "1.el9",
            "arch": "x86_64",
            "state": "added",
            "disposition": {"kind": "decided", "include": false,
                "reason": {"kind": "unknown_provenance"}, "edited": false},
            "repoless_annotation": "No repo source",
            "repoless_cached": true,
            "uploaded": true,
            "cache_path": staged.to_string_lossy(),
        }),
    );
    state.session.lock().unwrap().ensure_upload_dir().unwrap();
    assert_tool_warning_holds(&app(state), "uploaded with no staged file").await;
}

/// The settlement is the staged file, read again: a matched upload whose
/// file is then deleted, or replaced by another package's RPM, outside
/// the API brings the warning back.
#[tokio::test]
async fn a_staged_file_changed_outside_the_api_does_not_settle_the_warning() {
    /// What happens to the staged file, outside the API.
    type Tamper<'a> = &'a dyn Fn(&std::path::Path);
    let other = TestRpm::new("units", "2.21", "5.el9", "x86_64").bytes();
    let tampers: [(&str, Tamper); 2] = [
        ("deleted", &|path| std::fs::remove_file(path).unwrap()),
        ("replaced by another package", &|path| {
            std::fs::write(path, &other).unwrap()
        }),
    ];
    for (context, tamper) in tampers {
        let (state, tmp) = upload_state_for(vec![unknown_provenance_package("custom-tool")]);
        let app = app(state);
        upload_tool(&app).await;
        let settled = package_row(&view(&app).await, "custom-tool");
        assert_eq!(settled["level"], "plain", "{context}: {settled}");

        tamper(&tmp.path().join(UPLOAD_SUBDIR).join(TOOL_RPM));
        assert_tool_warning_holds(&app, context).await;
    }
}

/// A settlement belongs to the package whose upload was verified, by its
/// name and arch as separate fields. `custom-tool.x86` for `noarch` and
/// `custom-tool` for `x86.noarch` both spell `custom-tool.x86.noarch`,
/// and an upload for the first must not settle the second.
#[tokio::test]
async fn an_upload_settles_only_its_own_package_not_one_spelled_alike() {
    let package = |name: &str, arch: &str| PackageEntry {
        arch: arch.into(),
        ..unknown_provenance_package(name)
    };
    let (state, _tmp) = upload_state_for(vec![
        package("custom-tool.x86", "noarch"),
        package("custom-tool", "x86.noarch"),
    ]);
    let app = app(state);
    let upload = "custom-tool.x86-1.0-1.el9.noarch.rpm";
    let (status, body) = post_upload(&app, &[file_part(upload, &rpm(upload, b"an rpm"))]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let include = |name: &str, arch: &str| {
        ack_set_include(
            serde_json::json!({"kind": "Package", "key": {"name": name, "arch": arch}}),
            true,
            false,
        )
    };

    let other = package_row(&view(&app).await, "custom-tool");
    assert_eq!(other["entry"]["disposition"]["include"], false, "{other}");
    assert_eq!(other["level"], "warn", "{other}");
    assert_eq!(
        other["entry"]["disposition"]["reason"]["kind"], "unknown_provenance",
        "{other}"
    );
    let (status, body) = post_json(&app, "/api/op", include("custom-tool", "x86.noarch")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "warn_unacknowledged", "{body}");

    let settled = package_row(&view(&app).await, "custom-tool.x86");
    assert_eq!(settled["level"], "plain", "{settled}");
    let (status, body) = post_json(&app, "/api/op", include("custom-tool.x86", "noarch")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let included = package_row(&view(&app).await, "custom-tool.x86");
    assert_eq!(
        included["entry"]["disposition"]["include"], true,
        "{included}"
    );
}

/// The upload is recorded against the package it matched, by name and
/// arch, whichever of two packages spelled alike the snapshot lists
/// first. Listing `custom-tool` for `x86.noarch` first once recorded a
/// valid `custom-tool.x86` upload against it: the response said matched,
/// and neither row settled.
#[tokio::test]
async fn an_upload_is_recorded_against_its_own_package_when_one_spelled_alike_comes_first() {
    let package = |name: &str, arch: &str| PackageEntry {
        arch: arch.into(),
        ..unknown_provenance_package(name)
    };
    let (state, _tmp) = upload_state_for(vec![
        package("custom-tool", "x86.noarch"),
        package("custom-tool.x86", "noarch"),
    ]);
    let app = app(state);
    let upload = "custom-tool.x86-1.0-1.el9.noarch.rpm";
    let (status, body) = post_upload(&app, &[file_part(upload, &rpm(upload, b"an rpm"))]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "matched", "{body}");
    assert_eq!(body["matched"], "custom-tool.x86.noarch", "{body}");

    let view = view(&app).await;
    let settled = package_row(&view, "custom-tool.x86");
    assert_eq!(settled["entry"]["uploaded"], true, "{settled}");
    assert_eq!(settled["level"], "plain", "{settled}");
    let other = package_row(&view, "custom-tool");
    assert_ne!(other["entry"]["uploaded"], true, "{other}");
    assert_eq!(other["level"], "warn", "{other}");
    assert_eq!(
        other["entry"]["disposition"]["reason"]["kind"], "unknown_provenance",
        "{other}"
    );
    // The response names the package it recorded, field by field.
    assert_eq!(body["matched_name"], "custom-tool.x86", "{body}");
    assert_eq!(body["matched_arch"], "noarch", "{body}");
}

/// A removal names its package by name and arch, so removing the upload
/// of one of two packages spelled alike never removes the other's. The
/// joined `custom-tool.x86.noarch` split on its last dot named
/// `custom-tool.x86`, whichever row asked.
#[tokio::test]
async fn removing_one_of_two_packages_spelled_alike_leaves_the_others_upload() {
    let package = |name: &str, arch: &str| PackageEntry {
        arch: arch.into(),
        ..unknown_provenance_package(name)
    };
    for other_first in [true, false] {
        let mut packages = vec![
            package("custom-tool.x86", "noarch"),
            package("custom-tool", "x86.noarch"),
        ];
        if other_first {
            packages.reverse();
        }
        let (state, _tmp) = upload_state_for(packages);
        let app = app(state);
        let upload = "custom-tool.x86-1.0-1.el9.noarch.rpm";
        let (status, body) = post_upload(&app, &[file_part(upload, &rpm(upload, b"an rpm"))]).await;
        assert_eq!(status, StatusCode::OK, "other first {other_first}: {body}");

        assert_eq!(
            delete_upload(&app, "custom-tool", "x86.noarch").await,
            StatusCode::NOT_FOUND,
            "other first {other_first}"
        );
        let after_other = view(&app).await;
        let kept = package_row(&after_other, "custom-tool.x86");
        assert_eq!(
            kept["entry"]["uploaded"], true,
            "other first {other_first}: {kept}"
        );

        assert_eq!(
            delete_upload(&app, "custom-tool.x86", "noarch").await,
            StatusCode::OK,
            "other first {other_first}"
        );
        let after_own = view(&app).await;
        let removed = package_row(&after_own, "custom-tool.x86");
        assert_ne!(
            removed["entry"]["uploaded"], true,
            "other first {other_first}: {removed}"
        );
    }
}

/// An op that finds the staged file gone and then changes nothing, or is
/// refused, still moves the view on: the deletion is a change of its own,
/// and a client holding the older generation must see it.
#[tokio::test]
async fn an_op_that_records_nothing_after_a_settlement_change_still_moves_the_view_on() {
    let refused = include_op("custom-tool", false);
    let noop = ack_set_include(
        serde_json::json!({"kind": "Package", "key": {"name": "custom-tool", "arch": "x86_64"}}),
        false,
        false,
    );
    for (context, op, want) in [
        ("refused", refused, StatusCode::UNPROCESSABLE_ENTITY),
        ("no-op", noop, StatusCode::OK),
    ] {
        let (state, tmp) = upload_state_for(vec![unknown_provenance_package("custom-tool")]);
        let app = app(state.clone());
        upload_tool(&app).await;
        let before = state.session.lock().unwrap().generation();
        std::fs::remove_file(tmp.path().join(UPLOAD_SUBDIR).join(TOOL_RPM)).unwrap();

        let (status, body) = post_json(&app, "/api/op", op).await;
        assert_eq!(status, want, "{context}: {body}");
        // Read under the lock, not through `/api/view`, which reads the
        // upload directory again itself.
        let session = state.session.lock().unwrap();
        assert!(session.generation() > before, "{context}");
        assert!(
            !session.upload_settles(&inspectah_refine::types::ItemId::Package {
                name: "custom-tool".into(),
                arch: "x86_64".into(),
            }),
            "{context}"
        );
    }
}

/// An include the upload settled holds only while the upload does:
/// removing the upload drops it, and so does redoing it after the
/// upload is gone. Neither leaves `custom-tool` included at `warn`
/// without the operator's confirmation.
#[tokio::test]
async fn an_upload_settled_include_does_not_outlive_the_upload() {
    // Removal while the include is in force.
    let (state, _tmp) = upload_state_for(vec![unknown_provenance_package("custom-tool")]);
    let app = app(state);
    upload_tool(&app).await;
    let (status, body) = post_json(&app, "/api/op", include_op("custom-tool", false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        delete_upload(&app, "custom-tool", "x86_64").await,
        StatusCode::OK
    );
    assert_tool_warning_holds(&app, "removed while included").await;

    // Upload, include, undo, remove the upload, redo.
    let (state, _tmp) = upload_state_for(vec![unknown_provenance_package("custom-tool")]);
    let app = self::app(state.clone());
    upload_tool(&app).await;
    let (status, body) = post_json(&app, "/api/op", include_op("custom-tool", false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post_json(&app, "/api/undo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        delete_upload(&app, "custom-tool", "x86_64").await,
        StatusCode::OK
    );
    let (status, body) = post_json(&app, "/api/redo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ack_includes(&state)
            .into_iter()
            .find(|(name, _)| name == "custom-tool"),
        Some(("custom-tool".to_string(), false)),
        "the export must not install the redone include"
    );
    assert_tool_warning_holds(&app, "redone after removal").await;
}

/// The operator's own confirmation is not the upload's: an include they
/// acknowledged stays when the upload is removed.
#[tokio::test]
async fn an_operator_acknowledgement_outlives_the_upload() {
    let (state, _tmp) = upload_state_for(vec![unknown_provenance_package("custom-tool")]);
    let app = app(state);
    upload_tool(&app).await;
    let (status, body) = post_json(&app, "/api/op", include_op("custom-tool", true)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        delete_upload(&app, "custom-tool", "x86_64").await,
        StatusCode::OK
    );
    let row = package_row(&view(&app).await, "custom-tool");
    assert_eq!(row["entry"]["disposition"]["include"], true, "{row}");
    assert_eq!(row["level"], "warn", "{row}");
}

/// A resumed session rescans its upload directory and judges each
/// upload-settled include against what it finds: kept while the staged
/// file is there, dropped once it is gone. An operator's acknowledged
/// include resumes either way.
#[tokio::test]
async fn a_resumed_session_revalidates_an_upload_settled_include() {
    let tmp = tempfile::tempdir().unwrap();
    let tarball = tmp.path().join("scan.tar.gz");
    let mut snap = InspectionSnapshot::new();
    snap.os_release = Some(inspectah_core::test_support::test_host_release());
    snap.target_image = inspectah_core::test_support::test_target();
    snap.baseline = inspectah_core::test_support::test_base();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            unknown_provenance_package("custom-tool"),
            unknown_provenance_package("other-tool"),
        ],
        ..Default::default()
    });
    write_scan_tarball(&tarball, &snap);
    let live = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new_with_tarball(
            snap,
            tarball.clone(),
        ))),
    }));
    upload_tool(&live).await;
    for op in [
        include_op("custom-tool", false),
        include_op("other-tool", true),
    ] {
        let (status, body) = post_json(&live, "/api/op", op.clone()).await;
        assert_eq!(status, StatusCode::OK, "{op}: {body}");
    }
    let resume = || {
        let session = RefineSession::resume_from(&tarball)
            .expect("the session file restores")
            .expect("the live session autosaved");
        app(Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        }))
    };

    let restored = resume();
    let view_now = view(&restored).await;
    let tool = package_row(&view_now, "custom-tool");
    assert_eq!(tool["entry"]["uploaded"], true, "{tool}");
    assert_eq!(tool["entry"]["disposition"]["include"], true, "{tool}");
    assert_eq!(tool["level"], "plain", "{tool}");
    let other = package_row(&view_now, "other-tool");
    assert_eq!(other["entry"]["disposition"]["include"], true, "{other}");

    std::fs::remove_file(tmp.path().join("scan-uploads").join(TOOL_RPM)).unwrap();
    let restored = resume();
    let other = package_row(&view(&restored).await, "other-tool");
    assert_eq!(other["entry"]["disposition"]["include"], true, "{other}");
    assert_tool_warning_holds(&restored, "resumed with the upload gone").await;
}

#[tokio::test]
async fn an_upload_that_is_not_a_binary_rpm_is_refused() {
    let source = TestRpm::new("custom-tool", "1.0", "1.el9", "x86_64").source();
    // A binary lead and SOURCERPM, but rpm reads the marker first.
    let marked = TestRpm::new("custom-tool", "1.0", "1.el9", "x86_64").source_package_marker();
    let cases: [(&str, Vec<u8>, &str); 4] = [
        (
            "custom-tool-1.0-1.el9.x86_64.rpm",
            b"an rpm".to_vec(),
            "not a readable binary RPM",
        ),
        (
            "custom-tool-1.0-1.el9.src.rpm",
            source.bytes(),
            "source RPM",
        ),
        (
            "custom-tool-1.0-1.el9.x86_64.rpm",
            marked.bytes(),
            "source RPM",
        ),
        // Unmatched by name too: an unreadable file is never staged.
        (
            "whatever-1-1.noarch.rpm",
            Vec::new(),
            "not a readable binary RPM",
        ),
    ];
    for (filename, bytes, says) in cases {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);

        let (status, body) = post_upload(&app, &[file_part(filename, &bytes)]).await;

        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{filename}: {body}"
        );
        let error = body["error"].as_str().unwrap();
        assert!(error.contains(says), "{filename}: {error}");
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "{filename}");
    }
}

/// Ample for any refusal of an upload: its filename is at most
/// `MAX_UPLOAD_FILENAME_LEN` bytes and the header identity it may echo at
/// most `MAX_IDENTITY_DISPLAY_LEN`.
const REFUSAL_BOUND: usize = 2048;

#[tokio::test]
async fn a_refusal_echoing_the_header_stays_short() {
    // A filename naming a target, and a header naming another package
    // whose version is megabytes of characters rpm allows. The refusal
    // must not echo it whole.
    let huge = TestRpm::new("units", &"1".repeat(2 << 20), "5.el9", "x86_64");
    let at_limits = TestRpm::new(
        &"u".repeat(inspectah_core::rpm_header::MAX_NAME_LEN),
        &"1".repeat(inspectah_core::rpm_header::MAX_VERSION_LEN),
        &"1".repeat(inspectah_core::rpm_header::MAX_RELEASE_LEN),
        "x86_64",
    )
    .epoch(u32::MAX);
    for (label, rpm, says) in [
        ("an oversized version", huge, "longer than"),
        ("every field at its limit", at_limits, "but the file is"),
    ] {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);

        let (status, body) = post_upload(
            &app,
            &[file_part("custom-tool-1.0-1.el9.x86_64.rpm", &rpm.bytes())],
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{label}");
        let error = body["error"].as_str().unwrap();
        // Shown cut, since the failure this guards against is megabytes.
        let shown = &error[..error.len().min(300)];
        assert!(error.contains(says), "{label}: {shown}");
        assert!(
            error.len() <= REFUSAL_BOUND,
            "{label}: a {}-byte refusal",
            error.len()
        );
        assert_eq!(dir_entries(&dir), Vec::<String>::new(), "{label}");
    }
}

#[tokio::test]
async fn the_uploaded_version_comes_from_the_header() {
    // (filename, header, uploaded_version, the preview's comment line).
    // The filename may name any version, or none; the header's is the one
    // reported and rendered, with the epoch only when it is not 0.
    let cases: [(&str, TestRpm, Option<&str>, Option<&str>); 4] = [
        (
            "epel-release-latest-9.noarch.rpm",
            TestRpm::new("epel-release", "9", "12.el9", "noarch"),
            Some("9-12.el9"),
            Some("# uploaded epel-release-9-12.el9.noarch; the host had 9-11.el9"),
        ),
        (
            "epel-release-9-12.el9.noarch.rpm",
            TestRpm::new("epel-release", "9", "13.el9", "noarch"),
            Some("9-13.el9"),
            Some("# uploaded epel-release-9-13.el9.noarch; the host had 9-11.el9"),
        ),
        (
            "epel-release-9-11.el9.noarch.rpm",
            TestRpm::new("epel-release", "9", "11.el9", "noarch").epoch(1),
            Some("1:9-11.el9"),
            Some("# uploaded epel-release-1:9-11.el9.noarch; the host had 9-11.el9"),
        ),
        (
            "epel-release-9-12.el9.noarch.rpm",
            TestRpm::new("epel-release", "9", "11.el9", "noarch").epoch(0),
            None,
            None,
        ),
    ];
    for (filename, rpm, uploaded_version, line) in cases {
        let (state, _tmp) = upload_state();
        let app = app(state);

        let (status, body) = post_upload(&app, &[file_part(filename, &rpm.bytes())]).await;

        assert_eq!(status, StatusCode::OK, "{filename}: {body}");
        assert_eq!(body["status"], "matched", "{filename}: {body}");
        assert_eq!(body["matched"], "epel-release.noarch", "{filename}");
        assert_eq!(
            body["match_kind"],
            if uploaded_version.is_some() {
                "version_differs"
            } else {
                "exact"
            },
            "{filename}"
        );
        assert_eq!(
            body["uploaded_version"].as_str(),
            uploaded_version,
            "{filename}"
        );

        include_package(&app, "epel-release", "noarch").await;
        let after = view(&app).await;
        let preview = after["containerfile_preview"].as_str().unwrap();
        assert!(
            preview
                .lines()
                .any(|l| l == format!("COPY repoless-packages/{filename} /tmp/")),
            "{filename}: {preview}"
        );
        assert_eq!(
            uploaded_version_line(preview),
            line,
            "{filename}: {preview}"
        );
    }
}

#[tokio::test]
async fn an_upload_rpmbuild_wrote_is_accepted_with_its_header_version() {
    // A package rpmbuild wrote, not the test builder: its epoch-7
    // header, against a repo-less host package one release behind.
    const FILENAME: &str = "inspectah-fixture-1.2.3-4.aarch64.rpm";
    let rpm = include_bytes!("../../core/testdata/rpm/inspectah-fixture-1.2.3-4.aarch64.rpm");
    let (state, _tmp) = upload_state_for(vec![PackageEntry {
        name: "inspectah-fixture".into(),
        epoch: "7".into(),
        version: "1.2.3".into(),
        release: "3".into(),
        arch: "aarch64".into(),
        disposition: Disposition::included(),
        repoless_annotation: "No repo source".into(),
        ..Default::default()
    }]);
    let app = app(state);

    let (status, body) = post_upload(&app, &[file_part(FILENAME, rpm)]).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "matched", "{body}");
    assert_eq!(body["matched"], "inspectah-fixture.aarch64");
    assert_eq!(body["match_kind"], "version_differs");
    assert_eq!(body["uploaded_version"], "7:1.2.3-4");

    include_package(&app, "inspectah-fixture", "aarch64").await;
    let after = view(&app).await;
    let preview = after["containerfile_preview"].as_str().unwrap();
    assert_eq!(
        uploaded_version_line(preview),
        Some("# uploaded inspectah-fixture-7:1.2.3-4.aarch64; the host had 7:1.2.3-3"),
        "{preview}"
    );
}

#[tokio::test]
async fn a_header_names_its_target_when_the_filename_names_none() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let rpm = TestRpm::new("custom-tool", "1.0", "1.el9", "x86_64");
    let (status, body) = post_upload(&app, &[file_part("tool.x86_64.rpm", &rpm.bytes())]).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "matched", "{body}");
    assert_eq!(body["matched"], "custom-tool.x86_64");
    assert_eq!(dir_entries(&dir), vec!["tool.x86_64.rpm".to_string()]);
}

#[tokio::test]
async fn a_package_no_target_names_is_still_staged_unmatched() {
    // Neither the header nor the filename names a target. A noarch build
    // of a target named as noarch is no target either: custom-tool is
    // x86_64.
    let cases = [
        TestRpm::new("units", "2.21", "5.el9", "x86_64"),
        TestRpm::new("custom-tool", "1.0", "1.el9", "noarch"),
    ];
    for rpm in cases {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        let app = app(state);
        let filename = rpm.filename();

        let (status, body) = post_upload(&app, &[file_part(&filename, &rpm.bytes())]).await;

        assert_eq!(status, StatusCode::OK, "{filename}: {body}");
        assert_eq!(body["status"], "unmatched", "{filename}: {body}");
        assert_eq!(dir_entries(&dir), vec![filename.clone()]);
        let view = view(&app).await;
        assert_ne!(
            view_package(&view, "custom-tool")["uploaded"],
            true,
            "{filename}"
        );
    }
}

#[tokio::test]
async fn a_forbidden_character_in_a_version_never_reaches_the_containerfile() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let hostile = TestRpm::new("epel-release", "9\nRUN id", "12.el9", "noarch");
    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &hostile.bytes(),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(dir_entries(&dir), Vec::<String>::new());
    include_package(&app, "epel-release", "noarch").await;
    let after = view(&app).await;
    let preview = after["containerfile_preview"].as_str().unwrap();
    assert!(!preview.contains("RUN id"), "{preview}");
}

/// Include a repo-less package, which refine pre-excludes.
async fn include_package(app: &axum::Router, name: &str, arch: &str) {
    let (status, _) = post_json(
        app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": {"kind": "Package", "key": {"name": name, "arch": arch}},
                "include": true
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn export_copies_a_staged_upload_from_the_canonical_directory() {
    // The one production reader of `upload_dir_canon()` is the export at
    // `handlers.rs`, and until this test nothing in the suite exercised
    // it with a staged upload -- the confinement it passes had no reader
    // outside an assertion. This drives the real route: upload, include,
    // export, and read the member out of the tarball the response body
    // carries.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let name = "epel-release-9-12.el9.noarch.rpm";
    let (status, _) = post_upload(&app, &[file_part(name, &rpm(name, b"staged rpm bytes"))]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dir_entries(&dir), vec![name.to_string()]);
    include_package(&app, "epel-release", "noarch").await;

    let (status, headers, body) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get("x-export-warnings")
            .and_then(|v| v.to_str().ok()),
        Some("[]")
    );

    let member = tarball_member(&body, &format!("repoless-packages/{name}"))
        .expect("the staged upload must be in the export");
    assert_eq!(member, rpm(name, b"staged rpm bytes"));

    // And the Containerfile in the same tarball names it as a build
    // step, by full line: the pre-excluded form of this package renders
    // the same text behind a `#`.
    let containerfile = String::from_utf8(tarball_member(&body, "Containerfile").unwrap()).unwrap();
    assert!(
        containerfile
            .lines()
            .any(|l| l == format!("COPY repoless-packages/{name} /tmp/")),
        "{containerfile}"
    );
}

#[tokio::test]
async fn export_warns_when_a_staged_upload_cannot_be_verified() {
    // The same route, with the staged file removed behind the session's
    // back: the export demotes rather than failing, and says so on the
    // response. Without this the warnings header is a surface nobody can
    // tell is working.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let name = "epel-release-9-12.el9.noarch.rpm";
    let (status, _) = post_upload(&app, &[file_part(name, &rpm(name, b"staged rpm bytes"))]).await;
    assert_eq!(status, StatusCode::OK);
    include_package(&app, "epel-release", "noarch").await;
    std::fs::remove_file(dir.join(name)).unwrap();

    let (status, headers, body) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get("x-export-warnings")
            .and_then(|v| v.to_str().ok()),
        Some(
            r#"[{"kind":"failure","text":"epel-release.noarch: staged RPM not verified, not exported"}]"#
        )
    );
    assert!(tarball_member(&body, &format!("repoless-packages/{name}")).is_none());

    let containerfile = String::from_utf8(tarball_member(&body, "Containerfile").unwrap()).unwrap();
    assert!(
        containerfile.lines().any(|l| l
            == "# FIXME: upload the RPM for epel-release.noarch again in refine; \
                the staged file could not be verified for export"),
        "{containerfile}"
    );
}

/// `POST /api/tarball` at the current generation: status, headers, body.
async fn post_tarball(app: &axum::Router) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let generation = view(app).await["generation"].as_u64().unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("/api/tarball")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "generation": generation }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, body.to_vec())
}

/// One member's bytes from a gzipped export tarball, by its path below
/// the top-level directory.
fn tarball_member(tarball: &[u8], rel: &str) -> Option<Vec<u8>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let full = entry.path().unwrap().to_string_lossy().into_owned();
        if full.split_once('/').map(|(_, rest)| rest) == Some(rel) {
            let mut bytes = Vec::new();
            std::io::copy(&mut entry, &mut bytes).unwrap();
            return Some(bytes);
        }
    }
    None
}

#[tokio::test]
async fn upload_response_carries_the_server_verdict() {
    // § 8.6 + § 8.13.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-latest-9.noarch.RPM",
            &rpm("epel-release-latest-9.noarch.RPM", b"an rpm"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "matched");
    assert_eq!(body["matched"], "epel-release.noarch");
    assert_eq!(body["match_kind"], "version_differs");
    assert_eq!(body["host_version"], "9-11.el9");
    // The header's version; `parsed` is still the filename's.
    assert_eq!(body["uploaded_version"], "9-12.el9");
    assert_eq!(body["parsed"]["name"], "epel-release-latest");
    assert_eq!(body["parsed"]["arch"], "noarch");
    assert_eq!(body["parsed"]["version_release"], "9");
    assert_eq!(body["staged_as"], "epel-release-latest-9.noarch.RPM");
    assert_eq!(body["uploaded"], 1);
    assert_eq!(
        dir_entries(&dir),
        vec!["epel-release-latest-9.noarch.RPM".to_string()]
    );
    assert_eq!(
        std::fs::read(dir.join("epel-release-latest-9.noarch.RPM")).unwrap(),
        rpm("epel-release-latest-9.noarch.RPM", b"an rpm")
    );
}

#[tokio::test]
async fn upload_and_removal_answer_with_the_generation_that_includes_them() {
    // The client holds this as a floor: a view below it was computed
    // before the change and must not replace what the change showed.
    let (state, _tmp) = upload_state();
    let app = app(state);
    let before = view(&app).await["generation"].as_u64().unwrap();

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let uploaded = body["generation"].as_u64().expect("upload: generation");
    assert!(uploaded > before, "upload: {uploaded} after {before}");
    assert_eq!(view(&app).await["generation"], uploaded, "upload");

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "nginx-1.0-1.el9.x86_64.rpm",
            &rpm("nginx-1.0-1.el9.x86_64.rpm", b"an rpm"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "unmatched");
    assert_eq!(body["generation"], uploaded, "unmatched: nothing moved");

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/upload-rpm/epel-release/noarch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let removed = body["generation"].as_u64().expect("removal: generation");
    assert!(removed > uploaded, "removal: {removed} after {uploaded}");
    assert_eq!(view(&app).await["generation"], removed, "removal");
}

#[tokio::test]
async fn unmatched_upload_is_staged_and_changes_no_package() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);
    let before = view(&app).await;

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "nginx-1.0-1.el9.x86_64.rpm",
            &rpm("nginx-1.0-1.el9.x86_64.rpm", b"an rpm"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "unmatched");
    assert_eq!(body["matched"], serde_json::Value::Null);
    assert_eq!(body["match_kind"], serde_json::Value::Null);
    assert_eq!(body["staged_as"], "nginx-1.0-1.el9.x86_64.rpm");
    assert_eq!(
        dir_entries(&dir),
        vec!["nginx-1.0-1.el9.x86_64.rpm".to_string()],
        "an unmatched file is still staged for the modal's remove-or-retry"
    );
    let after = view(&app).await;
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["packages"], before["packages"]);
}

#[tokio::test]
async fn upload_refuses_a_filename_another_package_has_staged() {
    // `cache_path` deserializes from the snapshot, so a resumed session
    // can hold a staged name for a package the uploaded file does not
    // match. No rename ever replaces another package's staged file.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    std::fs::create_dir(&dir).unwrap();
    let contested = dir.join("epel-release-9-12.el9.noarch.rpm");
    std::fs::write(&contested, b"custom-tool's file").unwrap();
    {
        let mut session = state.session.lock().unwrap();
        session.set_uploaded(
            "custom-tool",
            "x86_64",
            contested.clone(),
            Some("9-12.el9".into()),
        );
    }
    let app = app(state);
    let before = view(&app).await;

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"epel's file"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "epel-release-9-12.el9.noarch.rpm is already staged for custom-tool.x86_64"
    );
    assert_eq!(
        std::fs::read(&contested).unwrap(),
        b"custom-tool's file".as_slice()
    );
    assert_eq!(
        dir_entries(&dir),
        vec!["epel-release-9-12.el9.noarch.rpm".to_string()],
        "the refused upload's part file is dropped"
    );
    let after = view(&app).await;
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(
        view_package(&after, "epel-release")["uploaded"],
        serde_json::Value::Null
    );
}

#[tokio::test]
async fn upload_replacing_an_upload_removes_the_superseded_file() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    for name in [
        "epel-release-9-12.el9.noarch.rpm",
        "epel-release-9-13.el9.noarch.rpm",
    ] {
        let (status, body) =
            post_upload(&app, &[file_part(name, &rpm(name, name.as_bytes()))]).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
    }

    assert_eq!(
        dir_entries(&dir),
        vec!["epel-release-9-13.el9.noarch.rpm".to_string()],
        "the superseded file is deleted after the record step"
    );
    let pkg = view_package(&view(&app).await, "epel-release");
    assert_eq!(
        pkg["cache_path"],
        dir.join("epel-release-9-13.el9.noarch.rpm")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(pkg["uploaded_version"], "9-13.el9");
}

/// A session whose package state was **deserialized**, the way refine
/// loads a scan. `uploaded` and `cache_path` are `#[serde(default)]`
/// fields that arrive from the scanned host, so "uploaded implies
/// `set_uploaded` wrote this path" is not something the collector or the
/// type system enforces.
fn upload_state_from_scan(tmp: &tempfile::TempDir, package: serde_json::Value) -> Arc<AppState> {
    let snap: InspectionSnapshot = serde_json::from_value(serde_json::json!({
        "schema_version": inspectah_core::snapshot::SCHEMA_VERSION,
        "target_image": inspectah_core::test_support::test_target(),
        "baseline": inspectah_core::test_support::test_base(),
        "rpm": { "packages_added": [package] },
    }))
    .expect("the scan snapshot deserializes");
    let mut session = RefineSession::new(snap);
    session.set_upload_dir(tmp.path().join(UPLOAD_SUBDIR));
    Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    })
}

const SNAPSHOT_SUPPLIED_SECRET: &[u8] = b"a private key the operator can unlink";

#[tokio::test]
async fn upload_does_not_unlink_a_snapshot_supplied_path_outside_the_upload_directory() {
    // A scanned host sets `uploaded: true` with a `cache_path` pointing
    // anywhere the operator can write. One ordinary upload for that
    // package used to make the superseded-file deletion unlink it.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let outside = tmp.path().join("id_ed25519");
    std::fs::write(&outside, SNAPSHOT_SUPPLIED_SECRET).unwrap();
    let app = app(upload_state_from_scan(
        &tmp,
        serde_json::json!({
            "name": "foo",
            "version": "1",
            "release": "1",
            "arch": "noarch",
            "repoless_annotation": "No repo source",
            "repoless_cached": true,
            "uploaded": true,
            "cache_path": outside.to_string_lossy(),
        }),
    ));

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "foo-1-1.noarch.rpm",
            &rpm("foo-1-1.noarch.rpm", b"an rpm"),
        )],
    )
    .await;

    assert!(
        outside.exists(),
        "an upload must not unlink a file outside the upload directory"
    );
    assert_eq!(
        std::fs::read(&outside).unwrap(),
        SNAPSHOT_SUPPLIED_SECRET,
        "the file outside the upload directory is untouched"
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "foo.noarch records a staged file outside the upload directory; nothing was staged"
    );
    assert_eq!(
        dir_entries(&dir),
        Vec::<String>::new(),
        "a refused upload places nothing"
    );
}

#[tokio::test]
async fn first_upload_for_a_dnf_cached_package_keeps_the_host_rpm() {
    // `superseded_upload` filters on `uploaded`, so the first upload for
    // a package the collector found in the host's dnf cache supersedes
    // nothing: that file is the one `prior_cache` records for removal to
    // restore, and deleting it would make the restore name a file that
    // is gone. epel-release arrives this way on the basis scan.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let host_cached = tmp.path().join("epel-release-9-11.el9.noarch.rpm");
    std::fs::write(&host_cached, b"the host's cached rpm").unwrap();
    let app = app(upload_state_from_scan(
        &tmp,
        serde_json::json!({
            "name": "epel-release",
            "version": "9",
            "release": "11.el9",
            "arch": "noarch",
            "repoless_annotation": "No repo source",
            "repoless_cached": true,
            "cache_path": host_cached.to_string_lossy(),
        }),
    ));

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        std::fs::read(&host_cached).unwrap(),
        b"the host's cached rpm".as_slice(),
        "the host's cached RPM is not this upload's to delete"
    );
    assert_eq!(
        dir_entries(&dir),
        vec!["epel-release-9-12.el9.noarch.rpm".to_string()]
    );
}

/// Two repo-less packages whose NEVRA filenames overlap the matcher:
/// `epel-release-extras` is cached from the host's dnf cache and
/// classified (empty `repoless_annotation`, so the matcher never offers
/// it), and `epel-release` is the one an upload named for the first will
/// match, because the matcher shortens `epel-release-extras` to
/// `epel-release` before it gives up.
///
/// `extras_rpm` is where `epel-release-extras` keeps its RPM, and
/// `extras_uploaded` says whether that is a staged upload rather than the
/// host's dnf cache. An uploaded package's export name is its staged
/// basename, so it no longer owns its NEVRA and the collision is gone.
fn colliding_nevra_state(
    tmp: &tempfile::TempDir,
    extras_rpm: &std::path::Path,
    extras_uploaded: bool,
) -> Arc<AppState> {
    let snap: InspectionSnapshot = serde_json::from_value(serde_json::json!({
        "schema_version": inspectah_core::snapshot::SCHEMA_VERSION,
        "target_image": inspectah_core::test_support::test_target(),
        "baseline": inspectah_core::test_support::test_base(),
        "rpm": { "packages_added": [
            {
                "name": "epel-release-extras",
                "version": "9",
                "release": "11.el9",
                "arch": "noarch",
                "repoless_cached": true,
                "uploaded": extras_uploaded,
                "cache_path": extras_rpm.to_string_lossy(),
            },
            {
                "name": "epel-release",
                "version": "9",
                "release": "11.el9",
                "arch": "noarch",
                "repoless_annotation": "No repo source",
            },
        ] },
    }))
    .expect("the scan snapshot deserializes");
    let mut session = RefineSession::new(snap);
    session.set_upload_dir(tmp.path().join(UPLOAD_SUBDIR));
    Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    })
}

#[tokio::test]
async fn upload_refuses_a_filename_a_cached_package_already_owns() {
    // The collision the export discovers at `create_new`, refused where
    // the operator can still act on it. The cached package's `cache_path`
    // is its dnf-cache path, not this destination, so the staged-file
    // check sees nothing; what collides is the NEVRA filename the export
    // extracts for it from the source tarball.
    //
    // `a_destination_another_step_already_wrote_fails_the_export` in the
    // refine crate is the other end: that is what this prevents.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let dnf_cache = tmp.path().join("epel-release-extras-9-11.el9.noarch.rpm");
    std::fs::write(&dnf_cache, b"the host's cached rpm").unwrap();
    let app = app(colliding_nevra_state(&tmp, &dnf_cache, false));
    let before = view(&app).await;

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-extras-9-11.el9.noarch.rpm",
            // epel-release's own build: the name is the one that collides.
            &rpm("epel-release-9-11.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "epel-release-extras-9-11.el9.noarch.rpm is the cached RPM filename of \
         epel-release-extras.noarch; upload it under a different name or remove \
         epel-release-extras.noarch from the export"
    );
    assert_eq!(
        dir_entries(&dir),
        Vec::<String>::new(),
        "a refused upload places nothing"
    );
    assert_eq!(
        std::fs::read(&dnf_cache).unwrap(),
        b"the host's cached rpm".as_slice()
    );
    let after = view(&app).await;
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["packages"], before["packages"]);

    // The same bytes under a name nothing else owns are accepted, so the
    // refusal is about the name and not about the pair of packages.
    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["matched"], "epel-release.noarch");
}

#[tokio::test]
async fn a_nevra_whose_owner_is_itself_an_upload_is_not_a_collision() {
    // The reaching input for `CachedNevra`'s `!pkg.uploaded`. Once
    // `epel-release-extras` is an upload, the export writes it under its
    // staged basename and stops writing its NEVRA, so the name is free.
    // Without the condition this upload is refused for a collision that
    // no longer exists.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    std::fs::create_dir(&dir).unwrap();
    let staged = dir.join("epel-release-extras-latest-9.noarch.rpm");
    std::fs::write(&staged, b"the extras upload").unwrap();
    let app = app(colliding_nevra_state(&tmp, &staged, true));

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-extras-9-11.el9.noarch.rpm",
            // epel-release's own build: the name is the one that collides.
            &rpm("epel-release-9-11.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["matched"], "epel-release.noarch");
    assert_eq!(
        dir_entries(&dir),
        vec![
            "epel-release-extras-9-11.el9.noarch.rpm".to_string(),
            "epel-release-extras-latest-9.noarch.rpm".to_string(),
        ],
        "and the extras package's own upload is still there"
    );
}

/// An upload directory the session reaches by a different spelling from
/// the canonical one: `<tmp>/link` is a symlink to `<tmp>/real`.
///
/// `prepare_upload_dir` refuses a symlink at the final component, so the
/// link is one level up -- which is where a real one would be, in a home
/// directory or a `/var` reached through one. Every `cache_path` the
/// handler records goes in under the `link` spelling while every
/// confinement check resolves to the `real` one.
fn symlinked_upload_dir(tmp: &tempfile::TempDir) -> std::path::PathBuf {
    let real = tmp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, tmp.path().join("link")).unwrap();
    let given = tmp.path().join("link").join(UPLOAD_SUBDIR);
    std::fs::create_dir(&given).unwrap();
    assert_ne!(
        given,
        real.canonicalize().unwrap().join(UPLOAD_SUBDIR),
        "the fixture is only a fixture if the two spellings differ"
    );
    given
}

/// A session over `upload_dir` holding `epel-release` and `custom-tool`,
/// both repo-less.
fn state_over_upload_dir(upload_dir: &std::path::Path) -> Arc<AppState> {
    let (state, _tmp) = upload_state();
    state
        .session
        .lock()
        .unwrap()
        .set_upload_dir(upload_dir.to_path_buf());
    state
}

#[tokio::test]
async fn upload_refuses_a_contested_name_through_a_symlinked_directory() {
    // The 409's `Staged` arm, with the two spellings that defeat a text
    // comparison. `custom-tool` holds the file under the `link`
    // spelling; the destination this upload builds is the same spelling,
    // but nothing in the code may rely on that -- a snapshot carries
    // whichever spelling the session that wrote it was given.
    let tmp = tempfile::tempdir().unwrap();
    let dir = symlinked_upload_dir(&tmp);
    let contested = dir.join("epel-release-9-12.el9.noarch.rpm");
    std::fs::write(&contested, b"custom-tool's file").unwrap();
    let state = state_over_upload_dir(&dir);
    {
        let mut session = state.session.lock().unwrap();
        let canonical = contested.canonicalize().unwrap();
        session.set_uploaded("custom-tool", "x86_64", canonical, Some("9-12.el9".into()));
    }
    let app = app(state);

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"epel's file"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "epel-release-9-12.el9.noarch.rpm is already staged for custom-tool.x86_64"
    );
    assert_eq!(
        std::fs::read(&contested).unwrap(),
        b"custom-tool's file".as_slice(),
        "and the file it names is untouched"
    );
}

#[tokio::test]
async fn replacing_an_upload_recorded_under_another_spelling_keeps_the_file() {
    // The worse half of the same mistake. `superseded_upload` compares
    // `cache_path` to the destination; `resolve_staged_file`, which runs
    // next, resolves. When the comparison said "different file" and the
    // resolution said "this one", the handler staged the upload and then
    // deleted it, answering 200 with `uploaded: true` and nothing on
    // disk.
    let tmp = tempfile::tempdir().unwrap();
    let dir = symlinked_upload_dir(&tmp);
    const FILENAME: &str = "epel-release-9-12.el9.noarch.rpm";
    let staged = dir.join(FILENAME);
    std::fs::write(&staged, b"the first upload").unwrap();
    let state = state_over_upload_dir(&dir);
    {
        let mut session = state.session.lock().unwrap();
        let canonical = staged.canonicalize().unwrap();
        session.set_uploaded("epel-release", "noarch", canonical, Some("9-12.el9".into()));
    }
    let app = app(state);

    let (status, body) = post_upload(
        &app,
        &[file_part(FILENAME, &rpm(FILENAME, b"the replacement"))],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["matched"], "epel-release.noarch");
    assert_eq!(
        std::fs::read(&staged).expect("the file the response says is staged exists"),
        rpm(FILENAME, b"the replacement")
    );
    assert_eq!(dir_entries(&dir), vec![FILENAME.to_string()]);
}

#[tokio::test]
async fn deleting_a_dnf_cached_package_is_refused_not_reported_missing() {
    // § 3.3: the precondition is `uploaded`, and a package whose RPM the
    // host's dnf cache supplies has one -- the row shows it. 404 would
    // read as "that package is not here"; 409 says the file is not
    // refine's to unlink.
    let tmp = tempfile::tempdir().unwrap();
    let dnf_cache = tmp.path().join("epel-release-9-11.el9.noarch.rpm");
    std::fs::write(&dnf_cache, b"the host's cached rpm").unwrap();
    let app = app(upload_state_from_scan(
        &tmp,
        serde_json::json!({
            "name": "epel-release",
            "version": "9",
            "release": "11.el9",
            "arch": "noarch",
            "repoless_annotation": "No repo source",
            "repoless_cached": true,
            "cache_path": dnf_cache.to_string_lossy(),
        }),
    ));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/upload-rpm/epel-release/noarch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "only uploads can be removed; epel-release.noarch is cached from the host's dnf cache"
    );
    assert!(dnf_cache.exists(), "and nothing is deleted");
    assert_eq!(
        view_package(&view(&app).await, "epel-release")["repoless_cached"],
        true
    );

    // A package with no RPM at all is still 404: there is nothing to
    // refuse, which is a different answer from refusing.
    let response = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/upload-rpm/nothing/noarch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn deleting_an_upload_recorded_outside_the_upload_directory_names_only_the_basename() {
    // A scanned host can set `uploaded: true` with a `cache_path` outside
    // the upload directory. The removal refuses it, and the operator is
    // told which file was refused -- the basename, which is the name they
    // chose -- and nothing about where the upload directory lives.
    let tmp = tempfile::tempdir().unwrap();
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let outside = elsewhere.join("epel-release-9-12.el9.noarch.rpm");
    std::fs::write(&outside, SNAPSHOT_SUPPLIED_SECRET).unwrap();
    let state = upload_state_from_scan(
        &tmp,
        serde_json::json!({
            "name": "epel-release",
            "version": "9",
            "release": "11.el9",
            "arch": "noarch",
            "repoless_annotation": "No repo source",
            "repoless_cached": true,
            "uploaded": true,
            "cache_path": outside.to_string_lossy(),
        }),
    );
    state.session.lock().unwrap().ensure_upload_dir().unwrap();
    let app = app(state);

    let response = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/upload-rpm/epel-release/noarch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let raw = String::from_utf8(bytes.to_vec()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "refusing to remove epel-release-9-12.el9.noarch.rpm: \
         the snapshot records it outside this session's upload directory"
    );
    let tmp_path = tmp.path().to_string_lossy();
    assert!(
        !raw.contains(tmp_path.as_ref()),
        "the response names no host directory: {raw}"
    );
    assert!(
        !raw.contains('/'),
        "the response carries no path separator at all: {raw}"
    );
    assert!(outside.exists(), "and nothing is deleted");
}

/// Stage one part file through the real `stage`, without committing it.
async fn stage_part(
    dir: &std::path::Path,
    filename: &str,
    content: &[u8],
) -> inspectah_web::upload::StagedPart {
    use axum::extract::{FromRequest, Multipart};
    let body = Body::from(multipart_body(&[file_part(filename, content)]));
    let mut multipart = Multipart::from_request(upload_request(body), &())
        .await
        .unwrap();
    let mut field = multipart.next_field().await.unwrap().unwrap();
    inspectah_web::upload::stage(dir, &mut field).await.unwrap()
}

#[tokio::test]
async fn overlapping_uploads_are_decided_by_the_last_commit() {
    // § 8.2: `stage` and `commit` are split so two uploads can be
    // interleaved deterministically. Both are staged before either
    // commits, which is the state two concurrent requests reach.
    const FILENAME: &str = "epel-release-9-12.el9.noarch.rpm";

    for (first, second) in [(&b"AAAA"[..], &b"BBBB"[..]), (&b"BBBB"[..], &b"AAAA"[..])] {
        let (state, tmp) = upload_state();
        let dir = tmp.path().join(UPLOAD_SUBDIR);
        {
            state.session.lock().unwrap().ensure_upload_dir().unwrap();
        }
        let a = stage_part(&dir, FILENAME, &rpm(FILENAME, first)).await;
        let b = stage_part(&dir, FILENAME, &rpm(FILENAME, second)).await;
        assert_eq!(
            part_files(&dir).len(),
            2,
            "each request stages its own part file"
        );

        let name = inspectah_core::rpm_filename::StagedName::parse(FILENAME).unwrap();
        {
            let mut session = state.session.lock().unwrap();
            let (ia, ib) = (a.identity().unwrap(), b.identity().unwrap());
            inspectah_web::upload::commit(&mut session, a, &name, &ia).unwrap();
            inspectah_web::upload::commit(&mut session, b, &name, &ib).unwrap();
        }

        assert_eq!(dir_entries(&dir), vec![FILENAME.to_string()]);
        assert_eq!(
            std::fs::read(dir.join(FILENAME)).unwrap(),
            rpm(FILENAME, second),
            "the commit that ran last wins"
        );
    }

    // A dropped part takes only its own file: the other upload is
    // untouched and still commits.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    {
        state.session.lock().unwrap().ensure_upload_dir().unwrap();
    }
    let a = stage_part(&dir, FILENAME, &rpm(FILENAME, b"AAAA")).await;
    let b = stage_part(&dir, FILENAME, &rpm(FILENAME, b"BBBB")).await;
    drop(a);
    assert_eq!(part_files(&dir).len(), 1, "only A's part file is gone");
    let name = inspectah_core::rpm_filename::StagedName::parse(FILENAME).unwrap();
    {
        let mut session = state.session.lock().unwrap();
        let ib = b.identity().unwrap();
        inspectah_web::upload::commit(&mut session, b, &name, &ib).unwrap();
    }
    assert_eq!(dir_entries(&dir), vec![FILENAME.to_string()]);
    assert_eq!(
        std::fs::read(dir.join(FILENAME)).unwrap(),
        rpm(FILENAME, b"BBBB")
    );
}

/// A request body that yields `prologue`, then `chunk` `full` times, then
/// a `rest`-byte tail, and then either ends or stalls forever -- the
/// client that stops sending. Lazy, so a 500 MiB body costs one chunk of
/// memory.
struct ChunkStream {
    prologue: Option<axum::body::Bytes>,
    chunk: axum::body::Bytes,
    full: usize,
    rest: usize,
    /// Sent after the tail: the closing boundary of a complete body.
    epilogue: Option<axum::body::Bytes>,
    stall: bool,
}

impl futures_core::Stream for ChunkStream {
    type Item = Result<axum::body::Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use std::task::Poll;
        if let Some(prologue) = self.prologue.take() {
            return Poll::Ready(Some(Ok(prologue)));
        }
        if self.full > 0 {
            self.full -= 1;
            return Poll::Ready(Some(Ok(self.chunk.clone())));
        }
        if self.rest > 0 {
            let rest = self.rest;
            self.rest = 0;
            return Poll::Ready(Some(Ok(self.chunk.slice(..rest))));
        }
        if let Some(epilogue) = self.epilogue.take() {
            return Poll::Ready(Some(Ok(epilogue)));
        }
        if self.stall {
            return Poll::Pending;
        }
        Poll::Ready(None)
    }
}

/// Chunk size the oversize-body test streams with: large enough that 500
/// MiB is a few hundred polls, small enough that the test holds one of
/// them in memory.
const TEST_CHUNK_BYTES: usize = 1024 * 1024;

#[tokio::test]
async fn upload_over_the_route_limit_is_413_and_leaves_no_part_file() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    // A 2 MiB body goes through, which the router's 1 MiB default limit
    // would refuse: the route's own UPLOAD_REQUEST_LIMIT_BYTES is the
    // one in force.
    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm(
                "epel-release-9-12.el9.noarch.rpm",
                &vec![b'x'; 2 * TEST_CHUNK_BYTES],
            ),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    std::fs::remove_file(dir.join("epel-release-9-12.el9.noarch.rpm")).unwrap();

    // One byte over the limit, counting the multipart framing. A preamble
    // longer than the framing allowance comes before the first boundary,
    // which the parser skips, so the RPM itself stays under the RPM limit
    // and the route's request limit is the one that refuses.
    let preamble = vec![b'p'; inspectah_web::UPLOAD_FRAMING_ALLOWANCE_BYTES + 1024];
    let mut header = preamble;
    header.extend_from_slice(
        format!(
            "\r\n--{UPLOAD_BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"epel-release-9-12.el9.noarch.rpm\"\r\n\r\n"
        )
        .as_bytes(),
    );
    let truncated_body = |total: usize| {
        let filler = total - header.len();
        Body::from_stream(ChunkStream {
            prologue: Some(axum::body::Bytes::from(header.clone())),
            chunk: axum::body::Bytes::from(vec![b'x'; TEST_CHUNK_BYTES]),
            full: filler / TEST_CHUNK_BYTES,
            rest: filler % TEST_CHUNK_BYTES,
            epilogue: None,
            stall: false,
        })
    };

    // Exactly at the limit the body is not refused for its size: it runs
    // out of multipart framing instead, which is the 400 below. Without
    // this case the 413 above could be any failure on a large body.
    let (status, body) = post_upload_body(
        &app,
        truncated_body(inspectah_web::UPLOAD_REQUEST_LIMIT_BYTES),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(dir_entries(&dir), Vec::<String>::new());

    let (status, body) = post_upload_body(
        &app,
        truncated_body(inspectah_web::UPLOAD_REQUEST_LIMIT_BYTES + 1),
    )
    .await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(
        dir_entries(&dir),
        Vec::<String>::new(),
        "the part file of a body that overran the limit does not survive"
    );
}

/// A complete one-file multipart body whose RPM is `size` bytes: the
/// header of the package `filename` names, then filler, streamed a chunk
/// at a time.
fn complete_upload_body(filename: &str, size: usize) -> Body {
    let rpm_header = rpm(filename, b"");
    let filler = size - rpm_header.len();
    let mut prologue = format!(
        "--{UPLOAD_BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
         filename=\"{filename}\"\r\n\r\n"
    )
    .into_bytes();
    prologue.extend_from_slice(&rpm_header);
    Body::from_stream(ChunkStream {
        prologue: Some(axum::body::Bytes::from(prologue)),
        chunk: axum::body::Bytes::from(vec![b'x'; TEST_CHUNK_BYTES]),
        full: filler / TEST_CHUNK_BYTES,
        rest: filler % TEST_CHUNK_BYTES,
        epilogue: Some(axum::body::Bytes::from(format!(
            "\r\n--{UPLOAD_BOUNDARY}--\r\n"
        ))),
        stall: false,
    })
}

/// The RPM upload cap is the archive member limit, 256 MiB, counted on
/// the RPM itself, so an RPM refine accepts always loads back from its
/// export.
#[tokio::test]
async fn upload_rpm_limit_is_the_member_limit() {
    const RPM: &str = "epel-release-9-12.el9.noarch.rpm";
    const MEMBER_LIMIT: usize = 268_435_456;
    assert_eq!(inspectah_web::UPLOAD_RPM_LIMIT_BYTES, MEMBER_LIMIT as u64);
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let (status, body) = post_upload_body(&app, complete_upload_body(RPM, MEMBER_LIMIT)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        std::fs::metadata(dir.join(RPM)).unwrap().len(),
        MEMBER_LIMIT as u64,
        "staged at its full size"
    );
    std::fs::remove_file(dir.join(RPM)).unwrap();

    let (status, body) = post_upload_body(&app, complete_upload_body(RPM, MEMBER_LIMIT + 1)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert!(
        body.to_string().contains("256 MiB"),
        "names the RPM limit: {body}"
    );
    assert_eq!(dir_entries(&dir), Vec::<String>::new());
}

/// How long a test waits for a concurrent upload to make progress
/// before it calls the server stuck.
const UPLOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// How often it looks.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// A body that sends a complete multipart header and the first bytes of
/// the file, then stops: the client that goes away mid-transfer.
fn stalled_upload_body(filename: &str) -> Body {
    let mut first = format!(
        "--{UPLOAD_BOUNDARY}\r\nContent-Disposition: form-data; \
         name=\"file\"; filename=\"{filename}\"\r\n\r\n"
    )
    .into_bytes();
    first.extend_from_slice(b"the first half of an rpm");
    Body::from_stream(ChunkStream {
        prologue: Some(axum::body::Bytes::from(first)),
        chunk: axum::body::Bytes::new(),
        full: 0,
        rest: 0,
        epilogue: None,
        stall: true,
    })
}

/// Wait until the stalled upload's part file is on disk, so what follows
/// is measuring a transfer in flight rather than one that never started.
async fn await_part_file(dir: &std::path::Path) {
    tokio::time::timeout(UPLOAD_WAIT, async {
        while part_files(dir).len() != 1 {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
    .await
    .expect("the upload never reached its part file");
}

#[tokio::test]
async fn upload_abandoned_mid_body_leaves_no_part_file() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let body = stalled_upload_body("epel-release-9-12.el9.noarch.rpm");
    let handle = tokio::spawn(async move { app.oneshot(upload_request(body)).await });

    // The part file exists while the transfer is in flight.
    await_part_file(&dir).await;

    // The client goes away: axum drops the handler future.
    handle.abort();
    let _ = handle.await;

    assert_eq!(
        dir_entries(&dir),
        Vec::<String>::new(),
        "an abandoned transfer leaves nothing behind"
    );
}

// Two workers, so that a `stage` moved inside the lock hold blocks one
// of them and leaves the other free to fire the timeout. On the
// single-threaded runtime the other tests use, that mutation would hang
// the suite instead of failing this test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_upload_does_not_block_another_request() {
    // What the stage/commit split exists for: the streaming happens
    // outside the session lock, so a client that stops sending holds its
    // own part file and nothing else. The interleaving test cannot show
    // this, because it takes the lock itself.
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    let app = app(state);

    let stalled = tokio::spawn({
        let app = app.clone();
        let body = stalled_upload_body("epel-release-latest-9.noarch.rpm");
        async move { app.oneshot(upload_request(body)).await }
    });
    await_part_file(&dir).await;

    let (status, body) = tokio::time::timeout(
        UPLOAD_WAIT,
        post_upload(
            &app,
            &[file_part(
                "epel-release-9-12.el9.noarch.rpm",
                &rpm("epel-release-9-12.el9.noarch.rpm", b"an rpm"),
            )],
        ),
    )
    .await
    .expect("a stalled upload must not hold the session lock");

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        dir_entries(&dir).len(),
        2,
        "the staged file, and the stalled request's part file beside it"
    );
    stalled.abort();
}

#[tokio::test]
async fn upload_directory_is_swept_of_dead_part_files_on_first_open() {
    let (state, tmp) = upload_state();
    let dir = tmp.path().join(UPLOAD_SUBDIR);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(".upload-dead.part"), b"half an rpm").unwrap();
    let app = app(state);

    let (status, body) = post_upload(
        &app,
        &[file_part(
            "epel-release-9-12.el9.noarch.rpm",
            &rpm("epel-release-9-12.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        dir_entries(&dir),
        vec!["epel-release-9-12.el9.noarch.rpm".to_string()],
        "the part file a dead process left is gone, and this upload's is too"
    );
}

// -- System Tuning section --------------------------------------------------

#[tokio::test]
async fn groups_list_system_tuning_in_system_config_after_kernel_boot() {
    let app = app(test_state());
    let (status, groups) = get_json(&app, "/api/groups").await;
    assert_eq!(status, StatusCode::OK);

    let system_config = groups
        .as_array()
        .expect("groups array")
        .iter()
        .find(|g| g["slug"] == "system-config")
        .expect("the System Configuration group");
    let ids: Vec<&str> = system_config["sections"]
        .as_array()
        .expect("sections array")
        .iter()
        .map(|s| s["id"].as_str().expect("id"))
        .collect();
    let kernel = ids
        .iter()
        .position(|id| *id == "kernel_boot")
        .expect("kernel_boot is listed");
    assert_eq!(ids.get(kernel + 1), Some(&"system_tuning"), "{ids:?}");

    let tuning = &system_config["sections"][kernel + 1];
    assert_eq!(tuning["label"], "System Tuning");
    assert_eq!(tuning["is_triage"], true);
}

/// The Storage group holds Mount points, and every section entry has a
/// label.
#[tokio::test]
async fn groups_label_every_section() {
    let app = app(test_state());
    let (status, groups) = get_json(&app, "/api/groups").await;
    assert_eq!(status, StatusCode::OK);

    let groups = groups.as_array().expect("groups array");
    let storage = groups
        .iter()
        .find(|g| g["slug"] == "storage-group")
        .expect("the Storage group");
    let ids: Vec<&str> = storage["sections"]
        .as_array()
        .expect("sections array")
        .iter()
        .map(|s| s["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, ["storage"]);
    for section in groups
        .iter()
        .flat_map(|g| g["sections"].as_array().expect("sections array"))
    {
        assert!(
            section.get("label").is_some(),
            "label presence on {}",
            section["id"]
        );
    }
}

const TUNED_PROFILE: &str = "site-throughput";

/// A host with one config file and an included custom tuned profile.
fn tuned_state() -> Arc<AppState> {
    let state = test_state();
    let mut snap = state.session.lock().unwrap().snapshot().clone();
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: TUNED_PROFILE.into(),
        tuned_disposition: Disposition::included(),
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// The item of every op the session's timeline holds, in order.
fn timeline_items(state: &AppState) -> Vec<inspectah_refine::types::ItemId> {
    use inspectah_refine::types::{RefinementOp, TimelineEntry};
    state
        .session
        .lock()
        .unwrap()
        .timeline_history()
        .into_iter()
        .map(|annotated| match annotated.entry {
            TimelineEntry::Op(RefinementOp::SetInclude { item_id, .. }) => item_id,
            other => panic!("a batch toggle records only SetInclude ops, got {other:?}"),
        })
        .collect()
}

fn tuned_item() -> inspectah_refine::types::ItemId {
    inspectah_refine::types::ItemId::TunedSelection
}

#[tokio::test]
async fn batch_toggle_system_tuning_produces_exactly_the_tuned_op() {
    let state = tuned_state();
    let (status, body) = post_json(
        &app(state.clone()),
        "/api/batch-toggle/system_tuning",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(timeline_items(&state), [tuned_item()]);
}

#[tokio::test]
async fn batch_toggle_kernel_boot_no_longer_reaches_the_tuned_row() {
    // Kernel & Boot holds no decision row, so its batch has no target and
    // is refused; the tuned row belongs to system_tuning.
    let state = tuned_state();
    let (status, body) = post_json(
        &app(state.clone()),
        "/api/batch-toggle/kernel_boot",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        !timeline_items(&state).contains(&tuned_item()),
        "the tuned row belongs to system_tuning"
    );
}

#[tokio::test]
async fn batch_toggle_system_config_group_still_reaches_the_tuned_row() {
    let state = tuned_state();
    let (status, body) = post_json(
        &app(state.clone()),
        "/api/batch-toggle/system-config",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = timeline_items(&state);
    assert!(items.contains(&tuned_item()), "{items:?}");
    assert!(
        items.contains(&inspectah_refine::types::ItemId::Config {
            path: "/etc/httpd/conf/httpd.conf".into()
        }),
        "the group toggle reaches the other sections too: {items:?}"
    );
}

/// "Exclude all" on System Tuning turns every decided kernel argument row
/// off in the same batch as the tuned row, leaves each selection (a typed
/// value stays selected) and is undone in one step (kernel argument rows
/// spec § 6.6).
#[tokio::test]
async fn exclude_all_tuning_covers_kernel_arguments_on_a_single_host() {
    use inspectah_refine::types::{ItemId, RefinementOp};
    let state = tuned_state();
    {
        let mut session = state.session.lock().unwrap();
        let mut snap = session.snapshot().clone();
        snap.kernel_boot = Some(KernelBootSection {
            tuned_active: TUNED_PROFILE.into(),
            tuned_disposition: Disposition::included(),
            ..crate::kernel_rows_support::kernel_with_rows("web01", "hugepages=4 nosmt opt=a\"b")
        });
        *session = RefineSession::new(snap);
        session
            .apply(RefinementOp::EditVariant {
                item_id: ItemId::KernelArgument {
                    name: "hugepages".into(),
                },
                content: "hugepages=8".into(),
                based_on: None,
                acknowledged: false,
            })
            .expect("a writable value is typed");
    }
    let app = app(state.clone());
    let rows = |view: &serde_json::Value| -> Vec<(String, bool, String)> {
        view["kernel_arguments"]
            .as_array()
            .expect("kernel_arguments")
            .iter()
            .map(|row| {
                (
                    row["name"].as_str().unwrap().to_owned(),
                    row["disposition"]["include"].as_bool().unwrap(),
                    row["selected"]["text"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let row = |name: &str, include: bool, text: &str| (name.to_owned(), include, text.to_owned());
    let before = vec![
        row("hugepages", true, "hugepages=8"),
        row("nosmt", true, "nosmt"),
        row("opt", false, "opt=a\"b"),
    ];
    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(rows(&view), before);

    let (status, body) = post_json(
        &app,
        "/api/batch-toggle/system_tuning",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(
        rows(&view),
        vec![
            row("hugepages", false, "hugepages=8"),
            row("nosmt", false, "nosmt"),
            row("opt", false, "opt=a\"b"),
        ]
    );
    assert_eq!(
        view["tuned"][0]["disposition"]["include"], false,
        "{}",
        view["tuned"]
    );

    let (status, body) = post_json(&app, "/api/undo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(rows(&view), before, "one undo step restores every row");
    assert_eq!(view["tuned"][0]["disposition"]["include"], true);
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

// ---------------------------------------------------------------------
// Every unit kind and its reasons on `/api/view` (§ 11.1).
// ---------------------------------------------------------------------

/// A token the secret pattern matches, planted in a local mount unit's
/// `What=` (T10).
const MOUNT_TOKEN: &str = "t10-mount-source-7f3a";
const MOUNT_UNIT: &str = "srv-data.mount";
const MOUNT_UNIT_PATH: &str = "/etc/systemd/system/srv-data.mount";
/// A protected unit masked on the host: the plan declines its mask.
const PROTECTED_UNIT: &str = "ostree-remount.service";
/// T15's pair of imported config entries, a file and a file under it.
const CONFLICT_FILE: &str = "/etc/app/conf";
const CONFLICT_CHILD: &str = "/etc/app/conf/x";
/// An imported zero-length unit file, its path spelled with an interior
/// `.`: the stager withholds it, and its row is found by that spelling.
const ZERO_LENGTH_UNIT: &str = "/etc/systemd/system/./zero.service";
/// An imported config entry the export writes: the control.
const WRITTEN_CONFIG: &str = "/etc/app.d/written.conf";

/// A host, through the scan against a base image (so refine keeps the
/// socket's owner included), with a socket enabled against its preset, a
/// masked protected unit and an administrator's mount unit whose `What=`
/// holds a credential; then the config entries above added as an imported
/// snapshot would carry them, since the collector cannot produce them.
fn every_kind_state() -> Arc<AppState> {
    let service = "[Service]\nExecStart=/usr/bin/true\n[Install]\nWantedBy=multi-user.target\n";
    let mut snap = unit_hosts::scan(
        unit_hosts::UnitHost::new()
            .base_package("glibc")
            .package("cockpit-ws")
            .unit("cockpit.socket", "enabled")
            .unit(PROTECTED_UNIT, "masked")
            .unit(MOUNT_UNIT, "enabled")
            .preset("disable *")
            .vendor_unit(
                "cockpit.socket",
                "[Socket]\nListenStream=9090\n[Install]\nWantedBy=sockets.target\n",
                Some("cockpit-ws"),
            )
            .vendor_unit(PROTECTED_UNIT, service, Some("ostree"))
            .mask(PROTECTED_UNIT)
            .etc_unit(
                MOUNT_UNIT,
                &format!(
                    "[Unit]\nDescription=Data volume\n\n[Mount]\n\
                     What=https://files.example/volume?token={MOUNT_TOKEN}\n\
                     Where=/srv/data\nOptions=defaults,nofail\n\n\
                     [Install]\nWantedBy=multi-user.target\n"
                ),
            ),
    );
    let files = &mut snap.config.as_mut().expect("a config section").files;
    for (path, content) in [
        (CONFLICT_FILE, "a=1\n"),
        (CONFLICT_CHILD, "b=2\n"),
        (ZERO_LENGTH_UNIT, ""),
        (WRITTEN_CONFIG, "c=3\n"),
    ] {
        files.push(ConfigFileEntry {
            path: path.into(),
            category: ConfigCategory::Other,
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    }
    Arc::new(AppState {
        session: Arc::new(Mutex::new(unit_hosts::session(&snap))),
    })
}

/// The row of `rows` whose `key` is `value`.
fn row_by<'a>(rows: &'a serde_json::Value, key: &str, value: &str) -> &'a serde_json::Value {
    rows.as_array()
        .expect("an array")
        .iter()
        .find(|r| r[key] == value)
        .unwrap_or_else(|| panic!("no row with {key} {value}: {rows}"))
}

/// § 11.1 through the production handlers: a socket row has its kind and
/// no `declined` until its owner is excluded, then the plan's reason with
/// the Containerfile's own text and no `attention_reason`; a protected
/// unit's row has its FIXME,
/// the config rows that offered a withheld file say so (and a written one
/// does not), and the mount finding is a row with its advisories and no
/// `include` key at all.
#[tokio::test]
async fn the_view_serves_unit_kinds_reasons_and_mount_findings() {
    let app = app(every_kind_state());
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let preview = json["containerfile_preview"].as_str().expect("a preview");

    let socket = row_by(&json["unit_states"], "unit", "cockpit.socket");
    assert_eq!(socket["kind"], "socket", "{socket}");
    assert_eq!(socket["fragment"], "vendor", "{socket}");
    assert!(socket.get("declined").is_none(), "{socket}");

    let protected = row_by(&json["unit_states"], "unit", PROTECTED_UNIT);
    assert_eq!(protected["kind"], "service");
    assert_eq!(protected["declined"]["renders"], "fixme", "{protected}");
    assert_eq!(protected["declined"]["reason"], "TargetNeedsUnit");
    let text = protected["declined"]["text"].as_str().expect("a text");
    assert!(
        preview.contains(&format!("# FIXME: {text}")),
        "the row's text is the Containerfile's line: {text}\n{preview}"
    );

    // Excluding the socket's owner declines its enable, on a row whose
    // `attention_reason` is null: `declined` stands on its own.
    set_package_include(&app, "cockpit-ws", "x86_64", false).await;
    let (_, after) = get_json(&app, "/api/view").await;
    let socket = row_by(&after["unit_states"], "unit", "cockpit.socket");
    assert!(socket.get("attention_reason").is_none(), "{socket}");
    assert_eq!(
        socket["declined"],
        serde_json::json!({
            "renders": "omitted",
            "reason": "PackageExcluded",
            "text": "cockpit.socket (package 'cockpit-ws' was excluded)",
        })
    );
    let after_preview = after["containerfile_preview"].as_str().expect("a preview");
    assert!(
        after_preview.contains("# Omitted: cockpit.socket (package 'cockpit-ws' was excluded)"),
        "{after_preview}"
    );

    let config = |path: &str| -> serde_json::Value {
        json["config_files"]
            .as_array()
            .expect("config_files")
            .iter()
            .find(|c| c["entry"]["path"] == path)
            .unwrap_or_else(|| panic!("no config row {path}"))
            .clone()
    };
    let conflict = |other: &str| {
        serde_json::json!({
            "outcome": "withheld",
            "why": "Conflict",
            "text": format!(
                "{other} is also staged, and one of the two paths is a directory of the \
                 other; exclude one of the two"
            ),
        })
    };
    assert_eq!(config(CONFLICT_FILE)["withheld"], conflict(CONFLICT_CHILD));
    assert_eq!(config(CONFLICT_CHILD)["withheld"], conflict(CONFLICT_FILE));
    assert_eq!(
        config(ZERO_LENGTH_UNIT)["withheld"]["why"],
        "ZeroLengthUnitFile",
        "the row is found by its own spelling"
    );
    // Control: a config row the export writes has no `withheld` key.
    assert!(config(WRITTEN_CONFIG).get("withheld").is_none());
    assert!(config(WRITTEN_CONFIG).get("entry").is_some());

    let finding = row_by(&json["mount_findings"], "unit", MOUNT_UNIT);
    assert_eq!(finding["kind"], "mount", "{finding}");
    assert_eq!(finding["state"], "enabled");
    assert_eq!(finding["mount_point"], "/srv/data");
    assert_eq!(finding["fragment"], "local");
    assert_eq!(finding["unit_file_path"], MOUNT_UNIT_PATH);
    let advisories = finding["advisories"].as_array().expect("advisories");
    assert!(!advisories.is_empty(), "{finding}");
    for line in advisories {
        let line = line.as_str().expect("a string");
        assert!(preview.contains(line), "{line}\n{preview}");
    }
    // Presence of a toggle key on the unit rows first, then its absence.
    assert!(socket.get("disposition").is_some());
    for row in json["mount_findings"].as_array().expect("an array") {
        assert!(row.get("include").is_none(), "{row}");
    }
}

/// T10 on the wire: the finding row exists with its mount point and
/// advisories, and the planted mount source is nowhere in `/api/view`.
#[tokio::test]
async fn the_mount_source_is_nowhere_in_the_view_response() {
    let app = app(every_kind_state());
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let finding = row_by(&json["mount_findings"], "unit", MOUNT_UNIT);
    assert_eq!(finding["mount_point"], "/srv/data");
    assert!(
        !finding["advisories"]
            .as_array()
            .expect("advisories")
            .is_empty()
    );
    let body = json.to_string();
    assert!(body.contains(MOUNT_UNIT_PATH), "presence first");
    assert!(!body.contains(MOUNT_TOKEN), "the mount source leaked");
}

/// T10 for a `What=` continued onto the next line: systemd reads the
/// `Where=/opt/token=...` line after it as part of the mount source. The
/// finding row has the mount point systemd uses, and the token is nowhere
/// in the `/api/view` body as the handler sends it.
#[tokio::test]
async fn a_continued_mount_source_is_nowhere_in_the_view_response() {
    use unit_hosts::{CONTINUED_MOUNT_POINT, CONTINUED_MOUNT_TOKEN, CONTINUED_MOUNT_UNIT};
    // Presence first: the host's unit file holds the token before redaction.
    let raw = unit_hosts::scan_unredacted(unit_hosts::continued_mount_host());
    assert!(
        serde_json::to_string(&raw)
            .expect("the snapshot serializes")
            .contains(CONTINUED_MOUNT_TOKEN),
        "the fixture plants the token"
    );
    let snap = unit_hosts::scan(unit_hosts::continued_mount_host());
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(unit_hosts::session(&snap))),
    }));

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/view")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(bytes.to_vec()).expect("the view is UTF-8");
    let json: serde_json::Value = serde_json::from_str(&body).expect("the view is JSON");

    let finding = row_by(&json["mount_findings"], "unit", CONTINUED_MOUNT_UNIT);
    assert_eq!(finding["mount_point"], CONTINUED_MOUNT_POINT, "{finding}");
    assert!(body.contains(CONTINUED_MOUNT_UNIT), "presence first");
    assert!(
        !body.contains(CONTINUED_MOUNT_TOKEN),
        "the continued mount source leaked"
    );
}

/// Two aggregate variants at one unit path, the selected one with content
/// and the alternative zero-length, both included as loaded. The include
/// is the path's and sits on the selected variant alone, so the view has
/// one included row and the projection's `config_withheld` lists nothing
/// for it. Selecting the zero-length alternative moves the include to it,
/// and only that row carries `withheld`; the excluded row never does.
#[test]
fn withheld_lands_on_the_included_variant_rows_only() {
    use inspectah_core::types::aggregate::VariantSelection;
    use inspectah_refine::types::{ContentHash, ItemId, RefinementOp};
    const PATH: &str = "/etc/systemd/system/variant.service";
    let variant = |content: &str, selection| ConfigFileEntry {
        path: PATH.into(),
        kind: ConfigFileKind::Unowned,
        category: ConfigCategory::Other,
        content: content.into(),
        disposition: Disposition::included(),
        variant_selection: selection,
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            variant("[Unit]\n", VariantSelection::Selected),
            variant("", VariantSelection::Alternative),
        ],
    });
    let mut session = RefineSession::new(snap);
    // (content, included, withheld) per config row, in view order.
    let rows = |session: &RefineSession| -> Vec<(String, bool, bool)> {
        let json = serde_json::to_value(inspectah_web::adapter::build_web_view(session))
            .expect("the view serializes");
        json["config_files"]
            .as_array()
            .expect("config_files")
            .iter()
            .map(|c| {
                (
                    c["entry"]["content"].as_str().expect("content").to_owned(),
                    c["entry"]["disposition"]["include"] == true,
                    c.get("withheld").is_some_and(|w| !w.is_null()),
                )
            })
            .collect()
    };
    let listed = |session: &RefineSession| -> Vec<serde_json::Value> {
        session
            .decisions()
            .config_withheld
            .iter()
            .filter(|c| c.path == PATH)
            .map(|c| serde_json::to_value(&c.withheld).expect("serializes"))
            .collect()
    };

    let loaded = rows(&session);
    assert_eq!(
        loaded
            .iter()
            .map(|(content, included, w)| (content.as_str(), *included, *w))
            .collect::<Vec<_>>(),
        [("[Unit]\n", true, false), ("", false, false)],
        "{loaded:?}"
    );
    assert!(
        listed(&session).is_empty(),
        "one content offered, none withheld"
    );

    session
        .apply(RefinementOp::SelectVariant {
            item_id: ItemId::Config { path: PATH.into() },
            target: ContentHash::from_content(b""),
            acknowledged: false,
        })
        .expect("the alternative is selectable");
    let one = rows(&session);
    assert_eq!(
        one.iter()
            .map(|(content, included, w)| (content.as_str(), *included, *w))
            .collect::<Vec<_>>(),
        [("[Unit]\n", false, false), ("", true, true)],
        "{one:?}"
    );
    let withheld = listed(&session);
    assert_eq!(withheld.len(), 1, "{withheld:?}");
    assert_eq!(withheld[0]["why"], "ZeroLengthUnitFile");
}

/// Plan review focus 1 at the web response: an escaped instance name, the
/// root slice `-.slice` and a 255-byte name round-trip through the
/// production `/api/view` handler byte for byte, and a `SetInclude` naming
/// each through `/api/op` is accepted and moves that row alone.
///
/// Built by hand, with the instance a vendor unit whose file is its
/// template, which the state change type admits for an enabled instance.
#[tokio::test]
async fn unusual_unit_names_round_trip_through_the_view_and_an_op() {
    use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitName, UnitSubject};
    let long = format!("{}.service", "a".repeat(255 - ".service".len()));
    assert_eq!(long.len(), 255);
    let names = [r"probe@a\x2db.service", "-.slice", long.as_str()];
    let name = |s: &str| UnitName::try_from(s.to_owned()).expect("a unit name");
    let change = |unit: &str, file: &str| {
        let subject = UnitSubject::new(
            name(unit),
            UnitFragment::Vendor {
                file: name(file),
                owning_package: None,
            },
        )
        .expect("a subject");
        UnitStateChange::new(
            CarriedUnit::try_from(subject).expect("a carried unit"),
            UnitState::Enabled,
            None,
        )
        .expect("a state change")
    };
    let mut snap = InspectionSnapshot::new();
    snap.units = Some(UnitSection {
        state_changes: vec![
            change(names[0], "probe@.service"),
            change(names[1], names[1]),
            change(names[2], names[2]),
        ],
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let row = |json: &serde_json::Value, unit: &str| -> serde_json::Value {
        json["unit_states"]
            .as_array()
            .expect("the view carries unit_states")
            .iter()
            .find(|s| s["unit"].as_str() == Some(unit))
            .cloned()
            .unwrap_or_else(|| panic!("no unit_states row named {unit:?}: {json}"))
    };
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    for unit in names {
        assert_eq!(row(&json, unit)["unit"], unit, "byte for byte");
        assert_eq!(row(&json, unit)["disposition"]["include"], true, "{unit}");
    }

    for (generation, unit) in (1..).zip(names) {
        let (status, response) = post_json(
            &app,
            "/api/op",
            serde_json::json!({
                "kind": "Op",
                "op": "SetInclude",
                "target": {
                    "item_id": {"kind": "Unit", "key": {"unit": unit}},
                    "include": false
                }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{unit}: {response}");
        assert_eq!(response["generation"], generation, "{unit}");
        let (_, json) = get_json(&app, "/api/view").await;
        assert_eq!(
            row(&json, unit)["disposition"]["include"],
            false,
            "{unit} is excluded"
        );
        for later in names.iter().skip(generation) {
            assert_eq!(
                row(&json, later)["disposition"]["include"],
                true,
                "{later} is untouched"
            );
        }
    }
}

// ---------------------------------------------------------------------
// Links, `UndeterminedInstall` records, `Also=` members and the default
// target on `/api/view` (§ 11.1, Task 4.11), from scanned hosts.
// ---------------------------------------------------------------------

/// The package that owns the vendor units of the link hosts.
const LINK_PACKAGE: &str = "apppkg";
/// A service with no `[Install]` section.
const NO_INSTALL_SERVICE: &str = "[Service]\nExecStart=/bin/true\n";
/// A service wanted by `multi-user.target`.
const WANTED_SERVICE: &str =
    "[Service]\nExecStart=/bin/true\n\n[Install]\nWantedBy=multi-user.target\n";

/// An app over a refine session opened from `host`'s scan.
fn scanned_app(host: unit_hosts::UnitHost) -> axum::Router {
    let snap = unit_hosts::scan(host);
    app(Arc::new(AppState {
        session: Arc::new(Mutex::new(unit_hosts::session(&snap))),
    }))
}

/// A host with `LINK_PACKAGE` installed over a base image holding glibc,
/// so refine keeps the package included.
fn link_host() -> unit_hosts::UnitHost {
    unit_hosts::UnitHost::new()
        .base_package("glibc")
        .package(LINK_PACKAGE)
}

/// `host` with a link to `unit` in `<parent>.wants` under `/etc`.
fn with_wants_link(host: unit_hosts::UnitHost, parent: &str, unit: &str) -> unit_hosts::UnitHost {
    host.link(
        &format!("/etc/systemd/system/{parent}.wants/{unit}"),
        &format!("/usr/lib/systemd/system/{unit}"),
    )
}

/// The view's `containerfile_preview`.
fn preview_of(json: &serde_json::Value) -> &str {
    json["containerfile_preview"].as_str().expect("a preview")
}

/// The one row of `rows` matching every `(key, value)` of `by`.
fn row_where<'a>(rows: &'a serde_json::Value, by: &[(&str, &str)]) -> &'a serde_json::Value {
    let found: Vec<_> = rows
        .as_array()
        .expect("an array")
        .iter()
        .filter(|r| by.iter().all(|(k, v)| r[*k] == *v))
        .collect();
    assert_eq!(found.len(), 1, "one row with {by:?}: {rows}");
    found[0]
}

/// Each of `row`'s `advisories`, which must be lines of `preview`.
fn advisories_in_preview(row: &serde_json::Value, preview: &str) -> Vec<String> {
    let lines: Vec<String> = row["advisories"]
        .as_array()
        .expect("advisories")
        .iter()
        .map(|l| l.as_str().expect("a string").to_owned())
        .collect();
    assert!(!lines.is_empty(), "{row}");
    for line in &lines {
        assert!(
            preview.lines().any(|l| l == line),
            "{line}\nis not a line of\n{preview}"
        );
    }
    lines
}

/// A `.wants` link to a unit with no `[Install]` is a `manual_links[]`
/// row with its relation, parent, the bare-string cause, the
/// Containerfile's lines and no `include` key, while the unit row beside
/// it has one. A link of an `UpheldBy=` unit carries the object cause
/// with its reason.
#[tokio::test]
async fn the_view_serves_hand_made_links_with_no_toggle() {
    let host = with_wants_link(
        link_host()
            .unit("backup.service", "static")
            .vendor_unit("backup.service", NO_INSTALL_SERVICE, None)
            .unit("app.service", "enabled")
            .preset("disable *")
            .vendor_unit("app.service", WANTED_SERVICE, Some(LINK_PACKAGE)),
        "multi-user.target",
        "backup.service",
    );
    let app = scanned_app(host);
    let (status, json) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    let link = row_where(&json["manual_links"], &[("unit", "backup.service")]);
    assert_eq!(link["relation"], "wants", "{link}");
    assert_eq!(link["parent"], "multi-user.target", "{link}");
    assert_eq!(link["cause"], "static_unit", "{link}");
    let lines = advisories_in_preview(link, preview_of(&json));
    assert!(
        lines.iter().any(|l| l.contains("add-wants")),
        "the command to carry it: {lines:?}"
    );
    assert!(link.get("not_applied").is_none(), "{link}");
    // Presence of a toggle key on the unit row first, then its absence.
    assert!(
        row_by(&json["unit_states"], "unit", "app.service")
            .get("disposition")
            .is_some()
    );
    assert!(link.get("include").is_none(), "{link}");

    let upheld = "[Service]\nExecStart=/bin/true\n\n[Install]\nWantedBy=multi-user.target\n\
                  UpheldBy=multi-user.target\n";
    let host = with_wants_link(
        unit_hosts::UnitHost::new()
            .base_package("needpkg")
            .unit("need.service", "disabled")
            .preset("enable need.service")
            .vendor_unit("need.service", upheld, Some("needpkg")),
        "multi-user.target",
        "need.service",
    );
    let (_, json) = get_json(&scanned_app(host), "/api/view").await;
    let link = row_where(&json["manual_links"], &[("unit", "need.service")]);
    assert_eq!(
        link["cause"],
        serde_json::json!({"undetermined": {"reason": "upheld_by"}}),
        "{link}"
    );
    advisories_in_preview(link, preview_of(&json));
}

/// The install-difference rows of Task 4.5b: `also` with
/// `vendor_install_only`, and a `.wants` link each way (T41's host). With
/// one install file excluded through `/api/op`, both link rows hold its
/// path in `not_applied` and the unit's `# Omitted:` line, which is in the
/// preview once; included again, `not_applied` goes and the blocks return.
#[tokio::test]
async fn the_view_serves_install_difference_links_and_their_omission() {
    let vendor = "[Service]\nExecStart=/bin/true\n\n[Install]\nWantedBy=multi-user.target\n\
                  Also=helper.service\n";
    let host = with_wants_link(
        link_host()
            .unit("app.service", "enabled")
            .preset("enable app.service")
            .vendor_unit("app.service", vendor, Some(LINK_PACKAGE)),
        "multi-user.target",
        "app.service",
    )
    .etc_unit("app.service", WANTED_SERVICE);
    let (_, json) = get_json(&scanned_app(host), "/api/view").await;
    let also = row_where(&json["manual_links"], &[("relation", "also")]);
    assert_eq!(also["parent"], "app.service", "{also}");
    assert_eq!(also["unit"], "helper.service", "{also}");
    assert_eq!(also["cause"], "vendor_install_only", "{also}");
    assert_eq!(
        advisories_in_preview(also, preview_of(&json)),
        [
            "# Advisory: app.service's package unit names helper.service in Also=, and its \
             files under /etc/systemd/system do not. The package install in the image acted \
             on the package's list.",
            "#   Check helper.service with systemctl is-enabled in the image.",
        ]
    );

    let reset = "/etc/systemd/system/app.service.d/10-reset.conf";
    let add = "/etc/systemd/system/app.service.d/20-add.conf";
    let host = with_wants_link(
        link_host()
            .unit("app.service", "enabled")
            .preset("enable app.service")
            .vendor_unit("app.service", WANTED_SERVICE, Some(LINK_PACKAGE)),
        "graphical.target",
        "app.service",
    )
    .file(reset, "[Install]\nWantedBy=\n")
    .file(add, "[Install]\nWantedBy=graphical.target\n");
    let app = scanned_app(host);
    let (_, json) = get_json(&app, "/api/view").await;
    let preview = preview_of(&json).to_owned();
    let host_only = row_where(
        &json["manual_links"],
        &[
            ("parent", "graphical.target"),
            ("cause", "host_install_only"),
        ],
    );
    let vendor_only = row_where(
        &json["manual_links"],
        &[
            ("parent", "multi-user.target"),
            ("cause", "vendor_install_only"),
        ],
    );
    let host_only_lines = advisories_in_preview(host_only, &preview);
    let vendor_only_lines = advisories_in_preview(vendor_only, &preview);
    for row in [host_only, vendor_only] {
        assert_eq!(row["relation"], "wants", "{row}");
        assert!(row.get("not_applied").is_none(), "{row}");
    }

    let drop_in = |path: &str| serde_json::json!({"kind": "DropIn", "key": {"path": path}});
    let (status, body) = set_include(&app, drop_in(add), false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, json) = get_json(&app, "/api/view").await;
    let preview = preview_of(&json);
    let rows = json["manual_links"].as_array().expect("manual_links");
    assert_eq!(rows.len(), 2, "both rows stay: {rows:?}");
    let omitted = format!(
        "# Omitted: app.service links (excluded from the export: {add}; the [Install] the \
         image reads is not the one recorded, so the source host's links for app.service are \
         not reproduced, and links its package install made may remain in the image. Check \
         them with systemctl is-enabled in the image.)"
    );
    for row in rows {
        assert_eq!(row["not_applied"], serde_json::json!([add]), "{row}");
        assert_eq!(row["advisories"], serde_json::json!([omitted]), "{row}");
    }
    assert_eq!(
        preview.lines().filter(|l| *l == omitted).count(),
        1,
        "{preview}"
    );
    assert!(!preview.contains("add-wants"), "{preview}");

    let (status, body) = set_include(&app, drop_in(add), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, json) = get_json(&app, "/api/view").await;
    for row in json["manual_links"].as_array().expect("manual_links") {
        assert!(row.get("not_applied").is_none(), "{row}");
    }
    let preview = preview_of(&json);
    for line in host_only_lines.iter().chain(&vendor_only_lines) {
        assert!(preview.lines().any(|l| l == line), "{line}\n{preview}");
    }
    assert!(!preview.contains(&omitted), "{preview}");
}

/// T40's `UpheldBy=` drop-in unit: an `undetermined_installs[]` row with
/// its reason, its install file and the Containerfile's block, and no
/// `include` key. With the drop-in excluded, `not_applied` holds it and
/// `advisories` the unit's `# Omitted:` line, which the preview holds.
#[tokio::test]
async fn the_view_serves_undetermined_installs_and_their_omission() {
    const DROP_IN: &str = "/etc/systemd/system/need.service.d/10-reset.conf";
    let host = unit_hosts::UnitHost::new()
        .base_package("needpkg")
        .unit("need.service", "disabled")
        .preset("enable need.service")
        .vendor_unit(
            "need.service",
            "[Service]\nExecStart=/bin/true\n\n[Install]\nRequiredBy=a.target\n",
            Some("needpkg"),
        )
        .file(DROP_IN, "[Install]\nUpheldBy=a.target\n");
    let app = scanned_app(host);
    let (_, json) = get_json(&app, "/api/view").await;
    let row = row_by(&json["undetermined_installs"], "unit", "need.service");
    assert_eq!(row["reason"], "upheld_by", "{row}");
    assert_eq!(row["install_files"], serde_json::json!([DROP_IN]), "{row}");
    let block = advisories_in_preview(row, preview_of(&json));
    assert!(
        block[0].starts_with("# Advisory: need.service is not carried:"),
        "{block:?}"
    );
    assert!(row.get("not_applied").is_none(), "{row}");
    // Presence of a toggle key on the drop-in row first, then its absence.
    assert!(
        row_by(&json["unit_dropins"], "path", DROP_IN)
            .get("disposition")
            .is_some()
    );
    assert!(row.get("include").is_none(), "{row}");

    let (status, body) = set_include(
        &app,
        serde_json::json!({"kind": "DropIn", "key": {"path": DROP_IN}}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, json) = get_json(&app, "/api/view").await;
    let row = row_by(&json["undetermined_installs"], "unit", "need.service");
    assert_eq!(row["not_applied"], serde_json::json!([DROP_IN]), "{row}");
    let lines = advisories_in_preview(row, preview_of(&json));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("# Omitted: need.service"), "{lines:?}");
    assert!(lines[0].contains(DROP_IN), "{lines:?}");
}

/// A host whose base-image `systemd` ships `graphical.target`, with
/// `app.service` enabled and `default.target` linked to `link` when given.
fn default_target_host(link: Option<&str>) -> unit_hosts::UnitHost {
    let host = link_host()
        .base_package("systemd")
        .unit("app.service", "enabled")
        .preset("disable *")
        .vendor_unit("app.service", WANTED_SERVICE, Some(LINK_PACKAGE))
        .vendor_unit(
            "graphical.target",
            "[Unit]\nDescription=Graphical Interface\n",
            Some("systemd"),
        );
    match link {
        Some(target) => host.link("/etc/systemd/system/default.target", target),
        None => host,
    }
}

/// T26 through the handlers: the view's `default_target` row, and its
/// toggle, `ItemId::DefaultTarget` on the wire as a kind with no key,
/// takes the `set-default` line out of the preview and puts it back. With
/// no default target the key is absent and the operation is refused.
#[tokio::test]
async fn the_default_target_row_toggles_its_set_default_line() {
    const SET_DEFAULT: &str = "RUN systemctl set-default -- graphical.target";
    let app = scanned_app(default_target_host(Some(
        "/usr/lib/systemd/system/graphical.target",
    )));
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(
        json["default_target"],
        serde_json::json!({
            "target": "graphical.target",
            "disposition": {"kind": "decided", "include": true, "edited": false},
            "level": "plain",
            "advisories": [],
            "declined": null,
        })
    );
    assert!(
        preview_of(&json)
            .lines()
            .any(|l| l.trim_end_matches(" \\") == SET_DEFAULT)
    );

    let item = serde_json::json!({"kind": "DefaultTarget"});
    let (status, body) = set_include(&app, item.clone(), false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(json["default_target"]["disposition"]["include"], false);
    assert!(!preview_of(&json).contains("set-default"), "{json}");

    let (status, body) = set_include(&app, item.clone(), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(json["default_target"]["disposition"]["include"], true);
    assert!(
        preview_of(&json)
            .lines()
            .any(|l| l.trim_end_matches(" \\") == SET_DEFAULT)
    );

    let none = scanned_app(default_target_host(None));
    let (_, json) = get_json(&none, "/api/view").await;
    assert!(json.get("default_target").is_none(), "{json}");
    let (status, body) = set_include(&none, item, false).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("default target"), "{body}");
}

/// T26 (§ 10.5): a local target whose config row is excluded is declined,
/// and the row's `declined` text is the preview's `# Omitted:` line.
#[tokio::test]
async fn a_declined_default_target_shows_the_omitted_line() {
    const LOCAL: &str = "/etc/systemd/system/custom.target";
    let app = scanned_app(
        default_target_host(Some(LOCAL)).etc_unit("custom.target", "[Unit]\nDescription=Custom\n"),
    );
    let (_, json) = get_json(&app, "/api/view").await;
    assert_eq!(json["default_target"]["target"], "custom.target");
    assert!(json["default_target"]["declined"].is_null(), "{json}");

    let (status, body) = set_include(
        &app,
        serde_json::json!({"kind": "Config", "key": {"path": LOCAL}}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, json) = get_json(&app, "/api/view").await;
    let declined = &json["default_target"]["declined"];
    assert_eq!(declined["renders"], "omitted", "{declined}");
    let text = declined["text"].as_str().expect("a text");
    assert!(
        preview_of(&json)
            .lines()
            .any(|l| l == format!("# Omitted: {text}")),
        "{text}\n{}",
        preview_of(&json)
    );
    assert!(
        json["default_target"]["disposition"]["include"] == true,
        "the record stays included"
    );
}

/// A unit row carries its `Also=` members with what their links say (T25
/// (a)'s owner with one member unlinked), and a unit whose `WantedBy=`
/// comes from an `/etc` drop-in carries that drop-in in
/// `install_drop_ins`. Each row lacks the other's list.
#[tokio::test]
async fn a_unit_row_serves_its_also_members_and_install_drop_ins() {
    let wanted_also = format!("{WANTED_SERVICE}Also=a.service b.service c.service\n");
    let mut host = link_host();
    for (name, state) in [
        ("bundle.service", "enabled"),
        ("a.service", "enabled"),
        ("b.service", "enabled"),
        ("c.service", "disabled"),
    ] {
        host = host.unit(name, state);
    }
    for rule in [
        "enable bundle.service",
        "enable a.service",
        "enable b.service",
        "disable *",
    ] {
        host = host.preset(rule);
    }
    for (name, text) in [
        ("bundle.service", wanted_also.as_str()),
        ("a.service", WANTED_SERVICE),
        ("b.service", WANTED_SERVICE),
        ("c.service", WANTED_SERVICE),
    ] {
        host = host.vendor_unit(name, text, Some(LINK_PACKAGE));
    }
    let (_, json) = get_json(&scanned_app(host), "/api/view").await;
    let owner = row_by(&json["unit_states"], "unit", "bundle.service");
    assert_eq!(
        owner["also"],
        serde_json::json!([
            {"unit": "a.service", "links": "installed"},
            {"unit": "b.service", "links": "installed"},
            {"unit": "c.service", "links": "unlinked"},
        ]),
        "{owner}"
    );
    assert!(owner.get("install_drop_ins").is_none(), "{owner}");

    const DROP_IN: &str = "/etc/systemd/system/app.service.d/10-install.conf";
    let host = link_host()
        .unit("app.service", "enabled")
        .preset("disable *")
        .vendor_unit("app.service", NO_INSTALL_SERVICE, Some(LINK_PACKAGE))
        .file(DROP_IN, "[Install]\nWantedBy=multi-user.target\n");
    let (_, json) = get_json(&scanned_app(host), "/api/view").await;
    let row = row_by(&json["unit_states"], "unit", "app.service");
    assert_eq!(
        row["install_drop_ins"],
        serde_json::json!([DROP_IN]),
        "{row}"
    );
    assert!(row.get("also").is_none(), "{row}");
}

/// The 389 Directory Server template, cut to what § 7.5 reads: the
/// instance's configuration is `/etc/dirsrv/slapd-%i` and its data
/// `/var/lib/dirsrv/slapd-%i`.
const DIRSRV_TEMPLATE: &str = "[Unit]\nDescription=389 Directory Server %i.\n\n[Service]\n\
     Type=notify\nExecStart=/usr/sbin/ns-slapd -D /etc/dirsrv/slapd-%i -i /run/dirsrv/slapd-%i.pid\n\n\
     [Install]\nWantedBy=multi-user.target\n";

/// § 11.1 through the production handlers: an instance row carries its
/// template in `instance_of`, its configuration in `required_config` and
/// its data in `data_paths`; a plain unit row carries both lists empty
/// and no `instance_of`.
#[tokio::test]
async fn an_instance_row_serves_its_template_configuration_and_data() {
    const INSTANCE: &str = "dirsrv@example.service";
    const TEMPLATE: &str = "dirsrv@.service";
    const PACKAGE: &str = "389-ds-base";
    let host = unit_hosts::UnitHost::new()
        .base_package("glibc")
        .package(PACKAGE)
        .unit(TEMPLATE, "indirect")
        .preset("disable *")
        .vendor_unit(TEMPLATE, DIRSRV_TEMPLATE, Some(PACKAGE))
        .link(
            &format!("/etc/systemd/system/multi-user.target.wants/{INSTANCE}"),
            &format!("/usr/lib/systemd/system/{TEMPLATE}"),
        )
        .file("/etc/dirsrv/slapd-example/dse.ldif", "dn: cn=config\n")
        .dir("/var/lib/dirsrv/slapd-example");
    let (_, json) = get_json(&scanned_app(host), "/api/view").await;
    let row = row_by(&json["unit_states"], "unit", INSTANCE);
    assert_eq!(row["instance_of"], TEMPLATE, "{row}");
    assert_eq!(
        row["required_config"],
        serde_json::json!(["/etc/dirsrv/slapd-example"]),
        "{row}"
    );
    assert_eq!(
        row["data_paths"],
        serde_json::json!(["/var/lib/dirsrv/slapd-example"]),
        "{row}"
    );

    let host = link_host()
        .unit("app.service", "enabled")
        .preset("disable *")
        .vendor_unit("app.service", WANTED_SERVICE, Some(LINK_PACKAGE));
    let (_, json) = get_json(&scanned_app(host), "/api/view").await;
    let row = row_by(&json["unit_states"], "unit", "app.service");
    assert!(row.get("instance_of").is_none(), "{row}");
    assert_eq!(row["required_config"], serde_json::json!([]), "{row}");
    assert_eq!(row["data_paths"], serde_json::json!([]), "{row}");
}

/// A failed `rpm -Va` survives the warnings header's cap: with more
/// ownerless repo files than the header carries, each one a notice, the
/// header still names the missing-configuration consequence in full,
/// once, rather than folding it into "...and N more".
#[tokio::test]
async fn export_header_keeps_a_failed_rpm_va_past_a_run_of_repo_notices() {
    use inspectah_core::types::rpm::{RPM_VA_FAILED_WARNING, RepoFile, rpm_va_failed_warning};
    /// Comfortably more than the header carries before it summarizes.
    const OWNERLESS_REPO_FILES: usize = 25;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        repo_files: (0..OWNERLESS_REPO_FILES)
            .map(|i| RepoFile {
                path: format!("/etc/yum.repos.d/r{i}.repo"),
                // No [section] header, so no repo owns it: one notice each.
                content: format!("baseurl=https://example.com/r{i}\n"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    snap.warnings.push(rpm_va_failed_warning());
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let (status, headers, _) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let header: Vec<serde_json::Value> =
        serde_json::from_str(headers["x-export-warnings"].to_str().unwrap()).unwrap();
    let texts: Vec<&str> = header.iter().map(|w| w["text"].as_str().unwrap()).collect();
    assert!(
        texts.iter().any(|t| t.ends_with(" more")),
        "the header must be over its cap for this to test anything: {texts:#?}"
    );
    let failed: Vec<&serde_json::Value> = header
        .iter()
        .filter(|w| w["text"] == RPM_VA_FAILED_WARNING)
        .collect();
    assert_eq!(failed.len(), 1, "{texts:#?}");
    assert_eq!(failed[0]["kind"], "failure");
}

/// The fleet notices of the convergence spec § 10 ride in the header: a
/// fleet whose hosts' changes the image leaves out sends the one line the
/// aggregate command prints, as a notice, every byte printable.
#[tokio::test]
async fn export_header_carries_the_fleet_host_changes_line() {
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::os::OsRelease;
    let host = |hostname: &str, files: &[(&str, &str)]| {
        let mut snap = InspectionSnapshot::new();
        snap.meta
            .insert("hostname".into(), serde_json::json!(hostname));
        snap.os_release = Some(OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            files: files
                .iter()
                .map(|(path, content)| ConfigFileEntry {
                    path: (*path).into(),
                    content: (*content).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        snap
    };
    let (facts, _) = crate::own_base::merge_snapshots(
        vec![
            host("web-1", &[("/etc/only-web-1.conf", "hardened\n")]),
            host("web-2", &[]),
        ],
        None,
        None,
    )
    .expect("the hosts merge");
    let fleet = inspectah_pipeline::defaults::decide_fleet(facts);
    let expected = inspectah_pipeline::render::fleet_notices::export_warnings(&fleet);
    assert_eq!(expected.len(), 1, "{expected:?}");
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet))),
    }));

    let (status, headers, _) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let raw = headers["x-export-warnings"]
        .to_str()
        .expect("a printable header");
    let header: Vec<serde_json::Value> = serde_json::from_str(raw).unwrap();
    let lines: Vec<&serde_json::Value> = header
        .iter()
        .filter(|w| w["text"] == expected[0].text().expect("a text entry"))
        .collect();
    assert_eq!(lines.len(), 1, "{header:#?}");
    assert_eq!(lines[0]["kind"], "notice");
    assert!(
        expected[0]
            .text()
            .expect("a text entry")
            .contains("/etc/only-web-1.conf"),
        "{}",
        expected[0].text().expect("a text entry")
    );
}

/// A session sensitive only for its unmanaged payloads: two redacted
/// copies, one excluded redacted copy that does not count, one file
/// redaction could not check, and `ownerless` repo files that each add a
/// header notice.
fn unmanaged_redaction_app(ownerless: usize) -> axum::Router {
    use inspectah_core::types::nonrpm::{
        PayloadRedaction, UncheckedPayload, UnmanagedFile, UnmanagedFileSection,
    };
    use inspectah_core::types::rpm::RepoFile;
    let file = |path: &str, payload_redaction, disposition| UnmanagedFile {
        path: path.into(),
        size: 16,
        disposition,
        payload_redaction,
        ..Default::default()
    };
    let items = vec![
        file(
            "/opt/app/app.env",
            PayloadRedaction::Redacted,
            Disposition::included(),
        ),
        file(
            "/opt/app/compose.yaml",
            PayloadRedaction::Redacted,
            Disposition::included(),
        ),
        file(
            "/opt/app/old.env",
            PayloadRedaction::Redacted,
            Disposition::excluded(),
        ),
        file(
            "/opt/app/big.conf",
            PayloadRedaction::Withheld(UncheckedPayload::TooLarge),
            Disposition::included(),
        ),
    ];
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        total_count: items.len(),
        total_size: 64,
        items,
        usr_entries: Vec::new(),
        withheld: Vec::new(),
    });
    snap.rpm = Some(RpmSection {
        repo_files: (0..ownerless)
            .map(|i| RepoFile {
                path: format!("/etc/yum.repos.d/r{i}.repo"),
                // No [section] header, so no repo owns it: one notice each.
                content: format!("baseurl=https://example.com/r{i}\n"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    assert!(
        !snap.sensitive_snapshot,
        "only the payloads may make it sensitive"
    );
    app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }))
}

/// The unmanaged clauses for [`unmanaged_redaction_app`], as the scan
/// prints them: the excluded copy is not counted.
const UNMANAGED_REASONS: [&str; 2] = [
    "2 unmanaged files redacted before bundling",
    "1 unmanaged file left out, not checkable for credentials",
];

/// A session whose only sensitive content is redacted or withheld
/// unmanaged payloads is refused with a 428 that says so, rather than an
/// empty `sensitivity_summary`.
#[tokio::test]
async fn an_unmanaged_only_sensitive_export_names_its_payloads_in_the_428() {
    let app = unmanaged_redaction_app(0);
    let (status, _, body) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["sensitivity_summary"],
        serde_json::json!(UNMANAGED_REASONS),
        "{json}"
    );
}

/// The acknowledged export repeats the scan's unmanaged notice, as a
/// notice, and keeps it past more repo notices than the header carries.
#[tokio::test]
async fn export_header_repeats_the_unmanaged_notice_past_a_run_of_repo_notices() {
    /// Comfortably more than the header carries before it summarizes.
    const OWNERLESS_REPO_FILES: usize = 25;
    let app = unmanaged_redaction_app(OWNERLESS_REPO_FILES);
    let generation = view(&app).await["generation"].as_u64().unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("/api/tarball")
        .header("content-type", "application/json")
        .header("x-ack-sensitive", "true")
        .body(Body::from(
            serde_json::json!({ "generation": generation }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let header: Vec<serde_json::Value> =
        serde_json::from_str(response.headers()["x-export-warnings"].to_str().unwrap()).unwrap();
    let texts: Vec<&str> = header.iter().map(|w| w["text"].as_str().unwrap()).collect();
    assert!(
        texts.iter().any(|t| t.ends_with(" more")),
        "the header must be over its cap for this to test anything: {texts:#?}"
    );
    let want = format!("{}; see secrets-review.md.", UNMANAGED_REASONS.join("; "));
    let notices: Vec<&serde_json::Value> = header.iter().filter(|w| w["text"] == want).collect();
    assert_eq!(notices.len(), 1, "{texts:#?}");
    assert_eq!(notices[0]["kind"], "notice");
}

/// Repo file parses one refine operation may make, end to end: the
/// `/api/op` handler applying a package `SetInclude` and building the view
/// it returns, on a host whose `redhat.repo` holds 500 sections, where an
/// auto package owns an enabled unit, and where one package routes to a
/// disabled repo and another is proved by a repo it enables, with no
/// upload and with a verified one.
///
/// Measured at 2 in both cases on 2026-12-21: each of the two files is
/// parsed once, since every set the projections, the view, the unit plan
/// and the preview build reads the session's one memo (`RepoParses`), the
/// default-carried unit owners are read from a set already built, and a
/// staged definition is looked up in the sections parsed when the set was
/// built. Building the unit plan's and the unit owners' sets with fresh
/// parses measured 22, and looking each definition up by parsing the
/// staged files again 62. Before the memo the fixture measured 130
/// without the disabled-repo and repo-enabling packages, and 50 without
/// the unit owner either. The budget is the measured count with no
/// margin, so one more unshared parse fails it. Putting the beta.7 per-candidate parse back into routing (which
/// made each operation on a subscribed RHEL 9 host take about 13 s)
/// measured 3078 parses here, without the unit owner. Counting parses,
/// not time, keeps the test deterministic.
const REPO_PARSES_PER_OP_BUDGET: usize = 2;

/// Sections in each large repo file, about a subscribed RHEL 9 host's
/// `redhat.repo`.
const LARGE_REPO_SECTIONS: usize = 500;

/// Sections in the custom repo file the export stages.
const STAGED_REPO_SECTIONS: usize = 10;

/// Repo file parses building a refine session may make, on a host with
/// two 500-section repo files.
///
/// Measured at 10 on 2026-12-21, since building the first view reads repo
/// files from the session's parse memo: 38 before it, and 30 on
/// 2026-11-23. Each pass over the files parses every file once, a fixed
/// number whatever the sections. The budget is the measured count with no
/// margin, like the per-operation one. Looking each section's
/// definition up by re-parsing every file, as the session's repo index
/// did through beta.8 (0.6 s of a release build's 1 s startup on a
/// subscribed RHEL 9 host), measured 4030 parses here. Counting parses,
/// not time, keeps the test deterministic.
const REPO_PARSES_PER_STARTUP_BUDGET: usize = 10;

/// A repo file of `sections` sections named `<prefix>-<i>`, every other
/// one enabled, for the parse budget tests.
fn budget_repo_file(
    name: &str,
    prefix: &str,
    sections: usize,
    default: bool,
) -> inspectah_core::types::rpm::RepoFile {
    inspectah_core::types::rpm::RepoFile {
        path: format!("/etc/yum.repos.d/{name}"),
        content: (0..sections)
            .map(|i| {
                format!(
                    "[{prefix}-{i}]\nbaseurl=https://cdn.example/{i}\nenabled={}\n",
                    i % 2
                )
            })
            .collect(),
        is_default_repo: default,
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// Building a refine session stays within a fixed number of repo file
/// parses however many sections the host's repo files hold.
#[test]
fn refine_startup_parses_repo_files_within_a_fixed_budget() {
    use inspectah_core::types::repo::parse_count;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        repo_files: vec![
            budget_repo_file("redhat.repo", "rh", LARGE_REPO_SECTIONS, true),
            budget_repo_file("custom.repo", "custom", LARGE_REPO_SECTIONS, false),
        ],
        ..Default::default()
    });

    parse_count::reset();
    let _session = RefineSession::new(snap);
    let parses = parse_count::get();

    assert!(
        parses <= REPO_PARSES_PER_STARTUP_BUDGET,
        "building the session parsed repo files {parses} times, over the \
         budget of {REPO_PARSES_PER_STARTUP_BUDGET}"
    );
}

/// One refine operation stays within a fixed number of repo file parses
/// however many sections the host's repo files hold, with no upload and
/// with a verified one, whose `uploaded` flag sends the unit-owner hold to
/// read package routing.
#[tokio::test(flavor = "current_thread")]
async fn one_refine_op_parses_repo_files_within_a_fixed_budget() {
    use inspectah_core::types::repo::{RepoAttribution, RepoId, parse_count};
    use inspectah_refine::types::ItemId;

    let package = |name: &str, repo: &str| PackageEntry {
        name: name.into(),
        version: "1".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: repo.into(),
        repo_attribution: RepoAttribution::Exact {
            id: RepoId::new(repo),
        },
        disposition: Disposition::included(),
        ..Default::default()
    };
    let tool = ItemId::Package {
        name: "custom-tool".into(),
        arch: "x86_64".into(),
    };
    // An auto package owning an enabled unit, so the passes that build a
    // set only for unit owners build one.
    const UNIT_OWNER: &str = "unit-owner";
    // Parses made by one op, after `custom-tool`'s upload when `upload`
    // holds.
    let measure = async |upload: bool| {
        let mut packages_added = vec![
            package("from-rh", "rh-1"),
            package("from-rh-disabled", "rh-2"),
            package("from-custom", "custom-3"),
            package("from-gone", "gone"),
            package(UNIT_OWNER, "rh-3"),
            // Routed to its disabled repo, and proved by a repo it
            // enables: both look a definition up among the staged files.
            PackageEntry {
                repoless_annotation: "No repo source: repo 'custom-2' not in enabled repos".into(),
                ..package("from-custom-disabled", "custom-2")
            },
            PackageEntry {
                repo_enabling_from: vec![RepoId::new("custom-1")],
                ..package("custom-release", "custom-1")
            },
        ];
        if upload {
            packages_added.push(unknown_provenance_package("custom-tool"));
        }
        let leaves = ["from-rh", "from-rh-disabled", "from-custom", "from-gone"]
            .map(|name| format!("{name}.x86_64"));
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added,
            repo_files: vec![
                budget_repo_file("redhat.repo", "rh", LARGE_REPO_SECTIONS, true),
                budget_repo_file("custom.repo", "custom", STAGED_REPO_SECTIONS, false),
            ],
            leaf_packages: Some(leaves.to_vec()),
            auto_packages: Some(vec![format!("{UNIT_OWNER}.x86_64")]),
            leaf_dep_tree: leaves
                .iter()
                .map(|leaf| (leaf.clone(), serde_json::json!([])))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            file_ownership: vec![inspectah_core::types::rpm::FileOwnershipEntry {
                package_name: UNIT_OWNER.into(),
                paths: vec![format!("/usr/lib/systemd/system/{UNIT_OWNER}.service")],
            }],
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            inventory: vec![UnitInventoryEntry {
                unit: format!("{UNIT_OWNER}.service")
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Enabled,
                preset: None,
            }],
            ..Default::default()
        });
        let tmp = tempfile::tempdir().unwrap();
        let mut session = RefineSession::new(scanned(snap));
        session.set_upload_dir(tmp.path().join(UPLOAD_SUBDIR));
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });
        let app = app(state.clone());
        if upload {
            upload_tool(&app).await;
            assert!(
                state.session.lock().unwrap().upload_settles(&tool),
                "the upload must be verified to test anything"
            );
        }

        // Building the session and the upload parse too; only the
        // operation is counted. A current-thread runtime runs the handler
        // on this thread, so the thread-local counter sees every parse it
        // makes.
        parse_count::reset();
        set_package_include(&app, "from-rh", "x86_64", false).await;
        parse_count::get()
    };

    for (case, upload) in [("no upload", false), ("a verified upload", true)] {
        let parses = measure(upload).await;
        assert!(
            parses > 0,
            "{case}: the operation must reach repo routing to test anything"
        );
        assert!(
            parses <= REPO_PARSES_PER_OP_BUDGET,
            "{case}: one operation parsed repo files {parses} times, over the \
             budget of {REPO_PARSES_PER_OP_BUDGET}"
        );
    }
}

/// An operation that follows a settlement change parses repo files no
/// more often than the same operation with nothing changed. The op finds
/// the staged upload deleted outside the API, and the view it recomputes
/// for itself is the one recompute that change gets: recomputing once for
/// the change and again for the op parsed every repo file twice over.
#[tokio::test(flavor = "current_thread")]
async fn an_op_after_a_settlement_change_parses_repo_files_no_more_than_one_without() {
    use inspectah_core::types::repo::{RepoAttribution, RepoId, parse_count};
    use inspectah_refine::types::ItemId;

    let package = |name: &str, repo: &str| PackageEntry {
        name: name.into(),
        version: "1".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: repo.into(),
        repo_attribution: RepoAttribution::Exact {
            id: RepoId::new(repo),
        },
        disposition: Disposition::included(),
        ..Default::default()
    };
    let tool = ItemId::Package {
        name: "custom-tool".into(),
        arch: "x86_64".into(),
    };
    // Parses made by one op after `custom-tool`'s upload, with the staged
    // file deleted first when `delete` holds, and whether the upload still
    // settled the warning once the op returned.
    let measure = async |delete: bool| {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                package("from-rh", "rh-1"),
                package("from-rh-disabled", "rh-2"),
                package("from-custom", "custom-3"),
                package("from-gone", "gone"),
                unknown_provenance_package("custom-tool"),
            ],
            repo_files: vec![
                budget_repo_file("redhat.repo", "rh", LARGE_REPO_SECTIONS, true),
                budget_repo_file("custom.repo", "custom", STAGED_REPO_SECTIONS, false),
            ],
            ..Default::default()
        });
        let tmp = tempfile::tempdir().unwrap();
        let mut session = RefineSession::new(scanned(snap));
        session.set_upload_dir(tmp.path().join(UPLOAD_SUBDIR));
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });
        let app = app(state.clone());
        upload_tool(&app).await;
        assert!(state.session.lock().unwrap().upload_settles(&tool));
        if delete {
            std::fs::remove_file(tmp.path().join(UPLOAD_SUBDIR).join(TOOL_RPM)).unwrap();
        }

        // A current-thread runtime runs the handler on this thread, so the
        // thread-local counter sees every parse it makes.
        parse_count::reset();
        set_package_include(&app, "from-rh", "x86_64", false).await;
        let parses = parse_count::get();
        // Read under the lock, not through `/api/view`, which reads the
        // upload directory again itself.
        let settles = state.session.lock().unwrap().upload_settles(&tool);
        (parses, settles)
    };

    let (unchanged, settles) = measure(false).await;
    assert!(settles, "the upload must still settle with nothing deleted");
    let (changed, settles) = measure(true).await;
    assert!(
        !settles,
        "the op must notice the deletion, or this measures nothing"
    );
    assert!(
        changed <= unchanged,
        "an op after a settlement change parsed repo files {changed} times, \
         the same op with nothing changed {unchanged}"
    );
}

/// A base image record with no package, account or path, for a session
/// that needs a baseline to take Image delivery.
fn empty_baseline() -> inspectah_core::baseline::BaselineData {
    inspectah_core::baseline::BaselineData {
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

/// The users section's delivery switch: the view carries it, the route
/// sets it and undo restores it; a value other than `provisioning` or
/// `image` is a bad request. The view's preserved-hash
/// flag, `credentials_in_image.hashes`, follows it.
#[tokio::test]
async fn local_user_delivery_route_sets_the_section_switch() {
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({
            "name": "admin",
            "uid": 1000,
            "primary_group": "admin",
            "group_gids": {"admin": 1000},
            "password_choice": "preserve",
            "password_hash": "$6$adminsalt$AdminHashForTheImageLayer"
        })],
        ..Default::default()
    });

    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let (status, view) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["local_user_delivery"], "provisioning");
    assert_eq!(view["credentials_in_image"]["hashes"], false);

    let (status, view) = post_json(
        &app,
        "/api/local-user-delivery",
        serde_json::json!({"delivery": "image"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["local_user_delivery"], "image");
    // The image writes admin's preserved hash: the view says so.
    assert_eq!(view["credentials_in_image"]["hashes"], true);

    let (status, body) = post_json(
        &app,
        "/api/local-user-delivery",
        serde_json::json!({"delivery": "useradd"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, _) = post_json(&app, "/api/undo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(view["local_user_delivery"], "provisioning");
    assert_eq!(view["credentials_in_image"]["hashes"], false);
}

/// The view's credential fields: under Image delivery, alice's kept key
/// is in the image and bob, with no password and no key, cannot log in;
/// under Provisioning both are empty. The old field is gone.
#[tokio::test]
async fn view_carries_credentials_in_image_and_users_without_login() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.preserved_ssh_keys = true;
    let user = |name: &str, uid: u32, keys: &[&str]| {
        serde_json::json!({
            "name": name,
            "uid": uid,
            "gid": uid,
            "home": format!("/home/{name}"),
            "shell": "/bin/bash",
            "primary_group": name,
            "group_gids": {name: uid},
            "ssh_key_count": keys.len(),
            "ssh_keys": keys
        })
    };
    snap.users_groups = Some(UserGroupSection {
        users: vec![
            user(
                "alice",
                1001,
                &["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleOnly alice@laptop"],
            ),
            user("bob", 1002, &[]),
        ],
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let (status, view) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        view["credentials_in_image"],
        serde_json::json!({"hashes": false, "keys": false})
    );
    assert_eq!(view["image_users_without_login"], serde_json::json!([]));

    let (status, view) = post_json(
        &app,
        "/api/local-user-delivery",
        serde_json::json!({"delivery": "image"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view["credentials_in_image"],
        serde_json::json!({"hashes": false, "keys": true})
    );
    assert_eq!(
        view["image_users_without_login"],
        serde_json::json!(["bob"])
    );
    let fields = view.as_object().unwrap();
    assert!(
        !fields.keys().any(|k| k.starts_with("preserved_hash")),
        "the old flag is gone: {view}"
    );
}

/// The header names kept SSH keys in the image by catalog key: under
/// Image delivery, a session whose snapshot kept keys for one user sends
/// the keyed entry exactly, with no `text`, and no text entry mentions
/// the keys; the same session under Provisioning sends no keyed entry.
#[tokio::test]
async fn export_header_names_kept_keys_by_key() {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = empty_baseline();
    snap.preserved_ssh_keys = true;
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({
            "name": "alice",
            "uid": 1001,
            "gid": 1001,
            "home": "/home/alice",
            "shell": "/bin/bash",
            "primary_group": "alice",
            "group_gids": {"alice": 1001},
            "ssh_key_count": 1,
            "ssh_keys": ["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleOnly alice@laptop"]
        })],
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));
    let header = |headers: &axum::http::HeaderMap| -> Vec<serde_json::Value> {
        serde_json::from_str(headers["x-export-warnings"].to_str().unwrap()).unwrap()
    };
    let keyed = |entries: &[serde_json::Value]| -> Vec<serde_json::Value> {
        entries
            .iter()
            .filter(|w| w.get("key").is_some())
            .cloned()
            .collect()
    };

    let (status, headers, _) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let provisioning = header(&headers);
    assert_eq!(keyed(&provisioning), Vec::<serde_json::Value>::new());

    let (status, view) = post_json(
        &app,
        "/api/local-user-delivery",
        serde_json::json!({"delivery": "image"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let (status, headers, _) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let image = header(&headers);
    assert_eq!(
        keyed(&image),
        vec![serde_json::json!({
            "kind": "notice",
            "key": "image_holds_kept_ssh_keys",
            "users": 1
        })],
        "{image:#?}"
    );
    assert!(
        image
            .iter()
            .filter_map(|w| w["text"].as_str())
            .all(|t| !t.contains("SSH")),
        "{image:#?}"
    );
}

// ── Language packages view: one predicate with the export ──────────

/// A host with every kind of non-RPM item the language view has to sort:
/// a pip venv and an npm app directory (no `lang`, as the collector writes
/// them), npm globals (`lang: npm`), and two bare ELF binaries (`lang` set
/// by `readelf`, no packages).
fn language_view_state() -> Arc<AppState> {
    use inspectah_core::util::{METHOD_NPM_GLOBAL, METHOD_NPM_LOCKFILE, METHOD_PYTHON_VENV};

    let pkg = |name: &str, version: &str| PipPackage {
        name: name.into(),
        version: version.into(),
        pinned: true,
    };
    let manifests = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let mut snap = InspectionSnapshot::new();
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![
            NonRpmItem {
                path: "opt/app/venv".into(),
                name: "venv".into(),
                method: METHOD_PYTHON_VENV.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                packages: vec![pkg("flask", "2.0")],
                manifest_files: manifests(&[("requirements.txt", "flask==2.0\n")]),
                ..Default::default()
            },
            NonRpmItem {
                path: "opt/webapp".into(),
                name: "webapp".into(),
                method: METHOD_NPM_LOCKFILE.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                packages: vec![pkg("express", "4.18.2")],
                manifest_files: manifests(&[("package.json", "{}"), ("package-lock.json", "{}")]),
                ..Default::default()
            },
            NonRpmItem {
                path: "usr/lib/node_modules".into(),
                name: "npm-globals".into(),
                method: METHOD_NPM_GLOBAL.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                lang: "npm".into(),
                packages: vec![pkg("pm2", "5.3.0")],
                ..Default::default()
            },
            NonRpmItem {
                path: "usr/local/bin/tool".into(),
                name: "tool".into(),
                method: "readelf (c/c++)".into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                lang: "c/c++".into(),
                ..Default::default()
            },
            NonRpmItem {
                path: "opt/app/bin/myapp".into(),
                name: "myapp".into(),
                method: "readelf (go)".into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                lang: "go".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    })
}

/// The language view lists what the export installs and nothing else:
/// the venv and the npm app were missing (no `lang`), and bare binaries
/// showed up as "0 packages" environments (a `lang`, but nothing to
/// install).
#[tokio::test]
async fn language_view_lists_exactly_the_environments_the_export_installs() {
    let app = app(language_view_state());
    let (status, view) = get_json(&app, "/api/view").await;
    assert_eq!(status, StatusCode::OK);

    let mut rows: Vec<(String, String)> = view["language_packages"]
        .as_array()
        .expect("language_packages")
        .iter()
        .map(|e| {
            (
                e["ecosystem"].as_str().unwrap().to_string(),
                e["path"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            ("npm".to_string(), "opt/webapp".to_string()),
            ("npm".to_string(), "usr/lib/node_modules".to_string()),
            ("pip".to_string(), "opt/app/venv".to_string()),
        ],
        "{}",
        view["language_packages"]
    );

    // Every listed row is one the export renders as an active install.
    let preview = preview_of(&view);
    assert!(
        preview
            .lines()
            .any(|l| l == "RUN python3 -m venv /opt/app/venv \\"),
        "{preview}"
    );
    assert!(
        preview
            .lines()
            .any(|l| l == "RUN cd /opt/webapp && npm ci --production --cache /tmp/npm-cache && rm -rf /tmp/npm-cache /tmp/node-compile-cache"),
        "{preview}"
    );
}

/// Turning a venv or npm app row off reaches the export: the downloaded
/// Containerfile no longer installs it, and turning it back on restores
/// the install.
#[tokio::test]
async fn language_env_toggle_changes_the_downloaded_containerfile() {
    let cases = [
        (
            "pip",
            "opt/app/venv",
            "RUN python3 -m venv /opt/app/venv \\",
        ),
        (
            "npm",
            "opt/webapp",
            "RUN cd /opt/webapp && npm ci --production --cache /tmp/npm-cache && rm -rf /tmp/npm-cache /tmp/node-compile-cache",
        ),
    ];
    for (ecosystem, path, active_line) in cases {
        let app = app(language_view_state());
        let containerfile = |body: &[u8]| {
            String::from_utf8(tarball_member(body, "Containerfile").expect("Containerfile"))
                .unwrap()
        };
        let set_include = |include: bool| {
            serde_json::json!({
                "kind": "Op",
                "op": "SetInclude",
                "target": {
                    "item_id": {
                        "kind": "LanguageEnv",
                        "key": {"ecosystem": ecosystem, "path": path}
                    },
                    "include": include
                }
            })
        };

        let (status, _) = post_json(&app, "/api/op", set_include(false)).await;
        assert_eq!(status, StatusCode::OK, "{ecosystem}:{path}");
        let (_, view) = get_json(&app, "/api/view").await;
        let row = row_where(
            &view["language_packages"],
            &[("ecosystem", ecosystem), ("path", path)],
        );
        assert_eq!(
            row["disposition"]["include"], false,
            "{ecosystem}:{path}: {row}"
        );
        let (status, _, body) = post_tarball(&app).await;
        assert_eq!(status, StatusCode::OK);
        let excluded = containerfile(&body);
        assert!(
            !excluded.lines().any(|l| l == active_line),
            "{ecosystem}:{path} is excluded, so the Containerfile must not install it:\n{excluded}"
        );

        let (status, _) = post_json(&app, "/api/op", set_include(true)).await;
        assert_eq!(status, StatusCode::OK, "{ecosystem}:{path}");
        let (status, _, body) = post_tarball(&app).await;
        assert_eq!(status, StatusCode::OK);
        let included = containerfile(&body);
        assert!(
            included.lines().any(|l| l == active_line),
            "{ecosystem}:{path} is included again:\n{included}"
        );
    }
}

/// The Software group's batch toggle reaches the language environments
/// by the same identity a row's toggle uses, so excluding the group
/// takes the venv and the npm app out of the downloaded Containerfile.
#[tokio::test]
async fn software_batch_toggle_excludes_language_environments_from_the_export() {
    let app = app(language_view_state());
    let (status, body) = post_json(
        &app,
        "/api/batch-toggle/software",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, view) = get_json(&app, "/api/view").await;
    for env in view["language_packages"]
        .as_array()
        .expect("language_packages")
    {
        assert_eq!(env["disposition"]["include"], false, "{env}");
    }
    let (status, _, body) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let containerfile =
        String::from_utf8(tarball_member(&body, "Containerfile").expect("Containerfile")).unwrap();
    for active_line in [
        "RUN python3 -m venv /opt/app/venv \\",
        "RUN cd /opt/webapp && npm ci --production --cache /tmp/npm-cache && rm -rf /tmp/npm-cache /tmp/node-compile-cache",
    ] {
        assert!(
            !containerfile.lines().any(|l| l == active_line),
            "{active_line}\n{containerfile}"
        );
    }
}

/// Each item a batch toggle recorded, in order, as the JSON its id
/// serializes to: the kind and the whole key.
fn timeline_ids(state: &AppState) -> Vec<serde_json::Value> {
    timeline_items(state)
        .iter()
        .map(|item| serde_json::to_value(item).expect("an item id serializes"))
        .collect()
}

/// Exclude all on one section of a multi-section group reaches that
/// section's rows only: the sidebar sends the section id, and a sibling
/// section's rows stay as they were. Exclude all on the group's slug
/// reaches every section's rows. Each section has a decided row of every
/// kind it lists here (Systemd units a unit and a drop-in, Containers a
/// quadlet and a flatpak), and the timeline must hold exactly those rows,
/// so a row left out is caught as well as a sibling's row let in.
#[tokio::test]
async fn exclude_all_on_a_section_leaves_its_sibling_sections_alone() {
    use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

    // The fixture's snapshot with `extend` applied, in a fresh session.
    let with = |base: Arc<AppState>, extend: &dyn Fn(&mut InspectionSnapshot)| {
        let mut snap = base.session.lock().unwrap().snapshot().clone();
        extend(&mut snap);
        Arc::new(AppState {
            session: Arc::new(Mutex::new(RefineSession::new(snap))),
        })
    };
    let services = || {
        with(scheduled_timer_state(), &|snap| {
            snap.units.as_mut().expect("units").drop_ins = vec![SystemdDropIn {
                unit: "backup.timer".into(),
                path: "/etc/systemd/system/backup.timer.d/override.conf".into(),
                content: "[Timer]\nOnCalendar=hourly\n".into(),
                disposition: Disposition::included(),
                shadow_type: Some(inspectah_core::types::ShadowType::DropIn),
                ..Default::default()
            }];
            snap.containers = Some(ContainerSection {
                quadlet_units: vec![QuadletUnit {
                    name: "myapp.container".into(),
                    path: "/etc/containers/systemd/myapp.container".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                flatpak_apps: vec![FlatpakApp {
                    app_id: "org.gimp.GIMP".into(),
                    origin: "flathub".into(),
                    remote: "flathub".into(),
                    branch: "stable".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            });
        })
    };
    let software = || {
        with(language_view_state(), &|snap| {
            snap.unmanaged_files = Some(UnmanagedFileSection {
                items: vec![UnmanagedFile {
                    path: "/opt/app/bin/run".into(),
                    size: 10,
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                total_size: 10,
                total_count: 1,
                ..Default::default()
            });
        })
    };

    let id = |kind: &str, key: serde_json::Value| serde_json::json!({"kind": kind, "key": key});
    let units = vec![
        id("Unit", serde_json::json!({"unit": "backup.timer"})),
        id(
            "DropIn",
            serde_json::json!({"path": "/etc/systemd/system/backup.timer.d/override.conf"}),
        ),
    ];
    let containers = vec![
        id(
            "Quadlet",
            serde_json::json!({"path": "/etc/containers/systemd/myapp.container"}),
        ),
        id(
            "Flatpak",
            serde_json::json!({"app_id": "org.gimp.GIMP", "remote": "flathub", "branch": "stable"}),
        ),
    ];
    let scheduled = vec![
        id("CronJob", serde_json::json!({"path": TIMER_CRON_PATH})),
        id(
            "GeneratedTimer",
            serde_json::json!({"name": GENERATED_TIMER}),
        ),
    ];
    let language = vec![
        id(
            "LanguageEnv",
            serde_json::json!({"ecosystem": "pip", "path": "opt/app/venv"}),
        ),
        id(
            "LanguageEnv",
            serde_json::json!({"ecosystem": "npm", "path": "opt/webapp"}),
        ),
        id(
            "LanguageEnv",
            serde_json::json!({"ecosystem": "npm", "path": "usr/lib/node_modules"}),
        ),
    ];
    let nonrpm_path = |path: &str| {
        id(
            "NonRpm",
            serde_json::json!({"by": "path", "ecosystem": "other", "path": path}),
        )
    };
    let nonrpm = vec![
        nonrpm_path("usr/local/bin/tool"),
        nonrpm_path("opt/app/bin/myapp"),
    ];
    let unmanaged = vec![id(
        "UnmanagedFile",
        serde_json::json!({"path": "/opt/app/bin/run"}),
    )];

    for (slug, state, expected) in [
        ("units", services(), units.clone()),
        ("scheduled_tasks", services(), scheduled.clone()),
        ("containers", services(), containers.clone()),
        (
            "services-scheduling",
            services(),
            [units, containers, scheduled].concat(),
        ),
        ("non_rpm_software", software(), nonrpm.clone()),
        ("language_packages", software(), language.clone()),
        ("unmanaged_files", software(), unmanaged.clone()),
        (
            "software",
            software(),
            [language, nonrpm, unmanaged].concat(),
        ),
    ] {
        let (status, body) = post_json(
            &app(state.clone()),
            &format!("/api/batch-toggle/{slug}"),
            serde_json::json!({"include": false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{slug}: {body}");
        assert_eq!(timeline_ids(&state), expected, "{slug}");
    }
}

// ── Language environment variants on a fleet aggregate ─────────────

const WEBAPP_INSTALL: &str = "RUN cd /opt/webapp && npm ci --production --cache /tmp/npm-cache && rm -rf /tmp/npm-cache /tmp/node-compile-cache";

/// A fleet aggregate whose hosts disagree on the npm project at
/// `opt/webapp`: two variants of one environment, each on some hosts, so
/// the merge leaves both excluded. Each variant's lockfile names it, so
/// the staged manifest tells which one the export installs. Carries a
/// redaction state so `from_tarball`, which a restored session reloads
/// through, accepts it.
fn language_variant_snapshot() -> InspectionSnapshot {
    use inspectah_core::types::aggregate::{AggregatePrevalence, AggregateSnapshotMeta};
    use inspectah_core::types::redaction::RedactionState;
    use inspectah_core::util::METHOD_NPM_LOCKFILE;

    let hosts: Vec<String> = (1..=5).map(|i| format!("web-0{i}")).collect();
    let variant = |express: &str, lock: &str, on: &[String]| NonRpmItem {
        path: "opt/webapp".into(),
        name: "webapp".into(),
        method: METHOD_NPM_LOCKFILE.into(),
        confidence: "high".into(),
        disposition: Disposition::excluded(),
        packages: vec![PipPackage {
            name: "express".into(),
            version: express.into(),
            pinned: true,
        }],
        manifest_files: [
            ("package.json".to_string(), "{}".to_string()),
            ("package-lock.json".to_string(), lock.to_string()),
        ]
        .into_iter()
        .collect(),
        aggregate: Some(AggregatePrevalence {
            count: on.len() as i32,
            total: hosts.len() as i32,
            hosts: on.to_vec(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-tier".into(),
        host_count: hosts.len(),
        hostnames: hosts.clone(),
        merged_at: "2026-11-28T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: Default::default(),
        hosts: Vec::new(),
    });
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![
            variant("4.18.2", r#"{"name":"webapp-a"}"#, &hosts[..3]),
            variant("4.19.0", r#"{"name":"webapp-b"}"#, &hosts[3..]),
        ],
        ..Default::default()
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah-test".into(),
        config_hash: "abc".into(),
    });
    crate::own_base::with_own_base(snap)
}

/// The `SelectVariant` hash of the `opt/webapp` variant at `index`.
fn webapp_variant_hash(index: usize) -> String {
    use inspectah_core::aggregate::merge::AggregateMergeable;
    let snap = language_variant_snapshot();
    let item = &snap.non_rpm_software.as_ref().unwrap().items[index];
    item.content_variant_key().unwrap().into_owned()
}

fn webapp_include(include: bool) -> serde_json::Value {
    serde_json::json!({
        "kind": "Op",
        "op": "SetInclude",
        "target": {
            "item_id": {"kind": "LanguageEnv", "key": {"ecosystem": "npm", "path": "opt/webapp"}},
            "include": include
        }
    })
}

fn webapp_select(index: usize) -> serde_json::Value {
    serde_json::json!({
        "kind": "Op",
        "op": "SelectVariant",
        "target": {
            "item_id": {"kind": "LanguageEnv", "key": {"ecosystem": "npm", "path": "opt/webapp"}},
            "target": webapp_variant_hash(index)
        }
    })
}

/// What the downloaded export installs at `opt/webapp`: how many active
/// `npm ci` lines its Containerfile carries, and the staged lockfile.
async fn webapp_export(app: &axum::Router) -> (usize, Option<String>) {
    let (status, _, body) = post_tarball(app).await;
    assert_eq!(status, StatusCode::OK);
    let containerfile =
        String::from_utf8(tarball_member(&body, "Containerfile").expect("Containerfile")).unwrap();
    let installs = containerfile
        .lines()
        .filter(|l| *l == WEBAPP_INSTALL)
        .count();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(body.as_slice()));
    let mut lockfile = None;
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        if path.contains("/language-packages/npm/") && path.ends_with("/package-lock.json") {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
            lockfile = Some(text);
        }
    }
    (installs, lockfile)
}

/// Writes `snap` as a scan tarball at `path`, the file a session
/// autosaves beside and restores from.
fn write_scan_tarball(path: &std::path::Path, snap: &InspectionSnapshot) {
    let json = serde_json::to_vec(snap).unwrap();
    let gz = flate2::write::GzEncoder::new(
        std::fs::File::create(path).unwrap(),
        flate2::Compression::default(),
    );
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_path("host/inspection-snapshot.json").unwrap();
    header.set_size(json.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append(&header, json.as_slice()).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
}

/// Applies `ops` to an autosaving session over the variant aggregate,
/// then returns that live session's app and one restored from its
/// session file, which replays the saved history.
async fn live_and_restored_webapp(
    tmp: &tempfile::TempDir,
    ops: &[serde_json::Value],
) -> (axum::Router, axum::Router) {
    let tarball = tmp.path().join("fleet.tar.gz");
    write_scan_tarball(&tarball, &language_variant_snapshot());
    let live = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new_with_tarball(
            language_variant_snapshot(),
            tarball.clone(),
        ))),
    }));
    for op in ops {
        let (status, body) = post_json(&live, "/api/op", op.clone()).await;
        assert_eq!(status, StatusCode::OK, "{op}: {body}");
    }
    let restored = RefineSession::resume_from(&tarball)
        .expect("the session file restores")
        .expect("the live session autosaved");
    let restored = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(restored)),
    }));
    (live, restored)
}

/// A source tarball that turns out malformed at export time, here cut
/// off after the session loaded it, is a refused archive: 400 with the
/// refusal, not a server error.
#[tokio::test]
async fn export_of_malformed_source_is_400() {
    let tmp = tempfile::tempdir().unwrap();
    let tarball = tmp.path().join("scan.tar.gz");
    let mut snap = InspectionSnapshot::new();
    snap.redaction_state = Some(
        inspectah_core::types::redaction::RedactionState::FullyRedacted {
            redacted_by: "inspectah-test".into(),
            config_hash: "abc".into(),
        },
    );
    write_scan_tarball(&tarball, &snap);
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new_with_tarball(
            snap,
            tarball.clone(),
        ))),
    }));

    let mut tar_bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(std::fs::File::open(&tarball).unwrap()),
        &mut tar_bytes,
    )
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &tar_bytes[..512 + 16]).unwrap();
    std::fs::write(&tarball, gz.finish().unwrap()).unwrap();

    let (status, _, body) = post_tarball(&app).await;
    let body = String::from_utf8_lossy(&body);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("scan.tar.gz"),
        "the refusal names the tarball: {body}"
    );
}

/// A fleet's export is named after the fleet's label: no host's name
/// stands for the fleet (spec § 6.11), and the fleet's `meta` holds none.
#[tokio::test]
async fn fleet_export_is_named_after_the_fleet() {
    let fleet = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(language_variant_snapshot()))),
    }));
    let (status, headers, _) = post_tarball(&fleet).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers["content-disposition"].to_str().unwrap(),
        "attachment; filename=\"inspectah-web-tier-refined.tar.gz\"",
    );
}

/// The download name and top directory of a session over `snap` (loaded
/// from a tarball, as refine loads it), and its audit report.
async fn marked_export(
    snap: InspectionSnapshot,
    ops: &[(&str, serde_json::Value)],
) -> (String, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let tarball = tmp.path().join("scan.tar.gz");
    write_scan_tarball(&tarball, &crate::own_base::with_own_base(snap));
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(
            inspectah_refine::tarball::from_tarball(&tarball).unwrap(),
        )),
    }));
    for (uri, body) in ops {
        let (status, body) = post_json(&app, uri, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let generation = view(&app).await["generation"].as_u64().unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("/api/tarball")
        .header("content-type", "application/json")
        .header("x-ack-sensitive", "true")
        .body(Body::from(
            serde_json::json!({ "generation": generation }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let name = response.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .to_string();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
    let first = archive.entries().unwrap().next().unwrap().unwrap();
    let path = first.path().unwrap().to_string_lossy().into_owned();
    let top = path.split('/').next().unwrap().to_string();
    let audit = String::from_utf8(tarball_member(&bytes, "audit-report.md").unwrap()).unwrap();
    (name, top, audit)
}

/// A raw scan's and a raw fleet's download is named `-UNREDACTED`, top
/// directory included, and bannered. A preserve scan's keeps its name and
/// its banner after refine clears the kept hash; a default scan's has
/// neither, nor does one given a new password in refine.
#[tokio::test]
async fn export_marks_what_was_not_redacted() {
    use inspectah_core::types::redaction::RedactionState;
    let scan = |state: RedactionState| {
        let mut snap = InspectionSnapshot::new();
        snap.meta
            .insert("hostname".into(), serde_json::json!("web01"));
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "admin",
                "uid": 1000,
                "password_choice": "preserve",
                "password_hash": "$6$adminsalt$AdminHash"
            })],
            ..Default::default()
        });
        snap.redaction_state = Some(state);
        snap
    };
    let redacted = || RedactionState::FullyRedacted {
        redacted_by: "inspectah".into(),
        config_hash: String::new(),
    };
    let password = |body: serde_json::Value| vec![("/api/user-password", body)];

    let mut fleet = language_variant_snapshot();
    fleet.redaction_state = None;
    fleet.redaction_skipped = true;
    fleet.sensitive_snapshot = true;
    let mut preserved = scan(redacted());
    preserved.sensitive_snapshot = true;
    preserved.preserved_credentials = true;

    let cleared = password(serde_json::json!({"username": "admin", "choice": "none"}));
    let new = password(serde_json::json!({
        "username": "admin", "choice": "new", "hash": "$6$newsalt$NewHash"
    }));
    for (what, snap, ops, stem, banner) in [
        (
            "raw scan",
            scan(RedactionState::Raw),
            vec![],
            "inspectah-web01-refined-UNREDACTED",
            Some("> **UNREDACTED:** this scan ran with"),
        ),
        (
            "raw fleet",
            fleet,
            vec![],
            "inspectah-web-tier-refined-UNREDACTED",
            Some("> **UNREDACTED:** at least one host"),
        ),
        (
            "preserve, hash cleared",
            preserved,
            cleared,
            "inspectah-web01-refined",
            Some("> **Sensitive:** this export comes from a scan run with"),
        ),
        (
            "default scan",
            scan(redacted()),
            vec![],
            "inspectah-web01-refined",
            None,
        ),
        (
            "new password in refine",
            scan(redacted()),
            new,
            "inspectah-web01-refined",
            None,
        ),
    ] {
        let (name, top, audit) = marked_export(snap, &ops).await;
        assert_eq!(
            name,
            format!("attachment; filename=\"{stem}.tar.gz\""),
            "{what}"
        );
        assert_eq!(top, stem, "{what}");
        match banner {
            Some(banner) => assert!(
                audit.lines().nth(2).unwrap().starts_with(banner),
                "{what}: {audit}"
            ),
            None => {
                assert!(!audit.contains("UNREDACTED"), "{what}");
                assert!(!audit.contains("Sensitive:"), "{what}");
            }
        }
    }
}

/// Including an environment whose hosts disagree includes one variant,
/// the merge's most prevalent, never every variant: two `npm ci` blocks
/// would install over the same staged manifests. Holds after a restore.
#[tokio::test]
async fn including_a_language_environment_installs_one_variant() {
    let tmp = tempfile::tempdir().unwrap();
    let (live, restored) = live_and_restored_webapp(&tmp, &[webapp_include(true)]).await;
    for (which, app) in [("live", &live), ("restored", &restored)] {
        let (installs, lockfile) = webapp_export(app).await;
        assert_eq!(installs, 1, "{which}");
        assert_eq!(
            lockfile.as_deref(),
            Some(r#"{"name":"webapp-a"}"#),
            "{which}"
        );
    }
}

/// An explicit exclusion outlives the variant selection: after selecting
/// a variant, turning the environment off takes the install out of the
/// downloaded Containerfile, and turning it back on installs the
/// selected variant, not the merge's. Holds after a restore.
#[tokio::test]
async fn excluding_a_selected_language_variant_removes_the_install() {
    let tmp = tempfile::tempdir().unwrap();
    let (live, restored) =
        live_and_restored_webapp(&tmp, &[webapp_select(1), webapp_include(false)]).await;
    for (which, app) in [("live", &live), ("restored", &restored)] {
        assert_eq!(webapp_export(app).await, (0, None), "{which}");
    }

    let tmp = tempfile::tempdir().unwrap();
    let (live, restored) = live_and_restored_webapp(
        &tmp,
        &[
            webapp_select(1),
            webapp_include(false),
            webapp_include(true),
        ],
    )
    .await;
    for (which, app) in [("live", &live), ("restored", &restored)] {
        assert_eq!(
            webapp_export(app).await,
            (1, Some(r#"{"name":"webapp-b"}"#.to_string())),
            "{which}"
        );
    }
}

/// The same holds for a Python venv, whose merge identity is not its
/// ecosystem (`python venv` merges as `other`): an include by the identity
/// its row uses reaches the venv and installs one variant.
#[tokio::test]
async fn including_a_venv_by_its_row_identity_installs_one_variant() {
    use inspectah_core::util::METHOD_PYTHON_VENV;
    const VENV_INSTALL: &str = "RUN python3 -m venv /opt/app/venv \\";

    let variant = |flask: &str| NonRpmItem {
        path: "opt/app/venv".into(),
        name: "venv".into(),
        method: METHOD_PYTHON_VENV.into(),
        confidence: "high".into(),
        disposition: Disposition::excluded(),
        packages: vec![PipPackage {
            name: "flask".into(),
            version: flask.into(),
            pinned: true,
        }],
        manifest_files: [("requirements.txt".to_string(), format!("flask=={flask}\n"))]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let mut snap = language_variant_snapshot();
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![variant("2.0"), variant("3.0")],
        ..Default::default()
    });
    let app = app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    }));

    let (status, body) = post_json(
        &app,
        "/api/op",
        serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
            "item_id": {"kind": "LanguageEnv", "key": {"ecosystem": "pip", "path": "opt/app/venv"}},
            "include": true
        }}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = post_tarball(&app).await;
    assert_eq!(status, StatusCode::OK);
    let containerfile =
        String::from_utf8(tarball_member(&body, "Containerfile").expect("Containerfile")).unwrap();
    assert_eq!(
        containerfile.lines().filter(|l| *l == VENV_INSTALL).count(),
        1,
        "{containerfile}"
    );
}

// ── The `warn` acknowledgement and the bulk actions (spec § 9.1) ──

const ACK_WARN_PKG: &str = "mytool";
const ACK_PLAIN_PKG: &str = "free";
const ACK_LOCKED_PKG: &str = "anaconda-core";
const ACK_ISCSI: &str = "/etc/iscsi/initiatorname.iscsi";
const ACK_USER: &str = "alice";
const ACK_VENV: &str = "opt/app/venv";

fn ack_decided(
    include: bool,
    reason: Option<inspectah_core::defaults::reasons::DefaultReason>,
    edited: bool,
) -> Disposition {
    Disposition::Decided {
        include,
        reason,
        edited,
    }
}

fn ack_unknown(include: bool, edited: bool) -> Disposition {
    ack_decided(
        include,
        Some(inspectah_core::defaults::reasons::DefaultReason::UnknownProvenance),
        edited,
    )
}

/// One host: a `warn` package and a plain one in a `Verified` repo and a
/// group, a locked package, a `warn` machine-state config, a users
/// section, and a package group to ungroup. Built as the scan wrote it,
/// with no default pass.
fn ack_snapshot() -> InspectionSnapshot {
    use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
    use inspectah_core::types::machine_state::CarriableMember;
    use inspectah_core::types::rpm::RepoFile;
    let pkg = |name: &str, disposition: Disposition| PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "vendor".into(),
        disposition,
        ..Default::default()
    };
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            pkg(
                ACK_PLAIN_PKG,
                ack_decided(false, Some(DefaultReason::NotNeeded), false),
            ),
            pkg(ACK_WARN_PKG, ack_unknown(false, false)),
            pkg(
                ACK_LOCKED_PKG,
                Disposition::Locked {
                    reason: LockReason::InstallerPlatform,
                },
            ),
        ],
        repo_files: vec![RepoFile {
            path: "/etc/yum.repos.d/vendor.repo".into(),
            content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        installed_groups: Some(vec![InstalledGroup {
            name: "tools".into(),
            members: vec![ACK_PLAIN_PKG.into(), ACK_WARN_PKG.into()],
            ..Default::default()
        }]),
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: ACK_ISCSI.into(),
            kind: ConfigFileKind::Unowned,
            content: "InitiatorName=iqn.example:host\n".into(),
            disposition: ack_decided(
                false,
                Some(DefaultReason::MachineState {
                    member: CarriableMember::IscsiInitiatorName,
                }),
                false,
            ),
            ..Default::default()
        }],
    });
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({"name": ACK_USER, "uid": 1000, "gid": 1000})],
        ..Default::default()
    });
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            path: ACK_VENV.into(),
            name: "venv".into(),
            method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
            confidence: "high".into(),
            disposition: Disposition::included(),
            packages: vec![PipPackage {
                name: "flask".into(),
                version: "3.0".into(),
                pinned: true,
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    snap
}

fn ack_state(snap: InspectionSnapshot) -> Arc<AppState> {
    ack_state_from(RefineSession::new(snap))
}

fn ack_state_from(session: RefineSession) -> Arc<AppState> {
    Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    })
}

fn ack_pkg(name: &str) -> serde_json::Value {
    serde_json::json!({"kind": "Package", "key": {"name": name, "arch": "x86_64"}})
}

fn ack_set_include(item_id: serde_json::Value, include: bool, ack: bool) -> serde_json::Value {
    serde_json::json!({"kind": "Op", "op": "SetInclude", "target": {
        "item_id": item_id, "include": include, "acknowledged": ack
    }})
}

/// Each package's and config's `include`, by name or path, from the
/// session's projection.
fn ack_includes(state: &AppState) -> Vec<(String, bool)> {
    let snap = state.session.lock().unwrap().snapshot_projected();
    let mut out: Vec<(String, bool)> = snap
        .rpm
        .iter()
        .flat_map(|r| &r.packages_added)
        .map(|p| (p.name.clone(), p.disposition.is_included()))
        .collect();
    out.extend(
        snap.config
            .iter()
            .flat_map(|c| &c.files)
            .map(|f| (f.path.clone(), f.disposition.is_included())),
    );
    out
}

fn ack_included(state: &AppState, name: &str) -> bool {
    ack_includes(state)
        .into_iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no row {name}"))
        .1
}

/// One case per row of § 9.1's request table that a single-host session
/// can take: the status, the body of a refusal, and that a refusal
/// changes neither the projection nor the timeline while an accepted
/// request changes what the row says.
#[tokio::test]
async fn acknowledgement_request_table() {
    let refusal = |item_id: serde_json::Value| serde_json::json!({"error": "warn_unacknowledged", "item_id": item_id});
    let iscsi = serde_json::json!({"kind": "Config", "key": {"path": ACK_ISCSI}});

    // `SetInclude { include: true }` on a `warn` row: 422 without the
    // acknowledgement, applied with it. Package and config alike.
    for item_id in [ack_pkg(ACK_WARN_PKG), iscsi.clone()] {
        let state = ack_state(ack_snapshot());
        let api = app(state.clone());
        let before = ack_includes(&state);
        let (status, body) = post_json(
            &api,
            "/api/op",
            ack_set_include(item_id.clone(), true, false),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{item_id}");
        assert_eq!(body, refusal(item_id.clone()), "{item_id}");
        assert_eq!(ack_includes(&state), before, "{item_id}: nothing changed");
        assert_eq!(ops_len(&api).await, 0, "{item_id}: nothing recorded");

        let (status, body) = post_json(
            &api,
            "/api/op",
            ack_set_include(item_id.clone(), true, true),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{item_id}: {body}");
        assert_eq!(ops_len(&api).await, 1, "{item_id}");

        // `SetInclude { include: false }`: never needs it.
        let (status, _) = post_json(
            &api,
            "/api/op",
            ack_set_include(item_id.clone(), false, false),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{item_id}: exclude");
        assert_eq!(ops_len(&api).await, 2, "{item_id}");

        // Undo, redo and reset are not asked again.
        for (path, ops) in [
            ("/api/undo", 2),
            ("/api/undo", 2),
            ("/api/redo", 2),
            ("/api/redo", 2),
        ] {
            let (status, _) = post_json(&api, path, serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{item_id}: {path}");
            assert_eq!(ops_len(&api).await, ops, "{item_id}: {path}");
        }
        let (status, _) = post_json(&api, "/api/undo", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let name = item_id["key"]["name"]
            .as_str()
            .or(item_id["key"]["path"].as_str())
            .unwrap();
        assert!(
            ack_included(&state, name),
            "{item_id}: undo back to the included state"
        );
        let (status, _) = post_json(&api, "/api/reset", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ack_includes(&state), before, "{item_id}: reset");
    }

    // A repo cascade and a group switch that include: applied, the `warn`
    // row left unchanged and listed. Each excludes it with no
    // acknowledgement.
    for (item_id, restores) in [
        (
            serde_json::json!({"kind": "Repo", "key": {"path": "vendor"}}),
            true,
        ),
        (
            serde_json::json!({"kind": "Group", "key": {"name": "tools"}}),
            false,
        ),
    ] {
        let state = ack_state(ack_snapshot());
        let api = app(state.clone());
        // The repo is turned off with both packages included, so its
        // include restores them.
        if restores {
            for (id, include) in [
                (ack_pkg(ACK_PLAIN_PKG), true),
                (ack_pkg(ACK_WARN_PKG), true),
                (item_id.clone(), false),
            ] {
                let (status, _) =
                    post_json(&api, "/api/op", ack_set_include(id, include, true)).await;
                assert_eq!(status, StatusCode::OK);
            }
        }
        let (status, body) = post_json(
            &api,
            "/api/op",
            ack_set_include(item_id.clone(), true, true),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{item_id}: {body}");
        assert_eq!(
            body["left_unchanged"],
            serde_json::json!([ack_pkg(ACK_WARN_PKG)]),
            "{item_id}"
        );
        assert!(
            !ack_included(&state, ACK_WARN_PKG),
            "{item_id}: a cascade never acknowledges"
        );
        assert!(ack_included(&state, ACK_PLAIN_PKG), "{item_id}");

        let (status, _) = post_json(
            &api,
            "/api/op",
            ack_set_include(ack_pkg(ACK_WARN_PKG), true, true),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = post_json(
            &api,
            "/api/op",
            ack_set_include(item_id.clone(), false, false),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{item_id}: {body}");
        assert_eq!(body["left_unchanged"], serde_json::json!([]), "{item_id}");
        assert!(
            !ack_included(&state, ACK_WARN_PKG),
            "{item_id}: the exclude reaches the warn row"
        );
    }

    // A batch toggle that excludes applies to an included `warn` row; one
    // that includes, and a `Batch` posted to `/api/op`, are 400s that
    // change nothing.
    let state = ack_state(ack_snapshot());
    let api = app(state.clone());
    post_json(
        &api,
        "/api/op",
        ack_set_include(ack_pkg(ACK_WARN_PKG), true, true),
    )
    .await;
    let before = ack_includes(&state);
    let (status, body) = post_json(
        &api,
        "/api/batch-toggle/packages-group",
        serde_json::json!({"include": true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        serde_json::json!({"error": "bulk_include_not_accepted"})
    );
    let (status, body) = post_json(
        &api,
        "/api/op",
        serde_json::json!({"kind": "Batch", "ops": [{"op": "SetInclude", "target": {
            "item_id": ack_pkg(ACK_PLAIN_PKG), "include": false
        }}]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, serde_json::json!({"error": "batch_not_accepted"}));
    assert_eq!(ack_includes(&state), before);
    assert_eq!(ops_len(&api).await, 1);
    let (status, _) = post_json(
        &api,
        "/api/batch-toggle/packages-group",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!ack_included(&state, ACK_WARN_PKG));

    // Requests that change no `warn` row's include or content apply with
    // no acknowledgement. Image delivery needs a baseline.
    let mut snap = ack_snapshot();
    snap.baseline = empty_baseline();
    let state = ack_state(snap);
    let api = app(state.clone());
    for (path, body) in [
        (
            "/api/local-user-delivery",
            serde_json::json!({"delivery": "image"}),
        ),
        (
            "/api/viewed",
            serde_json::json!({"id": "packages:mytool.x86_64"}),
        ),
        (
            "/api/op",
            serde_json::json!({"kind": "View", "directive": "UngroupGroup", "group_name": "tools"}),
        ),
    ] {
        let response = api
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
        assert!(
            response.status().is_success(),
            "{path}: {}",
            response.status()
        );
    }
    assert!(!ack_included(&state, ACK_WARN_PKG));
}

/// The fleet rows of the table: a variant choice, an edit and a discard
/// of the selected variant on an included `machine_state_varies` row are
/// 422 without the acknowledgement and applied with it.
#[tokio::test]
async fn acknowledgement_request_table_variant_ops() {
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::types::aggregate::{
        AggregatePrevalence, AggregateSnapshotMeta, VariantSelection,
    };
    use inspectah_core::types::machine_state::CarriableMember;
    const MINION: &str = "/etc/salt/minion_id";
    let hash = |c: &str| inspectah_refine::types::ContentHash::from_content(c.as_bytes());
    let variant = |content: &str, host: &str, selection, include| ConfigFileEntry {
        path: MINION.into(),
        content: content.into(),
        kind: ConfigFileKind::Unowned,
        disposition: ack_decided(
            include,
            Some(DefaultReason::MachineStateVaries {
                member: CarriableMember::SaltMinionId,
            }),
            include,
        ),
        variant_selection: selection,
        aggregate: Some(AggregatePrevalence {
            count: 1,
            total: 2,
            hosts: vec![host.into()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let snap = InspectionSnapshot {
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
                variant("h1\n", "h1", VariantSelection::Selected, true),
                variant("h2\n", "h2", VariantSelection::Alternative, false),
            ],
        }),
        ..Default::default()
    };
    let item_id = serde_json::json!({"kind": "Config", "key": {"path": MINION}});
    let edit_id = item_id.clone();
    let edit = move |ack: bool| {
        serde_json::json!({"kind": "Op", "op": "EditVariant", "target": {
            "item_id": edit_id, "content": "edited\n", "based_on": hash("h1\n"), "acknowledged": ack
        }})
    };
    let select_id = item_id.clone();
    let select = move |ack: bool| {
        serde_json::json!({"kind": "Op", "op": "SelectVariant", "target": {
            "item_id": select_id, "target": hash("h2\n"), "acknowledged": ack
        }})
    };
    let discard_id = item_id.clone();
    let discard = move |ack: bool| {
        serde_json::json!({"kind": "Op", "op": "DiscardVariant", "target": {
            "item_id": discard_id, "variant": hash("edited\n"), "acknowledged": ack
        }})
    };
    type Req = Box<dyn Fn(bool) -> serde_json::Value>;
    let edit_setup = edit(true);
    let cases: Vec<(&str, Vec<serde_json::Value>, Req)> = vec![
        ("SelectVariant", vec![], Box::new(select)),
        ("EditVariant", vec![], Box::new(edit)),
        ("DiscardVariant", vec![edit_setup], Box::new(discard)),
    ];
    for (name, setup, req) in cases {
        let state = ack_state(snap.clone());
        let api = app(state.clone());
        for s in setup {
            let (status, body) = post_json(&api, "/api/op", s).await;
            assert_eq!(status, StatusCode::OK, "{name} setup: {body}");
        }
        let steps = ops_len(&api).await;
        let (status, body) = post_json(&api, "/api/op", req(false)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        assert_eq!(
            body,
            serde_json::json!({"error": "warn_unacknowledged", "item_id": item_id}),
            "{name}"
        );
        assert_eq!(ops_len(&api).await, steps, "{name}");
        let (status, body) = post_json(&api, "/api/op", req(true)).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(ops_len(&api).await, steps + 1, "{name}");
    }
}

/// Every group and section slug, reference-only and non-triage ones too,
/// and an unknown slug, refuses `include: true` with 400
/// before building any op: nothing is recorded and nothing changes.
#[tokio::test]
async fn batch_toggle_include_is_400() {
    use inspectah_pipeline::section_group::SectionGroup;
    let mut slugs: Vec<String> = Vec::new();
    for group in SectionGroup::all_in_order() {
        slugs.push(group.slug().to_string());
        slugs.extend(group.member_sections().iter().map(|s| s.id.to_string()));
    }
    assert!(
        SectionGroup::all_in_order()
            .iter()
            .any(|g| !g.has_actionable_sections()),
        "the set holds reference-only groups"
    );
    slugs.push("no-such-group".into());
    let state = ack_state(ack_snapshot());
    let api = app(state.clone());
    let before = ack_includes(&state);
    for slug in slugs {
        let (status, body) = post_json(
            &api,
            &format!("/api/batch-toggle/{slug}"),
            serde_json::json!({"include": true}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{slug}: {body}");
        assert_eq!(
            body,
            serde_json::json!({"error": "bulk_include_not_accepted"}),
            "{slug}"
        );
    }
    assert_eq!(ack_includes(&state), before);
    assert_eq!(ops_len(&api).await, 0);
}

/// "Exclude all" excludes every decided row of the group, an included
/// `warn` row too, skips the locked row, and is one undo step.
#[tokio::test]
async fn batch_exclude_excludes_warn_rows_skips_locked_one_undo_step() {
    let state = ack_state(ack_snapshot());
    let api = app(state.clone());
    for name in [ACK_WARN_PKG, ACK_PLAIN_PKG] {
        let (status, body) =
            post_json(&api, "/api/op", ack_set_include(ack_pkg(name), true, true)).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
    }
    let included = ack_includes(&state);
    let (status, body) = post_json(
        &api,
        "/api/batch-toggle/packages-group",
        serde_json::json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(state.session.lock().unwrap().timeline_len(), 3, "one step");
    assert!(!ack_included(&state, ACK_WARN_PKG));
    assert!(!ack_included(&state, ACK_PLAIN_PKG));
    // The history lists a batch's ops one by one.
    let (_, ops) = get_json(&api, "/api/ops").await;
    let targets: Vec<&serde_json::Value> = ops.as_array().unwrap()[2..]
        .iter()
        .map(|op| &op["target"]["item_id"]["key"]["name"])
        .collect();
    assert_eq!(
        targets,
        [
            &serde_json::json!(ACK_PLAIN_PKG),
            &serde_json::json!(ACK_WARN_PKG)
        ],
        "every decided row, the warn row too, and no op for the locked row"
    );
    let snap = state.session.lock().unwrap().snapshot_projected();
    assert!(
        snap.rpm
            .unwrap()
            .packages_added
            .iter()
            .any(|p| p.name == ACK_LOCKED_PKG && p.disposition.is_locked())
    );
    let (status, _) = post_json(&api, "/api/undo", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ack_includes(&state), included, "one undo restores both");
}

/// `/api/op` refuses a `Batch` entry, whatever it holds, with 400 before
/// any op is checked, and changes neither the snapshot nor the timeline.
#[tokio::test]
async fn api_op_refuses_batch_entry() {
    let exclude = serde_json::json!({"op": "SetInclude", "target": {
        "item_id": ack_pkg(ACK_PLAIN_PKG), "include": false
    }});
    let include_warn = serde_json::json!({"op": "SetInclude", "target": {
        "item_id": ack_pkg(ACK_WARN_PKG), "include": true, "acknowledged": true
    }});
    let locked = serde_json::json!({"op": "SetInclude", "target": {
        "item_id": ack_pkg(ACK_LOCKED_PKG), "include": false
    }});
    for ops in [
        serde_json::json!([exclude]),
        serde_json::json!([include_warn]),
        serde_json::json!([exclude, locked]),
    ] {
        let state = ack_state(ack_snapshot());
        let api = app(state.clone());
        let before = ack_includes(&state);
        let (status, body) = post_json(
            &api,
            "/api/op",
            serde_json::json!({"kind": "Batch", "ops": ops}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{ops}: {body}");
        assert_eq!(
            body,
            serde_json::json!({"error": "batch_not_accepted"}),
            "{ops}"
        );
        assert_eq!(ack_includes(&state), before, "{ops}");
        assert_eq!(ops_len(&api).await, 0, "{ops}");
    }
}

/// A group switch whose only rows left to include are at `warn` is refused
/// with those rows' identities, and changes neither a disposition nor the
/// timeline (spec § 9.1).
#[tokio::test]
async fn a_switch_that_would_leave_only_warn_rows_names_them() {
    let item_id = serde_json::json!({"kind": "Group", "key": {"name": "tools"}});
    let state = ack_state(ack_snapshot());
    let api = app(state.clone());
    // Include the plain member, so the `warn` one is all that is left.
    let (status, _) = post_json(
        &api,
        "/api/op",
        ack_set_include(ack_pkg(ACK_PLAIN_PKG), true, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let before = ack_includes(&state);
    let steps = ops_len(&api).await;
    let (status, body) = post_json(
        &api,
        "/api/op",
        ack_set_include(item_id.clone(), true, false),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{item_id}: {body}"
    );
    assert_eq!(
        body,
        serde_json::json!({
            "error": "warn_rows_left_unchanged",
            "item_ids": [ack_pkg(ACK_WARN_PKG)],
        }),
        "{item_id}"
    );
    assert_eq!(
        ack_includes(&state),
        before,
        "{item_id}: no disposition moved"
    );
    assert_eq!(ops_len(&api).await, steps, "{item_id}: nothing recorded");
}

/// The table's rows that change no `warn` row's include or content and
/// need no acknowledgement: a language package pin, a bulk pin, a user's
/// password choice, and an RPM upload and its removal. Each applies, does
/// what it says, and leaves the `warn` package excluded.
///
/// Covered elsewhere: `SelectVariant` on the value rows (`DefaultTarget`,
/// `TunedSelection`) and `SetInclude` on `ItemId::FcontextRule`, in
/// `aggregate_dto_test` and the refine crate's `value_choice_test`; and a
/// fleet machine-state member that names the machine at `warn`.
#[tokio::test]
async fn acknowledgement_request_table_rows_that_need_none() {
    let state = ack_state(ack_snapshot());
    let api = app(state.clone());
    let pins = |state: &AppState| -> Vec<bool> {
        let snap = state.session.lock().unwrap().snapshot_projected();
        snap.non_rpm_software.unwrap().items[0]
            .packages
            .iter()
            .map(|p| p.pinned)
            .collect()
    };

    let (status, body) = post_json(
        &api,
        "/api/set-package-pin",
        serde_json::json!({"ecosystem": "pip", "env_path": ACK_VENV, "package": "flask", "version": "3.0", "pinned": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "SetPackagePin: {body}");
    assert_eq!(pins(&state), [false]);
    assert_eq!(ops_len(&api).await, 1);

    let (status, body) = post_json(
        &api,
        "/api/set-bulk-package-pin",
        serde_json::json!({"ecosystem": "pip", "env_path": ACK_VENV, "pinned": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "SetBulkPackagePin: {body}");
    assert_eq!(pins(&state), [true]);
    assert_eq!(ops_len(&api).await, 2);

    let (status, body) = post_json(
        &api,
        "/api/user-password",
        serde_json::json!({"username": ACK_USER, "choice": "none"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "UserPassword: {body}");
    assert_eq!(ops_len(&api).await, 3);
    let snap = state.session.lock().unwrap().snapshot_projected();
    assert_eq!(
        snap.users_groups.unwrap().users[0]["password_choice"],
        "none"
    );
    assert!(!ack_included(&state, ACK_WARN_PKG));
}

/// An RPM upload and its removal change a package's install route, not
/// its include: a `warn` package stays excluded and nothing is recorded.
#[tokio::test]
async fn acknowledgement_request_table_upload_and_removal() {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "epel-release".into(),
            version: "9".into(),
            release: "11.el9".into(),
            arch: "noarch".into(),
            disposition: ack_unknown(false, false),
            repoless_annotation: "No repo source".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let tmp = tempfile::tempdir().unwrap();
    let mut session = RefineSession::new(snap);
    session.set_upload_dir(tmp.path().join(UPLOAD_SUBDIR));
    let state = ack_state_from(session);
    let api = app(state.clone());

    let (status, body) = post_upload(
        &api,
        &[file_part(
            "epel-release-9-11.el9.noarch.rpm",
            &rpm("epel-release-9-11.el9.noarch.rpm", b"an rpm"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "upload: {body}");
    assert_eq!(body["matched"], "epel-release.noarch");
    assert!(
        !ack_included(&state, "epel-release"),
        "upload: still excluded"
    );
    assert_eq!(ops_len(&api).await, 0, "upload: nothing recorded");

    let response = api
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/upload-rpm/epel-release/noarch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "removal");
    assert!(
        !ack_included(&state, "epel-release"),
        "removal: still excluded"
    );
    assert_eq!(ops_len(&api).await, 0, "removal: nothing recorded");
}

// --- The save state on both views (autosave spec § 2.3) ---

/// An autosaving session over `snap`, with the tarball written into `tmp`.
fn autosaving_app(
    tmp: &tempfile::TempDir,
    snap: InspectionSnapshot,
) -> (axum::Router, Arc<AppState>) {
    let tarball = tmp.path().join("scan.tar.gz");
    write_scan_tarball(&tarball, &snap);
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new_with_tarball(snap, tarball))),
    });
    (app(state.clone()), state)
}

fn record_permanent_probe_failure(state: &AppState) {
    state
        .session
        .lock()
        .unwrap()
        .record_probe_failure(&std::io::Error::from(std::io::ErrorKind::PermissionDenied));
}

/// The single-host view says `none` before any change, carries a probe
/// failure before any change, and an op's response carries the state its
/// own write produced.
#[tokio::test]
async fn the_single_host_view_carries_the_save_state() {
    let tmp = tempfile::tempdir().unwrap();
    let snap = test_state().session.lock().unwrap().snapshot().clone();
    let (app, state) = autosaving_app(&tmp, snap);

    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(view["autosave"], serde_json::json!({ "state": "none" }));

    record_permanent_probe_failure(&state);
    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(view["autosave"]["state"], "failed");
    assert_eq!(view["autosave"]["retrying"], false);
    assert!(
        view["autosave"]["path"]
            .as_str()
            .unwrap()
            .ends_with(".inspectah-session-scan.json"),
        "{view}"
    );

    let (status, op) = post_json(
        &app,
        "/api/op",
        serde_json::json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": { "kind": "Config", "key": { "path": "/etc/httpd/conf/httpd.conf" } },
                "include": false
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{op}");
    assert_eq!(op["autosave"], serde_json::json!({ "state": "saved" }));
    let (_, view) = get_json(&app, "/api/view").await;
    assert_eq!(view["autosave"], serde_json::json!({ "state": "saved" }));
}

/// The fleet's aggregate view carries the same state.
#[tokio::test]
async fn the_aggregate_view_carries_the_save_state() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, state) = autosaving_app(&tmp, language_variant_snapshot());

    let (status, view) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["autosave"], serde_json::json!({ "state": "none" }));

    record_permanent_probe_failure(&state);
    let (_, view) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(view["autosave"]["state"], "failed");

    let (status, op) = post_json(&app, "/api/op", webapp_include(true)).await;
    assert_eq!(status, StatusCode::OK, "{op}");
    assert_eq!(op["autosave"], serde_json::json!({ "state": "saved" }));
    let (_, view) = get_json(&app, "/api/aggregate/view").await;
    assert_eq!(view["autosave"], serde_json::json!({ "state": "saved" }));
}
