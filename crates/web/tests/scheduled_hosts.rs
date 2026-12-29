//! The hosts the Scheduled Tasks recordings serve
//! (`system_tuning_fixtures_test`), built from the RHEL 10 scan in
//! `testdata/fixtures/gate-b`.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::ShadowType;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind};
use inspectah_core::types::scheduled::{CronJob, Crontab, CrontabProblem, SystemdTimer};
use inspectah_core::types::units::{SystemdDropIn, UnitStateChange};
use serde_json::json;

const GATE_B: &str = include_str!("../../../testdata/fixtures/gate-b/rhel10-single.json");
/// The configuration files the page's rows link to or depend on.
const CONFIG_DIRS: [&str; 2] = ["/etc/cron", "/etc/systemd/system/"];

/// The RHEL 10 host as scanned.
pub fn rhel10_scan() -> InspectionSnapshot {
    serde_json::from_str(GATE_B).expect("the fixture loads")
}

/// The RHEL 10 host with the sections the Scheduled Tasks page neither
/// shows nor links to left out, so its recordings are small. The rows are
/// those of [`rhel10_scan`]; `scheduled_rhel10_host` checks it.
pub fn rhel10() -> InspectionSnapshot {
    let mut snap = rhel10_scan();
    snap.network = None;
    snap.storage = None;
    snap.containers = None;
    snap.non_rpm_software = None;
    snap.unmanaged_files = None;
    snap.kernel_boot = None;
    snap.selinux = None;
    let config = snap.config.as_mut().expect("a config section");
    config.withheld.clear();
    config
        .files
        .retain(|file| CONFIG_DIRS.iter().any(|dir| file.path.starts_with(dir)));
    snap
}

/// Seven jobs, more than the page shows at first, two users created at
/// provisioning, one of them with an `@reboot` job, and a command longer
/// than a narrow page.
const LONG_CRON_FILE: &str = "\
0 2 * * * root /usr/local/bin/backup.sh --source /srv/application/data --destination /srv/backups/application/daily --exclude-from /etc/backup/excludes.conf >> /var/log/myapp/backup.log 2>&1
15 2 * * * root /usr/local/bin/backup.sh --verify
@daily dbuser /opt/db/vacuum
@reboot dbuser /opt/db/warm-cache
@daily appuser /opt/myapp/scripts/rotate
0,5,10,15,20,25,30,35,40,45,50,55 8-18 * * mon-fri root /opt/myapp/scripts/poll
@monthly root /usr/local/bin/last-of-the-long-file
";
const LONG_CRONTAB: &str = "\
MAILTO=ops
*/15 * * * * /opt/myapp/scripts/health-check.sh >> /var/log/myapp/health.log 2>&1
1 * * * * /opt/myapp/scripts/one
2 * * * * /opt/myapp/scripts/two
3 * * * * /opt/myapp/scripts/three
4 * * * * /opt/myapp/scripts/four
5 * * * * /opt/myapp/scripts/five
6 * * * * /opt/myapp/scripts/last-of-the-crontab
";

/// A timer from `/etc/systemd/system` with its service, the unit row an
/// enabled one has, and the state each of its rows is in.
struct LocalTimer {
    name: &'static str,
    timer_file: Disposition,
    service_file: Disposition,
    unit_row: Disposition,
    /// The timer's file has a package's timer of its name under it.
    replaces_packaged: bool,
}

/// The [`rhel10`] host with every kind of row the page shows on a single
/// host. Its `crond.service` is masked with its unit row excluded, so
/// including that row makes nothing run any cron job.
pub fn every_kind() -> InspectionSnapshot {
    let mut snap = rhel10();
    let config = &mut snap.config.as_mut().expect("a config section").files;
    for file in config.iter_mut() {
        match file.path.as_str() {
            "/etc/cron.d/backup-daily" => file.content = LONG_CRON_FILE.into(),
            // Left out, and a package owns it.
            "/etc/crontab" => file.disposition = Disposition::excluded(),
            _ => {}
        }
    }
    config.push(ConfigFileEntry {
        path: "/etc/cron.d/retired".into(),
        kind: ConfigFileKind::Unowned,
        content: "@daily root /opt/retired\n".into(),
        disposition: Disposition::excluded(),
        ..Default::default()
    });
    let withheld = json!({
        "path": "/etc/cron.d/holds-a-key", "kind": "unowned", "member": "private_key_file",
    });
    snap.config
        .as_mut()
        .expect("a config section")
        .withheld
        .push(serde_json::from_value(withheld).expect("a withheld row"));

    let cron_jobs = &mut snap
        .scheduled_tasks
        .as_mut()
        .expect("scheduled tasks")
        .cron_jobs;
    for job in cron_jobs.iter_mut() {
        if job.personal_user() == Some("appuser") {
            job.crontab = Some(Crontab::Text(LONG_CRONTAB.into()));
        }
    }
    // The last of these has no configuration row: the scan did not collect it.
    for path in [
        "etc/cron.d/retired",
        "etc/cron.d/holds-a-key",
        "etc/cron.d/uncollected",
    ] {
        cron_jobs.push(CronJob {
            path: path.into(),
            source: "cron.d".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    }
    let mut switched_off =
        CronJob::personal("opsadmin", Crontab::Text("@weekly /opt/report\n".into()));
    switched_off.disposition = Disposition::excluded();
    cron_jobs.extend([
        CronJob::personal("root", Crontab::Text("@reboot /opt/at-boot\n".into())),
        CronJob::personal("dbuser", Crontab::Text("@reboot /opt/db/start\n".into())),
        switched_off,
        CronJob::personal("batch", Crontab::NotCarried(CrontabProblem::Unreadable)),
        CronJob::personal("linked", Crontab::NotCarried(CrontabProblem::NotAccepted)),
        CronJob::personal(
            "alice@example.com",
            Crontab::Text("@daily /opt/alice\n".into()),
        ),
    ]);

    let (on, off) = (Disposition::included, Disposition::excluded);
    for timer in [
        LocalTimer {
            name: "file-excluded",
            timer_file: off(),
            service_file: on(),
            unit_row: on(),
            replaces_packaged: false,
        },
        LocalTimer {
            name: "unit-excluded",
            timer_file: on(),
            service_file: on(),
            unit_row: off(),
            replaces_packaged: false,
        },
        LocalTimer {
            name: "service-excluded",
            timer_file: on(),
            service_file: off(),
            unit_row: on(),
            replaces_packaged: false,
        },
        LocalTimer {
            name: "replaces-packaged",
            timer_file: off(),
            service_file: on(),
            unit_row: on(),
            replaces_packaged: true,
        },
    ] {
        add_local_timer(&mut snap, timer);
    }

    let mut crond = state_change("crond.service", "vendor", "masked", "enable");
    crond.disposition = off();
    snap.units
        .as_mut()
        .expect("units")
        .state_changes
        .push(crond);
    snap
}

fn state_change(unit: &str, fragment: &str, current: &str, default: &str) -> UnitStateChange {
    let mut subject = json!({"name": unit, "fragment": fragment, "file": unit});
    if fragment == "vendor" {
        subject["owning_package"] = json!("cronie");
    }
    serde_json::from_value(json!({
        "unit": subject,
        "current_state": current,
        "default_state": default,
        "disposition": {"kind": "decided", "include": true, "edited": false},
        "aggregate": null,
    }))
    .expect("a state change")
}

fn add_local_timer(snap: &mut InspectionSnapshot, timer: LocalTimer) {
    let name = timer.name;
    let unit = format!("{name}.timer");
    let path = format!("/etc/systemd/system/{unit}");
    let timer_text = "[Timer]\nOnCalendar=weekly\n\n[Install]\nWantedBy=timers.target\n";
    let file = |path: &str, content: &str, disposition: Disposition| ConfigFileEntry {
        path: path.into(),
        kind: ConfigFileKind::Unowned,
        content: content.into(),
        disposition,
        ..Default::default()
    };
    let files = &mut snap.config.as_mut().expect("a config section").files;
    files.push(file(
        &format!("/etc/systemd/system/{name}.service"),
        &format!("[Service]\nExecStart=/opt/{name}\n"),
        timer.service_file,
    ));
    let units = snap.units.as_mut().expect("units");
    if timer.replaces_packaged {
        units.drop_ins.push(SystemdDropIn {
            unit: unit.clone(),
            path: path.clone(),
            content: timer_text.into(),
            disposition: timer.timer_file,
            shadow_type: Some(ShadowType::FullShadow),
            ..Default::default()
        });
    } else {
        files.push(file(&path, timer_text, timer.timer_file));
    }
    let mut row = state_change(&unit, "local", "enabled", "disable");
    row.disposition = timer.unit_row;
    units.state_changes.push(row);
    let timers = &mut snap
        .scheduled_tasks
        .as_mut()
        .expect("scheduled tasks")
        .systemd_timers;
    timers.push(SystemdTimer {
        name: name.into(),
        on_calendar: "weekly".into(),
        exec_start: format!("/opt/{name}"),
        source: "local".into(),
        path: path.trim_start_matches('/').into(),
        ..Default::default()
    });
}
