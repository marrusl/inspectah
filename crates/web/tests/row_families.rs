//! One row of every single-host family the convergence spec's § 9.2
//! lists, each with a known disposition: the snapshot the row-family
//! tests read through the real router and the `row-families` recordings
//! the frontend's tests load (`system_tuning_fixtures_test`).

use inspectah_core::accounts::account_ref;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection, ConfigShadow,
};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::ownership::{Mode, Ownership};
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_core::types::storage::{StorageSection, VarDirectory};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use serde_json::json;

/// The kernel-module config whose Kernel & Boot pointer row carries a
/// decision.
pub const DRIFTIFY_CONF: &str = "/etc/modprobe.d/driftify.conf";
/// The active tuned profile.
pub const TUNED_PROFILE: &str = "throughput-performance";
/// The full-shadow unit file, a config row its drop-in row decides.
pub const SHADOWED_CONF: &str = "/etc/systemd/system/sshd.service";
/// A config file with a report advisory.
pub const ADVISORY_CONF: &str = "/etc/init.d/legacy-app";
/// A `/var` directory nothing on the host declares.
pub const UNBACKED_VAR_DIR: &str = "/var/lib/appone";

/// A package added from the vendor repo, included.
fn package(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "vendor".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

pub const CRON_PATH: &str = "etc/cron.d/backup";
pub const GENERATED_TIMER: &str = "cron-backup";

/// A vendor unit carried as given.
fn carried_unit(name: &str) -> inspectah_core::types::units::CarriedUnit {
    use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
    let name: inspectah_core::types::units::UnitName =
        name.to_owned().try_into().expect("a unit name");
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package: None,
    };
    CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

/// One row of every single-host family § 9.2 lists, each with the
/// disposition its assertion below pins. Not run through the scan's
/// defaults, so each row keeps the disposition written here.
pub fn row_families_snapshot() -> InspectionSnapshot {
    use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
    use inspectah_core::types::ShadowType;
    use inspectah_core::types::containers::{ContainerSection, FlatpakApp, QuadletUnit};
    use inspectah_core::types::nonrpm::{
        NonRpmItem, NonRpmSoftwareSection, PipPackage, UnmanagedFile, UnmanagedFileSection,
    };
    use inspectah_core::types::scheduled::{
        CronJob, GeneratedTimerUnit, ScheduledTaskSection, SystemdTimer,
    };
    use inspectah_core::types::units::{
        DefaultTarget, PresetDefault, SystemdDropIn, TargetUnit, UnitFragment, UnitSection,
        UnitState, UnitStateChange, UnitSubject,
    };
    use inspectah_core::types::users::UserGroupSection;

    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            package("httpd"),
            // No enabled repo provides it, so it is triaged for review
            // and stays in the view though the scan excluded it.
            PackageEntry {
                disposition: Disposition::decided(false, Some(DefaultReason::UnknownProvenance)),
                state: PackageState::NoRepo,
                ..package("localtool")
            },
        ],
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: DRIFTIFY_CONF.into(),
                kind: ConfigFileKind::Unowned,
                category: ConfigCategory::KernelModule,
                content: "options driftify debug=1\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            // The full-shadow drop-in's file, which its Systemd units row
            // decides: informational here.
            ConfigFileEntry {
                path: SHADOWED_CONF.into(),
                kind: ConfigFileKind::Unowned,
                content: "[Service]\nExecStart=/usr/sbin/sshd -D\n".into(),
                disposition: Disposition::informational(),
                shadowed_by: Some(ConfigShadow::Units),
                ..Default::default()
            },
            // A file the export reports and nobody decides.
            ConfigFileEntry {
                path: ADVISORY_CONF.into(),
                kind: ConfigFileKind::Unowned,
                content: "#!/bin/sh\n".into(),
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::Modernization,
                        "SysV init scripts are not run on an image-based host; write a unit instead.",
                    )),
                },
                ..Default::default()
            },
        ],
    });
    let state = |unit: &str, disposition: Disposition| {
        let mut change = UnitStateChange::new(
            carried_unit(unit),
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )
        .expect("a state change");
        change.disposition = disposition;
        change
    };
    let target_name: inspectah_core::types::units::UnitName =
        "multi-user.target".to_owned().try_into().expect("a name");
    snap.units = Some(UnitSection {
        state_changes: vec![
            state("httpd.service", Disposition::included()),
            state(
                "kdump.service",
                Disposition::Locked {
                    reason: LockReason::IncompatibleService,
                },
            ),
        ],
        drop_ins: vec![
            SystemdDropIn {
                unit: "httpd.service".into(),
                path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
                content: "[Service]\nLimitNOFILE=65535\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            SystemdDropIn {
                unit: "sshd.service".into(),
                path: "/etc/systemd/system/sshd.service".into(),
                content: "[Service]\nExecStart=/usr/sbin/sshd -D\n".into(),
                disposition: Disposition::included(),
                shadow_type: Some(ShadowType::FullShadow),
                ..Default::default()
            },
        ],
        default_target: Some(DefaultTarget {
            target: TargetUnit::try_from(
                UnitSubject::new(
                    target_name.clone(),
                    UnitFragment::Vendor {
                        file: target_name,
                        owning_package: Some("systemd".into()),
                    },
                )
                .expect("a subject"),
            )
            .expect("a target"),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        ..Default::default()
    });
    snap.containers = Some(ContainerSection {
        quadlet_units: vec![QuadletUnit {
            name: "myapp.container".into(),
            image: "quay.io/example/myapp:latest".into(),
            path: "/etc/containers/systemd/myapp.container".into(),
            content: "[Container]\nImage=quay.io/example/myapp:latest\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        flatpak_apps: vec![FlatpakApp {
            app_id: "org.example.App".into(),
            origin: "flathub".into(),
            branch: "stable".into(),
            disposition: Disposition::excluded(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: TUNED_PROFILE.into(),
        tuned_disposition: Disposition::included(),
        ..Default::default()
    });
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            name: "node-app".into(),
            path: "/opt/node-app".into(),
            method: inspectah_core::util::METHOD_NPM_LOCKFILE.into(),
            confidence: "medium".into(),
            packages: vec![PipPackage {
                name: "express".into(),
                version: "4.18.2".into(),
                pinned: false,
            }],
            disposition: Disposition::decided(false, Some(DefaultReason::LowConfidence)),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![UnmanagedFile {
            path: "/opt/tool/bin/tool".into(),
            size: 12,
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        cron_jobs: vec![CronJob {
            path: CRON_PATH.into(),
            source: "0 2 * * * root /usr/local/bin/backup.sh".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        // A collected timer: its Scheduled Tasks row names its unit.
        systemd_timers: vec![SystemdTimer {
            name: "logrotate".into(),
            on_calendar: "daily".into(),
            exec_start: "/usr/sbin/logrotate /etc/logrotate.conf".into(),
            description: "Daily rotation of log files".into(),
            ..Default::default()
        }],
        generated_timer_units: vec![GeneratedTimerUnit {
            name: GENERATED_TIMER.into(),
            timer_content: "[Timer]\nOnCalendar=*-*-* 02:00:00\n".into(),
            service_content: "[Service]\nExecStart=/usr/local/bin/backup.sh\n".into(),
            cron_expr: "0 2 * * *".into(),
            source_path: CRON_PATH.into(),
            command: "/usr/local/bin/backup.sh".into(),
            disposition: Disposition::included(),
            aggregate: None,
        }],
        ..Default::default()
    });
    // A /var directory nothing on the host declares: its Storage row
    // carries the `unbacked_var_dir` advisory.
    snap.storage = Some(StorageSection {
        var_directories: vec![VarDirectory {
            path: UNBACKED_VAR_DIR.into(),
            backing: None,
            ownership: Ownership::Recorded {
                owner: account_ref(0, Some("root".into())),
                group: account_ref(0, Some("root".into())),
                mode: Mode::try_from("0755".to_string()).expect("a mode"),
            },
        }],
        ..Default::default()
    });
    snap.users_groups = Some(UserGroupSection {
        users: vec![json!({
            "name": "appsvc", "uid": 1001, "gid": 1001, "shell": "/bin/bash",
            "home": "/home/appsvc", "classification": "interactive",
            "password_choice": "none",
            "disposition": {"kind": "decided", "include": true, "edited": false}
        })],
        ..Default::default()
    });
    snap
}
