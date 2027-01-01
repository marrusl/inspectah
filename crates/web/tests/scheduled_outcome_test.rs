//! What the refine API says the image does with each scheduled task, on
//! the RHEL 10 host, against what the export writes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode, header::HOST};
use http_body_util::BodyExt;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::ConfigFileEntry;
use inspectah_core::types::scheduled::{CronJob, Crontab, CrontabProblem, SystemdTimer};
use inspectah_core::types::units::{SystemdDropIn, UnitInventoryEntry, UnitStateChange};
use inspectah_core::types::{AdvisoryType, ReportAdvisory, ShadowType};
use inspectah_refine::session::{RefineSession, render_refine_export};
use inspectah_web::handlers::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");
const ADDRESS: &str = "localhost:8642";

const BACKUP: &str = "etc/cron.d/backup-daily";
const CLEANUP: &str = "etc/cron.daily/cleanup.sh";
/// Owned by a package, edited, so it has a Configuration Files row.
const SYSTEM_CRONTAB: &str = "etc/crontab";
/// Owned by a package, and as the package ships it.
const HOURLY: &str = "etc/cron.d/0hourly";
const APPUSER: &str = "var/spool/cron/appuser";
/// Has no account on the host.
const ERIN: &str = "var/spool/cron/erin";
/// The page's cron jobs group.
const CRON_ROWS: [&str; 4] = [BACKUP, SYSTEM_CRONTAB, CLEANUP, APPUSER];

const REPORT_TIMER: &str = "etc/systemd/system/myapp-report.timer";
const BACKUP_TIMER: &str = "etc/systemd/system/driftify-backup.timer";

fn gate_b() -> InspectionSnapshot {
    serde_json::from_str(GATE_B).expect("the fixture loads")
}

/// Record the host's system accounts, as every scan does and the fixture
/// does not.
fn record_root(snap: &mut InspectionSnapshot) {
    let root = json!({
        "name": "root", "uid": 0, "gid": 0, "shell": "/bin/bash", "home": "/root",
        "password_set": false,
    });
    snap.users_groups
        .as_mut()
        .expect("accounts")
        .system_users
        .push(serde_json::from_value(root).expect("a system user"));
}

/// A refine server, with its session for the export.
struct Host {
    session: Arc<Mutex<RefineSession>>,
    router: axum::Router,
}

impl Host {
    fn new(snap: InspectionSnapshot) -> Self {
        let session = Arc::new(Mutex::new(RefineSession::new(snap)));
        let state = Arc::new(AppState {
            session: session.clone(),
        });
        Self {
            session,
            router: inspectah_web::router(state, &format!("http://{ADDRESS}")),
        }
    }

    async fn send(&self, method: &str, path: &str, body: &Value) -> Value {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, ADDRESS)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::OK, "{method} {path} {body}: {text}");
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn get(&self, path: &str) -> Value {
        self.send("GET", path, &json!({})).await
    }

    async fn view(&self) -> Value {
        self.get("/api/view").await
    }

    async fn apply(&self, ops: &[Value]) -> Value {
        for op in ops {
            self.send("POST", "/api/op", op).await;
        }
        self.view().await
    }

    async fn undo(&self) -> Value {
        self.send("POST", "/api/undo", &json!({})).await;
        self.view().await
    }

    /// Every file of the export, by its path in the archive.
    fn export(&self) -> BTreeMap<String, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.tar.gz");
        let session = self.session.lock().unwrap();
        render_refine_export(
            &session.snapshot_projected(),
            &path,
            None,
            Some(session.render_context()),
            None,
            None,
        )
        .expect("the export renders");
        let file = std::fs::File::open(path).unwrap();
        tar::Archive::new(flate2::read::GzDecoder::new(file))
            .entries()
            .unwrap()
            .filter_map(|entry| {
                let mut entry = entry.unwrap();
                if !entry.header().entry_type().is_file() {
                    return None;
                }
                let path = entry.path().unwrap().to_string_lossy().into_owned();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                Some((path, String::from_utf8_lossy(&bytes).into_owned()))
            })
            .collect()
    }
}

fn set_include(kind: &str, key: Value, include: bool) -> Value {
    json!({"kind": "Op", "op": "SetInclude", "target": {
        "item_id": {"kind": kind, "key": key}, "include": include}})
}

fn exclude_config(path: &str) -> Value {
    set_include("Config", json!({"path": format!("/{path}")}), false)
}

fn exclude_unit(unit: &str) -> Value {
    set_include("Unit", json!({"unit": unit}), false)
}

fn exclude_cronie() -> Value {
    set_include(
        "Package",
        json!({"name": "cronie", "arch": "aarch64"}),
        false,
    )
}

fn deliver_users(delivery: &str) -> Value {
    json!({"kind": "Op", "op": "SetLocalUserDelivery", "target": {"delivery": delivery}})
}

fn cron_file<'a>(view: &'a Value, path: &str) -> &'a Value {
    find(&view["cron_files"], "path", path)
}

fn timer<'a>(view: &'a Value, path: &str) -> &'a Value {
    find(&view["local_timers"], "id", &format!("timer:{path}"))
}

fn find<'a>(rows: &'a Value, field: &str, value: &str) -> &'a Value {
    rows.as_array()
        .expect("a list of rows")
        .iter()
        .find(|row| row[field] == value)
        .unwrap_or_else(|| panic!("no row {value}: {rows}"))
}

fn kinds<'a>(view: &'a Value, paths: &[&str]) -> Vec<&'a str> {
    paths
        .iter()
        .map(|path| cron_file(view, path)["outcome"]["kind"].as_str().unwrap())
        .collect()
}

fn config_mut<'a>(snap: &'a mut InspectionSnapshot, path: &str) -> &'a mut ConfigFileEntry {
    snap.config
        .as_mut()
        .unwrap()
        .files
        .iter_mut()
        .find(|file| file.path == format!("/{path}"))
        .unwrap()
}

fn cron_jobs(snap: &mut InspectionSnapshot) -> &mut Vec<CronJob> {
    &mut snap.scheduled_tasks.as_mut().unwrap().cron_jobs
}

/// Drop `path`'s Configuration Files entry, as when the scan did not
/// collect it.
fn forget_config(snap: &mut InspectionSnapshot, path: &str) {
    let path = format!("/{path}");
    snap.config
        .as_mut()
        .unwrap()
        .files
        .retain(|file| file.path != path);
}

/// The host stopped `crond.service` in the way `state` names, so the
/// export repeats it.
fn stop_crond(snap: &mut InspectionSnapshot, state: &str) {
    stop_crond_of(snap, state, Some("cronie"));
}

/// [`stop_crond`], with the unit's `owner` as the scan recorded it. The
/// export repeats the state of a unit with none whatever it installs.
fn stop_crond_of(snap: &mut InspectionSnapshot, state: &str, owner: Option<&str>) {
    let change: UnitStateChange = serde_json::from_value(json!({
        "unit": {"name": "crond.service", "fragment": "vendor", "file": "crond.service",
                 "owning_package": owner},
        "current_state": state,
        "default_state": "enable",
        "disposition": {"kind": "decided", "include": true, "edited": false},
        "aggregate": null,
    }))
    .unwrap();
    snap.units.as_mut().unwrap().state_changes.push(change);
}

type Edit = fn(&mut InspectionSnapshot);

/// One row of an outcome table: the snapshot's edits, the ops, the row,
/// and its outcome.
struct Case {
    name: &'static str,
    edit: Edit,
    ops: Vec<Value>,
    row: &'static str,
    expected: Value,
}

/// Every case of the cron files' order, each with what the later ones look
/// for also true: the first match wins.
#[tokio::test]
async fn the_first_matching_cron_outcome_wins() {
    let nothing_runs: Edit = |snap| stop_crond(snap, "disabled");
    fn refused(snap: &mut InspectionSnapshot, user: &str, crontab: Crontab) {
        stop_crond(snap, "disabled");
        let mut job = CronJob::personal(user, crontab);
        job.disposition = Disposition::excluded();
        cron_jobs(snap).push(job);
    }
    let not_carried = |reason: Value| json!({"kind": "crontab_not_carried", "reason": reason});
    let cases = vec![
        Case {
            name: "excluded, and nothing runs it",
            edit: nothing_runs,
            ops: vec![exclude_cronie(), exclude_config(BACKUP)],
            row: BACKUP,
            expected: json!({"kind": "cron_file_left_out", "package_owned": false}),
        },
        Case {
            name: "excluded, and a package owns it",
            edit: nothing_runs,
            ops: vec![exclude_cronie(), exclude_config(SYSTEM_CRONTAB)],
            row: SYSTEM_CRONTAB,
            expected: json!({"kind": "cron_file_left_out", "package_owned": true}),
        },
        Case {
            name: "withheld as a private key, and nothing runs it",
            edit: |snap| {
                stop_crond(snap, "disabled");
                forget_config(snap, BACKUP);
                let row = serde_json::from_value(json!({
                    "path": format!("/{BACKUP}"),
                    "kind": "unowned",
                    "member": "private_key_file",
                }))
                .unwrap();
                snap.config.as_mut().unwrap().withheld.push(row);
            },
            ops: vec![exclude_cronie()],
            row: BACKUP,
            expected: json!({"kind": "cron_file_left_out", "package_owned": false}),
        },
        Case {
            name: "no configuration row, and nothing runs it",
            edit: |snap| {
                stop_crond(snap, "disabled");
                forget_config(snap, BACKUP);
            },
            ops: vec![exclude_cronie()],
            row: BACKUP,
            expected: json!({"kind": "cron_file_not_collected"}),
        },
        Case {
            name: "a configuration row for a failed read, and nothing runs it",
            edit: |snap| {
                stop_crond(snap, "disabled");
                let file = config_mut(snap, BACKUP);
                file.content = String::new();
                file.disposition = Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::ContentNotCaptured,
                        "The read failed.",
                    )),
                };
            },
            ops: vec![exclude_cronie()],
            row: BACKUP,
            expected: json!({"kind": "cron_file_not_collected"}),
        },
        Case {
            name: "unreadable, switched off, and nothing runs it",
            edit: |snap| refused(snap, "bob", Crontab::NotCarried(CrontabProblem::Unreadable)),
            ops: vec![exclude_cronie()],
            row: "var/spool/cron/bob",
            expected: not_carried(json!({"kind": "unreadable"})),
        },
        Case {
            name: "refused by cron, switched off, and nothing runs it",
            edit: |snap| {
                refused(
                    snap,
                    "bob",
                    Crontab::NotCarried(CrontabProblem::NotAccepted),
                )
            },
            ops: vec![exclude_cronie()],
            row: "var/spool/cron/bob",
            expected: not_carried(json!({"kind": "not_accepted"})),
        },
        Case {
            name: "different on each host, switched off, and nothing runs it",
            edit: |snap| {
                refused(
                    snap,
                    "bob",
                    Crontab::NotCarried(CrontabProblem::HostsDiffer),
                )
            },
            ops: vec![exclude_cronie()],
            row: "var/spool/cron/bob",
            expected: not_carried(json!({"kind": "hosts_differ", "user": "bob"})),
        },
        Case {
            name: "a refused name, switched off, and nothing runs it",
            edit: |snap| refused(snap, "bob@example.com", Crontab::Text("@daily x\n".into())),
            ops: vec![exclude_cronie()],
            row: "var/spool/cron/bob@example.com",
            expected: not_carried(json!({"kind": "name_refused", "user": "bob@example.com"})),
        },
        Case {
            name: "switched off, and nothing runs it",
            edit: nothing_runs,
            ops: vec![
                exclude_cronie(),
                set_include("CronJob", json!({"path": APPUSER}), false),
            ],
            row: APPUSER,
            expected: json!({"kind": "crontab_switched_off"}),
        },
        Case {
            name: "no cronie, and the export disables crond",
            edit: |snap| {
                stop_crond_of(snap, "disabled", None);
            },
            ops: vec![exclude_cronie()],
            row: BACKUP,
            expected: json!({"kind": "cron_not_installed"}),
        },
        Case {
            name: "no cronie for a personal crontab",
            edit: nothing_runs,
            ops: vec![exclude_cronie()],
            row: APPUSER,
            expected: json!({"kind": "cron_not_installed"}),
        },
        Case {
            name: "crond disabled",
            edit: nothing_runs,
            ops: vec![],
            row: BACKUP,
            expected: json!({"kind": "cron_service_not_enabled"}),
        },
        Case {
            name: "crond masked",
            edit: |snap| stop_crond(snap, "masked"),
            ops: vec![],
            row: APPUSER,
            expected: json!({"kind": "cron_service_not_enabled"}),
        },
        Case {
            name: "crond disabled on the host, and its row excluded",
            edit: nothing_runs,
            ops: vec![exclude_unit("crond.service")],
            row: BACKUP,
            expected: json!({"kind": "cron_file_copied"}),
        },
        Case {
            name: "a cron file",
            edit: |_| {},
            ops: vec![],
            row: CLEANUP,
            expected: json!({"kind": "cron_file_copied"}),
        },
        Case {
            name: "a personal crontab",
            edit: |_| {},
            ops: vec![],
            row: APPUSER,
            expected: json!({"kind": "crontab_copied", "user": "appuser"}),
        },
        Case {
            name: "a personal crontab whose user has no local account",
            edit: |snap| {
                record_root(snap);
                let erin = Crontab::Text("@daily /opt/a\n".into());
                cron_jobs(snap).push(CronJob::personal("erin", erin));
            },
            ops: vec![],
            row: ERIN,
            expected: json!({"kind": "crontab_user_not_local", "user": "erin"}),
        },
        Case {
            name: "a personal crontab whose user has one",
            edit: record_root,
            ops: vec![],
            row: APPUSER,
            expected: json!({"kind": "crontab_copied", "user": "appuser"}),
        },
        Case {
            name: "a package's own file, which the export does not touch",
            edit: nothing_runs,
            ops: vec![exclude_cronie()],
            row: HOURLY,
            expected: Value::Null,
        },
    ];
    for case in cases {
        let mut snap = gate_b();
        (case.edit)(&mut snap);
        let host = Host::new(snap);
        let view = host.apply(&case.ops).await;
        let row = cron_file(&view, case.row);
        assert_eq!(row["outcome"], case.expected, "{}", case.name);
        let files = host.export();
        assert_agrees(&view, &files, case.name);
        if case.name == "no cronie, and the export disables crond" {
            assert!(
                systemctl(containerfile(&files), "disable").contains("crond.service"),
                "the next case holds too"
            );
        }
    }
}

const REPORT_SERVICE: &str = "etc/systemd/system/myapp-report.service";

/// `myapp-report.timer` replaces a package's timer of that name: its file
/// is a drop-in row, and its state is at the package's `enable` preset, so
/// the scan records no change.
fn replace_a_packaged_timer(snap: &mut InspectionSnapshot) {
    let content = config_mut(snap, REPORT_TIMER).content.clone();
    forget_config(snap, REPORT_TIMER);
    let units = snap.units.as_mut().unwrap();
    units.drop_ins.push(SystemdDropIn {
        unit: "myapp-report.timer".into(),
        path: format!("/{REPORT_TIMER}"),
        content,
        disposition: Disposition::included(),
        shadow_type: Some(ShadowType::FullShadow),
        ..Default::default()
    });
    units
        .state_changes
        .retain(|change| change.unit().name().as_str() != "myapp-report.timer");
    units
        .inventory
        .retain(|entry| entry.unit.as_str() != "myapp-report.timer");
    let at_preset: UnitInventoryEntry = serde_json::from_value(
        json!({"unit": "myapp-report.timer", "state": "enabled", "preset": "enable"}),
    )
    .unwrap();
    units.inventory.push(at_preset);
}

/// Every case of the local timers' order, each with what the later ones
/// look for also true.
#[tokio::test]
async fn the_first_matching_timer_outcome_wins() {
    let unit = || exclude_unit("myapp-report.timer");
    let exclude_drop_in =
        || set_include("DropIn", json!({"path": format!("/{REPORT_TIMER}")}), false);
    let config_row = json!({"kind": "Config", "key": {"path": format!("/{REPORT_TIMER}")}});
    let drop_in_row = json!({"kind": "DropIn", "key": {"path": format!("/{REPORT_TIMER}")}});
    let cases = vec![
        (
            Case {
                name: "the file, the unit row and the service are all excluded",
                edit: |_| {},
                ops: vec![
                    exclude_config(REPORT_TIMER),
                    unit(),
                    exclude_config(REPORT_SERVICE),
                ],
                row: REPORT_TIMER,
                expected: json!({"kind": "local_timer_left_out", "replaces_packaged": false}),
            },
            &config_row,
        ),
        (
            Case {
                name: "a file that replaces a package's timer is excluded",
                edit: replace_a_packaged_timer,
                ops: vec![exclude_drop_in()],
                row: REPORT_TIMER,
                expected: json!({"kind": "local_timer_left_out", "replaces_packaged": true}),
            },
            &drop_in_row,
        ),
        (
            Case {
                name: "the unit row and the service are excluded",
                edit: |_| {},
                ops: vec![unit(), exclude_config(REPORT_SERVICE)],
                row: REPORT_TIMER,
                expected: json!({"kind": "local_timer_unit_excluded"}),
            },
            &config_row,
        ),
        (
            Case {
                name: "the service is excluded",
                edit: |_| {},
                ops: vec![exclude_config(REPORT_SERVICE)],
                row: REPORT_TIMER,
                expected: json!({"kind": "local_timer_enable_declined"}),
            },
            &config_row,
        ),
        (
            Case {
                name: "enabled",
                edit: |_| {},
                ops: vec![],
                row: REPORT_TIMER,
                expected: json!({"kind": "local_timer_enabled"}),
            },
            &config_row,
        ),
        (
            Case {
                name: "a file that replaces a package's timer, at its enable preset",
                edit: replace_a_packaged_timer,
                ops: vec![],
                row: REPORT_TIMER,
                expected: json!({"kind": "local_timer_enabled"}),
            },
            &drop_in_row,
        ),
    ];
    for (case, file_row) in cases {
        let mut snap = gate_b();
        (case.edit)(&mut snap);
        let host = Host::new(snap);
        let before = host.view().await;
        let view = host.apply(&case.ops).await;
        let row = timer(&view, case.row);
        assert_eq!(row["outcome"], case.expected, "{}", case.name);
        assert_eq!(row["file_row"], *file_row, "{}", case.name);
        let other = timer(&view, BACKUP_TIMER);
        assert_eq!(
            other["outcome"],
            json!({"kind": "local_timer_not_enabled_on_host"}),
            "{}",
            case.name
        );
        let mut undone = view;
        for _ in &case.ops {
            undone = host.undo().await;
        }
        assert_eq!(
            undone["local_timers"], before["local_timers"],
            "{}",
            case.name
        );
    }
}

fn subsection<'a>(sections: &'a Value, id: &str) -> &'a Vec<Value> {
    let scheduled = find(sections, "id", "scheduled_tasks");
    find(&scheduled["subsections"], "id", id)["items"]
        .as_array()
        .unwrap()
}

#[tokio::test]
async fn the_rows_are_in_four_groups() {
    let host = Host::new(gate_b());
    let sections = host.get("/api/snapshot/sections").await;
    let scheduled = find(&sections, "id", "scheduled_tasks");
    assert_eq!(scheduled["items"], json!([]));
    let groups: Vec<(&str, usize)> = scheduled["subsections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| {
            assert_eq!(group.get("display_name"), None, "the UI names the group");
            (
                group["id"].as_str().unwrap(),
                group["items"].as_array().unwrap().len(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("cron", 4),
            ("at", 2),
            ("local_timers", 2),
            ("from_packages", 17)
        ]
    );
    let cron = subsection(&sections, "cron");
    let ids: BTreeSet<&str> = cron.iter().map(|row| row["id"].as_str().unwrap()).collect();
    let expected: Vec<String> = CRON_ROWS.map(|path| format!("cron:{path}")).into();
    assert_eq!(ids, expected.iter().map(String::as_str).collect());

    let row = |path: &str| {
        let row = cron
            .iter()
            .find(|row| row["id"] == format!("cron:{path}"))
            .unwrap();
        json!([row["jobs"], row["period"], row["config_path"]])
    };
    assert_eq!(
        row(BACKUP),
        json!([
            [{
                "schedule": "0 2 * * *",
                "user": "root",
                "command": "/usr/local/bin/backup.sh >> /var/log/myapp/backup.log 2>&1",
            }],
            null,
            "/etc/cron.d/backup-daily",
        ])
    );
    assert_eq!(
        row(CLEANUP),
        json!([[], "daily", "/etc/cron.daily/cleanup.sh"])
    );
    let personal = row(APPUSER);
    assert_eq!(personal[0][0]["schedule"], "*/15 * * * *");
    assert_eq!(personal[0][0].get("user"), None);
    assert_eq!(personal[2], Value::Null);

    // The path names a row the view has.
    let view = host.view().await;
    let config: BTreeSet<&str> = view["config_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["entry"]["path"].as_str().unwrap())
        .collect();
    for row in cron.iter().filter(|row| !row["config_path"].is_null()) {
        assert!(
            config.contains(row["config_path"].as_str().unwrap()),
            "{row}"
        );
    }

    let at: Vec<Value> = subsection(&sections, "at")
        .iter()
        .map(|row| {
            json!([
                row["id"],
                row["at_job"]["user"],
                row["at_job"]["outcome"]["kind"]
            ])
        })
        .collect();
    assert_eq!(
        json!(at),
        json!([
            ["at:var/spool/at/spool", "", "at_job_command_not_recorded"],
            [
                "at:var/spool/at/a0000101c8d8c1",
                "opsadmin",
                "at_job_not_carried"
            ],
        ])
    );

    // Every local timer row has its outcome, by its id.
    let timers: Vec<&Value> = subsection(&sections, "local_timers")
        .iter()
        .map(|row| &row["id"])
        .collect();
    let outcomes: Vec<&Value> = view["local_timers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["id"])
        .collect();
    assert_eq!(timers, outcomes);
}

#[tokio::test]
async fn an_empty_group_is_left_out_and_an_empty_section_says_why() {
    let mut snap = gate_b();
    let scheduled = snap.scheduled_tasks.as_mut().unwrap();
    scheduled.at_jobs.clear();
    scheduled.cron_jobs.retain(|job| job.path == HOURLY);
    let sections = Host::new(snap.clone()).get("/api/snapshot/sections").await;
    let groups: Vec<&Value> = find(&sections, "id", "scheduled_tasks")["subsections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| &group["id"])
        .collect();
    assert_eq!(groups, ["local_timers", "from_packages"]);

    snap.scheduled_tasks = Some(Default::default());
    let sections = Host::new(snap).get("/api/snapshot/sections").await;
    let scheduled = find(&sections, "id", "scheduled_tasks");
    assert_eq!(scheduled["empty_reason"], "zero_drift");
}

/// An instance timer shares its template's file, so its outcome is found
/// by the id its row has.
#[tokio::test]
async fn an_instance_timers_outcome_has_its_rows_id() {
    let mut snap = gate_b();
    let timers = &mut snap.scheduled_tasks.as_mut().unwrap().systemd_timers;
    for name in ["sync@", "sync@a"] {
        timers.push(SystemdTimer {
            name: name.into(),
            source: "local".into(),
            path: "etc/systemd/system/sync@.timer".into(),
            ..Default::default()
        });
    }
    let host = Host::new(snap);
    let sections = host.get("/api/snapshot/sections").await;
    let rows: Vec<&Value> = subsection(&sections, "local_timers")
        .iter()
        .map(|row| &row["id"])
        .collect();
    let view = host.view().await;
    let outcomes: Vec<&Value> = view["local_timers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["id"])
        .collect();
    assert_eq!(rows, outcomes);
    let distinct: BTreeSet<&str> = rows.iter().filter_map(|id| id.as_str()).collect();
    assert_eq!(distinct.len(), 4, "{rows:?}");
}

#[tokio::test]
async fn excluding_cronie_says_nothing_runs_the_jobs_until_undo() {
    let host = Host::new(gate_b());
    let copied = [
        "cron_file_copied",
        "cron_file_copied",
        "cron_file_copied",
        "crontab_copied",
    ];
    assert_eq!(kinds(&host.view().await, &CRON_ROWS), copied);
    let view = host.apply(&[exclude_cronie()]).await;
    assert_eq!(kinds(&view, &CRON_ROWS), ["cron_not_installed"; 4]);
    for path in CRON_ROWS {
        let row = cron_file(&view, path);
        assert_eq!(
            row["runner_row"],
            json!({"kind": "Package", "key": {"name": "cronie", "arch": "aarch64"}})
        );
        assert_eq!(row["provisioned_users"], json!([]), "cron does not run it");
    }
    let undone = host.undo().await;
    assert_eq!(kinds(&undone, &CRON_ROWS), copied);
    assert_eq!(cron_file(&undone, BACKUP).get("runner_row"), None);
}

/// With no record of what one included package pulls in, nothing proves
/// `cronie` absent.
#[tokio::test]
async fn incomplete_dependency_data_does_not_say_nothing_runs_the_jobs() {
    let mut snap = gate_b();
    let rpm = snap.rpm.as_mut().unwrap();
    let included: Vec<String> = rpm
        .packages_added
        .iter()
        .filter(|pkg| pkg.disposition.is_included() && pkg.name != "cronie")
        .map(|pkg| format!("{}.{}", pkg.name, pkg.arch))
        .collect();
    let closures = rpm.dep_closures.as_mut().unwrap();
    let removed = included
        .iter()
        .find(|id| closures.remove(*id).is_some())
        .expect("another included package has a closure");
    let view = Host::new(snap).apply(&[exclude_cronie()]).await;
    let kinds = kinds(&view, &CRON_ROWS);
    assert!(
        !kinds.contains(&"cron_not_installed"),
        "{removed}: {kinds:?}"
    );
}

/// A host that never recorded `cronie` has no row to link to.
#[tokio::test]
async fn a_host_with_no_cronie_row_has_no_link() {
    let mut snap = gate_b();
    let rpm = snap.rpm.as_mut().unwrap();
    rpm.packages_added.retain(|pkg| pkg.name != "cronie");
    let view = Host::new(snap).view().await;
    let row = cron_file(&view, BACKUP);
    assert_eq!(row["outcome"]["kind"], "cron_not_installed");
    assert_eq!(row.get("runner_row"), None);
}

#[tokio::test]
async fn only_a_planned_command_says_crond_is_not_enabled() {
    for state in ["disabled", "masked"] {
        let mut snap = gate_b();
        stop_crond(&mut snap, state);
        let host = Host::new(snap);
        let view = host.view().await;
        assert_eq!(kinds(&view, &CRON_ROWS), ["cron_service_not_enabled"; 4]);
        assert_eq!(
            cron_file(&view, APPUSER)["runner_row"],
            json!({"kind": "Unit", "key": {"unit": "crond.service"}})
        );
        let view = host.apply(&[exclude_unit("crond.service")]).await;
        assert_eq!(
            kinds(&view, &[BACKUP, APPUSER]),
            ["cron_file_copied", "crontab_copied"]
        );
        let view = host.undo().await;
        assert_eq!(kinds(&view, &CRON_ROWS), ["cron_service_not_enabled"; 4]);
    }
}

#[tokio::test]
async fn a_row_names_the_users_created_at_provisioning() {
    let users = |view: &Value, path: &str| cron_file(view, path)["provisioned_users"].clone();
    let user = |name: &str, reboot: bool| json!({"name": name, "has_reboot_job": reboot});
    let mut snap = gate_b();
    config_mut(&mut snap, BACKUP).content = "\
@daily root /opt/a
@daily dbuser /opt/b
@reboot dbuser /opt/c
@daily appuser /opt/d
@daily nobody-knows /opt/e
# @daily opsadmin /opt/f
"
    .into();
    let root = CronJob::personal("root", Crontab::Text("@reboot /opt/g\n".into()));
    let reboot = CronJob::personal("dbuser", Crontab::Text("@reboot /opt/h\n".into()));
    let no_jobs = CronJob::personal("opsadmin", Crontab::Text("# none yet\n".into()));
    cron_jobs(&mut snap).extend([root, reboot, no_jobs]);
    let host = Host::new(snap);
    let provisioned = [
        (
            BACKUP,
            json!([user("dbuser", true), user("appuser", false)]),
        ),
        (APPUSER, json!([user("appuser", false)])),
        ("var/spool/cron/dbuser", json!([user("dbuser", true)])),
        ("var/spool/cron/root", json!([])),
        ("var/spool/cron/opsadmin", json!([])),
        (CLEANUP, json!([])),
    ];
    let before = host.view().await;
    for (path, expected) in &provisioned {
        assert_eq!(users(&before, path), *expected, "{path}");
    }
    let view = host.apply(&[deliver_users("image")]).await;
    for (path, _) in &provisioned {
        assert_eq!(users(&view, path), json!([]), "{path}");
    }
    let undone = host.undo().await;
    assert_eq!(undone["cron_files"], before["cron_files"]);
}

/// The words of every `systemctl <verb>` command in `containerfile`.
fn systemctl(containerfile: &str, verb: &str) -> BTreeSet<String> {
    containerfile
        .replace("\\\n", " ")
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| line.split("&&"))
        .filter_map(|command| command.split_once(&format!("systemctl {verb} ")))
        .flat_map(|(_, units)| units.split_whitespace())
        .map(str::to_owned)
        .collect()
}

fn containerfile(files: &BTreeMap<String, String>) -> &str {
    files
        .iter()
        .find(|(path, _)| path.ends_with("Containerfile"))
        .map(|(_, text)| text.as_str())
        .expect("the export has a Containerfile")
}

/// Every outcome in `view` is what the exported `files` do.
fn assert_agrees(view: &Value, files: &BTreeMap<String, String>, name: &str) {
    let ends_with = |suffix: &str| files.keys().any(|path| path.ends_with(suffix));
    let containerfile = containerfile(files);
    let kickstart = files
        .iter()
        .find(|(path, _)| path.ends_with("inspectah-users.ks"))
        .map(|(_, text)| text.as_str())
        .unwrap_or_default();
    let commands: String = containerfile
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let installs_cronie = commands.split_whitespace().any(|word| word == "cronie");
    let stops_crond = ["disable", "mask"]
        .iter()
        .any(|verb| systemctl(containerfile, verb).contains("crond.service"));

    for row in view["cron_files"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        let context = format!("{name}: {row}");
        let copied = match path.strip_prefix("var/spool/cron/") {
            Some(user) => ends_with(&format!("config/usr/share/inspectah/crontabs/{user}")),
            None => ends_with(&format!("config/{path}")),
        };
        let kind = row["outcome"]["kind"].as_str();
        let says_copied = match kind {
            Some("cron_file_copied" | "crontab_copied" | "crontab_user_not_local") => {
                assert!(installs_cronie && !stops_crond, "{context}");
                true
            }
            Some("cron_not_installed") => {
                assert!(!installs_cronie, "{context}");
                true
            }
            Some("cron_service_not_enabled") => {
                assert!(stops_crond, "{context}");
                true
            }
            _ => false,
        };
        assert_eq!(copied, says_copied, "{context}");
        for user in row["provisioned_users"].as_array().unwrap() {
            let user = user["name"].as_str().unwrap();
            assert!(
                kickstart.contains(&format!("user --name={user} ")),
                "{context}: {kickstart}"
            );
            assert!(!commands.contains(&format!("-m {user}")), "{context}");
            assert!(
                !commands
                    .lines()
                    .any(|line| line.contains("useradd") && line.contains(user)),
                "{context}"
            );
        }
    }

    let enabled = systemctl(containerfile, "enable");
    for row in view["local_timers"].as_array().unwrap() {
        let context = format!("{name}: {row}");
        let path = row["id"].as_str().unwrap().strip_prefix("timer:").unwrap();
        let unit = path.rsplit('/').next().unwrap();
        let kind = row["outcome"]["kind"].as_str().unwrap();
        assert_eq!(
            ends_with(&format!("/{path}")),
            kind != "local_timer_left_out",
            "{context}"
        );
        assert_eq!(
            enabled.contains(unit),
            kind == "local_timer_enabled",
            "{context}"
        );
    }
}

/// Each outcome says what the Containerfile and the staged files do, under
/// the ops that change them.
#[tokio::test]
async fn every_outcome_is_what_the_export_does() {
    let cases: Vec<(&str, Vec<Value>)> = vec![
        ("no op", vec![]),
        ("cronie excluded", vec![exclude_cronie()]),
        ("crond's row excluded", vec![exclude_unit("crond.service")]),
        ("a cron file excluded", vec![exclude_config(BACKUP)]),
        ("a timer excluded", vec![exclude_config(REPORT_TIMER)]),
        (
            "a timer's service excluded",
            vec![exclude_config(REPORT_SERVICE)],
        ),
        (
            "a timer's unit row excluded",
            vec![exclude_unit("myapp-report.timer")],
        ),
        (
            "a crontab switched off",
            vec![set_include("CronJob", json!({"path": APPUSER}), false)],
        ),
        ("users in the image", vec![deliver_users("image")]),
        (
            "cronie and a cron file excluded, users in the image",
            vec![
                exclude_cronie(),
                exclude_config(SYSTEM_CRONTAB),
                deliver_users("image"),
            ],
        ),
    ];
    for stopped in [false, true] {
        for (name, ops) in &cases {
            let mut snap = gate_b();
            if stopped {
                stop_crond(&mut snap, "disabled");
            } else if *name == "crond's row excluded" {
                continue;
            }
            let host = Host::new(snap);
            let view = host.apply(ops).await;
            assert_agrees(&view, &host.export(), name);
        }
    }
}
