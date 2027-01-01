//! The repository switch on a fleet whose hosts hold different versions of
//! a `.repo` file: what the view says of the switch, what the refine API
//! answers, and what the exported tarball holds, step by step.

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::rpm::RepoFile;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::ContentHash;
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};

use crate::aggregate_dto_test::installs;
use crate::api_test::{app, post_json, post_tarball, tarball_member};
use crate::e2e_fixtures_test::{aggregate_rows, aggregate_view, fleet};
use crate::e2e_presets::vendor_repo_hosts;

const REPO_FILE: &str = "/etc/yum.repos.d/vendor.repo";
const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-vendor";
/// The host that holds the other version: the last of the three.
const MINORITY_HOST: usize = 2;

/// One enabled section naming [`KEY`], served from `host`.
fn section(id: &str, host: &str) -> String {
    format!(
        "[{id}]\nname={id}\nbaseurl=http://{host}.example.invalid/{id}\nenabled=1\n\
         gpgcheck=1\ngpgkey=file://{KEY}\n"
    )
}

fn key_text(body: &str) -> String {
    format!("-----BEGIN PGP PUBLIC KEY BLOCK-----\n\n{body}\n-----END PGP PUBLIC KEY BLOCK-----\n")
}

/// Three hosts with `vendor.repo` and its key; the last host's copy of
/// each differs. `sections` is what every version of the file defines.
fn hosts(sections: &[&str]) -> Vec<InspectionSnapshot> {
    let mut hosts = vendor_repo_hosts(true);
    for (i, host) in hosts.iter_mut().enumerate() {
        let rpm = host.rpm.as_mut().expect("rpm");
        rpm.repo_files[0].content = version(sections, i == MINORITY_HOST);
        rpm.gpg_keys = vec![RepoFile {
            path: KEY.into(),
            content: key_text(if i == MINORITY_HOST {
                "bWlub3I="
            } else {
                "bWFqb3I="
            }),
            disposition: Disposition::included(),
            ..Default::default()
        }];
    }
    hosts
}

/// The text of `vendor.repo`, as most hosts have it or as the last does.
fn version(sections: &[&str], minority: bool) -> String {
    let host = if minority { "minority" } else { "majority" };
    sections.iter().map(|id| section(id, host)).collect()
}

fn open(hosts: Vec<InspectionSnapshot>) -> axum::Router {
    app(Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(fleet(hosts)))),
    }))
}

async fn set_include(app: &axum::Router, item_id: Value, include: bool) -> (StatusCode, Value) {
    let op = json!({
        "kind": "Op",
        "op": "SetInclude",
        "target": { "item_id": item_id, "include": include }
    });
    post_json(app, "/api/op", op).await
}

async fn switch(app: &axum::Router, repo: &str, include: bool) -> (StatusCode, Value) {
    set_include(
        app,
        json!({ "kind": "Repo", "key": { "path": repo } }),
        include,
    )
    .await
}

/// Turn the switch of `repo`, which must be accepted.
async fn turn(app: &axum::Router, repo: &str, include: bool) {
    let (status, body) = switch(app, repo, include).await;
    assert_eq!(status, StatusCode::OK, "{repo} {include}: {body}");
}

async fn choose(app: &axum::Router, text: &str) {
    let op = json!({
        "kind": "Op",
        "op": "SelectVariant",
        "target": {
            "item_id": { "kind": "RepoFile", "key": { "path": REPO_FILE } },
            "target": ContentHash::from_content(text.as_bytes()).as_str(),
        }
    });
    let (status, body) = post_json(app, "/api/op", op).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn step(app: &axum::Router, path: &str) {
    let (status, body) = post_json(app, path, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
}

/// Whether `repo`'s switch reads on, by the UI's rule (`repoSwitchChecked`).
async fn reads_on(app: &axum::Router, repo: &str) -> bool {
    let view = aggregate_view(app).await;
    let group = view["repo_groups"]
        .as_array()
        .expect("repo groups")
        .iter()
        .find(|g| g["section_id"] == repo)
        .unwrap_or_else(|| panic!("no {repo} group"));
    group["kept"] == json!(true) && group["carriage_included"] == group["carriage_count"]
}

/// What a step leaves: the switch, the packages' includes in the view, and
/// the exported files and Containerfile.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    on: bool,
    packages: Vec<(String, bool)>,
    repo_file: Option<String>,
    key: Option<String>,
    containerfile: String,
}

async fn seen(app: &axum::Router) -> Seen {
    let view = aggregate_view(app).await;
    let packages = aggregate_rows(&view, "packages")
        .into_iter()
        .map(|r| {
            (
                r["item_id"]["key"]["name"].as_str().expect("a name").into(),
                r["disposition"]["include"] == json!(true),
            )
        })
        .collect();
    let (status, _, tarball) = post_tarball(app).await;
    assert_eq!(status, StatusCode::OK);
    let text =
        |rel: &str| tarball_member(&tarball, rel).map(|b| String::from_utf8(b).expect("UTF-8"));
    Seen {
        on: reads_on(app, "vendor").await,
        packages,
        repo_file: text(&format!("config{REPO_FILE}")),
        key: text(&format!("config{KEY}")),
        containerfile: text("Containerfile").expect("a Containerfile"),
    }
}

/// With either version chosen and one package excluded: the switch reads
/// on, off removes the file, its key and its packages, and on brings back
/// that version and those package decisions; Undo and Redo pass through
/// the same two states.
#[tokio::test]
async fn off_and_on_bring_back_the_chosen_version_and_the_packages() {
    for minority in [false, true] {
        let app = open(hosts(&["vendor"]));
        let chosen = version(&["vendor"], minority);
        if minority {
            choose(&app, &chosen).await;
        }
        let tools =
            json!({ "kind": "Package", "key": { "name": "vendor-tools", "arch": "x86_64" } });
        assert_eq!(set_include(&app, tools, false).await.0, StatusCode::OK);

        let on = seen(&app).await;
        assert!(on.on, "minority {minority}: {on:?}");
        assert_eq!(on.repo_file.as_deref(), Some(chosen.as_str()));
        // A key is one row with the version most hosts have.
        assert_eq!(on.key, Some(key_text("bWFqb3I=")));
        assert_eq!(
            on.packages,
            [
                ("vendor-agent".into(), true),
                ("vendor-tools".into(), false)
            ]
        );
        assert_eq!(installs(&on.containerfile), ["vendor-agent"]);

        turn(&app, "vendor", false).await;
        let off = seen(&app).await;
        assert!(!off.on);
        assert_eq!((&off.repo_file, &off.key), (&None, &None));
        assert!(off.packages.iter().all(|(_, included)| !included));
        assert!(!off.containerfile.contains("vendor-agent"));
        assert!(!off.containerfile.contains(REPO_FILE));

        turn(&app, "vendor", true).await;
        let restored = seen(&app).await;
        assert_eq!(installs(&restored.containerfile), ["vendor-agent"]);
        assert_eq!(restored, on, "minority {minority}: on again");
        for (path, expected) in [
            ("/api/undo", &off),
            ("/api/undo", &on),
            ("/api/redo", &off),
            ("/api/redo", &on),
        ] {
            step(&app, path).await;
            assert_eq!(&seen(&app).await, expected, "minority {minority}: {path}");
        }
    }
}

/// An include of a repository whose chosen version the export copies would
/// change nothing: refused with 422, and no step is recorded.
#[tokio::test]
async fn including_a_carried_repository_is_refused() {
    let app = open(hosts(&["vendor"]));
    let before = aggregate_view(&app).await;
    let (status, body) = switch(&app, "vendor", true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("already kept"), "{body}");
    assert_eq!(aggregate_view(&app).await, before);

    turn(&app, "vendor", false).await;
    let (status, body) = switch(&app, "vendor", false).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

/// A version chosen while the repository is on ships at once. One chosen
/// while it is off leaves it off, and ships when it is turned on.
#[tokio::test]
async fn a_version_can_be_chosen_with_the_switch_on_or_off() {
    let app = open(hosts(&["vendor"]));
    let (majority, minority) = (version(&["vendor"], false), version(&["vendor"], true));
    choose(&app, &minority).await;
    let on = seen(&app).await;
    assert!(on.on);
    assert_eq!(on.repo_file, Some(minority));

    turn(&app, "vendor", false).await;
    choose(&app, &majority).await;
    let off = seen(&app).await;
    assert!(!off.on);
    assert_eq!(off.repo_file, None);

    turn(&app, "vendor", true).await;
    let on = seen(&app).await;
    assert!(on.on);
    assert_eq!(on.repo_file, Some(majority));
}

/// Two repositories in one file with two versions: the file and its key
/// stay while either is on, and each switch reads its own decision.
#[tokio::test]
async fn a_shared_file_stays_while_either_repository_is_on() {
    let sections = ["vendor", "vendor-extras"];
    let app = open(hosts(&sections));
    let chosen = version(&sections, true);
    choose(&app, &chosen).await;
    assert!(reads_on(&app, "vendor").await && reads_on(&app, "vendor-extras").await);

    turn(&app, "vendor", false).await;
    let shared = seen(&app).await;
    assert!(!shared.on);
    assert!(reads_on(&app, "vendor-extras").await);
    assert_eq!(shared.repo_file.as_deref(), Some(chosen.as_str()));
    assert!(shared.key.is_some());

    turn(&app, "vendor-extras", false).await;
    let none = seen(&app).await;
    assert!(!reads_on(&app, "vendor-extras").await);
    assert_eq!((none.repo_file, none.key), (None, None));

    turn(&app, "vendor", true).await;
    let back = seen(&app).await;
    assert!(back.on);
    assert!(!reads_on(&app, "vendor-extras").await);
    assert_eq!(back.repo_file, Some(chosen));
    assert!(back.key.is_some());
}

/// A file and key one host lacks are left out by default, whatever the
/// versions, so the switch opens off; on carries the chosen version, and
/// Undo leaves it out again.
#[tokio::test]
async fn a_file_only_some_hosts_have_opens_off_and_can_be_turned_on() {
    let mut hosts = hosts(&["vendor"]);
    let rpm = hosts[0].rpm.as_mut().expect("rpm");
    rpm.repo_files.clear();
    rpm.gpg_keys.clear();
    let app = open(hosts);
    let opened = seen(&app).await;
    assert!(!opened.on);
    assert_eq!(opened.repo_file, None);

    let minority = version(&["vendor"], true);
    choose(&app, &minority).await;
    assert!(!reads_on(&app, "vendor").await);
    turn(&app, "vendor", true).await;
    let on = seen(&app).await;
    assert!(on.on);
    assert_eq!(on.repo_file, Some(minority));
    assert_eq!(on.packages, opened.packages, "no package moved");
    let (status, body) = switch(&app, "vendor", true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    step(&app, "/api/undo").await;
    let undone = seen(&app).await;
    assert!(!undone.on);
    assert_eq!(undone.repo_file, None);
}

/// "Exclude all" on Packages leaves the switch and the file as they are,
/// and the switch still turns the repository off after it.
#[tokio::test]
async fn exclude_all_on_packages_leaves_the_switch_on() {
    let app = open(hosts(&["vendor"]));
    let (status, body) = post_json(
        &app,
        "/api/batch-toggle/packages",
        json!({ "include": false }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = seen(&app).await;
    assert!(after.on);
    assert_eq!(after.repo_file, Some(version(&["vendor"], false)));
    assert!(after.packages.iter().all(|(_, included)| !included));

    turn(&app, "vendor", false).await;
    assert_eq!(seen(&app).await.repo_file, None);
}
