//! Personal crontabs through the real router: the `cron_files` the view
//! sends, the switch's op, Exclude all and its count, the credential hint,
//! and the fleet's rows.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::AggregateSnapshotMeta;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::redaction::{RedactionHint, RedactionState};
use inspectah_core::types::scheduled::{CronJob, Crontab, CrontabProblem, ScheduledTaskSection};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_refine::session::RefineSession;
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");
const JOB: &str = "@daily /usr/bin/true\n";
const ETC_CRON: &str = "etc/cron.d/backup";
/// The word that stands for any part of a crontab's text in a response.
const TEXT_MARK: &str = "crontab-text-mark";

fn app(snap: InspectionSnapshot) -> axum::Router {
    let state = Arc::new(AppState {
        session: Arc::new(Mutex::new(RefineSession::new(snap))),
    });
    inspectah_web::router(state, "http://localhost:8642").layer(axum::middleware::map_request(
        |mut req: Request<Body>| async {
            req.headers_mut()
                .entry(axum::http::header::HOST)
                .or_insert(axum::http::HeaderValue::from_static("localhost:8642"));
            req
        },
    ))
}

async fn send(app: &axum::Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("{method} {path} did not answer JSON: {e}"));
    (status, json)
}

async fn get(app: &axum::Router, path: &str) -> Value {
    let (status, json) = send(app, "GET", path, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{path}: {json}");
    json
}

fn set_include(path: &str, include: bool) -> Value {
    json!({"kind": "Op", "op": "SetInclude", "target": {
        "item_id": {"kind": "CronJob", "key": {"path": path}}, "include": include}})
}

/// A host with these cron rows, and the Configuration Files row that
/// decides `/etc/cron.d/backup`.
fn host(cron_jobs: Vec<CronJob>) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs,
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: format!("/{ETC_CRON}"),
            kind: ConfigFileKind::Unowned,
            content: "0 2 * * * root /usr/bin/true\n".into(),
            ..Default::default()
        }],
    });
    snap
}

fn etc_cron() -> CronJob {
    CronJob {
        path: ETC_CRON.into(),
        ..Default::default()
    }
}

fn carried(user: &str) -> CronJob {
    CronJob::personal(user, Crontab::Text(JOB.into()))
}

fn not_carried(user: &str, why: CrontabProblem) -> CronJob {
    CronJob::personal(user, Crontab::NotCarried(why))
}

/// One personal crontab for each reason the export cannot carry one.
fn refused_crontabs() -> Vec<CronJob> {
    vec![
        not_carried("unreadable", CrontabProblem::Unreadable),
        not_carried("refused", CrontabProblem::NotAccepted),
        not_carried("differs", CrontabProblem::HostsDiffer),
        carried("name@example.com"),
    ]
}

fn cron_files(view: &Value) -> &Vec<Value> {
    view["cron_files"].as_array().expect("cron_files is a list")
}

fn cron_file<'a>(view: &'a Value, path: &str) -> &'a Value {
    cron_files(view)
        .iter()
        .find(|row| row["path"] == path)
        .unwrap_or_else(|| panic!("no cron file {path}: {}", view["cron_files"]))
}

/// The paths of the rows with a switch.
fn switches(view: &Value) -> Vec<&str> {
    cron_files(view)
        .iter()
        .filter(|row| row.get("disposition").is_some())
        .map(|row| row["path"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn the_rhel_10_fixture_has_one_switch_and_one_exclude_target() {
    let app = app(serde_json::from_str(GATE_B).expect("the fixture loads"));
    let view = get(&app, "/api/view").await;
    assert_eq!(cron_files(&view).len(), 6, "every cron file has a row");
    assert_eq!(switches(&view), ["var/spool/cron/appuser"]);
    assert_eq!(
        *cron_file(&view, "var/spool/cron/appuser"),
        json!({
            "path": "var/spool/cron/appuser",
            "host_path": "/var/spool/cron/appuser",
            "outcome": {"kind": "crontab_copied", "user": "appuser"},
            "provisioned_users": [{"name": "appuser", "has_reboot_job": false}],
            "disposition": {"kind": "decided", "include": true, "edited": false},
            "level": "plain",
            "advisories": [],
        })
    );
    assert_eq!(
        *cron_file(&view, "etc/crontab"),
        json!({
            "path": "etc/crontab",
            "host_path": "/etc/crontab",
            "outcome": {"kind": "cron_file_copied"},
            "provisioned_users": [],
        })
    );
    assert_eq!(view["batch_exclude_targets"]["scheduled_tasks"], 1);
}

/// A crontab the export cannot carry is listed with no decision, and
/// Exclude all does not reach it, so nothing offers a switch that would
/// change nothing.
#[tokio::test]
async fn a_crontab_that_cannot_be_carried_has_no_switch_and_is_no_target() {
    let mut jobs = refused_crontabs();
    jobs.push(etc_cron());
    let app = app(host(jobs));
    let view = get(&app, "/api/view").await;
    assert_eq!(cron_files(&view).len(), 5);
    assert_eq!(switches(&view), [""; 0]);
    assert_eq!(view["batch_exclude_targets"]["scheduled_tasks"], 0);
    let (status, body) = send(
        &app,
        "POST",
        "/api/batch-toggle/scheduled_tasks",
        json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

/// Exclude all switches off every personal crontab, `root`'s included, in
/// one step, and leaves the Configuration Files row of `/etc/cron.d`.
#[tokio::test]
async fn exclude_all_switches_off_the_personal_crontabs_and_nothing_else() {
    let mut jobs = refused_crontabs();
    jobs.extend([etc_cron(), carried("root"), carried("alice")]);
    let app = app(host(jobs));
    let config = |view: &Value| view["config_files"][0]["entry"]["disposition"].clone();
    let before = get(&app, "/api/view").await;
    assert_eq!(config(&before)["include"], true, "the control");
    assert_eq!(before["batch_exclude_targets"]["scheduled_tasks"], 2);

    let (status, after) = send(
        &app,
        "POST",
        "/api/batch-toggle/scheduled_tasks",
        json!({"include": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    for user in ["root", "alice"] {
        let row = cron_file(&after, &format!("var/spool/cron/{user}"));
        assert_eq!(row["disposition"]["include"], false, "{row}");
    }
    assert_eq!(config(&after), config(&before));

    let (status, _) = send(&app, "POST", "/api/undo", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let undone = get(&app, "/api/view").await;
    assert_eq!(undone["cron_files"], before["cron_files"]);
}

#[tokio::test]
async fn the_switch_moves_its_row_and_undo_and_redo_follow() {
    let app = app(host(vec![etc_cron(), carried("alice"), carried("bob")]));
    let included = |view: &Value| {
        ["alice", "bob"].map(|user| {
            cron_file(view, &format!("var/spool/cron/{user}"))["disposition"]["include"]
                .as_bool()
                .unwrap()
        })
    };
    let (status, view) = send(
        &app,
        "POST",
        "/api/op",
        set_include("var/spool/cron/alice", false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(included(&view), [false, true]);
    for (step, expected) in [("undo", [true, true]), ("redo", [false, true])] {
        let (status, _) = send(&app, "POST", &format!("/api/{step}"), json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(included(&get(&app, "/api/view").await), expected, "{step}");
    }

    let (status, body) = send(&app, "POST", "/api/op", set_include(ETC_CRON, false)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

/// A hint is recorded under the host path, and a cron row's path has no
/// leading `/`.
#[tokio::test]
async fn an_unresolved_credential_hint_is_an_advisory_on_its_crontab() {
    let hints = || {
        vec![RedactionHint {
            path: "/var/spool/cron/alice".into(),
            reason: "command may contain credentials".into(),
            confidence: None,
        }]
    };
    let states = [
        RedactionState::PartiallyRedacted {
            redacted_by: "inspectah".into(),
            config_hash: "abc".into(),
            unresolved_count: 1,
            unresolved_hints: hints(),
        },
        RedactionState::SensitiveRetained {
            redacted_by: "inspectah".into(),
            config_hash: "abc".into(),
            unresolved_count: 1,
            unresolved_hints: hints(),
        },
    ];
    for state in states {
        let mut snap = host(vec![carried("alice"), carried("bob")]);
        snap.redaction_state = Some(state);
        let view = get(&app(snap), "/api/view").await;
        assert_eq!(
            cron_file(&view, "var/spool/cron/alice")["advisories"],
            json!([{"key": "unresolved_redaction_hint"}])
        );
        assert_eq!(
            cron_file(&view, "var/spool/cron/bob")["advisories"],
            json!([])
        );
    }
}

/// The view holds none of a crontab's text, and the sections only its
/// jobs, with their passwords redacted.
#[tokio::test]
async fn only_redacted_jobs_reach_the_sections_and_no_text_the_view() {
    let text = format!(
        "# {TEXT_MARK}\nPASSWORD=alpha-secret bravo-secret\n\
         @daily /usr/bin/sync --password charlie-secret\n"
    );
    let mut snap = host(vec![CronJob::personal("alice", Crontab::Text(text))]);
    redact(&mut snap, &RedactOptions::default());
    let stored = serde_json::to_string(&snap.scheduled_tasks).unwrap();
    assert!(stored.contains(TEXT_MARK), "the control: {stored}");
    assert!(stored.contains("REDACTED_"), "the control: {stored}");

    let app = app(snap);
    for path in ["/api/view", "/api/snapshot/sections"] {
        let body = get(&app, path).await.to_string();
        assert!(body.contains("var/spool/cron/alice"), "{path}: the control");
        for word in [TEXT_MARK, "alpha", "bravo", "charlie"] {
            assert!(!body.contains(word), "{path} holds {word}");
        }
        assert_eq!(
            body.contains("/usr/bin/sync --password REDACTED_"),
            path == "/api/snapshot/sections",
            "{path}: {body}"
        );
    }
}

/// On a fleet page a personal crontab has a switch only when the export
/// can carry it, so one whose hosts differ has none.
#[tokio::test]
async fn a_fleet_row_has_a_switch_only_for_a_crontab_the_export_can_carry() {
    let mut jobs = refused_crontabs();
    jobs.extend([etc_cron(), carried("alice")]);
    let mut snap = host(jobs);
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "crontabs".into(),
        host_count: 2,
        hostnames: vec!["host-01".into(), "host-02".into()],
        merged_at: "2026-05-21T12:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: [("scheduled_tasks".to_owned(), 2)].into(),
        hosts: Vec::new(),
    });
    let app = app(snap);
    let decided = |view: &Value| -> Vec<(String, Value)> {
        let section = view["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "scheduled_tasks")
            .expect("a scheduled_tasks section");
        let mut out = Vec::new();
        collect_items(section, &mut out);
        out.into_iter()
            .filter(|item| item["disposition"]["kind"] == "decided")
            .map(|item| {
                (
                    item["item_id"]["key"]["path"].as_str().unwrap().to_owned(),
                    item["disposition"]["include"].clone(),
                )
            })
            .collect()
    };
    let alice = || "var/spool/cron/alice".to_owned();
    let view = get(&app, "/api/aggregate/view").await;
    assert_eq!(decided(&view), [(alice(), json!(true))]);

    let (status, body) = send(&app, "POST", "/api/op", set_include(&alice(), false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let view = get(&app, "/api/aggregate/view").await;
    assert_eq!(decided(&view), [(alice(), json!(false))]);
}

/// Every object with an `item_id` and a `disposition` under `value`.
fn collect_items(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            if map.contains_key("item_id") && map.contains_key("disposition") {
                out.push(value.clone());
            } else {
                map.values().for_each(|v| collect_items(v, out));
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_items(v, out)),
        _ => {}
    }
}
