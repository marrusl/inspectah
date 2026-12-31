//! RPM uploads in a fleet's session: one upload for a package and
//! architecture stands for every host, through the routes, the history,
//! a restored session and the export.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::test_support::rpm::TestRpm;
use inspectah_core::types::rpm::PackageEntry;
use inspectah_refine::session::RefineSession;
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};

use crate::api_test::{
    app, delete_upload, file_part, post_json, post_tarball, post_upload, tarball_member,
    write_scan_tarball,
};
use crate::e2e_fixtures_test::{aggregate_rows, aggregate_view, fleet};
use crate::e2e_presets::{DISABLED_REPO, rpm_needed_hosts};

/// The rpm-needed fleet with `libvendor` for two architectures on every
/// host, and `edge-tool` on the first host alone.
fn hosts() -> Vec<InspectionSnapshot> {
    let mut hosts = rpm_needed_hosts();
    for (i, host) in hosts.iter_mut().enumerate() {
        let rpm = host.rpm.as_mut().expect("rpm");
        let like = |name: &str, arch: &str| PackageEntry {
            name: name.into(),
            arch: arch.into(),
            repoless_cached: false,
            ..rpm
                .packages_added
                .iter()
                .find(|p| p.name == "vendor-tool")
                .expect("vendor-tool")
                .clone()
        };
        let mut added = vec![like("libvendor", "i686"), like("libvendor", "x86_64")];
        if i == 0 {
            added.push(like("edge-tool", "x86_64"));
        }
        let leaves = rpm.leaf_packages.as_mut().expect("leaves");
        leaves.extend(added.iter().map(|p| format!("{}.{}", p.name, p.arch)));
        rpm.packages_added.extend(added);
    }
    hosts
}

/// The fleet's tarball in `dir`, and a session opened on it as `refine`
/// opens it: the upload directory is the one beside the tarball.
fn open(dir: &Path) -> (std::path::PathBuf, axum::Router) {
    let tarball = dir.join("fleet.tar.gz");
    write_scan_tarball(&tarball, &fleet(hosts()));
    let mut session = inspectah_refine::tarball::from_tarball(&tarball).expect("the fleet opens");
    session.set_tarball_path(tarball.clone());
    (tarball, served(session))
}

fn served(session: RefineSession) -> axum::Router {
    app(Arc::new(AppState {
        session: Arc::new(Mutex::new(session)),
    }))
}

async fn upload(app: &axum::Router, rpm: &TestRpm) -> (StatusCode, Value) {
    post_upload(app, &[file_part(&rpm.filename(), &rpm.bytes())]).await
}

async fn include(app: &axum::Router, name: &str, arch: &str, include: bool) {
    let op = json!({
        "kind": "Op",
        "op": "SetInclude",
        "target": {
            "item_id": { "kind": "Package", "key": { "name": name, "arch": arch } },
            "include": include,
            "acknowledged": true,
        }
    });
    let (status, body) = post_json(app, "/api/op", op).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn row(app: &axum::Router, name: &str, arch: &str) -> Value {
    let view = aggregate_view(app).await;
    aggregate_rows(&view, "packages")
        .into_iter()
        .find(|r| r["item_id"]["key"] == json!({ "name": name, "arch": arch }))
        .unwrap_or_else(|| panic!("no row for {name}.{arch}"))
        .clone()
}

async fn is_uploaded(app: &axum::Router, name: &str, arch: &str) -> bool {
    row(app, name, arch).await["uploaded"] == json!(true)
}

/// The export's Containerfile and whether it holds `file` as uploaded.
async fn exported(app: &axum::Router, rpm: &TestRpm) -> (String, bool) {
    let (status, _, tarball) = post_tarball(app).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&tarball)
    );
    let containerfile = tarball_member(&tarball, "Containerfile").expect("a Containerfile");
    let member = tarball_member(&tarball, &format!("repoless-packages/{}", rpm.filename()));
    (
        String::from_utf8(containerfile).expect("UTF-8"),
        member == Some(rpm.bytes()),
    )
}

/// One upload is the fleet's: the row says so, the export carries the file
/// and installs it, and a removal brings the need back.
#[tokio::test]
async fn an_upload_reaches_the_row_and_the_export_until_it_is_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, app) = open(tmp.path());
    let rpm = TestRpm::new("vendor-tool", "2.0", "1.el9", "x86_64");
    let (status, body) = upload(&app, &rpm).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["matched"], "vendor-tool.x86_64");
    let uploaded = row(&app, "vendor-tool", "x86_64").await;
    assert_eq!(uploaded["uploaded_version"], "2.0-1.el9");
    assert_eq!(uploaded["scanned_version"], "1.0-1.el9");
    // The upload answers the row's warning, so an include needs no
    // confirmation; the removal brings the warning back.
    assert_eq!(uploaded["level"], "plain");
    assert_eq!(uploaded["disposition"].get("reason"), None);

    include(&app, "vendor-tool", "x86_64", true).await;
    let (containerfile, carried) = exported(&app, &rpm).await;
    assert!(carried);
    assert!(containerfile.contains(&rpm.filename()), "{containerfile}");
    assert!(
        !containerfile.contains("MANUAL: vendor-tool"),
        "{containerfile}"
    );

    assert_eq!(
        delete_upload(&app, "vendor-tool", "x86_64").await,
        StatusCode::OK
    );
    let removed = row(&app, "vendor-tool", "x86_64").await;
    assert_eq!(removed.get("uploaded"), None);
    assert_eq!(removed["level"], "warn");
    let (containerfile, carried) = exported(&app, &rpm).await;
    assert!(!carried);
    assert!(
        containerfile.contains("MANUAL: vendor-tool"),
        "{containerfile}"
    );
}

/// The filename picks the package and the header must agree on its name
/// and architecture, on a fleet as on a single host.
#[tokio::test]
async fn a_wrong_package_or_architecture_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, app) = open(tmp.path());
    let named = TestRpm::new("vendor-tool", "1.0", "1.el9", "x86_64").filename();
    for wrong in [
        TestRpm::new("other-tool", "1.0", "1.el9", "x86_64"),
        TestRpm::new("vendor-tool", "1.0", "1.el9", "aarch64"),
    ] {
        let (status, body) = post_upload(&app, &[file_part(&named, &wrong.bytes())]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    assert!(!is_uploaded(&app, "vendor-tool", "x86_64").await);
}

/// Two architectures of one name each take their own RPM.
#[tokio::test]
async fn each_architecture_takes_its_own_upload() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, app) = open(tmp.path());
    let i686 = TestRpm::new("libvendor", "1.0", "1.el9", "i686");
    let (status, body) = upload(&app, &i686).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["matched_arch"], "i686");
    assert!(is_uploaded(&app, "libvendor", "i686").await);
    assert!(!is_uploaded(&app, "libvendor", "x86_64").await);

    let x86 = TestRpm::new("libvendor", "1.0", "1.el9", "x86_64");
    assert_eq!(upload(&app, &x86).await.0, StatusCode::OK);
    for arch in ["i686", "x86_64"] {
        include(&app, "libvendor", arch, true).await;
    }
    let (containerfile, carried) = exported(&app, &i686).await;
    assert!(carried);
    assert!(containerfile.contains(&i686.filename()), "{containerfile}");
    assert!(containerfile.contains(&x86.filename()), "{containerfile}");
}

/// A package one host has takes an upload as any other does, and keeps it
/// while it is excluded and included again.
#[tokio::test]
async fn a_package_on_one_host_keeps_its_upload_through_an_exclusion() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, app) = open(tmp.path());
    let rpm = TestRpm::new("edge-tool", "1.0", "1.el9", "x86_64");
    assert_eq!(upload(&app, &rpm).await.0, StatusCode::OK);
    for included in [true, false, true] {
        include(&app, "edge-tool", "x86_64", included).await;
        assert!(is_uploaded(&app, "edge-tool", "x86_64").await);
        let (containerfile, _) = exported(&app, &rpm).await;
        assert_eq!(containerfile.contains(&rpm.filename()), included);
    }
}

/// A package whose repository is off takes an upload once it is included,
/// and also while it is not.
#[tokio::test]
async fn a_package_of_a_repo_that_is_off_takes_an_upload() {
    for included in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (_, app) = open(tmp.path());
        let off = json!({
            "kind": "Op",
            "op": "SetInclude",
            "target": {
                "item_id": { "kind": "Repo", "key": { "path": DISABLED_REPO } },
                "include": false,
            }
        });
        let (status, body) = post_json(&app, "/api/op", off).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        include(&app, "openh264", "x86_64", included).await;
        let rpm = TestRpm::new("openh264", "1.0", "1.el9", "x86_64");
        let (_, body) = upload(&app, &rpm).await;
        assert_eq!(body["matched"], "openh264.x86_64", "included: {included}");
        assert!(is_uploaded(&app, "openh264", "x86_64").await);
    }
}

/// Undo, Reset and a session opened again leave an upload in place.
#[tokio::test]
async fn undo_reset_and_a_reopened_session_keep_the_upload() {
    let tmp = tempfile::tempdir().unwrap();
    let (tarball, app) = open(tmp.path());
    let rpm = TestRpm::new("vendor-tool", "1.0", "1.el9", "x86_64");
    include(&app, "vendor-tool", "x86_64", true).await;
    assert_eq!(upload(&app, &rpm).await.0, StatusCode::OK);

    let (status, body) = post_json(&app, "/api/undo", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let undone = row(&app, "vendor-tool", "x86_64").await;
    assert_eq!(undone["disposition"]["include"], json!(false));
    assert_eq!(undone["uploaded"], json!(true));

    include(&app, "vendor-tool", "x86_64", true).await;
    let (status, body) = post_json(&app, "/api/reset", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reset = row(&app, "vendor-tool", "x86_64").await;
    assert_eq!(reset["disposition"]["include"], json!(false));
    assert_eq!(reset["uploaded"], json!(true));

    include(&app, "vendor-tool", "x86_64", true).await;
    drop(app);
    let reopened = served(
        RefineSession::resume_from(&tarball)
            .expect("the session file restores")
            .expect("the session was saved"),
    );
    assert!(is_uploaded(&reopened, "vendor-tool", "x86_64").await);
    let (containerfile, carried) = exported(&reopened, &rpm).await;
    assert!(carried);
    assert!(containerfile.contains(&rpm.filename()), "{containerfile}");
}
