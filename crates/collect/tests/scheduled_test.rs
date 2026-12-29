//! Integration tests for ScheduledTasksInspector.
//!
//! Runs the actual inspector on fixture data via MockExecutor
//! and verifies output is structurally correct.

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::scheduled::ScheduledTasksInspector;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError, RpmState};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::scheduled::{
    Crontab, CrontabProblem, ScheduledTaskSection, TimerTrigger,
};
use inspectah_core::types::system::SourceSystem;
use std::collections::HashSet;
use std::path::PathBuf;

// ── Fixtures ────────────────────────────────────────────────────────

const CRONTAB_SYSTEM: &str = include_str!("../../../testdata/fixtures/scheduled/crontab-system");
const CRON_D_LOGROTATE: &str =
    include_str!("../../../testdata/fixtures/scheduled/cron-d-logrotate");
const CRON_D_CUSTOM_BACKUP: &str =
    include_str!("../../../testdata/fixtures/scheduled/cron-d-custom-backup");
const USER_CRONTAB: &str = include_str!("../../../testdata/fixtures/scheduled/user-crontab");
const AT_JOB_SAMPLE: &str = include_str!("../../../testdata/fixtures/scheduled/at-job-sample");
const CLEANUP_TIMER: &str = include_str!("../../../testdata/fixtures/scheduled/cleanup-timer");
const CLEANUP_SERVICE: &str = include_str!("../../../testdata/fixtures/scheduled/cleanup-service");

// ── Helpers ─────────────────────────────────────────────────────────

fn pkg_source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    }
}

fn mock_rpm_state() -> RpmState {
    let mut owned = HashSet::new();
    // logrotate cron file is RPM-owned
    owned.insert(PathBuf::from("/etc/cron.d/logrotate"));
    // /etc/crontab is RPM-owned
    owned.insert(PathBuf::from("/etc/crontab"));
    RpmState {
        owned_paths: owned,
        ..Default::default()
    }
}

fn full_mock() -> MockExecutor {
    MockExecutor::new()
        // /etc/cron.d directory with two entries
        .with_dir("/etc/cron.d", vec!["logrotate", "custom-backup"])
        .with_file("/etc/cron.d/logrotate", CRON_D_LOGROTATE)
        .with_file("/etc/cron.d/custom-backup", CRON_D_CUSTOM_BACKUP)
        // /etc/crontab
        .with_file("/etc/crontab", CRONTAB_SYSTEM)
        // Period directories (only daily populated for test)
        .with_dir("/etc/cron.daily", vec!["rhsm"])
        .with_file("/etc/cron.daily/rhsm", "#!/bin/bash\n/usr/bin/rhsm-check\n")
        // User crontabs
        .with_dir("/var/spool/cron", vec!["appuser"])
        .with_file("/var/spool/cron/appuser", USER_CRONTAB)
        // Systemd timers
        .with_dir(
            "/etc/systemd/system",
            vec!["cleanup.timer", "cleanup.service"],
        )
        .with_file("/etc/systemd/system/cleanup.timer", CLEANUP_TIMER)
        .with_file("/etc/systemd/system/cleanup.service", CLEANUP_SERVICE)
        .with_dir("/usr/lib/systemd/system", vec![])
        // At jobs
        .with_dir("/var/spool/at", vec!["job001"])
        .with_file("/var/spool/at/job001", AT_JOB_SAMPLE)
}

// ── Tests ───────────────────────────────────────────────────────────

/// Happy path: all sub-collectors produce data.
#[test]
fn test_scheduled_inspector_happy_path() {
    let exec = full_mock();
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("scheduled inspector should succeed on full fixture set");

    let section = match &output.section {
        SectionData::ScheduledTasks(s) => s,
        other => panic!("expected SectionData::ScheduledTasks, got {:?}", other),
    };

    // Cron jobs: logrotate (rpm-owned), custom-backup, crontab, cron.daily/rhsm, user crontab
    assert!(
        !section.cron_jobs.is_empty(),
        "inspector must produce cron_jobs from fixture data"
    );

    // Verify RPM-owned classification
    let logrotate = section
        .cron_jobs
        .iter()
        .find(|j| j.path.contains("logrotate"));
    assert!(logrotate.is_some(), "should find logrotate cron job");
    assert!(
        logrotate.unwrap().rpm_owned,
        "logrotate cron file should be marked rpm_owned"
    );

    let custom_backup = section
        .cron_jobs
        .iter()
        .find(|j| j.path.contains("custom-backup"));
    assert!(
        custom_backup.is_some(),
        "should find custom-backup cron job"
    );
    assert!(
        !custom_backup.unwrap().rpm_owned,
        "custom-backup should NOT be rpm_owned"
    );

    // Systemd timers
    assert!(
        !section.systemd_timers.is_empty(),
        "inspector must produce systemd_timers from fixture data"
    );
    let cleanup = section.systemd_timers.iter().find(|t| t.name == "cleanup");
    assert!(cleanup.is_some(), "should find cleanup timer");
    assert!(
        !cleanup.unwrap().on_calendar.is_empty(),
        "cleanup timer should have on_calendar"
    );
    assert!(
        !cleanup.unwrap().exec_start.is_empty(),
        "cleanup timer should have exec_start"
    );

    // At jobs
    assert!(
        !section.at_jobs.is_empty(),
        "inspector must produce at_jobs from fixture data"
    );
    let at_job = &section.at_jobs[0];
    assert!(!at_job.command.is_empty(), "at job should have a command");
    assert!(
        at_job.command.contains("run-migration.sh"),
        "at job command should contain the actual command"
    );

    // Generated timer units (from non-RPM-owned cron entries)
    assert!(
        !section.generated_timer_units.is_empty(),
        "inspector must generate timer units from non-RPM cron entries"
    );
}

/// No cron directories exist -- inspector still succeeds.
#[test]
fn test_scheduled_inspector_cron_not_found() {
    let exec = MockExecutor::new()
        // No cron dirs, no timers, no at jobs -- all dirs return NotFound
        .with_dir("/usr/lib/systemd/system", vec![]);

    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed even with no cron dirs");

    let section = match &output.section {
        SectionData::ScheduledTasks(s) => s,
        other => panic!("expected SectionData::ScheduledTasks, got {:?}", other),
    };

    assert!(
        section.cron_jobs.is_empty(),
        "no cron dirs means no cron_jobs"
    );
    assert!(section.at_jobs.is_empty(), "no at spool means no at_jobs");
}

/// PermissionDenied on cron directories produces Degraded output.
#[test]
fn test_scheduled_inspector_degraded_permissions() {
    let exec = MockExecutor::new()
        .with_dir_error("/etc/cron.d", std::io::ErrorKind::PermissionDenied)
        .with_dir_error("/var/spool/at", std::io::ErrorKind::PermissionDenied)
        .with_dir("/usr/lib/systemd/system", vec![]);

    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let result = ScheduledTasksInspector::new().inspect(&ctx, &NullProgress);

    // The inspector should return Ok with warnings, or the warnings
    // should mention degraded/permission issues. The exact behavior
    // depends on whether other sub-collectors succeed.
    match result {
        Ok(output) => {
            // Some warnings should mention permission issues
            let has_perm_warning = output
                .warnings
                .iter()
                .any(|w| w.message.contains("permission denied") || w.message.contains("degraded"));
            assert!(
                has_perm_warning,
                "should have warnings about permission issues"
            );
        }
        Err(InspectorError::Degraded { partial, reason }) => {
            assert!(
                reason.contains("permission denied"),
                "degraded reason should mention permission denied, got: {reason}"
            );
            // Partial output should still be valid
            match &partial.section {
                SectionData::ScheduledTasks(_) => {}
                other => panic!(
                    "expected SectionData::ScheduledTasks in partial, got {:?}",
                    other
                ),
            }
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

/// Regression: @reboot cron entries must NOT produce a GeneratedTimerUnit
/// with a fake OnCalendar value. They must produce an advisory oneshot
/// service with WantedBy=multi-user.target.
#[test]
fn test_reboot_entry_no_fake_timer() {
    let exec = full_mock();
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::ScheduledTasks(s) => s,
        other => panic!("expected SectionData::ScheduledTasks, got {:?}", other),
    };

    let reboot_units: Vec<_> = section
        .generated_timer_units
        .iter()
        .filter(|g| g.cron_expr == "@reboot")
        .collect();

    assert!(
        !reboot_units.is_empty(),
        "user-crontab fixture has @reboot; inspector must produce a generated unit for it"
    );

    for unit in &reboot_units {
        assert!(
            unit.timer_content.is_empty(),
            "@reboot must NOT generate a timer unit (got non-empty timer_content: {})",
            unit.timer_content
        );
        assert!(
            !unit.timer_content.contains("OnCalendar"),
            "@reboot must never contain OnCalendar in timer_content"
        );
        assert!(
            unit.service_content.contains("WantedBy=multi-user.target"),
            "@reboot service must use WantedBy=multi-user.target for boot activation"
        );
        assert!(
            !unit.service_content.is_empty(),
            "@reboot must still produce a service unit"
        );
    }

    // All non-@reboot generated timers must have real OnCalendar values
    let calendar_units: Vec<_> = section
        .generated_timer_units
        .iter()
        .filter(|g| g.cron_expr != "@reboot")
        .collect();
    for unit in &calendar_units {
        assert!(
            unit.timer_content.contains("OnCalendar"),
            "non-@reboot timer '{}' (cron: {}) must have OnCalendar in timer_content",
            unit.name,
            unit.cron_expr
        );
    }
}

/// Output serializes and deserializes cleanly.
#[test]
fn test_scheduled_inspector_json_roundtrip() {
    let exec = full_mock();
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::ScheduledTasks(s) => s,
        other => panic!("expected SectionData::ScheduledTasks, got {:?}", other),
    };

    let json = serde_json::to_string_pretty(section).expect("section must serialize to JSON");
    let roundtrip: ScheduledTaskSection =
        serde_json::from_str(&json).expect("JSON must deserialize back");
    let roundtrip_json =
        serde_json::to_string_pretty(&roundtrip).expect("roundtrip must serialize");

    assert_eq!(
        json, roundtrip_json,
        "inspector output must round-trip faithfully through ScheduledTaskSection"
    );
}

/// § 8: a collected timer is a description. Its serialized row holds the
/// schedule, the command, the description and where the file is, and no
/// copy of either file's content and no include or lock: the local file
/// is a config entry, and the timer's state is its unit row.
#[test]
fn a_collected_timer_is_a_description_only() {
    let exec = full_mock();
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::ScheduledTasks(section) = &output.section else {
        panic!("expected SectionData::ScheduledTasks");
    };
    let json = serde_json::to_value(section).expect("the section serializes");
    let cleanup = json["systemd_timers"]
        .as_array()
        .expect("a timer list")
        .iter()
        .find(|t| t["name"] == "cleanup")
        .expect("the cleanup timer is collected");
    let mut keys: Vec<&str> = cleanup
        .as_object()
        .expect("a timer is an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "description",
            "exec_start",
            "name",
            "on_calendar",
            "path",
            "source",
            "trigger"
        ]
    );
    assert_eq!(
        cleanup["trigger"],
        serde_json::json!({"unit": "cleanup.service"})
    );
    assert_eq!(cleanup["source"], "local");
    assert_eq!(cleanup["path"], "etc/systemd/system/cleanup.timer");
}

/// § 8, Task 5.1a: an instance of a template a package ships, enabled by
/// a link under `/etc/systemd/system`, is described from the vendor
/// template's file and its trigger is expanded for the instance. The
/// template's own description is recorded under its own name as before,
/// and an instance with no link under `/etc` is not described.
#[test]
fn a_linked_instance_of_a_vendor_template_timer_is_described() {
    const TEMPLATE: &str = "/usr/lib/systemd/system/fetch@.timer";
    let exec = MockExecutor::new()
        .with_dir(
            "/etc/systemd/system",
            vec!["timers.target.wants", "multi-user.target.wants"],
        )
        .with_dir(
            "/etc/systemd/system/timers.target.wants",
            vec!["fetch@mirror.timer"],
        )
        .with_link(
            "/etc/systemd/system/timers.target.wants/fetch@mirror.timer",
            TEMPLATE,
        )
        .with_dir("/etc/systemd/system/multi-user.target.wants", vec![])
        .with_dir("/usr/lib/systemd/system", vec!["fetch@.timer"])
        .with_file(
            TEMPLATE,
            "[Unit]\nDescription=Fetch %i\n[Timer]\nOnCalendar=hourly\nUnit=fetch-run@%i.service\n",
        );
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::ScheduledTasks(section) = &output.section else {
        panic!("expected SectionData::ScheduledTasks");
    };
    let names: Vec<&str> = section
        .systemd_timers
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(names, ["fetch@", "fetch@mirror"]);
    let instance = &section.systemd_timers[1];
    assert_eq!(instance.source, "vendor");
    assert_eq!(instance.path, "usr/lib/systemd/system/fetch@.timer");
    assert_eq!(instance.description, "Fetch %i");
    assert_eq!(instance.on_calendar, "hourly");
    assert_eq!(
        instance.trigger,
        TimerTrigger::Unit("fetch-run@mirror.service".to_owned().try_into().unwrap())
    );
    assert!(instance.trigger_drop_ins.is_empty());
}

// ── Personal crontabs ───────────────────────────────────────────────

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
    alice:x:1001:1001::/home/alice:/bin/bash\n\
    bob:x:1002:1002::/home/bob:/bin/bash\n";
const ALICE_UID: u32 = 1001;
const BOB_UID: u32 = 1002;
/// A uid no `/etc/passwd` entry has, as a directory user's is.
const DIRECTORY_UID: u32 = 90_001;
/// The most a crontab may hold and still be carried.
const CRONTAB_LIMIT: usize = 1024 * 1024;

/// A host whose spool holds one crontab, `user`'s, with cron's own mode
/// and `uid` as owner.
fn crontab_host(user: &str, uid: u32) -> MockExecutor {
    let path = format!("/var/spool/cron/{user}");
    MockExecutor::new()
        .with_file("/etc/passwd", PASSWD)
        .with_dir("/var/spool/cron", vec![user])
        .with_file(&path, "@daily /usr/bin/true\n")
        .with_file_mode(&path, 0o100600)
        .with_owner(&path, uid, uid)
}

/// What the scan of `exec` records for its one personal crontab.
fn crontab_of(exec: &MockExecutor) -> Crontab {
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
        rpm_state: Some(&RpmState::default()),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::ScheduledTasks(section) = output.section else {
        panic!("expected SectionData::ScheduledTasks");
    };
    let [job] = section.cron_jobs.as_slice() else {
        panic!("one cron row, got {:?}", section.cron_jobs);
    };
    assert!(job.disposition.is_included(), "on by default");
    job.crontab.clone().expect("a personal row holds a crontab")
}

const ALICE: &str = "/var/spool/cron/alice";

#[test]
fn a_crontab_cron_accepts_is_recorded_byte_for_byte() {
    let text = "# caf\u{e9}\r\nMAILTO=\"\"\n\n  */5 * * * * /opt/x 100%% \t\n@reboot /opt/last";
    let exec = crontab_host("alice", ALICE_UID)
        .with_file(ALICE, text)
        .with_file_mode(ALICE, 0o100600)
        .with_owner(ALICE, ALICE_UID, ALICE_UID);
    assert_eq!(crontab_of(&exec), Crontab::Text(text.into()));

    let full = "#".repeat(CRONTAB_LIMIT);
    let exec = crontab_host("alice", 0)
        .with_file(ALICE, &full)
        .with_file_mode(ALICE, 0o100600);
    assert_eq!(crontab_of(&exec), Crontab::Text(full));
}

/// Whose uid may own a crontab: root's always, a local user's own, and
/// for a user `/etc/passwd` lacks any uid it gives no other account.
#[test]
fn a_crontab_is_carried_only_from_an_owner_cron_accepts() {
    for (user, uid, carried) in [
        ("alice", ALICE_UID, true),
        ("alice", 0, true),
        ("alice", BOB_UID, false),
        ("alice", DIRECTORY_UID, false),
        ("root", 0, true),
        ("root", ALICE_UID, false),
        ("carol", DIRECTORY_UID, true),
        ("carol", 0, true),
        ("carol", ALICE_UID, false),
    ] {
        let got = crontab_of(&crontab_host(user, uid));
        let is_text = matches!(got, Crontab::Text(_));
        assert_eq!(is_text, carried, "{user}'s owned by {uid}: {got:?}");
        if !carried {
            assert_eq!(got, Crontab::NotCarried(CrontabProblem::NotAccepted));
        }
    }
}

#[test]
fn without_the_account_file_only_roots_uid_is_accepted() {
    for (uid, carried) in [(0, true), (ALICE_UID, false)] {
        let exec = crontab_host("alice", uid)
            .with_file_error("/etc/passwd", std::io::ErrorKind::PermissionDenied);
        assert_eq!(matches!(crontab_of(&exec), Crontab::Text(_)), carried);
    }
}

#[test]
fn a_crontab_is_carried_only_with_a_mode_cron_accepts() {
    for (mode, carried) in [
        (0o600, true),
        (0o400, true),
        (0o644, true),
        (0o000, false),
        (0o200, false),
        (0o700, false),
        (0o620, false),
        (0o602, false),
        (0o1600, false),
        (0o2600, false),
        (0o4600, false),
    ] {
        let exec = crontab_host("alice", ALICE_UID).with_file_mode(ALICE, 0o100000 | mode);
        let got = crontab_of(&exec);
        assert_eq!(
            matches!(got, Crontab::Text(_)),
            carried,
            "{mode:o}: {got:?}"
        );
        if !carried {
            assert_eq!(got, Crontab::NotCarried(CrontabProblem::NotAccepted));
        }
    }
}

#[test]
fn a_crontab_that_is_no_plain_single_file_is_not_accepted() {
    let spool = || {
        MockExecutor::new()
            .with_file("/etc/passwd", PASSWD)
            .with_dir("/var/spool/cron", vec!["alice"])
    };
    let link = spool()
        .with_file("/srv/alice", "@daily /usr/bin/true\n")
        .with_link(ALICE, "/srv/alice");
    let hard_link = spool()
        .with_file("/srv/alice", "@daily /usr/bin/true\n")
        .with_hard_link(ALICE, "/srv/alice");
    let directory = spool().with_dir(ALICE, vec![]);
    // The mock panics when a special file is opened: on a host a FIFO
    // would block the scan.
    let special = spool().with_special_file(ALICE);
    for (what, exec) in [
        ("a symlink", link),
        ("two hard links", hard_link),
        ("a directory", directory),
        ("a special file", special),
    ] {
        assert_eq!(
            crontab_of(&exec),
            Crontab::NotCarried(CrontabProblem::NotAccepted),
            "{what}"
        );
    }
}

#[test]
fn a_crontab_the_scan_cannot_read_as_text_is_unreadable() {
    let host = || crontab_host("alice", ALICE_UID);
    let owned = |exec: MockExecutor| {
        exec.with_file_mode(ALICE, 0o100600)
            .with_owner(ALICE, ALICE_UID, ALICE_UID)
    };
    let failed = host().with_file_error(ALICE, std::io::ErrorKind::PermissionDenied);
    let no_metadata = host().with_metadata_error(ALICE, std::io::ErrorKind::PermissionDenied);
    let too_large = owned(host().with_file(ALICE, &"#".repeat(CRONTAB_LIMIT + 1)));
    let not_utf8 = owned(host().with_file_bytes(ALICE, b"# caf\xe9\n@daily /usr/bin/true\n"));
    for (what, exec) in [
        ("a failed read", failed),
        ("a failed lstat", no_metadata),
        ("over 1 MB", too_large),
        ("not UTF-8", not_utf8),
    ] {
        assert_eq!(
            crontab_of(&exec),
            Crontab::NotCarried(CrontabProblem::Unreadable),
            "{what}"
        );
    }
}

/// Every job command is read for credentials: a personal crontab's, and
/// those of the cron files under `/etc`. One hint per command, at the
/// file's path; a schedule, a comment or a variable line gives none.
#[test]
fn a_job_command_that_may_hold_a_credential_gives_a_hint() {
    let etc = "# password in a comment\n\
        30 2 * * * root /opt/backup --password example\n\
        @reboot root /opt/first --token example\n\
        0 4 * * * root /usr/bin/true\n";
    let personal = "MAILTO=token@example.com\n\
        */5 * * * * /opt/sync --secret example\n\
        @daily /opt/report --token example\n\
        @reboot /opt/first --password example\n\
        @weekly /usr/bin/true\n";
    let exec = crontab_host("alice", ALICE_UID)
        .with_file(ALICE, personal)
        .with_file_mode(ALICE, 0o100600)
        .with_owner(ALICE, ALICE_UID, ALICE_UID)
        .with_file("/etc/crontab", etc)
        .with_dir("/etc/cron.d", vec!["backup"])
        .with_file("/etc/cron.d/backup", etc);
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&RpmState::default()),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ScheduledTasksInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let hinted = |path: &str| -> Vec<&str> {
        output
            .redaction_hints
            .iter()
            .filter(|hint| hint.path == path)
            .map(|hint| hint.reason.as_str())
            .collect()
    };
    let matched = |pattern: &str| format!("command may contain credentials (matched '{pattern}')");
    for path in ["/etc/crontab", "/etc/cron.d/backup"] {
        assert_eq!(hinted(path), [matched("password"), matched("token")]);
    }
    assert_eq!(
        hinted(ALICE),
        [matched("secret"), matched("token"), matched("password")]
    );
}
