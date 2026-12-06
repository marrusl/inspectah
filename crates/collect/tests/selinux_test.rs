//! Integration tests for SelinuxInspector.
//!
//! Runs the actual inspector on fixture data via MockExecutor
//! and verifies output is structurally correct.

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::selinux::{
    SelinuxInspector, parse_file_contexts_local_line, parse_file_contexts_subs_line,
    parse_semanage_line,
};
use inspectah_core::selinux_config::ConfigWarning;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError, RpmState};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::Disposition;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, FcontextSource, HostSelinuxMode, SelinuxContext, SelinuxMode,
    SelinuxModes, SelinuxSection,
};
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::warnings::Warning;
use std::collections::HashSet;
use std::path::PathBuf;

// ── Fixtures ────────────────────────────────────────────────────────

const GETENFORCE_ENFORCING: &str =
    include_str!("../../../testdata/fixtures/selinux/getenforce-enforcing.txt");
const GETENFORCE_DISABLED: &str =
    include_str!("../../../testdata/fixtures/selinux/getenforce-disabled.txt");
const SELINUX_CONFIG: &str = include_str!("../../../testdata/fixtures/selinux/selinux-config.txt");
const BOOLEANS_LOCAL: &str = include_str!("../../../testdata/fixtures/selinux/booleans-local.txt");
const SEMANAGE_FCONTEXT: &str =
    include_str!("../../../testdata/fixtures/selinux/semanage-fcontext-output.txt");
const SEMANAGE_PORT: &str =
    include_str!("../../../testdata/fixtures/selinux/semanage-port-output.txt");
const AUDIT_RULES: &str =
    include_str!("../../../testdata/fixtures/selinux/audit-rules-custom.rules");
const FIPS_ENABLED: &str = include_str!("../../../testdata/fixtures/selinux/fips-enabled.txt");
const PAM_CUSTOM_SSHD: &str =
    include_str!("../../../testdata/fixtures/selinux/pam-d-custom-sshd.conf");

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
    // RPM-owned audit rules and PAM configs
    owned.insert(PathBuf::from("/etc/audit/rules.d/audit.rules"));
    owned.insert(PathBuf::from("/etc/pam.d/system-auth"));
    owned.insert(PathBuf::from("/etc/pam.d/password-auth"));
    RpmState {
        owned_paths: owned,
        ..Default::default()
    }
}

fn full_mock() -> MockExecutor {
    MockExecutor::new()
        // getenforce command
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_ENFORCING.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        // /etc/selinux/config for policy type
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        // Custom modules at priority 400, in the policy store's default root
        .with_dir(
            "/var/lib/selinux/targeted/active/modules",
            vec!["100", "200", "400", "disabled"],
        )
        .with_dir(
            "/var/lib/selinux/targeted/active/modules/400",
            vec!["myapp", "custom_ports"],
        )
        // Booleans set with setsebool -P, as the policy store records them
        .with_dir(
            "/var/lib/selinux/targeted/active",
            vec!["booleans.local", "modules"],
        )
        .with_file(
            "/var/lib/selinux/targeted/active/booleans.local",
            BOOLEANS_LOCAL,
        )
        // semanage fcontext -l -C via chroot
        .with_command(
            "chroot / semanage fcontext -l -C",
            ExecResult {
                stdout: SEMANAGE_FCONTEXT.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        // semanage port -l -C via chroot
        .with_command(
            "chroot / semanage port -l -C",
            ExecResult {
                stdout: SEMANAGE_PORT.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        // Audit rules directory
        .with_dir("/etc/audit/rules.d", vec!["audit.rules", "custom.rules"])
        .with_file("/etc/audit/rules.d/audit.rules", "# default audit rules\n")
        .with_file("/etc/audit/rules.d/custom.rules", AUDIT_RULES)
        // FIPS mode
        .with_file("/proc/sys/crypto/fips_enabled", FIPS_ENABLED)
        // PAM configs
        .with_dir(
            "/etc/pam.d",
            vec!["system-auth", "password-auth", "custom-sshd"],
        )
        .with_file("/etc/pam.d/system-auth", "# system-auth\n")
        .with_file("/etc/pam.d/password-auth", "# password-auth\n")
        .with_file("/etc/pam.d/custom-sshd", PAM_CUSTOM_SSHD)
}

/// The single host's mode facts.
fn host_mode(section: &SelinuxSection) -> &HostSelinuxMode {
    match &section.mode {
        SelinuxModes::Host(host) => host,
        other => panic!("expected one host's mode facts, got {other:?}"),
    }
}

/// The section and warnings the inspector collects from `exec`, whether
/// or not the section degraded.
fn inspect(exec: &MockExecutor) -> (SelinuxSection, Vec<Warning>) {
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = match SelinuxInspector::new().inspect(&ctx, &NullProgress) {
        Ok(output) => output,
        Err(InspectorError::Degraded { partial, .. }) => *partial,
        Err(other) => panic!("unexpected error: {other}"),
    };
    match output.section {
        SectionData::Selinux(section) => (section, output.warnings),
        other => panic!("expected SectionData::Selinux, got {other:?}"),
    }
}

/// A host whose `getenforce` prints `getenforce`, with `config` as its
/// `/etc/selinux/config` and `cmdline` as its `/proc/cmdline`.
fn mode_host(getenforce: &str, config: Option<&str>, cmdline: Option<&str>) -> MockExecutor {
    let mut exec = MockExecutor::new().with_command(
        "getenforce",
        ExecResult {
            stdout: format!("{getenforce}\n"),
            exit_code: 0,
            ..Default::default()
        },
    );
    if let Some(config) = config {
        exec = exec.with_file("/etc/selinux/config", config);
    }
    if let Some(cmdline) = cmdline {
        exec = exec.with_file("/proc/cmdline", cmdline);
    }
    exec
}

// ── Tests ───────────────────────────────────────────────────────────

/// The host's `/etc/selinux/config` is read as libselinux reads it (spec
/// § 3, "Config parsing"), and the mode it sets, not `getenforce`'s, is
/// the one the host boots with.
#[test]
fn config_parser_matches_libselinux() {
    for config in [
        "SELINUX=permissive # for now\nSELINUXTYPE=targeted\n",
        "SELINUX=Permissive\nSELINUXTYPE=targeted\n",
        "SELINUX= permissive\nSELINUXTYPE=targeted\n",
        "SELINUX=bogus\nSELINUX=permissive\nSELINUXTYPE=targeted\n",
    ] {
        let (section, warnings) = inspect(&mode_host("Enforcing", Some(config), None));
        let mode = host_mode(&section);
        assert_eq!(mode.configured, Some(SelinuxMode::Permissive), "{config:?}");
        assert_eq!(mode.running, Some(SelinuxMode::Enforcing), "{config:?}");
        assert_eq!(mode.booted(), Some(SelinuxMode::Permissive), "{config:?}");
        let no_mode = ConfigWarning::NoModeLine.to_string();
        assert!(!warnings.iter().any(|w| w.message == no_mode), "{config:?}");
    }

    // A leading blank, or no SELINUX= line at all: no configured mode, and
    // a warning that names the key.
    for config in [
        " SELINUX=permissive\nSELINUXTYPE=targeted\n",
        "SELINUXTYPE=targeted\n",
    ] {
        let (section, warnings) = inspect(&mode_host("Enforcing", Some(config), None));
        assert_eq!(host_mode(&section).configured, None, "{config:?}");
        let messages: Vec<&str> = warnings.iter().map(|w| w.message.as_str()).collect();
        assert!(
            messages.contains(&ConfigWarning::NoModeLine.to_string().as_str()),
            "{config:?}: {messages:?}"
        );
    }

    // A SELINUXTYPE= value that is no CIL name is not recorded, and the
    // warning names the key, never the value.
    const SENTINEL: &str = "inspectah-sentinel-credential-7b21";
    let config = format!("SELINUX=enforcing\nSELINUXTYPE=targeted # password={SENTINEL}\n");
    let (section, warnings) = inspect(&mode_host("Enforcing", Some(&config), None));
    assert_eq!(host_mode(&section).policy_type, None);
    let refused = ConfigWarning::PolicyTypeNotCilName.to_string();
    assert!(refused.contains("SELINUXTYPE"), "{refused}");
    assert!(
        warnings.iter().any(|w| w.message == refused),
        "{warnings:?}"
    );
    let json = serde_json::to_string(&(&section, &warnings)).expect("serializes");
    assert!(!json.contains(SENTINEL), "{json}");
}

/// Blanks after `SELINUXTYPE=` are skipped, as libselinux skips them, so
/// `SELINUXTYPE= mls` reads the MLS policy store, not the targeted one.
#[test]
fn policy_type_after_blanks_selects_its_store() {
    const MLS_MODULES: &str = "/var/lib/selinux/mls/active/modules";
    const TARGETED_MODULES: &str = "/var/lib/selinux/targeted/active/modules";
    for config in [
        "SELINUX=enforcing\nSELINUXTYPE= mls\n",
        "SELINUX=enforcing\nSELINUXTYPE=\tmls \n",
    ] {
        let exec = mode_host("Enforcing", Some(config), None)
            .with_dir(MLS_MODULES, vec!["400"])
            .with_dir(&format!("{MLS_MODULES}/400"), vec!["mls_local"])
            .with_dir(TARGETED_MODULES, vec!["400"])
            .with_dir(&format!("{TARGETED_MODULES}/400"), vec!["targeted_local"]);
        let (section, warnings) = inspect(&exec);
        assert_eq!(
            host_mode(&section).policy_type.as_deref(),
            Some("mls"),
            "{config:?}"
        );
        assert_eq!(section.custom_modules, ["mls_local"], "{config:?}");
        let refused = ConfigWarning::PolicyTypeNotCilName.to_string();
        assert!(
            !warnings.iter().any(|w| w.message == refused),
            "{config:?}: {warnings:?}"
        );
    }
}

/// The first `enforcing=` (libselinux's policy loader) and the last
/// `selinux=` (the kernel) on /proc/cmdline are recorded, and override the
/// configured mode at boot.
#[test]
fn kernel_arguments_decide_the_boot_mode() {
    const CONFIG: &str = "SELINUX=enforcing\nSELINUXTYPE=targeted\n";
    let cases: &[(&str, Option<bool>, Option<bool>, SelinuxMode)] = &[
        (
            "ro enforcing=0 enforcing=1",
            None,
            Some(false),
            SelinuxMode::Permissive,
        ),
        (
            "ro enforcing=1 enforcing=0",
            None,
            Some(true),
            SelinuxMode::Enforcing,
        ),
        ("ro selinux=0", Some(false), None, SelinuxMode::Disabled),
        (
            "ro selinux=0 selinux=1",
            Some(true),
            None,
            SelinuxMode::Enforcing,
        ),
        (
            "ro selinux=1 selinux=0",
            Some(false),
            None,
            SelinuxMode::Disabled,
        ),
        ("ro quiet", None, None, SelinuxMode::Enforcing),
    ];
    for &(cmdline, kernel_selinux, kernel_enforcing, booted) in cases {
        let (section, _) = inspect(&mode_host("Enforcing", Some(CONFIG), Some(cmdline)));
        let mode = host_mode(&section);
        assert_eq!(mode.kernel_selinux, kernel_selinux, "{cmdline:?}");
        assert_eq!(mode.kernel_enforcing, kernel_enforcing, "{cmdline:?}");
        assert_eq!(mode.booted(), Some(booted), "{cmdline:?}");
    }
}

/// Happy path: full data collection.
#[test]
fn test_selinux_inspector_happy_path() {
    let exec = full_mock();
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = SelinuxInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("selinux inspector should succeed on full fixture set");

    let section = match &output.section {
        SectionData::Selinux(s) => s,
        other => panic!("expected SectionData::Selinux, got {:?}", other),
    };

    // Mode detection: the config and getenforce both say enforcing
    let mode = host_mode(section);
    assert_eq!(mode.configured, Some(SelinuxMode::Enforcing));
    assert_eq!(mode.policy_type.as_deref(), Some("targeted"));
    assert_eq!(mode.running, Some(SelinuxMode::Enforcing));
    assert_eq!(mode.booted(), Some(SelinuxMode::Enforcing));

    // Custom modules
    assert!(
        !section.custom_modules.is_empty(),
        "should find custom modules"
    );
    assert!(
        section.custom_modules.contains(&"myapp".to_string()),
        "should find myapp module"
    );

    // Booleans set persistently, from booleans.local
    let booleans: Vec<(&str, bool)> = section
        .boolean_overrides
        .iter()
        .map(|b| (b.name.as_str(), b.value))
        .collect();
    assert_eq!(
        booleans,
        [("httpd_can_network_connect", true), ("virt_use_nfs", true)]
    );

    // Fcontext rules
    assert!(
        !section.fcontext_rules.is_empty(),
        "should have fcontext rules"
    );

    // Port labels
    assert!(!section.port_labels.is_empty(), "should have port labels");

    // FIPS mode
    assert!(section.fips_mode, "FIPS should be enabled from fixture");

    // Audit rules and PAM configs are not collected here any more. This
    // inspector collected them as `CarryForwardFile`s, which the earlier
    // form of this test asserted; that was item 1.8's defect, because a
    // carry-forward file has no disposition and nothing could decide it.
    // The config walker owns both trees now and
    // `crates/collect/tests/config_test.rs` asserts the categories.
}

/// SELinux disabled -- minimal output (mode is Disabled, fewer fields populated).
#[test]
fn test_selinux_inspector_disabled() {
    let exec = MockExecutor::new()
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_DISABLED.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        // No modules, no booleans via semanage, no fcontext, no ports
        .with_dir("/etc/pam.d", vec![])
        .with_file("/proc/sys/crypto/fips_enabled", "0\n");

    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    // When semanage fails, it falls back to sysfs booleans.
    // If neither works, Degraded is returned.
    let result = SelinuxInspector::new().inspect(&ctx, &NullProgress);

    let section = match &result {
        Ok(output) => match &output.section {
            SectionData::Selinux(s) => s,
            other => panic!("expected Selinux, got {:?}", other),
        },
        Err(InspectorError::Degraded { partial, .. }) => match &partial.section {
            SectionData::Selinux(s) => s,
            other => panic!("expected Selinux in partial, got {:?}", other),
        },
        Err(other) => panic!("unexpected error: {other}"),
    };

    assert_eq!(
        host_mode(section).running,
        Some(SelinuxMode::Disabled),
        "getenforce said Disabled"
    );
    assert!(!section.fips_mode, "FIPS should be disabled");
}

/// No policy store and no semanage: the section degrades, and the
/// runtime values in sysfs are not taken for persistent booleans.
#[test]
fn test_selinux_inspector_degraded_no_semanage() {
    let exec = MockExecutor::new()
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_ENFORCING.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        // No policy store, and semanage commands all return 127
        // Runtime values only
        .with_dir(
            "/sys/fs/selinux/booleans",
            vec![
                "httpd_can_network_connect",
                "virt_use_nfs",
                "container_manage_cgroup",
            ],
        )
        .with_file("/sys/fs/selinux/booleans/httpd_can_network_connect", "1 0")
        .with_file("/sys/fs/selinux/booleans/virt_use_nfs", "1 0")
        .with_file("/sys/fs/selinux/booleans/container_manage_cgroup", "0 1")
        .with_dir("/etc/pam.d", vec![])
        .with_file("/proc/sys/crypto/fips_enabled", FIPS_ENABLED);

    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let result = SelinuxInspector::new().inspect(&ctx, &NullProgress);

    let section = match &result {
        Err(InspectorError::Degraded { partial, .. }) => match &partial.section {
            SectionData::Selinux(s) => s,
            other => panic!("expected Selinux in partial, got {:?}", other),
        },
        other => panic!("expected a degraded section, got {other:?}"),
    };

    assert_eq!(host_mode(section).running, Some(SelinuxMode::Enforcing));
    assert!(
        section.boolean_overrides.is_empty(),
        "sysfs holds runtime values, not persistent ones: {:?}",
        section.boolean_overrides
    );
}

/// Output serializes and deserializes cleanly.
#[test]
fn test_selinux_inspector_json_roundtrip() {
    let exec = full_mock();
    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = SelinuxInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed");

    let section = match &output.section {
        SectionData::Selinux(s) => s,
        other => panic!("expected SectionData::Selinux, got {:?}", other),
    };

    let json = serde_json::to_string_pretty(section).expect("section must serialize to JSON");
    let roundtrip: SelinuxSection =
        serde_json::from_str(&json).expect("JSON must deserialize back");
    let roundtrip_json =
        serde_json::to_string_pretty(&roundtrip).expect("roundtrip must serialize");

    assert_eq!(
        json, roundtrip_json,
        "inspector output must round-trip faithfully through SelinuxSection"
    );
}

// ── Fcontext rule parsing and ordered collection (Task 10) ───────────

/// Builds a `Label` rule with `Disposition::included()` disposition, the
/// collector's default for every rule it emits.
fn label(
    spec: &str,
    file_type: FcontextFileType,
    user: &str,
    role: &str,
    type_: &str,
    level: Option<&str>,
) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.to_string(),
        file_type,
        context: SelinuxContext {
            user: user.to_string(),
            role: role.to_string(),
            type_: type_.to_string(),
            level: level.map(str::to_string),
        },
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

#[test]
fn fcontext_parser_table() {
    let cases: &[(&str, FcontextRule)] = &[
        // the host's padded Label row
        (
            "/srv/www(/.*)?                                     all files          system_u:object_r:httpd_sys_content_t:s0",
            label(
                "/srv/www(/.*)?",
                FcontextFileType::All,
                "system_u",
                "object_r",
                "httpd_sys_content_t",
                Some("s0"),
            ),
        ),
        // <<None>> -> Unlabel; "regular file" -> RegularFile
        (
            "/srv/private(/.*)?                                 regular file       <<None>>",
            FcontextRule::Unlabel {
                spec: "/srv/private(/.*)?".into(),
                file_type: FcontextFileType::RegularFile,
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            },
        ),
        // a user_u:object_r:foo_t:s0-s0:c0 context with the level kept intact
        (
            "/srv/foo(/.*)?                                     all files          user_u:object_r:foo_t:s0-s0:c0",
            label(
                "/srv/foo(/.*)?",
                FcontextFileType::All,
                "user_u",
                "object_r",
                "foo_t",
                Some("s0-s0:c0"),
            ),
        ),
        // "/home1 = /home" -> Equivalence { subject: "/home1", labeled_like: "/home" }
        (
            "/home1 = /home",
            FcontextRule::Equivalence {
                subject: "/home1".into(),
                labeled_like: "/home".into(),
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            },
        ),
        // a stray line -> Unparsed
        (
            "this is not a valid fcontext line",
            FcontextRule::Unparsed {
                raw: "this is not a valid fcontext line".into(),
                hosts: None,
            },
        ),
    ];
    for (line, want) in cases {
        assert_eq!(parse_semanage_line(line), Some(want.clone()), "{line}");
    }
}

#[test]
fn policy_store_forms_and_order() {
    // "-d" flag -> Directory
    assert_eq!(
        parse_file_contexts_local_line(
            "/srv/www(/.*)?  -d  system_u:object_r:httpd_sys_content_t:s0"
        ),
        Some(label(
            "/srv/www(/.*)?",
            FcontextFileType::Directory,
            "system_u",
            "object_r",
            "httpd_sys_content_t",
            Some("s0"),
        )),
    );

    // "--" -> RegularFile
    assert_eq!(
        parse_file_contexts_local_line(
            "/srv/www(/.*)?  --  system_u:object_r:httpd_sys_content_t:s0"
        ),
        Some(label(
            "/srv/www(/.*)?",
            FcontextFileType::RegularFile,
            "system_u",
            "object_r",
            "httpd_sys_content_t",
            Some("s0"),
        )),
    );

    // a file_contexts.subs line -> Equivalence
    assert_eq!(
        parse_file_contexts_subs_line("/home1 /home"),
        Some(FcontextRule::Equivalence {
            subject: "/home1".into(),
            labeled_like: "/home".into(),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
    );

    // A `#`-comment line is skipped (None), in both store files.
    assert_eq!(
        parse_file_contexts_local_line("#/srv/x  -d  system_u:object_r:foo_t:s0"),
        None,
    );
    assert_eq!(parse_file_contexts_subs_line("# myalias"), None);

    // Anything else this shape cannot place becomes Unparsed, not a
    // silent drop -- the preferred source must not lose data the `-l -C`
    // fallback would have kept as Unparsed.
    assert_eq!(
        parse_file_contexts_local_line("a b c d"),
        Some(FcontextRule::Unparsed {
            raw: "a b c d".into(),
            hosts: None,
        }),
        "too many tokens",
    );
    assert_eq!(
        parse_file_contexts_local_line("/srv/x -z system_u:object_r:foo_t:s0"),
        Some(FcontextRule::Unparsed {
            raw: "/srv/x -z system_u:object_r:foo_t:s0".into(),
            hosts: None,
        }),
        "unrecognized flag token",
    );
    assert_eq!(
        parse_file_contexts_local_line("/srv/x -d a:b"),
        Some(FcontextRule::Unparsed {
            raw: "/srv/x -d a:b".into(),
            hosts: None,
        }),
        "context missing the type field",
    );
    assert_eq!(
        parse_file_contexts_subs_line("/home1"),
        Some(FcontextRule::Unparsed {
            raw: "/home1".into(),
            hosts: None,
        }),
        "missing labeled_like token",
    );
    assert_eq!(
        parse_file_contexts_subs_line("/home1 /home extra"),
        Some(FcontextRule::Unparsed {
            raw: "/home1 /home extra".into(),
            hosts: None,
        }),
        "extra token",
    );

    // With file_contexts.local readable the collector runs no `semanage`
    // and sets PolicyStore, and two rules written in the order
    // "/srv/www(/.*)?", "/srv/.*" come out in that order.
    let exec = MockExecutor::new()
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_ENFORCING.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        .with_file(
            "/etc/selinux/targeted/contexts/files/file_contexts.local",
            "/srv/www(/.*)?  system_u:object_r:httpd_sys_content_t:s0\n/srv/.*  system_u:object_r:var_t:s0\n",
        )
        .with_dir("/etc/pam.d", vec![])
        .with_dir("/var/lib/selinux/targeted/active", vec![])
        .with_file("/proc/sys/crypto/fips_enabled", "0\n");

    let source = pkg_source();
    let rpm_state = mock_rpm_state();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output = SelinuxInspector::new()
        .inspect(&ctx, &NullProgress)
        .expect("inspector should succeed with policy store files present");
    let section = match &output.section {
        SectionData::Selinux(s) => s,
        other => panic!("expected Selinux, got {:?}", other),
    };

    assert_eq!(section.fcontext_source, FcontextSource::PolicyStore);
    let specs: Vec<&str> = section
        .fcontext_rules
        .iter()
        .map(|r| match r {
            FcontextRule::Label { spec, .. } => spec.as_str(),
            other => panic!("expected Label, got {:?}", other),
        })
        .collect();
    assert_eq!(
        specs,
        vec!["/srv/www(/.*)?", "/srv/.*"],
        "collected order must match file order, not sorted order"
    );
    assert!(
        !exec
            .command_log()
            .iter()
            .any(|c| c.contains("semanage fcontext")),
        "policy store files present -- collector must not shell out to semanage"
    );

    // With neither store file readable it runs `semanage fcontext -l -C`
    // and sets SemanageList.
    let exec2 = MockExecutor::new()
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_ENFORCING.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        .with_command(
            "chroot / semanage fcontext -l -C",
            ExecResult {
                stdout: SEMANAGE_FCONTEXT.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_dir("/etc/pam.d", vec![])
        .with_dir("/var/lib/selinux/targeted/active", vec![])
        .with_file("/proc/sys/crypto/fips_enabled", "0\n");
    let ctx2 = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec2),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output2 = SelinuxInspector::new()
        .inspect(&ctx2, &NullProgress)
        .expect("inspector should succeed via semanage fallback");
    let section2 = match &output2.section {
        SectionData::Selinux(s) => s,
        other => panic!("expected Selinux, got {:?}", other),
    };
    assert_eq!(section2.fcontext_source, FcontextSource::SemanageList);
    assert!(
        exec2
            .command_log()
            .iter()
            .any(|c| c == "chroot / semanage fcontext -l -C"),
        "neither store file readable -- collector must fall back to semanage"
    );

    // With both file_contexts.local and file_contexts.subs readable, local
    // rules come first and subs rules after -- order is the point of this
    // task and spans both files, not just one (round 1 review, item 4).
    let exec3 = MockExecutor::new()
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_ENFORCING.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        .with_file(
            "/etc/selinux/targeted/contexts/files/file_contexts.local",
            "/srv/www(/.*)?  system_u:object_r:httpd_sys_content_t:s0\n",
        )
        .with_file(
            "/etc/selinux/targeted/contexts/files/file_contexts.subs",
            "/home1 /home\n",
        )
        .with_dir("/etc/pam.d", vec![])
        .with_dir("/var/lib/selinux/targeted/active", vec![])
        .with_file("/proc/sys/crypto/fips_enabled", "0\n");
    let ctx3 = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec3),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output3 = SelinuxInspector::new()
        .inspect(&ctx3, &NullProgress)
        .expect("inspector should succeed with both store files present");
    let section3 = match &output3.section {
        SectionData::Selinux(s) => s,
        other => panic!("expected Selinux, got {:?}", other),
    };
    assert_eq!(section3.fcontext_source, FcontextSource::PolicyStore);
    assert!(
        matches!(
            section3.fcontext_rules.as_slice(),
            [FcontextRule::Label { .. }, FcontextRule::Equivalence { .. }]
        ),
        "local rules must precede subs rules, got {:?}",
        section3.fcontext_rules
    );
    assert!(
        !exec3
            .command_log()
            .iter()
            .any(|c| c.contains("semanage fcontext")),
        "both store files present -- collector must not shell out to semanage"
    );

    // With only file_contexts.subs readable (local unreadable), the
    // collector still takes PolicyStore and does not fall back to
    // semanage. file_contexts.subs_dist is registered with a different
    // equivalence to prove it is never read -- if the collector read it
    // instead of (or in addition to) subs, this assertion would see a
    // second rule or the wrong one.
    let exec4 = MockExecutor::new()
        .with_command(
            "getenforce",
            ExecResult {
                stdout: GETENFORCE_ENFORCING.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_file("/etc/selinux/config", SELINUX_CONFIG)
        .with_file(
            "/etc/selinux/targeted/contexts/files/file_contexts.subs",
            "/home1 /home\n",
        )
        .with_file(
            "/etc/selinux/targeted/contexts/files/file_contexts.subs_dist",
            "/distro1 /distro\n",
        )
        .with_dir("/etc/pam.d", vec![])
        .with_dir("/var/lib/selinux/targeted/active", vec![])
        .with_file("/proc/sys/crypto/fips_enabled", "0\n");
    let ctx4 = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec4),
        rpm_state: Some(&rpm_state),
        baseline_data: None,
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    let output4 = SelinuxInspector::new()
        .inspect(&ctx4, &NullProgress)
        .expect("inspector should succeed with only file_contexts.subs present");
    let section4 = match &output4.section {
        SectionData::Selinux(s) => s,
        other => panic!("expected Selinux, got {:?}", other),
    };
    assert_eq!(section4.fcontext_source, FcontextSource::PolicyStore);
    assert_eq!(
        section4.fcontext_rules,
        vec![FcontextRule::Equivalence {
            subject: "/home1".into(),
            labeled_like: "/home".into(),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }],
        "subs_dist must never be read, only subs"
    );
    assert!(
        !exec4
            .command_log()
            .iter()
            .any(|c| c.contains("semanage fcontext")),
        "subs alone readable -- collector must not shell out to semanage"
    );
}
