//! Integration tests for the Storage inspector.

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::completeness::{SectionData, SourceSystemKind};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::storage::VarDirBacking;
use inspectah_core::types::system::SourceSystem;

/// Standard fixture: /etc/fstab
const FSTAB_FIXTURE: &str = include_str!("../../../testdata/fixtures/storage/fstab");

/// Standard fixture: findmnt --json output
const FINDMNT_FIXTURE: &str = include_str!("../../../testdata/fixtures/storage/findmnt.json");

/// Standard fixture: lvs --reportformat json output
const LVS_FIXTURE: &str = include_str!("../../../testdata/fixtures/storage/lvs.json");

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

/// Build a MockExecutor with the full fixture set: fstab, findmnt, lvs.
fn full_mock() -> MockExecutor {
    MockExecutor::new()
        .with_file("/etc/fstab", FSTAB_FIXTURE)
        .with_command(
            "findmnt --json",
            ExecResult {
                stdout: FINDMNT_FIXTURE.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_command(
            "lvs --reportformat json",
            ExecResult {
                stdout: LVS_FIXTURE.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
}

// ── Test 1: Happy path ───────────────────────────────────────────────

#[test]
fn happy_path() {
    let exec = full_mock();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap();
    let section = match &output.section {
        SectionData::Storage(s) => s,
        other => panic!("expected SectionData::Storage, got {:?}", other),
    };

    // fstab entries parsed (7 non-comment, non-empty lines)
    assert_eq!(section.fstab_entries.len(), 7);
    // A mount is host state and never ships, so no entry offers a
    // decision (spec § 5.3).
    for entry in &section.fstab_entries {
        assert!(
            entry.disposition.is_informational(),
            "{}: {:?}",
            entry.mount_point,
            entry.disposition
        );
    }

    // Check root entry
    let root = section
        .fstab_entries
        .iter()
        .find(|e| e.mount_point == "/")
        .expect("root mount should exist");
    assert_eq!(root.device, "UUID=abc-123");
    assert_eq!(root.fstype, "xfs");

    // NFS entry present
    let nfs = section
        .fstab_entries
        .iter()
        .find(|e| e.fstype == "nfs")
        .expect("NFS entry should exist");
    assert_eq!(nfs.mount_point, "/mnt/nfs");
    assert_eq!(nfs.device, "server:/export");

    // Mount points from findmnt
    assert_eq!(section.mount_points.len(), 6);
    assert!(section.mount_points.iter().any(|m| m.target == "/"));
    assert!(section.mount_points.iter().any(|m| m.target == "/mnt/nfs"));

    // LVM volumes
    assert_eq!(section.lvm_info.len(), 2);
    let data_lv = section
        .lvm_info
        .iter()
        .find(|v| v.lv_name == "data")
        .expect("data LV should exist");
    assert_eq!(data_lv.vg_name, "vg0");
    assert_eq!(data_lv.lv_size, "50.00g");
}

// ── Test 2: Credential detection ─────────────────────────────────────

#[test]
fn credential_detection() {
    let exec = full_mock();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap();
    let section = match &output.section {
        SectionData::Storage(s) => s,
        other => panic!("expected SectionData::Storage, got {:?}", other),
    };

    // CIFS entry has credentials=/etc/cifs-creds
    assert_eq!(section.credential_refs.len(), 1);
    let cred = &section.credential_refs[0];
    assert_eq!(cred.mount_point, "/mnt/cifs");
    assert_eq!(cred.credential_path, "/etc/cifs-creds");
    assert_eq!(cred.source, "fstab");

    // Should also produce a RedactionHint
    assert!(
        !output.redaction_hints.is_empty(),
        "credential reference should produce a redaction hint"
    );
    let hint = &output.redaction_hints[0];
    assert!(hint.path.contains("/etc/fstab"));
    assert!(hint.reason.contains("credential"));
}

// ── Test 3: findmnt failure returns degraded ──────────────────────────

#[test]
fn findmnt_failure_returns_degraded() {
    let exec = MockExecutor::new()
        .with_file("/etc/fstab", FSTAB_FIXTURE)
        .with_command(
            "findmnt --json",
            ExecResult {
                stderr: "findmnt: command failed".into(),
                exit_code: 1,
                ..Default::default()
            },
        );
    // No lvs command — should proceed without

    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let result = StorageInspector::new().inspect(&ctx, &NullProgress);
    match result {
        Err(InspectorError::Degraded { reason, partial }) => {
            assert!(
                reason.contains("findmnt"),
                "reason should mention findmnt, got: {reason}"
            );
            // Partial should have fstab data
            if let SectionData::Storage(s) = &partial.section {
                assert!(
                    !s.fstab_entries.is_empty(),
                    "partial should contain fstab entries"
                );
                assert!(s.mount_points.is_empty(), "mount_points should be empty");
            } else {
                panic!("partial should be Storage section");
            }
        }
        other => panic!("expected Degraded, got {:?}", other),
    }
}

// ── Test 4: Malformed findmnt JSON returns degraded ───────────────────

#[test]
fn malformed_findmnt_json() {
    let exec = MockExecutor::new()
        .with_file("/etc/fstab", FSTAB_FIXTURE)
        .with_command(
            "findmnt --json",
            ExecResult {
                stdout: "{ not valid json".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let result = StorageInspector::new().inspect(&ctx, &NullProgress);
    match result {
        Err(InspectorError::Degraded { reason, partial }) => {
            assert!(
                reason.contains("parse") || reason.contains("JSON") || reason.contains("json"),
                "reason should mention parse error, got: {reason}"
            );
            if let SectionData::Storage(s) = &partial.section {
                assert!(
                    !s.fstab_entries.is_empty(),
                    "partial should contain fstab entries"
                );
            } else {
                panic!("partial should be Storage section");
            }
        }
        other => panic!("expected Degraded, got {:?}", other),
    }
}

// ── Test 5: fstab unreadable returns Failed ──────────────────────────

#[test]
fn fstab_unreadable_returns_failed() {
    // No file registered → read_file returns Err
    let exec = MockExecutor::new();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let result = StorageInspector::new().inspect(&ctx, &NullProgress);
    match result {
        Err(InspectorError::Failed { reason }) => {
            assert!(
                reason.contains("fstab"),
                "reason should mention fstab, got: {reason}"
            );
        }
        other => panic!("expected Failed, got {:?}", other),
    }
}

// ── Test 6: LVM not available proceeds without ───────────────────────

#[test]
fn lvm_not_available() {
    let exec = MockExecutor::new()
        .with_file("/etc/fstab", FSTAB_FIXTURE)
        .with_command(
            "findmnt --json",
            ExecResult {
                stdout: FINDMNT_FIXTURE.into(),
                exit_code: 0,
                ..Default::default()
            },
        );
    // No lvs command registered → MockExecutor returns exit 127

    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap();
    let section = match &output.section {
        SectionData::Storage(s) => s,
        other => panic!("expected SectionData::Storage, got {:?}", other),
    };

    // fstab and findmnt should still work
    assert!(!section.fstab_entries.is_empty());
    assert!(!section.mount_points.is_empty());
    // LVM should be empty (not an error)
    assert!(section.lvm_info.is_empty());
}

// ── Test 7: Empty fstab ──────────────────────────────────────────────

#[test]
fn empty_fstab() {
    let exec = MockExecutor::new()
        .with_file("/etc/fstab", "")
        .with_command(
            "findmnt --json",
            ExecResult {
                stdout: r#"{"filesystems": []}"#.into(),
                exit_code: 0,
                ..Default::default()
            },
        );

    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap();
    let section = match &output.section {
        SectionData::Storage(s) => s,
        other => panic!("expected SectionData::Storage, got {:?}", other),
    };

    assert!(section.fstab_entries.is_empty());
    assert!(section.mount_points.is_empty());
    assert!(section.lvm_info.is_empty());
    assert!(section.credential_refs.is_empty());
}

// ── Test 8: The advisory is built from the classifier's verdicts ──────

/// The inspector runs the classifier over discovered directories and
/// files only the unbacked ones into the advisory.
///
/// Asserted through `inspect()` rather than over hand-built
/// `VarDirectory` values: the two unit tests this replaces re-ran the
/// filter inside the test body, so they held whether or not the
/// inspector called it at all.
#[test]
fn unbacked_directories_reach_the_advisory_and_backed_ones_do_not() {
    let exec = full_mock()
        .with_command(
            "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
            ExecResult {
                stdout: "/var/lib/appone/cache\n/var/lib/pgsql\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_dir("/etc/tmpfiles.d", vec!["appone.conf"])
        .with_file(
            "/etc/tmpfiles.d/appone.conf",
            "d /var/lib/appone/cache 0750 appone appone -\n",
        );
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap();
    let section = match &output.section {
        SectionData::Storage(s) => s,
        other => panic!("expected SectionData::Storage, got {:?}", other),
    };

    let cache = section
        .var_directories
        .iter()
        .find(|d| d.path == "/var/lib/appone/cache")
        .expect("the discovered cache directory should be classified");
    assert_eq!(
        cache.backing,
        Some(VarDirBacking::Tmpfiles {
            conf: "/etc/tmpfiles.d/appone.conf".into(),
            line: "d /var/lib/appone/cache 0750 appone appone -".into(),
        })
    );

    let advisory = section
        .unbacked_var_advisory
        .as_ref()
        .expect("an unbacked directory should raise the advisory");
    assert!(advisory.disposition.is_advisory());
    assert_eq!(advisory.paths, vec!["/var/lib/pgsql".to_string()]);
}

// ── Test 9: Applicability ─────────────────────────────────────────────

#[test]
fn applicability() {
    let inspector = StorageInspector::new();
    assert_eq!(inspector.applicable_to(), &[SourceSystemKind::PackageBased]);
}

// ── Test 10: Insta snapshot ───────────────────────────────────────────

#[test]
fn storage_snapshot() {
    let exec = full_mock();
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };

    let output = StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap();
    let section = match &output.section {
        SectionData::Storage(s) => s,
        other => panic!("expected SectionData::Storage, got {:?}", other),
    };

    insta::assert_json_snapshot!(section);
}

// ── Test 11: Unknown RPM ownership is warned about ───────────────────

/// The owned-set query `rpm_ownership::try_build_rpm_owned_set` runs, as
/// the `MockExecutor` keys it. Its format constant is crate-private; a
/// mismatch here reads as a failed query, which fails the control below.
const OWNED_SET_QUERY: &str = "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]";

/// Run the inspector over `/var/lib/pgsql` with the owned-set query
/// answering `owned_set`.
fn inspect_pgsql(owned_set: ExecResult) -> inspectah_core::traits::inspector::InspectorOutput {
    let exec = full_mock()
        .with_command(
            "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
            ExecResult {
                stdout: "/var/lib/pgsql\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_command(OWNED_SET_QUERY, owned_set);
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    StorageInspector::new()
        .inspect(&ctx, &NullProgress)
        .unwrap()
}

fn ownership_unknown_warned(output: &inspectah_core::traits::inspector::InspectorOutput) -> bool {
    output
        .warnings
        .iter()
        .any(|w| w.inspector == "storage" && w.message.contains("RPM file list could not be read"))
}

/// With the RPM file list unreadable, a directory no tmpfiles.d entry or
/// unit backs still reads as unbacked (the safe direction for one host),
/// and a warning says RPM ownership was not checked. Unreadable covers a
/// failed query and one that exits 0 with no output, as `rpm` does with
/// its database missing.
#[test]
fn var_backing_warns_when_rpm_ownership_is_unavailable() {
    let failed = ExecResult {
        exit_code: 1,
        stderr: "error: rpmdb open failed\n".into(),
        ..Default::default()
    };
    let empty = ExecResult {
        exit_code: 0,
        ..Default::default()
    };
    for owned_query in [failed, empty] {
        let output = inspect_pgsql(owned_query);
        let section = match &output.section {
            SectionData::Storage(s) => s,
            other => panic!("expected SectionData::Storage, got {:?}", other),
        };

        assert_eq!(
            section.var_directories[0].backing,
            Some(VarDirBacking::Unbacked)
        );
        assert!(ownership_unknown_warned(&output), "{:?}", output.warnings);
    }
}

/// Control: with the RPM file list read, no such warning is recorded.
#[test]
fn var_backing_records_no_ownership_warning_when_rpm_ownership_is_read() {
    let output = inspect_pgsql(ExecResult {
        stdout: "0 /usr/bin/bash\n".into(),
        exit_code: 0,
        ..Default::default()
    });

    assert!(!ownership_unknown_warned(&output), "{:?}", output.warnings);
}
