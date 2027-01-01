//! Integration tests for ConfigInspector.
//!
//! Runs the actual inspector on fixture data via MockExecutor
//! and verifies output is structurally correct.

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::rpm::modules::parse_rpm_va;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError, RpmState};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::ReportAdvisory;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::config::{ConfigCategory, ConfigFileKind, ConfigSection};
use inspectah_core::types::finding::{AdvisoryType, Disposition};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::RpmVaEntry;
use inspectah_core::types::system::SourceSystem;
use std::collections::HashSet;
use std::path::PathBuf;

// ── Fixtures ────────────────────────────────────────────────────────

const HTTPD_CONF: &str = include_str!("../../../testdata/fixtures/config/httpd-conf.txt");
const SSHD_CONFIG: &str = include_str!("../../../testdata/fixtures/config/sshd-config.txt");
const LOGROTATE_CUSTOM: &str =
    include_str!("../../../testdata/fixtures/config/logrotate-custom.conf");
const CRYPTO_POLICIES: &str = include_str!("../../../testdata/fixtures/config/crypto-policies.txt");

// ── Helpers ─────────────────────────────────────────────────────────

/// The `rpm -qa` query the config inspector lists `%ghost` files with:
/// package, `fflags`, shell-quoted path.
const GHOST_QUERY: &str =
    "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]";

/// `mock` answering [`GHOST_QUERY`] with `stdout`.
fn with_ghosts(mock: MockExecutor, stdout: &str) -> MockExecutor {
    mock.with_command(
        GHOST_QUERY,
        inspectah_core::traits::executor::ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        },
    )
}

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

/// Build RpmState with owned_paths and verification_results from fixtures.
fn mock_rpm_state() -> RpmState {
    let mut owned = HashSet::new();
    // RPM-owned paths from rpm-qa-file-ownership fixture
    for path in &[
        "/etc/ssh/sshd_config",
        "/etc/ssh/ssh_host_rsa_key",
        "/etc/pam.d/sshd",
        "/etc/httpd/conf/httpd.conf",
        "/etc/httpd/conf.d/autoindex.conf",
        "/etc/httpd/conf.d/welcome.conf",
        "/etc/httpd/conf.d/ssl.conf",
        "/etc/logrotate.d/httpd",
        "/etc/chrony.conf",
        "/etc/chrony.keys",
        "/etc/pam.d/system-auth",
        "/etc/pam.d/password-auth",
        "/etc/cron.d/0hourly",
        "/etc/crontab",
        "/etc/crypto-policies/config",
        "/etc/crypto-policies/back-ends",
        "/etc/passwd",
        "/etc/group",
        "/etc/shadow",
        "/etc/ssh/ssh_config",
        "/etc/ssh/moduli",
    ] {
        owned.insert(PathBuf::from(path));
    }

    // Verification results from rpm-va-output fixture
    let verification_results = vec![
        RpmVaEntry {
            path: "/etc/httpd/conf/httpd.conf".into(),
            flags: "S.5....T.".into(),
            package: Some("httpd".into()),
        },
        RpmVaEntry {
            path: "/etc/ssh/sshd_config".into(),
            flags: "..5....T.".into(),
            package: Some("openssh-server".into()),
        },
        RpmVaEntry {
            path: "/etc/pam.d/sshd".into(),
            flags: ".......T.".into(),
            package: Some("pam".into()),
        },
        RpmVaEntry {
            path: "/etc/logrotate.d/custom-app".into(),
            flags: "S.5....T.".into(),
            package: None,
        },
        RpmVaEntry {
            path: "/etc/chrony.conf".into(),
            flags: "..?......".into(),
            package: Some("chrony".into()),
        },
        RpmVaEntry {
            path: "/etc/sysconfig/network-scripts/ifcfg-eth0".into(),
            flags: "SM5....T.".into(),
            package: None,
        },
    ];

    RpmState {
        owned_paths: owned,
        verification_results: Some(verification_results),
        ..Default::default()
    }
}

fn full_mock() -> MockExecutor {
    with_ghosts(MockExecutor::new(), "")
        // /etc directory tree -- walk_etc_recursive uses read_dir recursively
        .with_dir(
            "/etc",
            vec![
                "ssh",
                "httpd",
                "pam.d",
                "chrony.conf",
                "crontab",
                "cron.d",
                "logrotate.d",
                "crypto-policies",
                "myapp",
                "custom-service.conf",
                "sysconfig",
            ],
        )
        .with_dir("/etc/ssh", vec!["sshd_config", "ssh_config", "moduli"])
        .with_dir("/etc/httpd", vec!["conf", "conf.d"])
        .with_dir("/etc/httpd/conf", vec!["httpd.conf"])
        .with_dir(
            "/etc/httpd/conf.d",
            vec!["autoindex.conf", "ssl.conf", "welcome.conf"],
        )
        .with_dir("/etc/pam.d", vec!["sshd", "system-auth", "password-auth"])
        .with_dir("/etc/cron.d", vec!["0hourly"])
        .with_dir("/etc/logrotate.d", vec!["httpd", "custom-app"])
        .with_dir("/etc/crypto-policies", vec!["config", "state"])
        .with_dir("/etc/crypto-policies/state", vec!["current"])
        .with_dir("/etc/myapp", vec!["app.conf", "database.yml"])
        .with_dir("/etc/sysconfig", vec!["network-scripts"])
        .with_dir("/etc/sysconfig/network-scripts", vec!["ifcfg-eth0"])
        // File contents for RPM-modified files
        .with_file("/etc/httpd/conf/httpd.conf", HTTPD_CONF)
        .with_file("/etc/ssh/sshd_config", SSHD_CONFIG)
        .with_file("/etc/pam.d/sshd", "auth required pam_sepermit.so\n")
        .with_file("/etc/logrotate.d/custom-app", LOGROTATE_CUSTOM)
        .with_file("/etc/chrony.conf", "server time.example.com iburst\n")
        .with_file(
            "/etc/sysconfig/network-scripts/ifcfg-eth0",
            "DEVICE=eth0\nBOOTPROTO=static\n",
        )
        // Unowned files (not in owned_paths)
        .with_file("/etc/myapp/app.conf", "port=8080\nlog_level=info\n")
        .with_file("/etc/myapp/database.yml", "host: db.example.com\n")
        .with_file("/etc/custom-service.conf", "listen=0.0.0.0:9090\n")
        // RPM-owned unmodified files (exist in owned_paths but not in rpm -Va)
        .with_file("/etc/ssh/ssh_config", "Host *\n")
        .with_file("/etc/ssh/moduli", "# moduli\n")
        .with_file("/etc/httpd/conf.d/autoindex.conf", "# autoindex\n")
        .with_file("/etc/httpd/conf.d/ssl.conf", "# ssl\n")
        .with_file("/etc/httpd/conf.d/welcome.conf", "# welcome\n")
        .with_file("/etc/logrotate.d/httpd", "# httpd logrotate\n")
        .with_file("/etc/pam.d/system-auth", "# system-auth\n")
        .with_file("/etc/pam.d/password-auth", "# password-auth\n")
        .with_file("/etc/cron.d/0hourly", "# 0hourly\n")
        .with_file("/etc/crontab", "# crontab\n")
        .with_file("/etc/crypto-policies/config", "DEFAULT\n")
        .with_file("/etc/crypto-policies/state/current", CRYPTO_POLICIES)
        // NetworkManager connections for DHCP exclusion path
        .with_dir("/etc/NetworkManager", vec!["system-connections"])
        .with_dir("/etc/NetworkManager/system-connections", vec![])
}

// ── Tests ───────────────────────────────────────────────────────────

/// Happy path: three-category classification works.
#[test]
fn test_config_inspector_happy_path() {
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

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("config inspector should succeed on full fixture set");

    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    assert!(
        !section.files.is_empty(),
        "inspector must produce config files"
    );

    // Check RPM-owned modified files exist
    let rpm_modified: Vec<_> = section
        .files
        .iter()
        .filter(|f| f.kind == ConfigFileKind::RpmOwnedModified)
        .collect();
    assert!(
        !rpm_modified.is_empty(),
        "should have RPM-owned modified files"
    );

    // httpd.conf should be RPM-owned modified
    let httpd = section
        .files
        .iter()
        .find(|f| f.path.contains("httpd.conf") && f.kind == ConfigFileKind::RpmOwnedModified);
    assert!(httpd.is_some(), "httpd.conf should be RPM-owned modified");
    let httpd = httpd.unwrap();
    assert_eq!(httpd.package.as_deref(), Some("httpd"));
    assert!(
        !httpd.content.is_empty(),
        "modified file should have content"
    );

    // Check unowned files exist
    let unowned: Vec<_> = section
        .files
        .iter()
        .filter(|f| f.kind == ConfigFileKind::Unowned)
        .collect();
    assert!(!unowned.is_empty(), "should have unowned files");

    // myapp/app.conf should be unowned
    let myapp = section
        .files
        .iter()
        .find(|f| f.path.contains("myapp/app.conf"));
    assert!(myapp.is_some(), "myapp/app.conf should be present");
    assert_eq!(
        myapp.unwrap().kind,
        ConfigFileKind::Unowned,
        "myapp/app.conf should be unowned"
    );

    // Files should be sorted by path
    let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "files should be sorted by path");
}

/// `file_contexts.local`/`file_contexts.subs` are derived SELinux
/// policy-store state, collected separately as typed `FcontextRule`s (task
/// 10, item 1.4). Even when `rpm -Va` reports one as RPM-owned-modified
/// (true on a host where policycoreutils owns and ships it), it must not
/// also enter `config.files` -- that would be the same fact represented
/// twice, once correctly typed and once as an opaque config blob.
#[test]
fn test_config_inspector_excludes_selinux_fcontext_store_file() {
    let exec = MockExecutor::new()
        // An empty but present /etc -- ConfigInspector early-exits on a
        // missing /etc, which would make this test pass vacuously
        // regardless of the fcontext-store skip under test.
        .with_dir("/etc", vec![])
        .with_file(
            "/etc/selinux/targeted/contexts/files/file_contexts.local",
            "/srv/www(/.*)?  system_u:object_r:httpd_sys_content_t:s0\n",
        )
        // Positive control (round 1 review, item 5): an ordinary modified
        // config with the same rpm -Va flags, so a future change that
        // empties the whole section fails on this assertion instead of
        // passing quietly on the absence check alone.
        .with_file("/etc/ssh/sshd_config", "Port 22\n");

    let rpm_state = RpmState {
        verification_results: Some(vec![
            RpmVaEntry {
                path: "/etc/selinux/targeted/contexts/files/file_contexts.local".into(),
                flags: "S.5....T.".into(),
                package: Some("policycoreutils".into()),
            },
            RpmVaEntry {
                path: "/etc/ssh/sshd_config".into(),
                flags: "S.5....T.".into(),
                package: Some("openssh-server".into()),
            },
        ]),
        ..Default::default()
    };

    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    assert!(
        !section
            .files
            .iter()
            .any(|f| f.path.contains("file_contexts.local")),
        "file_contexts.local is derived policy-store state, not config"
    );
    assert!(
        section.files.iter().any(|f| f.path.contains("sshd_config")),
        "an ordinary RPM-modified config must still be collected"
    );
}

/// A config file of an installed RPM whose content the operator changed is
/// included at collect, the same as the package that owns it. The scan
/// renders straight from collect dispositions, so this is what puts the
/// file in the scan's `config/` tree.
///
/// The verification results come from raw `rpm -Va` text through the
/// production parser, not from hand-built entries. Package attribution is
/// left out: the pipeline adds it later from file ownership, and the
/// disposition does not depend on it.
#[test]
fn a_content_changed_rpm_config_is_included_at_collect() {
    const RPM_VA: &str = "S.5....T.  c /etc/ssh/sshd_config\n\
                          ..5....T.  c /etc/httpd/conf/httpd.conf\n";
    let exec = MockExecutor::new()
        .with_dir("/etc", vec![])
        .with_file("/etc/ssh/sshd_config", "Port 2222\n")
        .with_file("/etc/httpd/conf/httpd.conf", HTTPD_CONF);
    let rpm_state = RpmState {
        verification_results: Some(parse_rpm_va(RPM_VA, &[])),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::Config(section) = &output.section else {
        panic!("expected SectionData::Config, got {:?}", output.section);
    };

    for path in ["/etc/httpd/conf/httpd.conf", "/etc/ssh/sshd_config"] {
        let entry = section
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is collected: {:?}", section.files));
        assert_eq!(entry.kind, ConfigFileKind::RpmOwnedModified, "{path}");
        assert_eq!(
            entry.disposition,
            Disposition::included(),
            "{path}: a user-modified RPM config is included by default"
        );
    }
}

/// `/etc/fstab` and `/etc/crypttab` are storage's, never configuration
/// rows, on either branch: on the RPM branch as the `%ghost` files RHEL
/// 9.8 and 10.2 ship them as, edited, as RPM configs `rpm -Va` reports
/// content-changed, and as files no package owns, which the unowned walk
/// finds; on the ostree branch as an `/etc` file that
/// differs from its `/usr/etc` copy and as an `/etc`-only file. A control
/// file beside them is collected each time.
#[test]
fn fstab_and_crypttab_are_never_config_rows() {
    const STORAGE: [&str; 2] = ["/etc/fstab", "/etc/crypttab"];
    const CONTROL: &str = "/etc/app.conf";
    const FSTAB: &str = "UUID=1 / xfs defaults 0 0\n";
    const CRYPTTAB: &str = "luks-1 UUID=2 none\n";
    let ghosts = "setup cmng '/etc/fstab'\nsystemd-udev cng '/etc/crypttab'\n";

    let rpm_exec = with_ghosts(MockExecutor::new(), ghosts)
        .with_dir("/etc", vec!["fstab", "crypttab", "app.conf"])
        .with_file("/etc/fstab", FSTAB)
        .with_file("/etc/crypttab", CRYPTTAB)
        .with_file(CONTROL, "k=v\n");
    let rpm_state = RpmState {
        verification_results: Some(Vec::new()),
        owned_paths: STORAGE.iter().map(PathBuf::from).collect(),
        ..Default::default()
    };
    // The ostree branch: fstab differs from its `/usr/etc` copy, and
    // crypttab is only in `/etc`.
    let ostree_exec = MockExecutor::new()
        .with_dir("/etc", vec!["fstab", "crypttab", "app.conf"])
        .with_file("/etc/fstab", FSTAB)
        .with_file("/etc/crypttab", CRYPTTAB)
        .with_file(CONTROL, "k=v\n")
        .with_dir("/usr/etc", vec!["fstab"])
        .with_file("/usr/etc/fstab", "# empty\n");
    let ostree_source = SourceSystem::Bootc {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        },
        booted_image: "quay.io/example/os:latest".into(),
        staged_image: None,
    };

    for (branch, exec, source, state) in [
        ("rpm", &rpm_exec, pkg_source(), rpm_state),
        (
            "rpm, verified",
            &rpm_exec,
            pkg_source(),
            RpmState {
                verification_results: Some(parse_rpm_va(
                    "S.5....T.  c /etc/fstab\nS.5....T.  c /etc/crypttab\n",
                    &[],
                )),
                owned_paths: STORAGE.iter().map(PathBuf::from).collect(),
                ..Default::default()
            },
        ),
        ("rpm, unowned", &rpm_exec, pkg_source(), RpmState::default()),
        ("ostree", &ostree_exec, ostree_source, RpmState::default()),
    ] {
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .expect("the inspector succeeds");
        let SectionData::Config(section) = &output.section else {
            panic!("{branch}: expected a config section");
        };
        let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&CONTROL), "{branch}: the control: {paths:?}");
        for path in STORAGE {
            assert!(!paths.contains(&path), "{branch}: {path} is a config row");
            assert!(
                section.withheld.iter().all(|w| w.path != path),
                "{branch}: {path} is withheld"
            );
        }
    }
}

/// `/etc/selinux/config` is the SELinux section's, never a configuration
/// row: the image's mode comes from the mode lines alone, and the host's
/// policy type from a FIXME (SELinux mode and policy spec decisions 15
/// and 24). Checked as an edited RPM config `rpm -Va` reports, as a file
/// no package owns, which the unowned walk finds, and on the ostree branch
/// as an `/etc` file that differs from its `/usr/etc` copy. A control file
/// beside it is collected each time.
#[test]
fn selinux_config_is_never_a_config_row() {
    const SELINUX_CONFIG: &str = "/etc/selinux/config";
    const CONTROL: &str = "/etc/app.conf";
    const HOST_CONFIG: &str = "SELINUX=disabled\nSELINUXTYPE=mls\n";

    let host = |exec: MockExecutor| {
        exec.with_dir("/etc", vec!["selinux", "app.conf"])
            .with_dir("/etc/selinux", vec!["config"])
            .with_file(SELINUX_CONFIG, HOST_CONFIG)
            .with_file(CONTROL, "k=v\n")
    };
    let rpm_exec = host(with_ghosts(MockExecutor::new(), ""));
    let ostree_exec = host(MockExecutor::new())
        .with_dir("/usr/etc", vec!["selinux"])
        .with_dir("/usr/etc/selinux", vec!["config"])
        .with_file(
            "/usr/etc/selinux/config",
            "SELINUX=enforcing\nSELINUXTYPE=targeted\n",
        );
    let ostree_source = SourceSystem::Bootc {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        },
        booted_image: "quay.io/example/os:latest".into(),
        staged_image: None,
    };

    for (branch, exec, source, state) in [
        (
            "rpm, verified",
            &rpm_exec,
            pkg_source(),
            RpmState {
                verification_results: Some(parse_rpm_va(
                    &format!("S.5....T.  c {SELINUX_CONFIG}\n"),
                    &[],
                )),
                owned_paths: [PathBuf::from(SELINUX_CONFIG)].into_iter().collect(),
                ..Default::default()
            },
        ),
        ("rpm, unowned", &rpm_exec, pkg_source(), RpmState::default()),
        ("ostree", &ostree_exec, ostree_source, RpmState::default()),
    ] {
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .expect("the inspector succeeds");
        let SectionData::Config(section) = &output.section else {
            panic!("{branch}: expected a config section");
        };
        let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&CONTROL), "{branch}: the control: {paths:?}");
        assert!(
            !paths.contains(&SELINUX_CONFIG),
            "{branch}: {SELINUX_CONFIG} is a config row"
        );
        assert!(
            section.withheld.iter().all(|w| w.path != SELINUX_CONFIG),
            "{branch}: {SELINUX_CONFIG} is withheld"
        );
    }
}

/// The account databases are the users and groups section's and
/// `/etc/locale.conf` is the kernel and boot section's, never a
/// configuration row, whatever the file's rpm state: copied into the image
/// they would replace the base's accounts or disagree with what the owning
/// section records. Each is checked as an edited RPM config `rpm -Va`
/// reports, as a file no package owns, which the unowned walk finds, and
/// on the ostree branch as an `/etc` file that differs from its `/usr/etc`
/// copy. A control file beside it is collected each time.
#[test]
fn account_and_locale_files_are_never_config_rows() {
    const CONTROL: &str = "/etc/app.conf";
    let claimed: [(&str, &str); 7] = [
        ("/etc/passwd", "admin:x:1000:1000::/home/admin:/bin/bash\n"),
        ("/etc/shadow", "admin:!!:19000:0:99999:7:::\n"),
        ("/etc/group", "admin:x:1000:\n"),
        ("/etc/gshadow", "admin:!::\n"),
        ("/etc/subuid", "admin:100000:65536\n"),
        ("/etc/subgid", "admin:100000:65536\n"),
        ("/etc/locale.conf", "LANG=en_GB.UTF-8\n"),
    ];
    let ostree_source = SourceSystem::Bootc {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        },
        booted_image: "quay.io/example/os:latest".into(),
        staged_image: None,
    };

    for (path, content) in claimed {
        let name = path.strip_prefix("/etc/").expect("under /etc");
        let host = |exec: MockExecutor| {
            exec.with_dir("/etc", vec![name, "app.conf"])
                .with_file(path, content)
                .with_file(CONTROL, "k=v\n")
        };
        let rpm_exec = host(with_ghosts(MockExecutor::new(), ""));
        let ostree_exec = host(MockExecutor::new())
            .with_dir("/usr/etc", vec![name])
            .with_file(&format!("/usr{path}"), "");

        for (branch, exec, source, state) in [
            (
                "rpm, verified",
                &rpm_exec,
                pkg_source(),
                RpmState {
                    verification_results: Some(parse_rpm_va(
                        &format!("S.5....T.  c {path}\n"),
                        &[],
                    )),
                    owned_paths: [PathBuf::from(path)].into_iter().collect(),
                    ..Default::default()
                },
            ),
            ("rpm, unowned", &rpm_exec, pkg_source(), RpmState::default()),
            (
                "ostree",
                &ostree_exec,
                ostree_source.clone(),
                RpmState::default(),
            ),
        ] {
            let ctx = InspectionContext {
                source_system: &source,
                executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
                rpm_state: Some(&state),
                baseline_data: &inspectah_core::test_support::test_base(),
                accounts: &inspectah_core::accounts::HostAccounts::empty(),
                ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            };
            let output = ConfigInspector::new()
                .inspect(&ctx, &NullProgress)
                .expect("the inspector succeeds");
            let SectionData::Config(section) = &output.section else {
                panic!("{path}, {branch}: expected a config section");
            };
            let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
            assert!(
                paths.contains(&CONTROL),
                "{path}, {branch}: the control: {paths:?}"
            );
            assert!(
                !paths.contains(&path),
                "{path}, {branch}: {path} is a config row"
            );
            assert!(
                section.withheld.iter().all(|w| w.path != path),
                "{path}, {branch}: {path} is withheld"
            );
        }
    }
}

/// The SELinux policy store under `/etc/selinux/<type>/` is never a
/// configuration row. After any `bootc switch` or upgrade, ostree's
/// deploy-time `semodule -N --refresh` leaves `active/commit_num`, and
/// after a module-changing image `active/policy.kern` and
/// `policy/policy.<N>`, differing from `/usr/etc`, and the two
/// `semanage.*.LOCK` files present only in `/etc` (measured on RHEL 9.8
/// and 10.2). Copied into the image, a compiled policy or the store
/// counter would override the image's own policy until the next refresh;
/// the SELinux section carries the store's local content as policy lines.
/// Checked on the ostree branch, and on both package-mode branches with
/// the same files. `/etc/selinux/semanage.conf` beside it stays ordinary
/// configuration, as does a control file.
#[test]
fn selinux_policy_store_is_never_a_config_row() {
    const CONTROL: &str = "/etc/app.conf";
    const SEMANAGE_CONF: &str = "/etc/selinux/semanage.conf";
    const STORE_MODIFIED: [&str; 3] = [
        "/etc/selinux/targeted/active/commit_num",
        "/etc/selinux/targeted/active/policy.kern",
        "/etc/selinux/targeted/policy/policy.33",
    ];
    const STORE_ETC_ONLY: [&str; 3] = [
        "/etc/selinux/targeted/semanage.read.LOCK",
        "/etc/selinux/targeted/semanage.trans.LOCK",
        "/etc/selinux/targeted/tmp/modules/400/h2a/cil",
    ];

    let host = |exec: MockExecutor| {
        exec.with_dir("/etc", vec!["selinux", "app.conf"])
            .with_dir("/etc/selinux", vec!["targeted", "semanage.conf"])
            .with_dir(
                "/etc/selinux/targeted",
                vec![
                    "active",
                    "policy",
                    "tmp",
                    "semanage.read.LOCK",
                    "semanage.trans.LOCK",
                ],
            )
            .with_dir(
                "/etc/selinux/targeted/active",
                vec!["commit_num", "policy.kern"],
            )
            .with_dir("/etc/selinux/targeted/policy", vec!["policy.33"])
            .with_dir("/etc/selinux/targeted/tmp", vec!["modules"])
            .with_dir("/etc/selinux/targeted/tmp/modules", vec!["400"])
            .with_dir("/etc/selinux/targeted/tmp/modules/400", vec!["h2a"])
            .with_dir("/etc/selinux/targeted/tmp/modules/400/h2a", vec!["cil"])
            .with_file(STORE_MODIFIED[0], "7")
            .with_file(STORE_MODIFIED[1], "host policy bytes")
            .with_file(STORE_MODIFIED[2], "host policy bytes")
            .with_file(STORE_ETC_ONLY[0], "")
            .with_file(STORE_ETC_ONLY[1], "")
            .with_file(STORE_ETC_ONLY[2], "(type h2a_t)\n")
            .with_file(SEMANAGE_CONF, "store-root=/etc/selinux\nexpand-check=1\n")
            .with_file(CONTROL, "k=v\n")
    };
    let rpm_exec = host(with_ghosts(MockExecutor::new(), ""));
    let ostree_exec = host(MockExecutor::new())
        .with_dir("/usr/etc", vec!["selinux"])
        .with_dir("/usr/etc/selinux", vec!["targeted", "semanage.conf"])
        .with_dir("/usr/etc/selinux/targeted", vec!["active", "policy"])
        .with_dir(
            "/usr/etc/selinux/targeted/active",
            vec!["commit_num", "policy.kern"],
        )
        .with_dir("/usr/etc/selinux/targeted/policy", vec!["policy.33"])
        .with_file("/usr/etc/selinux/targeted/active/commit_num", "3")
        .with_file(
            "/usr/etc/selinux/targeted/active/policy.kern",
            "image policy bytes",
        )
        .with_file(
            "/usr/etc/selinux/targeted/policy/policy.33",
            "image policy bytes",
        )
        .with_file(
            "/usr/etc/selinux/semanage.conf",
            "store-root=/etc/selinux\n",
        );
    let ostree_source = SourceSystem::Bootc {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.8".into(),
            id: "rhel".into(),
            ..Default::default()
        },
        booted_image: "quay.io/example/os:latest".into(),
        staged_image: None,
    };
    let verified: String = STORE_MODIFIED
        .iter()
        .map(|p| format!("S.5....T.    {p}\n"))
        .collect();

    for (branch, exec, source, state) in [
        (
            "rpm, verified",
            &rpm_exec,
            pkg_source(),
            RpmState {
                verification_results: Some(parse_rpm_va(&verified, &[])),
                owned_paths: STORE_MODIFIED.iter().map(PathBuf::from).collect(),
                ..Default::default()
            },
        ),
        ("rpm, unowned", &rpm_exec, pkg_source(), RpmState::default()),
        ("ostree", &ostree_exec, ostree_source, RpmState::default()),
    ] {
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .expect("the inspector succeeds");
        let SectionData::Config(section) = &output.section else {
            panic!("{branch}: expected a config section");
        };
        let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&CONTROL), "{branch}: the control: {paths:?}");
        assert!(
            paths.contains(&SEMANAGE_CONF),
            "{branch}: {SEMANAGE_CONF} is ordinary config: {paths:?}"
        );
        let admitted: Vec<&str> = STORE_MODIFIED
            .iter()
            .chain(&STORE_ETC_ONLY)
            .copied()
            .filter(|p| paths.contains(p) || section.withheld.iter().any(|w| w.path == *p))
            .collect();
        assert!(
            admitted.is_empty(),
            "{branch}: policy store files admitted: {admitted:?}"
        );
    }
}

/// An edited `/etc/anacrontab` with a job of its own is an ordinary
/// modified config, included by default: the image's anacron reads it as
/// the host's did, so the edit is carried, not held back as an advisory
/// with no control. Built from raw `rpm -Va` text through the production
/// parser, on a source whose OS version runs the modernization catalog.
#[test]
fn an_edited_anacrontab_is_carried() {
    const RPM_VA: &str = "S.5....T.  c /etc/anacrontab\n";
    const ANACRONTAB: &str = "SHELL=/bin/sh\n\
                              1\t5\tcron.daily\tnice run-parts /etc/cron.daily\n\
                              1\t10\tcustom-backup\t/usr/local/bin/backup.sh\n";
    let exec = MockExecutor::new()
        .with_dir("/etc", vec![])
        .with_file("/etc/anacrontab", ANACRONTAB);
    let rpm_state = RpmState {
        verification_results: Some(parse_rpm_va(RPM_VA, &[])),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::Config(section) = &output.section else {
        panic!("expected SectionData::Config, got {:?}", output.section);
    };
    let entry = section
        .files
        .iter()
        .find(|f| f.path == "/etc/anacrontab")
        .unwrap_or_else(|| panic!("/etc/anacrontab is collected: {:?}", section.files));
    assert_eq!(entry.kind, ConfigFileKind::RpmOwnedModified);
    assert_eq!(entry.disposition, Disposition::included());
    assert_eq!(entry.content, ANACRONTAB);
}

/// The copies rpm leaves beside a config it did not overwrite
/// (`.rpmsave`, `.rpmnew`, `.rpmorig`) are not collected by the unowned
/// walk: they are leftovers, not configuration. Control: an unowned file
/// in the same directory is collected.
#[test]
fn rpm_backup_copies_are_not_unowned_config() {
    let exec = with_ghosts(MockExecutor::new(), "")
        .with_dir("/etc", vec!["cups"])
        .with_dir(
            "/etc/cups",
            vec![
                "cupsd.conf.rpmsave",
                "client.conf.rpmnew",
                "cups-browsed.conf.rpmorig",
                "local.conf",
            ],
        )
        .with_file("/etc/cups/cupsd.conf.rpmsave", "Listen localhost:631\n")
        .with_file(
            "/etc/cups/client.conf.rpmnew",
            "ServerName /run/cups/cups.sock\n",
        )
        .with_file(
            "/etc/cups/cups-browsed.conf.rpmorig",
            "BrowseRemoteProtocols\n",
        )
        .with_file("/etc/cups/local.conf", "Browsing Off\n");
    let rpm_state = RpmState {
        verification_results: Some(Vec::new()),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::Config(section) = &output.section else {
        panic!("expected SectionData::Config, got {:?}", output.section);
    };
    let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["/etc/cups/local.conf"]);
}

/// One byte over the inspector's 256 KiB content cap.
const OVERSIZED_LEN: usize = 256 * 1024 + 1;

/// A config whose content the collector could not capture is an advisory,
/// never an included entry with empty content: the export would copy that
/// empty string over the package's file. A file that really is empty is
/// captured content and stays included.
///
/// Covers both config kinds that read content: RPM-owned files from raw
/// `rpm -Va` text through the production parser, and unowned files from
/// the `/etc` walk.
#[test]
fn a_config_whose_content_was_not_captured_is_an_advisory() {
    const RPM_VA: &str = "S.5....T.  c /etc/httpd/conf.d/ssl.conf\n\
                          S.5....T.  c /etc/httpd/conf.d/welcome.conf\n\
                          S.5....T.  c /etc/httpd/conf.d/autoindex.conf\n";
    let oversized = "#".repeat(OVERSIZED_LEN);
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["vendor"])
        .with_dir("/etc/vendor", vec!["big.conf", "agent.db", "empty.conf"])
        // RPM-owned, content-modified
        .with_file("/etc/httpd/conf.d/ssl.conf", &oversized)
        .with_file("/etc/httpd/conf.d/welcome.conf", "unreadable\n")
        .with_file_error(
            "/etc/httpd/conf.d/welcome.conf",
            std::io::ErrorKind::PermissionDenied,
        )
        .with_file("/etc/httpd/conf.d/autoindex.conf", "")
        // Unowned
        .with_file("/etc/vendor/big.conf", &oversized)
        .with_file("/etc/vendor/agent.db", "")
        .with_file_error("/etc/vendor/agent.db", std::io::ErrorKind::InvalidData)
        .with_file("/etc/vendor/empty.conf", "");
    let rpm_state = RpmState {
        verification_results: Some(parse_rpm_va(RPM_VA, &[])),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let section = match ConfigInspector::new().inspect(&ctx, &NullProgress) {
        Err(InspectorError::Degraded { partial, reason }) => {
            for path in ["/etc/httpd/conf.d/ssl.conf", "/etc/vendor/big.conf"] {
                assert!(reason.contains(path), "{path} is named in: {reason}");
            }
            match partial.section {
                SectionData::Config(s) => s,
                other => panic!("expected SectionData::Config, got {other:?}"),
            }
        }
        other => panic!("an oversized config degrades the inspector, got {other:?}"),
    };
    let entry = |path: &str| {
        section
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is collected: {:?}", section.files))
    };

    for (path, kind, cause) in [
        (
            "/etc/httpd/conf.d/ssl.conf",
            ConfigFileKind::RpmOwnedModified,
            "too large",
        ),
        (
            "/etc/httpd/conf.d/welcome.conf",
            ConfigFileKind::RpmOwnedModified,
            "permission denied",
        ),
        ("/etc/vendor/big.conf", ConfigFileKind::Unowned, "too large"),
        (
            "/etc/vendor/agent.db",
            ConfigFileKind::Unowned,
            "could not be read",
        ),
    ] {
        let e = entry(path);
        assert_eq!(e.kind, kind, "{path}");
        match &e.disposition {
            Disposition::Informational {
                advisory:
                    Some(ReportAdvisory {
                        advisory_type: AdvisoryType::ContentNotCaptured,
                        rationale,
                    }),
            } => assert!(
                rationale.contains(cause),
                "{path}: the rationale says why: {rationale}"
            ),
            other => panic!("{path}: an uncaptured config is an advisory, got {other:?}"),
        }
        assert!(
            !e.disposition.is_included(),
            "{path} must never be materialized"
        );
    }

    for path in ["/etc/httpd/conf.d/autoindex.conf", "/etc/vendor/empty.conf"] {
        let e = entry(path);
        assert_eq!(e.content, "", "{path}");
        assert_eq!(
            e.disposition,
            Disposition::included(),
            "{path}: a file that is really empty was captured and stays included"
        );
    }
}

/// A modernization pattern that matches a file whose content was not
/// captured adds its advice without replacing the capture failure. The
/// entry stays a `ContentNotCaptured` advisory, so it is never staged and
/// the fleet merge still treats it as no content, and its rationale gives
/// both reasons. A read error other than permission denied does not mark
/// the section degraded, so for this file the advisory is the only record
/// of the failure.
///
/// A captured file under the same pattern takes the modernization
/// advisory, as before.
#[test]
fn a_modernization_match_keeps_the_capture_failure() {
    const UNREADABLE: &str = "/etc/xinetd.d/tftp";
    const READABLE: &str = "/etc/xinetd.d/rsync";
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["xinetd.d"])
        .with_dir("/etc/xinetd.d", vec!["tftp", "rsync"])
        .with_file(UNREADABLE, "")
        .with_file_error(UNREADABLE, std::io::ErrorKind::InvalidData)
        .with_file(READABLE, "service rsync\n{\n}\n");
    let rpm_state = RpmState::default();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("a non-permission read error does not degrade the section");
    let section = match output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {other:?}"),
    };
    let entry = |path: &str| {
        section
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} is collected: {:?}", section.files))
    };

    let unreadable = entry(UNREADABLE);
    match &unreadable.disposition {
        Disposition::Informational {
            advisory:
                Some(ReportAdvisory {
                    advisory_type: AdvisoryType::ContentNotCaptured,
                    rationale,
                }),
        } => {
            assert!(
                rationale.contains("could not be read"),
                "the capture failure survives: {rationale}"
            );
            assert!(
                rationale.contains("xinetd is deprecated"),
                "the modernization advice is added: {rationale}"
            );
        }
        other => panic!("{UNREADABLE}: still a capture failure, got {other:?}"),
    }
    assert!(!unreadable.disposition.is_included());
    assert!(!unreadable.content_captured());

    match &entry(READABLE).disposition {
        Disposition::Informational {
            advisory:
                Some(ReportAdvisory {
                    advisory_type: AdvisoryType::Modernization,
                    rationale,
                }),
        } => assert!(rationale.contains("xinetd is deprecated"), "{rationale}"),
        other => panic!("{READABLE}: a modernization advisory, got {other:?}"),
    }
}

/// No /etc directory -- produces empty section.
#[test]
fn test_config_inspector_no_etc() {
    let exec = MockExecutor::new();
    // No /etc registered at all -- read_dir returns NotFound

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

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed with no /etc");

    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    assert!(section.files.is_empty(), "no /etc means no config files");
}

/// PermissionDenied during /etc walk produces Degraded output.
#[test]
fn test_config_inspector_degraded_permissions() {
    let exec = MockExecutor::new()
        // /etc exists but walk gets permission denied
        .with_dir("/etc", vec!["ssh"])
        .with_dir_error("/etc/ssh", std::io::ErrorKind::PermissionDenied);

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

    let result = ConfigInspector::new().inspect(&ctx, &NullProgress);

    match result {
        Ok(_) => {
            // Inspector may still succeed with partial data
        }
        Err(InspectorError::Degraded { partial, reason }) => {
            assert!(
                reason.contains("permission denied") || reason.contains("degraded"),
                "degraded reason should mention permission: {reason}"
            );
            match &partial.section {
                SectionData::Config(_) => {}
                other => panic!("expected SectionData::Config in partial, got {:?}", other),
            }
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

/// Output serializes and deserializes cleanly.
#[test]
fn test_config_inspector_json_roundtrip() {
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

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    let json = serde_json::to_string_pretty(section).expect("section must serialize to JSON");
    let roundtrip: ConfigSection = serde_json::from_str(&json).expect("JSON must deserialize back");
    let roundtrip_json =
        serde_json::to_string_pretty(&roundtrip).expect("roundtrip must serialize");

    assert_eq!(
        json, roundtrip_json,
        "inspector output must round-trip faithfully through ConfigSection"
    );
}

/// § 3.6 and § 8.11: the config walker owns `/etc/pam.d/`,
/// `/etc/audit/rules.d/` and the custom tuned profiles. Each file arrives
/// as an ordinary `ConfigFileEntry` carrying the category that names it,
/// which is what gives it a disposition.
///
/// The three tuned runtime-state files stay excluded (`walk.rs`'s
/// `UNOWNED_EXCLUDE_EXACT`) because `tuned_disposition` renders them;
/// `active_profile` is in the fixture so that a change deleting that
/// exclusion along with the profile glob fails here.
///
/// `/etc/audit/rules.d/audit.rules` is RPM-owned and unmodified, which is
/// the filter item 1.2 needs and the reason no `SnippetOrigin` exists. It
/// is in the fixture because the walker's uniform treatment of these three
/// trees is new: a tree-specific exclusion re-added inside the ownership
/// check would otherwise pass unnoticed.
#[test]
fn pam_audit_and_tuned_are_config_entries() {
    let exec = with_ghosts(MockExecutor::new(), "")
        .with_dir("/etc", vec!["pam.d", "audit", "tuned"])
        .with_dir("/etc/pam.d", vec!["custom-sshd", "su-l"])
        .with_dir("/etc/audit", vec!["rules.d"])
        .with_dir("/etc/audit/rules.d", vec!["audit.rules", "driftify.rules"])
        .with_dir("/etc/tuned", vec!["myapp", "active_profile"])
        .with_dir("/etc/tuned/myapp", vec!["tuned.conf"])
        .with_file("/etc/pam.d/custom-sshd", "auth required pam_faillock.so\n")
        .with_file("/etc/pam.d/su-l", "auth include su\n")
        .with_file("/etc/audit/rules.d/audit.rules", "-D\n-b 8192\n")
        .with_file(
            "/etc/audit/rules.d/driftify.rules",
            "-w /etc/shadow -p wa -k shadow_changes\n",
        )
        .with_file("/etc/tuned/myapp/tuned.conf", "[main]\nsummary=myapp\n")
        .with_file("/etc/tuned/active_profile", "myapp\n");

    let rpm_state = RpmState {
        owned_paths: HashSet::from([PathBuf::from("/etc/audit/rules.d/audit.rules")]),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    let category_of = |path: &str| {
        section
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| {
                panic!(
                    "{path} must be a config entry; got {:?}",
                    section.files.iter().map(|f| &f.path).collect::<Vec<_>>()
                )
            })
            .category
            .clone()
    };

    assert_eq!(
        category_of("/etc/pam.d/custom-sshd"),
        ConfigCategory::Pam,
        "a custom PAM config is categorized Pam"
    );
    assert_eq!(
        category_of("/etc/audit/rules.d/driftify.rules"),
        ConfigCategory::Audit,
        "a custom audit rule file is categorized Audit"
    );
    assert_eq!(
        category_of("/etc/tuned/myapp/tuned.conf"),
        ConfigCategory::Tuned,
        "a custom tuned profile is categorized Tuned"
    );

    assert!(
        !section
            .files
            .iter()
            .any(|f| f.path == "/etc/tuned/active_profile"),
        "tuned runtime state stays excluded: tuned_disposition renders it"
    );
    assert!(
        !section.files.iter().any(|f| f.path == "/etc/pam.d/su-l"),
        "the eight base PAM configs stay excluded by exact match"
    );
    assert!(
        !section
            .files
            .iter()
            .any(|f| f.path == "/etc/audit/rules.d/audit.rules"),
        "an RPM-owned unmodified audit rule stays out: the walker's \
         ownership check is the filter, not a per-tree exclusion"
    );
}

/// § 3.6's authselect rule. `rpm -Va` reports `....L....` on the five
/// `/etc/pam.d/` files authselect owns: RPM-owned symlinks whose target
/// changed. The customization is the authselect profile, which the
/// `%ghost` branch collects and the export carries as an `authselect
/// select` line, so the symlink must produce no entry of its own.
///
/// The custom file in the same fixture is the sibling control: it differs
/// unaided, so an empty section cannot pass this test.
#[test]
fn an_authselect_symlink_is_not_a_local_pam_file() {
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["pam.d", "authselect"])
        .with_dir("/etc/pam.d", vec!["system-auth", "custom-sshd"])
        .with_dir("/etc/authselect", vec!["system-auth"])
        .with_link("/etc/pam.d/system-auth", "/etc/authselect/system-auth")
        .with_file("/etc/pam.d/system-auth", "# authselect-generated\n")
        .with_file("/etc/authselect/system-auth", "# authselect-generated\n")
        .with_file("/etc/pam.d/custom-sshd", "auth required pam_faillock.so\n");

    let rpm_state = RpmState {
        verification_results: Some(vec![RpmVaEntry {
            path: "/etc/pam.d/system-auth".into(),
            flags: "....L....".into(),
            package: Some("authselect-libs".into()),
        }]),
        ..Default::default()
    };

    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    assert!(
        !section
            .files
            .iter()
            .any(|f| f.path == "/etc/pam.d/system-auth"),
        "an authselect symlink is not a local PAM file; got {:?}",
        section.files.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
    assert!(
        section
            .files
            .iter()
            .any(|f| f.path == "/etc/pam.d/custom-sshd"),
        "the sibling custom PAM file must still be collected"
    );
    assert!(
        section
            .files
            .iter()
            .any(|f| f.path == "/etc/authselect/system-auth"),
        "the customization itself is collected from /etc/authselect/"
    );
}

/// The kernel/boot config directories are the walker's, same as every
/// other `/etc` tree: it reads them, categorizes them, and gives each
/// file one decision. The kernel/boot inspector collected them into
/// `KernelBootSection` lists before, which is how the same file came to
/// hold two rows and one decision.
///
/// `50-nouveau-blacklist.conf` is in the fixture because
/// `UNOWNED_EXCLUDE_GLOBS` used to carry `/etc/modprobe.d/*-blacklist.conf`
/// "for the distro files". The glob is only ever reached in the unowned
/// branch, after both ownership checks, so a distro file never saw it and
/// the only files it could drop were admin-authored. It is gone; this
/// case is the guard against it coming back.
#[test]
fn kernel_module_and_initramfs_directories_are_config_entries() {
    let exec = MockExecutor::new()
        .with_dir(
            "/etc",
            vec!["modprobe.d", "modules-load.d", "dracut.conf.d"],
        )
        .with_dir(
            "/etc/modprobe.d",
            vec!["myapp.conf", "50-nouveau-blacklist.conf"],
        )
        .with_dir("/etc/modules-load.d", vec!["br_netfilter.conf"])
        .with_dir("/etc/dracut.conf.d", vec!["50-custom.conf"])
        .with_file("/etc/modprobe.d/myapp.conf", "options myapp debug=1\n")
        .with_file(
            "/etc/modprobe.d/50-nouveau-blacklist.conf",
            "blacklist nouveau\n",
        )
        .with_file("/etc/modules-load.d/br_netfilter.conf", "br_netfilter\n")
        .with_file(
            "/etc/dracut.conf.d/50-custom.conf",
            "add_dracutmodules+=\" lvm \"\n",
        );

    let source = pkg_source();
    let rpm_state = RpmState::default();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };

    let category_of = |path: &str| {
        section
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| {
                panic!(
                    "{path} must be a config entry; got {:?}",
                    section.files.iter().map(|f| &f.path).collect::<Vec<_>>()
                )
            })
            .category
            .clone()
    };

    assert_eq!(
        category_of("/etc/modprobe.d/myapp.conf"),
        ConfigCategory::KernelModule
    );
    assert_eq!(
        category_of("/etc/modules-load.d/br_netfilter.conf"),
        ConfigCategory::KernelModule
    );
    assert_eq!(
        category_of("/etc/dracut.conf.d/50-custom.conf"),
        ConfigCategory::Initramfs
    );
    assert_eq!(
        category_of("/etc/modprobe.d/50-nouveau-blacklist.conf"),
        ConfigCategory::KernelModule,
        "an unowned blacklist file is the admin's own: no package owns it, \
         so nothing else will put it in the image"
    );
}

/// A `key=` setting in kernel module or initramfs config is a redaction
/// hint, which the generic pattern's deliberate blindness to bare `key=`
/// would otherwise leave with no signal: `rd.luks.key=` in dracut config
/// is flagged as it is on the kernel command line. The same line in any
/// other config file, and a commented one, are not.
#[test]
fn kernel_config_key_settings_raise_a_redaction_hint() {
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["dracut.conf.d", "modprobe.d", "myapp"])
        .with_dir("/etc/dracut.conf.d", vec!["90-luks.conf"])
        .with_dir("/etc/modprobe.d", vec!["mymod.conf"])
        .with_dir("/etc/myapp", vec!["app.conf"])
        .with_file(
            "/etc/dracut.conf.d/90-luks.conf",
            "kernel_cmdline+=\" rd.luks.key=/keyfile \"\n",
        )
        .with_file(
            "/etc/modprobe.d/mymod.conf",
            "# options mymod key=0xdeadbeef\noptions mymod debug=1\n",
        )
        .with_file("/etc/myapp/app.conf", "rd.luks.key=/keyfile\n");

    let source = pkg_source();
    let rpm_state = RpmState::default();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let hinted: Vec<&str> = output
        .redaction_hints
        .iter()
        .map(|h| h.path.as_str())
        .collect();
    assert_eq!(hinted, ["/etc/dracut.conf.d/90-luks.conf"]);
    assert!(
        output.redaction_hints[0]
            .reason
            .ends_with("sensitive parameter: rd.luks.key"),
        "{:?}",
        output.redaction_hints[0]
    );
}

/// `UNOWNED_EXCLUDE_GLOBS` used to carry `/etc/depmod.d/*-dist.conf`.
/// The list sees unowned and `%ghost` files only, so a distro-shipped
/// `*-dist.conf`, a regular package file, never reached it, and the only
/// files it dropped were ones the admin or a third-party package wrote.
/// A dropped depmod.d file changes which module wins a name collision in
/// the image. Both unowned files here are config entries; this is the
/// guard against the pattern coming back.
#[test]
fn unowned_depmod_files_are_config_entries() {
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["depmod.d"])
        .with_dir("/etc/depmod.d", vec!["99-local.conf", "foo-dist.conf"])
        .with_file("/etc/depmod.d/99-local.conf", "override e1000 * extra\n")
        .with_file(
            "/etc/depmod.d/foo-dist.conf",
            "search updates extra built-in\n",
        );

    let source = pkg_source();
    let rpm_state = RpmState::default();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };
    for path in ["/etc/depmod.d/99-local.conf", "/etc/depmod.d/foo-dist.conf"] {
        assert!(
            section.files.iter().any(|f| f.path == path),
            "{path} is unowned, so the admin's own, and must be a config entry; got {:?}",
            section.files.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
    }
}

/// `UNOWNED_EXCLUDE_GLOBS` and `UNOWNED_EXCLUDE_EXACT` used to drop each
/// of these paths. A read-only rpm check on clean RHEL 10.2 and 9.8 hosts
/// (2026-12-19) found every distro file under them to be a regular
/// package-owned file, which the lists never see, so an unowned file there
/// is the admin's or a third-party package's. A sleep.conf.d drop-in is
/// the one that changes behaviour: dropping it lets the image suspend
/// where the host does not. Every unowned file here is a config entry;
/// this is the guard against the entries coming back.
#[test]
fn unowned_admin_files_the_exclusion_lists_used_to_drop_are_config_entries() {
    // (directory, file name, content)
    let files: &[(&str, &str, &str)] = &[
        (
            "/etc/systemd/sleep.conf.d",
            "90-nosuspend.conf",
            "[Sleep]\nAllowSuspend=no\n",
        ),
        ("/etc/dnf/protected.d", "local.conf", "myapp\n"),
        ("/etc/profile.d", "gnupg2.sh", "export GPG_TTY=$(tty)\n"),
        (
            "/etc/logrotate.d",
            "kvm_stat",
            "/var/log/kvm_stat.csv {\n}\n",
        ),
        (
            "/etc/sysconfig/network-scripts",
            "readme-ifcfg-rh.txt",
            "Site notes: eth0 is the storage network.\n",
        ),
        (
            "/etc/sysconfig/network-scripts",
            "readme-site.txt",
            "Site notes.\n",
        ),
    ];
    let mut exec = MockExecutor::new()
        .with_dir(
            "/etc",
            vec!["systemd", "dnf", "profile.d", "logrotate.d", "sysconfig"],
        )
        .with_dir("/etc/systemd", vec!["sleep.conf.d"])
        .with_dir("/etc/dnf", vec!["protected.d"])
        .with_dir("/etc/sysconfig", vec!["network-scripts"]);
    let mut listings: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
    for (dir, name, content) in files {
        listings.entry(dir).or_default().push(name);
        exec = exec.with_file(&format!("{dir}/{name}"), content);
    }
    for (dir, names) in listings {
        exec = exec.with_dir(dir, names);
    }

    let source = pkg_source();
    let rpm_state = RpmState::default();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let section = match &output.section {
        SectionData::Config(s) => s,
        other => panic!("expected SectionData::Config, got {:?}", other),
    };
    for (dir, name, _) in files {
        let path = format!("{dir}/{name}");
        assert!(
            section.files.iter().any(|f| f.path == path),
            "{path} is unowned, so the admin's own, and must be a config entry; got {:?}",
            section.files.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
    }
}

/// The running system writes two kinds of file under `/etc` that are no
/// configuration: the rules `augenrules` replaced, and the network podman
/// stores when a quadlet `.network` unit starts, which that unit makes again.
/// A network made by hand has no other source, and neither has a file below
/// that directory or with another suffix.
#[test]
fn files_the_running_system_writes_are_no_config_entries() {
    const NETWORKS: &str = "/etc/containers/networks";
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["audit", "containers"])
        .with_dir("/etc/audit", vec!["audit.rules.prev", "site.rules.prev"])
        .with_dir("/etc/containers", vec!["networks", "systemd"])
        .with_dir("/etc/containers/systemd", vec!["app.network"])
        .with_dir(
            NETWORKS,
            vec![
                "systemd-app.json",
                "byhand.json",
                "systemd-app.conf",
                "systemd-old",
            ],
        )
        .with_dir("/etc/containers/networks/systemd-old", vec!["app.json"])
        .with_file("/etc/audit/audit.rules.prev", "-D\n")
        .with_file("/etc/audit/site.rules.prev", "-D\n")
        .with_file("/etc/containers/systemd/app.network", "[Network]\n")
        .with_file("/etc/containers/networks/systemd-app.json", "{}\n")
        .with_file("/etc/containers/networks/byhand.json", "{}\n")
        .with_file("/etc/containers/networks/systemd-app.conf", "x\n")
        .with_file("/etc/containers/networks/systemd-old/app.json", "{}\n");

    let source = pkg_source();
    let rpm_state = RpmState::default();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");
    let SectionData::Config(section) = &output.section else {
        panic!("expected SectionData::Config, got {:?}", output.section);
    };
    let mut paths: Vec<&str> = section
        .files
        .iter()
        .map(|f| f.path.as_str())
        .filter(|path| path.starts_with("/etc/audit") || path.starts_with("/etc/containers"))
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "/etc/audit/site.rules.prev",
            "/etc/containers/networks/byhand.json",
            "/etc/containers/networks/systemd-app.conf",
            "/etc/containers/networks/systemd-old/app.json",
            "/etc/containers/systemd/app.network",
        ]
    );
}

/// § 5.1's RPM-owned mask rule. RPM verifies a non-regular file through
/// the readLink column only, so `rpm -Va` reports a package symlink an
/// admin re-pointed to `/dev/null` as `....L....` and nothing else. Such a
/// row is a modified config: it is carried as an empty file of the same
/// name, which masks the vendor file the way the link did.
///
/// Each row is its own host. The non-`/dev/null` link and the authselect
/// link are the controls that keep their old result, and the regular file
/// shows the content rule is untouched.
#[test]
fn an_rpm_owned_link_re_pointed_to_dev_null_is_a_modified_config() {
    struct Case {
        name: &'static str,
        rpm_va: &'static str,
        path: &'static str,
        links: &'static [(&'static str, &'static str)],
        /// What the executor reads at `path`; `MockExecutor::read_file`
        /// does not follow links, so a link row registers its target's
        /// content here.
        content: &'static str,
        /// `Some(content)` when the row yields an included
        /// `RpmOwnedModified` entry; `None` when it yields no entry.
        expected: Option<&'static str>,
    }
    const SYSCTL_LINK: &str = "/etc/sysctl.d/99-sysctl.conf";
    const SYSCTL_CONF: &str = "kernel.sysrq = 0\n";
    const DEV_NULL: &str = "/dev/null";

    let cases = [
        Case {
            name: "link to /dev/null",
            rpm_va: "....L....  c /etc/sysctl.d/99-sysctl.conf\n",
            path: SYSCTL_LINK,
            links: &[(SYSCTL_LINK, DEV_NULL)],
            content: "",
            expected: Some(""),
        },
        Case {
            name: "link to a real file",
            rpm_va: "....L....  c /etc/sysctl.d/99-sysctl.conf\n",
            path: SYSCTL_LINK,
            links: &[(SYSCTL_LINK, "/etc/sysctl.conf")],
            content: SYSCTL_CONF,
            expected: None,
        },
        Case {
            name: "two-hop link to /dev/null",
            rpm_va: "....L....  c /etc/sysctl.d/99-sysctl.conf\n",
            path: SYSCTL_LINK,
            links: &[
                (SYSCTL_LINK, "/etc/sysctl.d/50-hop.conf"),
                ("/etc/sysctl.d/50-hop.conf", DEV_NULL),
            ],
            content: "",
            expected: Some(""),
        },
        Case {
            name: "non-sysctl link to /dev/null",
            rpm_va: "....L....  c /etc/systemd/logind.conf.d/x.conf\n",
            path: "/etc/systemd/logind.conf.d/x.conf",
            links: &[("/etc/systemd/logind.conf.d/x.conf", DEV_NULL)],
            content: "",
            expected: Some(""),
        },
        Case {
            name: "authselect PAM link",
            rpm_va: "....L....  c /etc/pam.d/system-auth\n",
            path: "/etc/pam.d/system-auth",
            links: &[("/etc/pam.d/system-auth", "/etc/authselect/system-auth")],
            content: "# authselect-generated\n",
            expected: None,
        },
        Case {
            name: "content-modified regular file",
            rpm_va: "S.5....T.  c /etc/sysctl.conf\n",
            path: "/etc/sysctl.conf",
            links: &[],
            content: SYSCTL_CONF,
            expected: Some(SYSCTL_CONF),
        },
    ];

    for case in cases {
        let mut exec = MockExecutor::new()
            .with_dir("/etc", vec![])
            .with_file(case.path, case.content);
        for (link, target) in case.links {
            exec = exec.with_link(link, target);
        }
        let rpm_state = RpmState {
            verification_results: Some(parse_rpm_va(case.rpm_va, &[])),
            ..Default::default()
        };
        let flags = rpm_state.verification_results().expect("rpm -Va ran")[0]
            .flags
            .clone();
        let source = pkg_source();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .unwrap_or_else(|e| panic!("{}: inspector should succeed: {e:?}", case.name));
        let section = match &output.section {
            SectionData::Config(s) => s,
            other => panic!("{}: expected SectionData::Config, got {other:?}", case.name),
        };
        let entries: Vec<_> = section
            .files
            .iter()
            .filter(|f| f.path == case.path)
            .collect();

        match case.expected {
            None => assert!(
                entries.is_empty(),
                "{}: no entry expected at {}, got {entries:?}",
                case.name,
                case.path
            ),
            Some(content) => {
                assert_eq!(
                    entries.len(),
                    1,
                    "{}: exactly one entry expected at {}, got {:?}",
                    case.name,
                    case.path,
                    section.files
                );
                let entry = entries[0];
                assert_eq!(
                    entry.kind,
                    ConfigFileKind::RpmOwnedModified,
                    "{}",
                    case.name
                );
                assert!(entry.disposition.is_included(), "{}", case.name);
                assert_eq!(entry.content, content, "{}", case.name);
                assert_eq!(
                    entry.rpm_va_flags.as_deref(),
                    Some(flags.as_str()),
                    "{}",
                    case.name
                );
            }
        }
    }
}

/// § 7.7: a mask has one representation, a state. A zero-length regular
/// file with a unit suffix directly under `/etc/systemd/system` is a mask,
/// so the config walk leaves it out as it leaves out a mask link. The
/// controls stay config entries: a non-empty unit file, a zero-length file
/// with no unit suffix, and a zero-length drop-in one level down.
#[test]
fn a_zero_length_unit_file_under_etc_systemd_system_is_no_config_entry() {
    const DIR: &str = "/etc/systemd/system";
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["systemd"])
        .with_dir("/etc/systemd", vec!["system"])
        .with_dir(
            DIR,
            vec![
                "masked.service",
                "masked.mount",
                "masked.device",
                "local.service",
                "notes.txt",
                "app.service.d",
            ],
        )
        .with_file("/etc/systemd/system/masked.service", "")
        .with_file("/etc/systemd/system/masked.mount", "")
        .with_file("/etc/systemd/system/masked.device", "")
        .with_file("/etc/systemd/system/local.service", "[Unit]\n")
        .with_file("/etc/systemd/system/notes.txt", "")
        .with_dir("/etc/systemd/system/app.service.d", vec!["empty.conf"])
        .with_file("/etc/systemd/system/app.service.d/empty.conf", "");
    let rpm_state = RpmState::default();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the config inspector succeeds");
    let SectionData::Config(section) = output.section else {
        panic!("expected the config section");
    };
    let mut paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort_unstable();

    // Presence first: the controls.
    assert_eq!(
        paths,
        vec![
            "/etc/systemd/system/app.service.d/empty.conf",
            "/etc/systemd/system/local.service",
            "/etc/systemd/system/notes.txt",
        ]
    );
}

// ---------------------------------------------------------------------------
// The `%ghost` branch
// ---------------------------------------------------------------------------

/// Ghost-file query output for [`ghost_host`], as rpm prints it: package,
/// `fflags` (`cng` is config, noreplace, ghost; measured on RHEL 9.8 and
/// 10.2 for `sssd.conf` and `/etc/machine-id`), path.
const GHOST_ROWS: &str = "\
sssd-common cng '/etc/sssd/sssd.conf'
sssd-common  '/usr/sbin/sssd'
systemd cng '/etc/machine-id'
systemd cng '/etc/hostname'
systemd cng '/etc/locale.conf'
systemd cng '/etc/localtime'
grub2-pc g '/etc/grub2.cfg'
myapp g '/etc/myapp/state.d'
myapp cng '/etc/myapp/absent.conf'
myapp cng '/etc/myapp/edited.conf'
openssh-server g '/etc/ssh/ssh_host_ed25519_key'
mod_ssl g '/etc/pki/tls/private/localhost.key'
glibc g '/usr/lib64/gconv/gconv-modules.cache'
";

/// A host whose ghost files exist as the rows above describe: regular
/// files, one symlink, one directory, one absent. `myapp/edited.conf` is
/// also reported by `rpm -Va`, so it belongs to that branch.
fn ghost_host(ghost_query: inspectah_core::traits::executor::ExecResult) -> MockExecutor {
    MockExecutor::new()
        .with_command(GHOST_QUERY, ghost_query)
        .with_dir(
            "/etc",
            vec![
                "sssd",
                "machine-id",
                "hostname",
                "locale.conf",
                "localtime",
                "grub2.cfg",
                "myapp",
                "ssh",
                "pki",
            ],
        )
        .with_dir("/etc/sssd", vec!["sssd.conf"])
        .with_file(
            "/etc/sssd/sssd.conf",
            "[sssd]\ndomains = example.com\n\n[domain/example.com]\nid_provider = ad\n",
        )
        .with_file("/etc/machine-id", "0123456789abcdef0123456789abcdef\n")
        .with_file("/etc/hostname", "host1.example.com\n")
        .with_file("/etc/locale.conf", "LANG=en_GB.UTF-8\n")
        .with_link("/etc/localtime", "../usr/share/zoneinfo/Europe/London")
        .with_link("/etc/grub2.cfg", "../boot/grub2/grub.cfg")
        .with_dir("/etc/myapp", vec!["state.d", "edited.conf"])
        .with_dir("/etc/myapp/state.d", vec![])
        .with_file("/etc/myapp/edited.conf", "edited=1\n")
        .with_dir("/etc/ssh", vec!["ssh_host_ed25519_key"])
        .with_file("/etc/ssh/ssh_host_ed25519_key", "host key\n")
        .with_dir("/etc/pki", vec!["tls"])
        .with_dir("/etc/pki/tls", vec!["private"])
        .with_dir("/etc/pki/tls/private", vec!["localhost.key"])
        .with_file("/etc/pki/tls/private/localhost.key", "key\n")
}

/// Every `/etc` path the ghost rows list is RPM-owned, as the ownership
/// query reports it; `myapp/edited.conf` is also an `rpm -Va` row.
fn ghost_rpm_state() -> RpmState {
    let owned = [
        "/etc/sssd/sssd.conf",
        "/etc/machine-id",
        "/etc/hostname",
        "/etc/locale.conf",
        "/etc/localtime",
        "/etc/grub2.cfg",
        "/etc/myapp/state.d",
        "/etc/myapp/absent.conf",
        "/etc/myapp/edited.conf",
        "/etc/ssh/ssh_host_ed25519_key",
        "/etc/pki/tls/private/localhost.key",
    ];
    RpmState {
        owned_paths: owned.iter().map(PathBuf::from).collect(),
        verification_results: Some(vec![RpmVaEntry {
            path: "/etc/myapp/edited.conf".into(),
            flags: "S.5....T.".into(),
            package: Some("myapp".into()),
        }]),
        ..Default::default()
    }
}

fn ok_stdout(stdout: &str) -> inspectah_core::traits::executor::ExecResult {
    inspectah_core::traits::executor::ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// A ghost file that exists as a regular file is collected as a modified
/// owned config with its content and its package; the machine-id, the
/// hostname, SSH host keys and TLS private keys (machine-state members),
/// the locale file, a ghost symlink, a ghost directory and a ghost file
/// that is absent are not; a path `rpm -Va` reported is collected once,
/// by that branch.
#[test]
fn a_ghost_config_on_the_host_is_collected_and_host_identity_is_not() {
    let exec = ghost_host(ok_stdout(GHOST_ROWS));
    let rpm_state = ghost_rpm_state();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    let SectionData::Config(section) = &output.section else {
        panic!("expected a config section");
    };
    let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "/etc/hostname",
            "/etc/myapp/edited.conf",
            "/etc/sssd/sssd.conf"
        ],
        "the ghost sssd.conf, the rpm -Va row and the hostname as a class entry"
    );

    // Collect case 7: the hostname is a carriable member, held at its own
    // path with no default (the scan's `decide_host` excludes it); the
    // machine-id, the SSH host key and the TLS key are withheld rows,
    // never opened.
    assert_eq!(section.files[0].disposition, Disposition::included());
    assert!(section.files[0].is_machine_state());
    let withheld: Vec<(&str, &str)> = section
        .withheld
        .iter()
        .map(|w| (w.path.as_str(), w.member.as_str()))
        .collect();
    assert_eq!(
        withheld,
        vec![
            ("/etc/machine-id", "machine_id"),
            ("/etc/pki/tls/private/localhost.key", "private_key_file"),
            ("/etc/ssh/ssh_host_ed25519_key", "ssh_host_key"),
        ]
    );
    for (path, _) in &withheld {
        assert!(!exec.was_read(path), "{path} was opened");
    }
    assert!(
        section
            .withheld
            .iter()
            .all(|w| w.kind == ConfigFileKind::RpmOwnedModified)
    );

    let sssd = &section.files[2];
    assert_eq!(sssd.kind, ConfigFileKind::RpmOwnedModified);
    assert_eq!(sssd.package.as_deref(), Some("sssd-common"));
    assert_eq!(sssd.rpm_va_flags, None, "rpm never verified a ghost file");
    assert!(sssd.content.contains("id_provider = ad"));
    assert!(sssd.disposition.is_included());

    let edited = &section.files[1];
    assert_eq!(edited.rpm_va_flags.as_deref(), Some("S.5....T."));
}

/// A ghost-file query that fails leaves the section degraded and says
/// which files went unchecked.
#[test]
fn a_failed_ghost_query_degrades_the_section() {
    let exec = ghost_host(inspectah_core::traits::executor::ExecResult {
        exit_code: 1,
        stderr: "error: rpmdb open failed\n".into(),
        ..Default::default()
    });
    let rpm_state = ghost_rpm_state();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    match ConfigInspector::new().inspect(&ctx, &NullProgress) {
        Err(InspectorError::Degraded { reason, .. }) => {
            assert!(reason.contains("%ghost"), "{reason}");
        }
        other => panic!("expected a degraded section, got {other:?}"),
    }
}

/// Only a regular file reaches content capture. The ghost rows name a
/// FIFO, a socket and a device (all registered with
/// `with_special_file`, whose `read_file` panics), a directory, a symlink
/// to a regular file, and one regular file. Opening the FIFO with no
/// writer would block collection on a real host.
#[test]
fn a_ghost_path_that_is_not_a_regular_file_is_never_read() {
    let rows = "\
myapp g '/etc/myapp/control'
myapp g '/etc/myapp/socket'
myapp g '/etc/myapp/device'
myapp g '/etc/myapp/state.d'
myapp g '/etc/myapp/current.conf'
myapp g '/etc/myapp/real.conf'
";
    let exec = with_ghosts(MockExecutor::new(), rows)
        .with_dir("/etc", vec!["myapp"])
        .with_dir(
            "/etc/myapp",
            vec![
                "control",
                "socket",
                "device",
                "state.d",
                "current.conf",
                "real.conf",
            ],
        )
        .with_special_file("/etc/myapp/control")
        .with_special_file("/etc/myapp/socket")
        .with_special_file("/etc/myapp/device")
        .with_dir("/etc/myapp/state.d", vec![])
        .with_link("/etc/myapp/current.conf", "real.conf")
        .with_file("/etc/myapp/real.conf", "mode=fast\n");
    let rpm_state = RpmState {
        owned_paths: [
            "/etc/myapp/control",
            "/etc/myapp/socket",
            "/etc/myapp/device",
            "/etc/myapp/state.d",
            "/etc/myapp/current.conf",
            "/etc/myapp/real.conf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect(),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    let SectionData::Config(section) = &output.section else {
        panic!("expected a config section");
    };
    let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["/etc/myapp/real.conf"]);
    assert_eq!(section.files[0].content, "mode=fast\n");
}

/// A ghost path holding a newline is decoded whole, so the shorter path
/// before the newline is not read in its place. It is a scan warning and
/// is never read. `/etc/app` is not a ghost file here, so nothing reads
/// it either.
#[test]
fn a_ghost_path_with_a_newline_is_a_warning_and_its_prefix_is_not_read() {
    let rows = "myapp g '/etc/app\nsettings.conf'\n";
    let exec = with_ghosts(MockExecutor::new(), rows)
        .with_dir("/etc", vec![])
        .with_file("/etc/app", "not the ghost file\n")
        .with_file("/etc/app\nsettings.conf", "never read\n");
    let rpm_state = RpmState {
        owned_paths: ["/etc/app", "/etc/app\nsettings.conf"]
            .iter()
            .map(PathBuf::from)
            .collect(),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    let SectionData::Config(section) = &output.section else {
        panic!("expected a config section");
    };
    assert!(section.files.is_empty(), "{:?}", section.files);
    assert!(
        output.warnings.iter().any(|w| w
            .message
            .starts_with(r#""/etc/app\nsettings.conf" is a %ghost file"#)),
        "{:?}",
        output.warnings
    );
}

/// Query output that is not the record format degrades the section and
/// collects nothing from it.
#[test]
fn unreadable_ghost_query_output_degrades_the_section() {
    let exec = with_ghosts(MockExecutor::new(), "sssd-common cng /etc/sssd/sssd.conf\n")
        .with_dir("/etc", vec![])
        .with_file("/etc/sssd/sssd.conf", "[sssd]\n");
    let rpm_state = RpmState {
        owned_paths: [PathBuf::from("/etc/sssd/sssd.conf")].into_iter().collect(),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    match ConfigInspector::new().inspect(&ctx, &NullProgress) {
        Err(InspectorError::Degraded { reason, partial }) => {
            assert!(reason.contains("could not be read"), "{reason}");
            assert!(reason.contains("record 1"), "{reason}");
            let SectionData::Config(section) = &partial.section else {
                panic!("expected a config section");
            };
            assert!(section.files.is_empty());
        }
        other => panic!("expected a degraded section, got {other:?}"),
    }
}

/// `rpm -V` checks a ghost file's mode, owner and group, never its
/// content. With the mode changed too (`.M.......`, the line `rpm -Va`
/// printed for a `chmod`ed ghost file on RHEL 9.8 and 10.2), the
/// `rpm -Va` branch drops the row as metadata-only; the ghost branch
/// still collects the file, with its content.
#[test]
fn a_ghost_file_rpm_reports_for_metadata_only_is_still_collected() {
    let exec = with_ghosts(
        MockExecutor::new(),
        "sssd-common cng '/etc/sssd/sssd.conf'\n",
    )
    .with_dir("/etc", vec![])
    .with_file(
        "/etc/sssd/sssd.conf",
        "[sssd]\ndomains = example.com\n\n[domain/example.com]\nid_provider = ad\n",
    );
    let rpm_state = RpmState {
        owned_paths: [PathBuf::from("/etc/sssd/sssd.conf")].into_iter().collect(),
        verification_results: Some(parse_rpm_va(".M.......  c /etc/sssd/sssd.conf\n", &[])),
        ..Default::default()
    };
    assert_eq!(
        rpm_state.verification_results().expect("rpm -Va ran").len(),
        1
    );
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    let SectionData::Config(section) = &output.section else {
        panic!("expected a config section");
    };
    assert_eq!(section.files.len(), 1, "{:?}", section.files);
    let sssd = &section.files[0];
    assert_eq!(sssd.path, "/etc/sssd/sssd.conf");
    assert_eq!(sssd.kind, ConfigFileKind::RpmOwnedModified);
    assert_eq!(sssd.package.as_deref(), Some("sssd-common"));
    assert_eq!(sssd.rpm_va_flags, None);
    assert!(sssd.content.contains("id_provider = ad"));
    assert!(sssd.disposition.is_included());
}

/// The ghost files measured on RHEL 9.8 and 10.2 that the branch must not
/// carry: fstab and crypttab are storage's, `redhat.repo` the repos
/// section's (and larger than the config read limit on RHEL 9.8, so
/// reading it degraded the section), the SELinux config the SELinux
/// section's. `/etc/chrony.keys` is key material: it is never opened,
/// and it is a withheld machine-state row. Each of these is registered as unreadable
/// (`PermissionDenied`), so a read of any would have degraded the section
/// or left an advisory row; the inspector succeeds with neither.
#[test]
fn ghost_files_another_section_owns_are_left_to_it_and_key_files_are_withheld() {
    let rows = "\
setup cmng '/etc/fstab'
systemd-udev cng '/etc/crypttab'
subscription-manager g '/etc/yum.repos.d/redhat.repo'
selinux-policy cng '/etc/selinux/config'
chrony cg '/etc/chrony.keys'
cockpit-ws g '/etc/cockpit/disallowed-users'
";
    let owned = [
        "/etc/fstab",
        "/etc/crypttab",
        "/etc/yum.repos.d/redhat.repo",
        "/etc/selinux/config",
        "/etc/chrony.keys",
        "/etc/cockpit/disallowed-users",
    ];
    let mut exec = with_ghosts(MockExecutor::new(), rows)
        .with_dir("/etc", vec![])
        .with_file(
            "/etc/cockpit/disallowed-users",
            "# List of users which are not allowed to login to Cockpit\nroot\n",
        );
    for path in &owned[..5] {
        exec = exec.with_file_error(path, std::io::ErrorKind::PermissionDenied);
    }
    let rpm_state = RpmState {
        owned_paths: owned.iter().map(PathBuf::from).collect(),
        ..Default::default()
    };
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("nothing another section owns, and no key file, is read");
    let SectionData::Config(section) = &output.section else {
        panic!("expected a config section");
    };
    let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["/etc/cockpit/disallowed-users"], "the control");

    // The key file is a machine-state class row: withheld by its path,
    // never opened (a read would have hit the injected error), with its
    // mode and size from stat.
    let withheld: Vec<&str> = section.withheld.iter().map(|w| w.path.as_str()).collect();
    assert_eq!(withheld, vec!["/etc/chrony.keys"]);
    assert_eq!(
        section.withheld[0].member,
        inspectah_core::types::machine_state::MachineStateMember::ServiceKey
    );
    assert!(!exec.was_read("/etc/chrony.keys"));
}

/// A FIFO, socket or device the unowned walk finds, or a link to one, is
/// never opened: opening a FIFO with no writer blocks the scan.
/// `with_special_file` registers paths whose `read_file` panics, and
/// `myapp.service` sits where the unit-link test would read it.
#[test]
fn the_unowned_walk_never_opens_a_special_file() {
    let exec = MockExecutor::new()
        .with_dir(
            "/etc",
            vec!["myapp.fifo", "myapp-link", "systemd", "app.conf"],
        )
        .with_special_file("/etc/myapp.fifo")
        .with_link("/etc/myapp-link", "myapp.fifo")
        .with_dir("/etc/systemd", vec!["system"])
        .with_dir("/etc/systemd/system", vec!["myapp.service"])
        .with_special_file("/etc/systemd/system/myapp.service")
        .with_file("/etc/app.conf", "setting=value\n");
    let rpm_state = RpmState::default();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    let SectionData::Config(section) = &output.section else {
        panic!("expected a config section");
    };
    let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["/etc/app.conf"]);
}

/// `rpm -Va` prints a directory's line with no file marker. Each entry
/// flagged `U`, `G` or `M` is kept with its flags, so the render can tell a
/// package directory whose owner, group or mode differs from the
/// package's (containerfile simplification spec § 7.4).
#[test]
fn rpm_va_keeps_directory_metadata_flags() {
    let output = ".M.......    /etc/nginx/conf.d\n\
                  .....U...    /opt/vendor\n\
                  ......G..    /etc/shared\n";
    let entries = parse_rpm_va(output, &[]);
    let got: Vec<(&str, &str)> = entries
        .iter()
        .map(|e| (e.path.as_str(), e.flags.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("/etc/nginx/conf.d", ".M......."),
            ("/opt/vendor", ".....U..."),
            ("/etc/shared", "......G.."),
        ]
    );
}

/// The config section and the scan warnings for a host.
fn inspect_host(
    exec: &MockExecutor,
    rpm_state: &RpmState,
) -> (
    inspectah_core::types::config::ConfigSection,
    Vec<inspectah_core::types::warnings::Warning>,
) {
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
        rpm_state: Some(rpm_state),
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = ConfigInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("the inspector succeeds");
    match output.section {
        SectionData::Config(section) => (section, output.warnings),
        other => panic!("expected a config section, got {other:?}"),
    }
}

/// `httpd-init` makes the pair at `localhost.crt` and `localhost.key` when
/// neither is there, and fails when it finds only the certificate. The key
/// is never carried, so the certificate is not either, whether `sscg` owns
/// it as a `%ghost` file or, since 4.0.3, no package does. The scan says
/// so, with or without a key on the host. Other TLS files are carried.
#[test]
fn the_default_httpd_certificate_is_left_out_with_a_warning() {
    const CERTIFICATE: &str = "/etc/pki/tls/certs/localhost.crt";
    const KEY: &str = "/etc/pki/tls/private/localhost.key";
    for (case, owned, has_key) in [
        ("unowned", false, true),
        ("unowned, no key", false, false),
        ("a ghost file", true, true),
    ] {
        let ghosts = if owned {
            format!("sscg g '{CERTIFICATE}'\n")
        } else {
            String::new()
        };
        let mut exec = MockExecutor::new()
            .with_command(GHOST_QUERY, ok_stdout(&ghosts))
            .with_dir("/etc", vec!["httpd", "pki"])
            .with_dir("/etc/httpd", vec!["conf.d"])
            .with_dir("/etc/httpd/conf.d", vec!["site.conf"])
            .with_file("/etc/httpd/conf.d/site.conf", "Listen 8443\n")
            .with_dir("/etc/pki", vec!["tls"])
            .with_dir("/etc/pki/tls", vec!["certs", "private"])
            .with_dir("/etc/pki/tls/certs", vec!["localhost.crt", "site.crt"])
            .with_file(CERTIFICATE, "default certificate\n")
            .with_file("/etc/pki/tls/certs/site.crt", "site certificate\n")
            .with_dir(
                "/etc/pki/tls/private",
                if has_key {
                    vec!["localhost.key"]
                } else {
                    vec![]
                },
            );
        if has_key {
            exec = exec.with_file(KEY, "key\n");
        }
        let mut owned_paths = vec![PathBuf::from("/etc/httpd")];
        if owned {
            owned_paths.push(PathBuf::from(CERTIFICATE));
        }
        let rpm_state = RpmState {
            owned_paths: owned_paths.into_iter().collect(),
            ..Default::default()
        };

        let (section, warnings) = inspect_host(&exec, &rpm_state);
        let carried: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            carried,
            ["/etc/httpd/conf.d/site.conf", "/etc/pki/tls/certs/site.crt"],
            "{case}"
        );
        assert_eq!(section.withheld.len(), usize::from(has_key), "{case}");
        let messages: Vec<&str> = warnings
            .iter()
            .map(|w| w.message.as_str())
            .filter(|m| m.contains(CERTIFICATE))
            .collect();
        assert_eq!(messages.len(), 1, "{case}: {warnings:?}");
        assert!(messages[0].contains("do nothing"), "{case}");
        assert!(messages[0].contains("private key"), "{case}");
    }
}

/// A host without the certificate gets no warning about it.
#[test]
fn no_certificate_warning_without_the_default_certificate() {
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["app.conf"])
        .with_file("/etc/app.conf", "a=1\n");
    let (_, warnings) = inspect_host(&exec, &RpmState::default());
    assert!(
        !warnings.iter().any(|w| w.message.contains("localhost.crt")),
        "{warnings:?}"
    );
}

/// The warnings about `/etc/nsswitch.conf` and whether the section
/// carries it, on a host where `owner` lists the file.
fn nsswitch_outcome(exec: MockExecutor, owner: NsswitchOwner) -> (bool, Vec<String>) {
    let ghosts = match owner {
        NsswitchOwner::AuthselectGhost => "authselect-libs g '/etc/nsswitch.conf'\n",
        NsswitchOwner::Glibc => "glibc cn '/etc/nsswitch.conf'\n",
    };
    let exec = exec.with_command(GHOST_QUERY, ok_stdout(ghosts));
    let rpm_state = RpmState {
        owned_paths: [PathBuf::from("/etc/nsswitch.conf")].into_iter().collect(),
        ..Default::default()
    };
    let (section, warnings) = inspect_host(&exec, &rpm_state);
    (
        section
            .files
            .iter()
            .any(|f| f.path == "/etc/nsswitch.conf" && f.disposition.is_included()),
        warnings
            .into_iter()
            .map(|w| w.message)
            .filter(|m| m.contains("nsswitch.conf"))
            .collect(),
    )
}

/// RHEL 10 lists the file as an authselect ghost, RHEL 9 as glibc's.
#[derive(Debug, Clone, Copy)]
enum NsswitchOwner {
    AuthselectGhost,
    Glibc,
}

/// The bases keep most accounts in `/usr/lib/passwd` and `/usr/lib/group`,
/// which only `altfiles` reads. A carried file that lacks it on either
/// line gets a warning that names the line and says that the Containerfile
/// adds the source. For a missing line, the line to paste ends the message
/// with nothing after it.
#[test]
fn a_carried_nsswitch_conf_without_altfiles_is_named() {
    let lacking = |lines: &str| format!("This file has no altfiles source for {lines}, and ");
    for (content, named) in [
        (
            "passwd: files sss systemd\ngroup: compat\n",
            vec![lacking("passwd and group")],
        ),
        (
            "passwd: files altfiles systemd\ngroup: files # altfiles\n",
            vec![lacking("group")],
        ),
        (
            "passwd: sss\n",
            vec![lacking("passwd"), "This file has no group line, ".into()],
        ),
        (
            "passwd: files altfiles systemd\n\
             group:\tfiles [SUCCESS=merge] altfiles [SUCCESS=merge] systemd\n",
            vec![],
        ),
    ] {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["nsswitch.conf"])
            .with_file("/etc/nsswitch.conf", content);
        let (carried, warnings) = nsswitch_outcome(exec, NsswitchOwner::AuthselectGhost);
        assert!(carried, "{content}");
        assert_eq!(warnings.len(), named.len(), "{content}: {warnings:?}");
        for (warning, start) in warnings.iter().zip(&named) {
            let start = format!(
                "/etc/nsswitch.conf is carried, because authselect does not manage it. {start}"
            );
            assert!(warning.starts_with(&start), "{content}: {warning}");
            if start.ends_with(" line, ") {
                assert!(warning.ends_with("until you add this line: group: files altfiles"));
            } else {
                assert!(
                    warning.contains("The Containerfile adds altfiles"),
                    "{warning}"
                );
            }
        }
    }
}

/// On RHEL 9 glibc owns the file and rpm does not report a change to it,
/// so it is not carried, and an untouched host looks the same as an edited
/// one. The scan gives no warning.
#[test]
fn a_plain_nsswitch_conf_that_is_not_carried_gets_no_warning() {
    let exec = MockExecutor::new()
        .with_dir("/etc", vec!["nsswitch.conf"])
        .with_file("/etc/nsswitch.conf", "passwd: files\ngroup: files\n");
    let (carried, warnings) = nsswitch_outcome(exec, NsswitchOwner::Glibc);
    assert!(!carried);
    assert_eq!(warnings, Vec::<String>::new());
}

/// A host where authselect manages the file gets no warning: the
/// file is authselect's link, or a profile is selected and the hand edit
/// check reports the file.
#[test]
fn an_nsswitch_conf_authselect_manages_gets_no_altfiles_warning() {
    for owner in [NsswitchOwner::AuthselectGhost, NsswitchOwner::Glibc] {
        let linked = MockExecutor::new()
            .with_dir("/etc", vec!["nsswitch.conf", "authselect"])
            .with_dir("/etc/authselect", vec!["nsswitch.conf"])
            .with_link("/etc/nsswitch.conf", "/etc/authselect/nsswitch.conf")
            .with_file("/etc/authselect/nsswitch.conf", "passwd: files\n");
        let selected = MockExecutor::new()
            .with_dir("/etc", vec!["nsswitch.conf", "authselect"])
            .with_dir("/etc/authselect", vec!["authselect.conf"])
            .with_file("/etc/authselect/authselect.conf", "sssd\n")
            .with_file("/etc/nsswitch.conf", "passwd: files\n");
        for exec in [linked, selected] {
            let (_, warnings) = nsswitch_outcome(exec, owner);
            assert!(
                !warnings.iter().any(|m| m.contains("altfiles")),
                "{owner:?}: {warnings:?}"
            );
        }
    }
}
