//! `decide_host`: a scan's defaults (spec § 5.1, § 6.5), through the
//! collectors over a mock host and `finish_scan`, as the scan command
//! runs them.
//!
//! The rows the scan's mock host cannot reach on its own (a language
//! environment, an investigate cause that needs a version history) are
//! built by hand and decided by the same pass.

use crate::unit_hosts::{UnitHost, scan_finished, scan_unredacted};
use inspectah_core::defaults::reasons::{DefaultReason, LockReason, NeedsReviewCause};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::machine_state::{CarriableMember, OverrideLevel};
use inspectah_core::types::units::UnitState;

/// inspectah's own COPR repo file.
const OWN_REPO: &str = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:example:inspectah.repo";
/// A vendor service whose enable makes a link.
const SERVICE: &str = "[Service]\nExecStart=/usr/bin/true\n[Install]\nWantedBy=multi-user.target\n";
/// A vendor timer whose enable makes a link.
const TIMER: &str = "[Timer]\nOnCalendar=daily\n[Install]\nWantedBy=timers.target\n";

fn excluded(reason: DefaultReason) -> Disposition {
    Disposition::decided(false, Some(reason))
}

fn package<'a>(snap: &'a InspectionSnapshot, name: &str) -> &'a Disposition {
    &snap
        .rpm
        .as_ref()
        .expect("an rpm section")
        .packages_added
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{name} is collected"))
        .disposition
}

fn config<'a>(snap: &'a InspectionSnapshot, path: &str) -> &'a Disposition {
    &snap
        .config
        .as_ref()
        .expect("a config section")
        .files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} is collected"))
        .disposition
}

fn state_row<'a>(snap: &'a InspectionSnapshot, unit: &str) -> Option<&'a Disposition> {
    snap.units
        .as_ref()
        .expect("a units section")
        .state_changes
        .iter()
        .find(|c| c.unit().name().as_str() == unit)
        .map(|c| &c.disposition)
}

/// One host with a row for each line of § 5.1 a scan can collect, on the
/// RHEL 9 and 10 presets Gate A measured: `dnf-makecache.timer` enabled by
/// preset, everything else off unless enabled.
fn section_5_1_host() -> UnitHost {
    UnitHost::new()
        .base_package("glibc")
        .preset("enable dnf-makecache.timer")
        .preset("disable *")
        .enabled_repos(&["appstream", "baseos"])
        // A leaf and the auto package it pulls in.
        .package("httpd")
        .package("httpd-core")
        .userinstalled(&["httpd"])
        .requires("httpd", &["httpd-core"])
        // An auto package that owns an enabled unit.
        .package("firewalld")
        .unit("firewalld.service", "enabled")
        .vendor_unit("firewalld.service", SERVICE, Some("firewalld"))
        // An auto package nothing pulls in.
        .package("rhc")
        // A package installed from the command line: repo-less.
        .package_from("vendor-agent", "@commandline")
        // Anaconda's three classes.
        .package_from("grub2-tools", "anaconda")
        .package_from("lshw", "anaconda")
        .package_from("tmux", "anaconda")
        .available("grub2-tools", "baseos")
        .available("lshw", "baseos")
        .available("tmux", "baseos")
        // A machine-state member.
        .file("/etc/hostname", "web01\n")
        // inspectah's own COPR repo.
        .file(
            OWN_REPO,
            "[copr:copr.fedorainfracloud.org:example:inspectah]\nname=inspectah\n\
             baseurl=https://example.invalid/inspectah\nenabled=1\n",
        )
}

/// One case per row of § 5.1's table a scan collects, each the exact
/// disposition `finish_scan` leaves. The incompatible-service row has its
/// own test below; a language environment, which this host does not
/// collect, and the four investigate causes have theirs.
#[test]
fn scan_defaults_follow_section_5_1() {
    let snap = scan_finished(section_5_1_host());

    let packages: &[(&str, Disposition)] = &[
        ("httpd", Disposition::included()),
        (
            "httpd-core",
            excluded(DefaultReason::InstalledWith {
                parents: vec!["httpd.x86_64".into()],
            }),
        ),
        ("firewalld", Disposition::included()),
        ("rhc", excluded(DefaultReason::NotNeeded)),
        ("vendor-agent", excluded(DefaultReason::UnknownProvenance)),
        (
            "grub2-tools",
            Disposition::Locked {
                reason: LockReason::InstallerPlatform,
            },
        ),
        ("lshw", excluded(DefaultReason::InstallerDefault)),
        ("tmux", Disposition::included()),
    ];
    for (name, want) in packages {
        assert_eq!(package(&snap, name), want, "{name}");
    }

    assert_eq!(
        config(&snap, "/etc/hostname"),
        &excluded(DefaultReason::MachineState {
            member: CarriableMember::Hostname
        })
    );
    // The RPM collector never records inspectah's own repo as a repo
    // file; the config walk records it, and the scan locks that row.
    assert!(
        snap.rpm
            .as_ref()
            .unwrap()
            .repo_files
            .iter()
            .all(|r| r.path != OWN_REPO)
    );
    assert_eq!(
        config(&snap, OWN_REPO),
        &Disposition::Locked {
            reason: LockReason::InspectahOwnRepo
        }
    );
}

/// A package only a carried unit owner pulls in names that owner, not an
/// empty list: the owner is what keeps it out of `not_needed`.
#[test]
fn a_carried_unit_owners_dependency_names_the_owner() {
    let snap = scan_finished(
        UnitHost::new()
            .base_package("glibc")
            .preset("disable *")
            .enabled_repos(&["appstream", "baseos"])
            .package("httpd")
            .userinstalled(&["httpd"])
            .package("firewalld")
            .package("firewalld-filesystem")
            .requires("firewalld", &["firewalld-filesystem"])
            .unit("firewalld.service", "enabled")
            .vendor_unit("firewalld.service", SERVICE, Some("firewalld")),
    );
    assert_eq!(package(&snap, "firewalld"), &Disposition::included());
    assert_eq!(
        package(&snap, "firewalld-filesystem"),
        &excluded(DefaultReason::InstalledWith {
            parents: vec!["firewalld.x86_64".into()],
        })
    );
}

/// An Orphaned config: a file whose name holds a package `dnf history`
/// shows removed, which the unowned walk left out (rpm's `.rpmsave` copy
/// of the removed package's config).
#[test]
fn orphaned_config_takes_removed_package_leftover() {
    let host = UnitHost::new()
        .base_package("glibc")
        .command("dnf history list --reverse", "oldapp Erase 2026-01-01\n")
        .dir("/etc/oldapp")
        .file("/etc/oldapp/oldapp.conf.rpmsave", "setting=1\n");
    let snap = scan_finished(host);
    let row = snap
        .config
        .as_ref()
        .unwrap()
        .files
        .iter()
        .find(|f| f.path == "/etc/oldapp/oldapp.conf.rpmsave")
        .expect("the file is collected");
    assert_eq!(
        row.kind,
        inspectah_core::types::config::ConfigFileKind::Orphaned
    );
    assert_eq!(
        row.disposition,
        excluded(DefaultReason::RemovedPackageLeftover {
            package: "oldapp".into()
        })
    );
}

/// § 5.1: a config with an unresolved redaction hint is classed
/// investigate and stays included by default, an Orphaned one too. The
/// hint is matched as the classifier matches it, under both redaction
/// states that carry hints; an Orphaned file with no hint beside it is
/// still `removed_package_leftover`.
#[test]
fn orphaned_config_with_an_unresolved_hint_stays_included() {
    use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
    use inspectah_core::types::redaction::{RedactionHint, RedactionState};
    const HINTED: &str = "/etc/oldapp/oldapp.conf.rpmsave";
    const PLAIN: &str = "/etc/oldapp/oldapp-extra.conf.rpmsave";
    let hints = || {
        vec![RedactionHint {
            path: HINTED.into(),
            reason: "possible credential".into(),
            confidence: None,
        }]
    };
    let states = [
        (
            "partially redacted",
            RedactionState::PartiallyRedacted {
                redacted_by: "inspectah".into(),
                config_hash: "0".into(),
                unresolved_count: 1,
                unresolved_hints: hints(),
            },
        ),
        (
            "sensitive retained",
            RedactionState::SensitiveRetained {
                redacted_by: "inspectah".into(),
                config_hash: "0".into(),
                unresolved_count: 1,
                unresolved_hints: hints(),
            },
        ),
    ];
    let orphan = |path: &str| ConfigFileEntry {
        path: path.into(),
        kind: ConfigFileKind::Orphaned,
        package: Some("oldapp".into()),
        content: "setting=1\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    for (label, state) in states {
        let mut snap = InspectionSnapshot {
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![orphan(HINTED), orphan(PLAIN)],
            }),
            redaction_state: Some(state),
            ..Default::default()
        };
        let exec = inspectah_collect::executor::mock::MockExecutor::new();
        inspectah_pipeline::orchestrate::finish_scan(&mut snap, &exec);
        assert_eq!(
            config(&snap, HINTED),
            &Disposition::included(),
            "{label}: the hinted orphan stays included"
        );
        assert_eq!(
            config(&snap, PLAIN),
            &excluded(DefaultReason::RemovedPackageLeftover {
                package: "oldapp".into()
            }),
            "{label}: an orphan with no hint keeps its default"
        );
    }
}

/// § 6.5 on the presets Gate A measured. A stock host has no row for
/// `dnf-makecache.timer` (enabled by preset) or `dnf-makecache.service`
/// (static); `packagekit.service` has rows only where a host installed
/// it. An enabling row is locked, a disabling or masking row is included,
/// a drop-in is ordinary, and the unit never counts as enabled when the
/// scan decides which packages to carry.
#[test]
fn incompatible_service_rows() {
    let base = || {
        UnitHost::new()
            .base_package("glibc")
            .preset("enable dnf-makecache.timer")
            .preset("disable *")
            .package("dnf-data")
            .vendor_unit("dnf-makecache.timer", TIMER, Some("dnf-data"))
            .vendor_unit(
                "dnf-makecache.service",
                "[Service]\nExecStart=/usr/bin/dnf makecache\n",
                Some("dnf-data"),
            )
            .unit("dnf-makecache.service", "static")
    };

    // Stock: the timer is at its preset, so neither unit has a row.
    let stock = scan_finished(base().unit("dnf-makecache.timer", "enabled"));
    assert_eq!(state_row(&stock, "dnf-makecache.timer"), None);
    assert_eq!(state_row(&stock, "dnf-makecache.service"), None);

    // Disabled against the preset: an ordinary row, included.
    let disabled = scan_finished(base().unit("dnf-makecache.timer", "disabled"));
    assert_eq!(
        state_row(&disabled, "dnf-makecache.timer"),
        Some(&Disposition::included())
    );

    // Masked: an ordinary row, included.
    let masked = scan_finished(
        base()
            .unit("dnf-makecache.timer", "masked")
            .mask("dnf-makecache.timer"),
    );
    assert_eq!(
        state_row(&masked, "dnf-makecache.timer"),
        Some(&Disposition::included())
    );

    // PackageKit installed and enabled against its preset: the enabling
    // row is locked, its drop-in is ordinary, and its owner is not
    // carried as the owner of an enabled unit.
    let packagekit = scan_finished(
        base()
            .unit("dnf-makecache.timer", "enabled")
            .package("PackageKit")
            .userinstalled(&["dnf-data"])
            .unit("packagekit.service", "enabled")
            .vendor_unit("packagekit.service", SERVICE, Some("PackageKit"))
            .dir("/etc/systemd/system/packagekit.service.d")
            .file(
                "/etc/systemd/system/packagekit.service.d/override.conf",
                "[Service]\nNice=10\n",
            ),
    );
    assert_eq!(
        state_row(&packagekit, "packagekit.service"),
        Some(&Disposition::Locked {
            reason: LockReason::IncompatibleService
        })
    );
    let drop_in = packagekit
        .units
        .as_ref()
        .unwrap()
        .drop_ins
        .iter()
        .find(|d| d.unit == "packagekit.service")
        .expect("the drop-in is collected");
    assert_eq!(drop_in.disposition, Disposition::included());
    assert_eq!(
        package(&packagekit, "PackageKit"),
        &excluded(DefaultReason::NotNeeded),
        "an incompatible unit does not make its owner a carried unit owner"
    );
}

/// § 6.5's first bullet, decision 57: the enabled inventory keeps an
/// incompatible unit's entry, so the host can cast its preset vote in a
/// fleet, and the unit still does not count as enabled when the scan
/// decides which packages to carry: the package-owner rule filters it.
#[test]
fn incompatible_unit_not_enabled_for_package_carry() {
    let packagekit = scan_finished(
        UnitHost::new()
            .base_package("glibc")
            .preset("disable *")
            .package("dnf-data")
            .package("PackageKit")
            .userinstalled(&["dnf-data"])
            .unit("packagekit.service", "enabled")
            .vendor_unit("packagekit.service", SERVICE, Some("PackageKit")),
    );
    assert!(
        packagekit
            .units
            .as_ref()
            .unwrap()
            .inventory
            .iter()
            .any(|e| e.unit.as_str() == "packagekit.service" && e.state == UnitState::Enabled),
        "the enabled inventory keeps the unit's entry"
    );
    assert_eq!(
        package(&packagekit, "PackageKit"),
        &excluded(DefaultReason::NotNeeded),
        "an enabled incompatible unit does not make its owner carried"
    );
}

/// § 10.4: the collector records a runtime updater's row as it records any
/// other; `decide_host` excludes it with the reason, unlocked.
#[test]
fn runtime_updater_excluded_by_decide_host_not_collector() {
    let host = || {
        UnitHost::new()
            .base_package("glibc")
            .package("dnf-automatic")
            .preset("disable *")
            .unit("dnf-automatic.timer", "enabled")
            .vendor_unit("dnf-automatic.timer", TIMER, Some("dnf-automatic"))
    };
    let collected = scan_unredacted(host());
    assert_eq!(
        state_row(&collected, "dnf-automatic.timer"),
        Some(&Disposition::included()),
        "the collector writes no default"
    );
    let finished = scan_finished(host());
    assert_eq!(
        state_row(&finished, "dnf-automatic.timer"),
        Some(&excluded(DefaultReason::RuntimeUpdater))
    );
}

/// A generated timer whose cron job the scan excludes is excluded with
/// the cron job named, at scan.
#[test]
fn generated_timer_of_excluded_cron_excluded_at_scan() {
    use inspectah_core::types::scheduled::{CronJob, GeneratedTimerUnit, ScheduledTaskSection};
    let mut snap = InspectionSnapshot {
        scheduled_tasks: Some(ScheduledTaskSection {
            cron_jobs: vec![
                CronJob {
                    path: "etc/cron.d/backup".into(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                },
                CronJob {
                    path: "etc/cron.d/report".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            generated_timer_units: vec![
                GeneratedTimerUnit {
                    name: "cron-backup".into(),
                    source_path: "etc/cron.d/backup".into(),
                    disposition: Disposition::Decided {
                        include: true,
                        reason: None,
                        edited: true,
                    },
                    ..Default::default()
                },
                GeneratedTimerUnit {
                    name: "cron-report".into(),
                    source_path: "etc/cron.d/report".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let exec = inspectah_collect::executor::mock::MockExecutor::new();
    inspectah_pipeline::orchestrate::finish_scan(&mut snap, &exec);
    let timers = &snap.scheduled_tasks.as_ref().unwrap().generated_timer_units;
    assert_eq!(
        timers[0].disposition,
        Disposition::Decided {
            include: false,
            reason: Some(DefaultReason::CronJobExcluded {
                cron_job: "etc/cron.d/backup".into()
            }),
            edited: true,
        },
        "excluded with the cron job named, `edited` kept"
    );
    assert_eq!(timers[1].disposition, Disposition::included());
}

/// `rpm.base_image_only` holds packages the host does not have: no
/// decision is offered on them.
#[test]
fn base_image_only_is_informational() {
    let snap = scan_finished(
        UnitHost::new()
            .base_package("glibc")
            .target_only_package("bootc"),
    );
    let only = &snap.rpm.as_ref().unwrap().base_image_only;
    assert!(only.iter().any(|p| p.name == "bootc"), "{only:?}");
    for pkg in only {
        assert_eq!(
            pkg.disposition,
            Disposition::informational(),
            "{}",
            pkg.name
        );
    }
}

/// A package installed from anaconda's media that no enabled repo serves
/// is repo-less, and an installer default too. The repo-less reason wins,
/// at `warn` (§ 4.5).
#[test]
fn repoless_installer_default_takes_unknown_provenance_at_warn() {
    let snap = scan_finished(
        UnitHost::new()
            .base_package("glibc")
            .enabled_repos(&["appstream", "baseos"])
            .package_from("lshw", "anaconda")
            // Answers the availability query, without `lshw`.
            .available("tmux", "baseos")
            .package_from("tmux", "anaconda"),
    );
    let lshw = package(&snap, "lshw");
    assert_eq!(lshw, &excluded(DefaultReason::UnknownProvenance));
    assert_eq!(lshw.level(false), OverrideLevel::Warn);
}

/// The four investigate causes, each excluded with its cause, on a
/// snapshot as the RPM collector records it.
#[test]
fn needs_review_causes() {
    use inspectah_core::types::rpm::{
        PackageEntry, PackageState, RpmSection, VersionChange, VersionChangeDirection,
    };
    let pkg = |name: &str, state: PackageState, repo: &str| PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        version: "1.0".into(),
        release: "1.el9".into(),
        state,
        source_repo: repo.into(),
        ..Default::default()
    };
    let rpm = |packages: Vec<PackageEntry>, version_changes: Vec<VersionChange>| RpmSection {
        packages_added: packages,
        version_changes,
        ..Default::default()
    };
    let baseline = inspectah_core::baseline::BaselineData {
        image_digest: "sha256:0".into(),
        packages: [(
            "glibc.x86_64".to_string(),
            inspectah_core::baseline::BaselinePackageEntry {
                name: "glibc".into(),
                epoch: None,
                version: "2.0".into(),
                release: "1.el9".into(),
                arch: "x86_64".into(),
            },
        )]
        .into_iter()
        .collect(),
        extracted_at: "2026-11-30T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };

    let mut with_baseline = InspectionSnapshot {
        rpm: Some(rpm(
            vec![
                pkg("local-tool", PackageState::LocalInstall, "appstream"),
                pkg("orphan-tool", PackageState::NoRepo, "appstream"),
                pkg("glibc", PackageState::Modified, "baseos"),
            ],
            vec![VersionChange {
                name: "glibc".into(),
                arch: "x86_64".into(),
                direction: VersionChangeDirection::Downgrade,
                ..Default::default()
            }],
        )),
        baseline: Some(baseline),
        ..Default::default()
    };
    inspectah_pipeline::defaults::decide_host(&mut with_baseline);
    for (name, cause) in [
        ("local-tool", NeedsReviewCause::LocalInstall),
        ("orphan-tool", NeedsReviewCause::NoRepoSource),
        ("glibc", NeedsReviewCause::VersionDowngrade),
    ] {
        assert_eq!(
            package(&with_baseline, name),
            &excluded(DefaultReason::NeedsReview { cause }),
            "{name}"
        );
    }

    let mut without_baseline = InspectionSnapshot {
        rpm: Some(rpm(
            vec![pkg("httpd", PackageState::Added, "appstream")],
            vec![],
        )),
        ..Default::default()
    };
    inspectah_pipeline::defaults::decide_host(&mut without_baseline);
    assert_eq!(
        package(&without_baseline, "httpd"),
        &excluded(DefaultReason::NeedsReview {
            cause: NeedsReviewCause::NoBaseline
        })
    );
}

/// A language environment below high confidence is excluded; one at high
/// confidence is included; any other non-RPM item is left as it is.
#[test]
fn low_confidence_language_env_excluded() {
    use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
    let item = |path: &str, method: &str, confidence: &str| NonRpmItem {
        path: path.into(),
        name: path.into(),
        method: method.into(),
        confidence: confidence.into(),
        ..Default::default()
    };
    let mut snap = InspectionSnapshot {
        non_rpm_software: Some(NonRpmSoftwareSection {
            items: vec![
                item("/opt/app/venv", "python venv", "high"),
                item("/opt/tool/venv", "python venv", "medium"),
                item("/opt/odd/venv", "python venv", ""),
                item("/usr/local/bin/x", "elf", "low"),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    inspectah_pipeline::defaults::decide_host(&mut snap);
    let got: Vec<&Disposition> = snap
        .non_rpm_software
        .as_ref()
        .unwrap()
        .items
        .iter()
        .map(|i| &i.disposition)
        .collect();
    assert_eq!(
        got,
        [
            &Disposition::included(),
            &excluded(DefaultReason::LowConfidence),
            &excluded(DefaultReason::LowConfidence),
            &Disposition::included(),
        ]
    );
}

/// A lock beats a `warn` reason, which beats table order, through the
/// scan: an anaconda platform package that is also repo-less stays
/// locked; a repo-less leaf that the investigate bucket also holds takes
/// `unknown_provenance`.
#[test]
fn one_reason_precedence() {
    let snap = scan_finished(
        UnitHost::new()
            .base_package("glibc")
            .enabled_repos(&["appstream", "baseos"])
            .package_from("grub2-tools", "anaconda")
            .available("tmux", "baseos")
            .package_from("tmux", "anaconda")
            .package_from("vendor-agent", "@commandline")
            .userinstalled(&["vendor-agent"]),
    );
    assert_eq!(
        package(&snap, "grub2-tools"),
        &Disposition::Locked {
            reason: LockReason::InstallerPlatform
        }
    );
    assert_eq!(
        package(&snap, "vendor-agent"),
        &excluded(DefaultReason::UnknownProvenance)
    );
}
