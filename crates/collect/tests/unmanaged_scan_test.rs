//! Integration tests for unmanaged file scanning.
//!
//! Tests `scan_unmanaged_files(, &mut Vec::new())` which catalogs files in /opt, /srv,
//! /usr/local that are not owned by RPM or Tier 1 language packages.

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::nonrpm::scan_unmanaged_files;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::types::nonrpm::FileType;

// ── Helpers ─────────────────────────────────────────────────────────

/// The owned-set query `rpm_ownership::try_build_rpm_owned_set` runs, as
/// the `MockExecutor` keys it. Its format constant is crate-private; a
/// mismatch here reads as a failed query, which fails the controls below.
const OWNED_SET_QUERY: &str = "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]";

/// The owned-set query's answer: these paths, one per line, each in file
/// state 0 (installed).
fn owned_set(paths: &[&str]) -> ExecResult {
    ExecResult {
        stdout: paths.iter().map(|p| format!("0 {p}\n")).collect(),
        exit_code: 0,
        ..Default::default()
    }
}

/// The owned-set query failing, as it does on a host whose rpmdb cannot
/// be opened.
fn owned_set_unreadable() -> ExecResult {
    ExecResult {
        exit_code: 1,
        stderr: "error: rpmdb open failed\n".into(),
        ..Default::default()
    }
}

/// The owned-set query succeeding with no output, as it does on a host
/// whose rpmdb is missing: `rpm` creates an empty one and lists nothing.
fn owned_set_empty() -> ExecResult {
    ExecResult {
        exit_code: 0,
        ..Default::default()
    }
}

/// Build a MockExecutor with common provenance signal fixtures.
///
/// Sets up /etc/machine-id ctime for install-date detection,
/// /proc/mounts for writable-mount detection, empty systemd dirs for
/// service-workdir detection, and an RPM file list that owns nothing
/// under the scan roots. Individual tests override as needed.
fn base_mock() -> MockExecutor {
    MockExecutor::new()
        .with_command(OWNED_SET_QUERY, owned_set(&["/usr/bin/bash"]))
        // Install date: /etc/machine-id ctime.
        .with_command(
            "stat -c %Z /etc/machine-id",
            ExecResult {
                stdout: "1600000000\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        // /proc/mounts: /opt mounted rw.
        .with_command(
            "cat /proc/mounts",
            ExecResult {
                stdout: "rootfs / rootfs rw 0 0\n/dev/sda1 /opt ext4 rw,relatime 0 0\n/dev/sda2 /srv ext4 rw,relatime 0 0\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        // Systemd: no WorkingDirectory entries.
        .with_command(
            "grep -rh WorkingDirectory= /etc/systemd/system",
            ExecResult {
                exit_code: 1,
                ..Default::default()
            },
        )
        .with_command(
            "grep -rh WorkingDirectory= /usr/lib/systemd/system",
            ExecResult {
                exit_code: 1,
                ..Default::default()
            },
        )
        // Default: /srv and /usr/local are empty.
        .with_dir("/srv", vec![])
        .with_dir("/usr/local", vec![])
}

/// Mock stat output for a file with given size and mtime.
fn stat_result(size: u64, mtime: u64) -> ExecResult {
    ExecResult {
        stdout: format!("{size} {mtime}\n"),
        exit_code: 0,
        ..Default::default()
    }
}

/// Mock `file -b` output for an ELF binary.
fn file_elf_result() -> ExecResult {
    ExecResult {
        stdout: "ELF 64-bit LSB executable, x86-64\n".into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// Mock `file -b` output for a config file.
fn file_config_result() -> ExecResult {
    ExecResult {
        stdout: "ASCII text\n".into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// Mock `file -b` output for a script.
fn file_script_result() -> ExecResult {
    ExecResult {
        stdout: "Bourne-Again shell script, ASCII text executable\n".into(),
        exit_code: 0,
        ..Default::default()
    }
}

// ── Test 1: ELF binaries are cataloged with correct file_type ────

#[test]
fn scan_unmanaged_catalogs_elf_binaries() {
    let exec = base_mock()
        .with_dir("/opt", vec!["splunk"])
        .with_dir("/opt/splunk", vec!["bin", "etc"])
        .with_dir("/opt/splunk/bin", vec!["splunkd"])
        .with_dir("/opt/splunk/etc", vec!["config.ini"])
        // splunkd: ELF binary, 50 MB
        .with_command(
            "stat -c %s %Y /opt/splunk/bin/splunkd",
            stat_result(52428800, 1700000000),
        )
        .with_command("file -b /opt/splunk/bin/splunkd", file_elf_result())
        // config.ini: text file, 2 KB
        .with_command(
            "stat -c %s %Y /opt/splunk/etc/config.ini",
            stat_result(2048, 1700000000),
        )
        .with_command("file -b /opt/splunk/etc/config.ini", file_config_result());

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert_eq!(result.total_count, 2, "should catalog 2 files");
    assert_eq!(
        result.total_size,
        52428800 + 2048,
        "total_size should be sum of file sizes"
    );

    let splunkd = result
        .items
        .iter()
        .find(|f| f.path.contains("splunkd"))
        .expect("should find splunkd");
    assert_eq!(splunkd.file_type, FileType::ElfBinary);

    let config = result
        .items
        .iter()
        .find(|f| f.path.contains("config.ini"))
        .expect("should find config.ini");
    assert_eq!(config.file_type, FileType::Config);
}

// ── Test 2: RPM-owned paths are excluded ─────────────────────────

#[test]
fn scan_unmanaged_excludes_rpm_owned_paths() {
    let exec = base_mock()
        .with_dir("/opt", vec!["rh", "myapp"])
        // RPM-owned: /opt/rh/httpd24/root/usr/sbin/httpd
        .with_dir("/opt/rh", vec!["httpd24"])
        .with_dir("/opt/rh/httpd24", vec!["root"])
        .with_dir("/opt/rh/httpd24/root", vec!["usr"])
        .with_dir("/opt/rh/httpd24/root/usr", vec!["sbin"])
        .with_dir("/opt/rh/httpd24/root/usr/sbin", vec!["httpd"])
        .with_command(
            OWNED_SET_QUERY,
            owned_set(&["/opt/rh/httpd24/root/usr/sbin/httpd"]),
        )
        // Not RPM-owned: /opt/myapp/server
        .with_dir("/opt/myapp", vec!["server"])
        .with_command(
            "stat -c %s %Y /opt/myapp/server",
            stat_result(1024, 1700000000),
        )
        .with_command("file -b /opt/myapp/server", file_elf_result());

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert_eq!(
        result.items.len(),
        1,
        "should only contain non-RPM-owned file"
    );
    assert!(
        result.items[0].path.contains("myapp/server"),
        "should contain /opt/myapp/server, got: {}",
        result.items[0].path
    );
}

// ── Test 3: Tier 1 language paths are excluded ───────────────────

#[test]
fn scan_unmanaged_excludes_tier1_language_paths() {
    let exec = base_mock()
        .with_dir("/opt", vec!["myapp"])
        .with_dir("/opt/myapp", vec!["venv", "server"])
        // venv dir contains a python binary -- claimed by Tier 1
        .with_dir("/opt/myapp/venv", vec!["bin"])
        .with_dir("/opt/myapp/venv/bin", vec!["python"])
        .with_command(
            "stat -c %s %Y /opt/myapp/venv/bin/python",
            stat_result(4096, 1700000000),
        )
        .with_command("file -b /opt/myapp/venv/bin/python", file_elf_result())
        // server: ELF binary -- unclaimed
        .with_command(
            "stat -c %s %Y /opt/myapp/server",
            stat_result(1024, 1700000000),
        )
        .with_command("file -b /opt/myapp/server", file_elf_result());

    // Tier 1 claims /opt/myapp/venv
    let language_env_paths = vec!["/opt/myapp/venv".to_string()];
    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &language_env_paths,
        &[],
        &mut Vec::new(),
    );

    assert_eq!(result.items.len(), 1, "should only contain unclaimed file");
    assert!(
        result.items[0].path.contains("server"),
        "should contain server, got: {}",
        result.items[0].path
    );
}

// ── Test 4: --exclude-path filters are applied ───────────────────

#[test]
fn scan_unmanaged_applies_exclude_paths() {
    let exec = base_mock()
        .with_dir("/opt", vec!["splunk", "datadog"])
        .with_dir("/opt/splunk", vec!["bin"])
        .with_dir("/opt/splunk/bin", vec!["splunkd"])
        .with_command(
            "stat -c %s %Y /opt/splunk/bin/splunkd",
            stat_result(1024, 1700000000),
        )
        .with_command("file -b /opt/splunk/bin/splunkd", file_elf_result())
        .with_dir("/opt/datadog", vec!["agent"])
        .with_dir("/opt/datadog/agent", vec!["dd-agent"])
        .with_command(
            "stat -c %s %Y /opt/datadog/agent/dd-agent",
            stat_result(2048, 1700000000),
        )
        .with_command("file -b /opt/datadog/agent/dd-agent", file_elf_result());

    let exclude = vec!["/opt/datadog".to_string()];
    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &exclude,
        &mut Vec::new(),
    );

    assert_eq!(result.items.len(), 1, "should exclude /opt/datadog paths");
    assert!(
        result.items[0].path.contains("splunk"),
        "should only contain splunk files"
    );
}

// ── Test 4b: path lists match on a path boundary ─────────────────

#[test]
fn scan_unmanaged_path_lists_match_on_path_boundary() {
    // An entry covers the path itself and everything under it, never a
    // sibling that merely shares its leading characters.
    // `/opt/app-link` is a sibling symlink, so the symlink branch's own
    // filter calls are held to the same boundary as the directory and
    // regular-file branches.
    let exec = base_mock()
        .with_dir("/opt", vec!["app", "app-data", "app.conf", "app-link"])
        .with_dir("/opt/app", vec!["bin"])
        .with_dir("/opt/app/bin", vec!["x"])
        .with_dir("/opt/app-data", vec!["y"])
        .with_command(
            "test -L /opt/app-link",
            ExecResult {
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_link("/opt/app-link", "/opt/app/bin/x");
    let exec = [
        "/opt/app/bin/x",
        "/opt/app-data/y",
        "/opt/app.conf",
        "/opt/app-link",
    ]
    .iter()
    .fold(exec, |exec, path| {
        exec.with_command(
            &format!("stat -c %s %Y {path}"),
            stat_result(1024, 1700000000),
        )
        .with_command(&format!("file -b {path}"), file_config_result())
    });

    // The no-filter case proves the fixture reports `/opt/app/bin/x` at
    // all, so the filtered cases are not passing vacuously.
    let everything: &[&str] = &[
        "/opt/app-data/y",
        "/opt/app-link",
        "/opt/app.conf",
        "/opt/app/bin/x",
    ];
    let not_hidden: &[&str] = &["/opt/app-data/y", "/opt/app-link", "/opt/app.conf"];
    let cases: &[(&[&str], &[&str], &[&str])] = &[
        (&[], &[], everything),
        (&["/opt/app"], &[], not_hidden),
        (&["/opt/app/"], &[], not_hidden),
        (&[], &["/opt/app"], not_hidden),
        (&[], &["/opt/app/"], not_hidden),
    ];
    for (exclude, language_envs, expected) in cases {
        let exclude: Vec<String> = exclude.iter().map(|s| s.to_string()).collect();
        let language_envs: Vec<String> = language_envs.iter().map(|s| s.to_string()).collect();
        let result = scan_unmanaged_files(
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            &language_envs,
            &exclude,
            &mut Vec::new(),
        );
        let mut paths: Vec<&str> = result.items.iter().map(|i| i.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths, *expected,
            "exclude {exclude:?}, language envs {language_envs:?}"
        );
    }

    // The link must reach the symlink branch, not fall through to the
    // regular-file branch, or the cases above would not cover it.
    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );
    let link = result
        .items
        .iter()
        .find(|i| i.path == "/opt/app-link")
        .expect("no-filter scan reports /opt/app-link");
    assert_eq!(link.file_type, FileType::Symlink);
    assert_eq!(link.link_target, "/opt/app/bin/x");
}

// ── Test 5: /var is NOT a scan root ──────────────────────────────

#[test]
fn scan_unmanaged_does_not_scan_var() {
    // Even if /var/lib/myapp exists, it should not be scanned.
    // /var is not in UNMANAGED_SCAN_ROOTS.
    let exec = base_mock()
        .with_dir("/opt", vec![])
        // /var exists but should not be touched
        .with_dir("/var", vec!["lib"])
        .with_dir("/var/lib", vec!["myapp"])
        .with_dir("/var/lib/myapp", vec!["data.db"]);

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert!(
        result.items.is_empty(),
        "/var should not be scanned -- only /opt, /srv, /usr/local are scan roots"
    );
    assert_eq!(result.total_count, 0);
    assert_eq!(result.total_size, 0);
}

// ── Test 6: Script classification ────────────────────────────────

#[test]
fn scan_unmanaged_classifies_scripts() {
    let exec = base_mock()
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["run.sh"])
        .with_command(
            "stat -c %s %Y /opt/app/run.sh",
            stat_result(512, 1700000000),
        )
        .with_command("file -b /opt/app/run.sh", file_script_result());

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert_eq!(result.items.len(), 1);
    assert_eq!(
        result.items[0].file_type,
        FileType::Script,
        "should classify as Script"
    );
}

// ── Test 7: Mutability signal ────────────────────────────────────

#[test]
fn scan_unmanaged_computes_mutability_signal() {
    // File mtime (1700000000) is newer than install date (1600000000)
    // => mutable == true
    let exec = base_mock()
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["data.log"])
        .with_command(
            "stat -c %s %Y /opt/app/data.log",
            stat_result(256, 1700000000), // mtime > install date (1600000000)
        )
        .with_command("file -b /opt/app/data.log", file_config_result());

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert_eq!(result.items.len(), 1);
    assert!(
        result.items[0].provenance.mutable,
        "file newer than install date should be mutable"
    );
}

// ── Test 8: Writable mount signal ────────────────────────────────

#[test]
fn scan_unmanaged_computes_writable_mount_signal() {
    // /proc/mounts has /opt mounted rw (from base_mock)
    let exec = base_mock()
        .with_dir("/opt", vec!["app"])
        .with_dir("/opt/app", vec!["server"])
        .with_command(
            "stat -c %s %Y /opt/app/server",
            stat_result(1024, 1700000000),
        )
        .with_command("file -b /opt/app/server", file_elf_result());

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert_eq!(result.items.len(), 1);
    assert!(
        result.items[0].provenance.writable_mount,
        "file on /opt (rw) should have writable_mount == true"
    );
}

// ── Test 9: Service working directory signal ─────────────────────

#[test]
fn scan_unmanaged_computes_service_working_dir_signal() {
    let exec = base_mock()
        // Override systemd grep to return a WorkingDirectory.
        .with_command(
            "grep -rh WorkingDirectory= /etc/systemd/system",
            ExecResult {
                stdout: "WorkingDirectory=/opt/myapp\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_dir("/opt", vec!["myapp"])
        .with_dir("/opt/myapp", vec!["data.log"])
        .with_command(
            "stat -c %s %Y /opt/myapp/data.log",
            stat_result(128, 1700000000),
        )
        .with_command("file -b /opt/myapp/data.log", file_config_result());

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    assert_eq!(result.items.len(), 1);
    assert!(
        result.items[0].provenance.service_working_dir,
        "file under WorkingDirectory should have service_working_dir == true"
    );
}

// ── Test 10: The /usr walk needs the RPM file list ───────────────

/// Whether `warnings` says the /usr walk was skipped for lack of RPM
/// ownership.
fn usr_walk_skipped(warnings: &[inspectah_core::types::warnings::Warning]) -> bool {
    warnings.iter().any(|w| {
        w.inspector == "unmanaged_files"
            && w.message.contains("/usr unmanaged file scan was skipped")
    })
}

/// With the RPM file list unreadable, the /usr walk does not run: no
/// /usr entry is reported on a guess, and a warning says the scan was
/// skipped. Unreadable covers a failed query and an empty answer.
#[test]
fn usr_walk_is_skipped_with_a_warning_when_rpm_ownership_is_unavailable() {
    for owned_query in [owned_set_unreadable(), owned_set_empty()] {
        let exec = base_mock()
            .with_dir("/opt", vec![])
            .with_dir("/usr", vec!["bin"])
            .with_dir("/usr/bin", vec!["bash"])
            .with_file("/usr/bin/bash", "bash\n")
            .with_command(OWNED_SET_QUERY, owned_query);
        let mut warnings = Vec::new();

        let result = scan_unmanaged_files(
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            &[],
            &[],
            &mut warnings,
        );

        assert!(result.usr_entries.is_empty(), "{:?}", result.usr_entries);
        assert!(result.items.is_empty(), "{:?}", result.items);
        assert!(usr_walk_skipped(&warnings), "{warnings:?}");
    }
}

/// Control: with the RPM file list read, no skip warning is recorded, and
/// the walk reads the /usr the executor presents, never the test
/// machine's own: the mock's unowned file is reported with its size, its
/// owned neighbour is not, and the Tier 2 root `/usr/local` is left to
/// the other walk.
#[test]
fn usr_walk_reads_the_executor_usr_when_rpm_ownership_is_read() {
    let exec = base_mock()
        .with_dir("/opt", vec![])
        .with_dir("/usr", vec!["bin", "local"])
        .with_dir("/usr/bin", vec!["bash", "acme-stray"])
        .with_file("/usr/bin/bash", "bash\n")
        .with_file("/usr/bin/acme-stray", "stray\n")
        .with_dir("/usr/local", vec!["tool"])
        .with_file("/usr/local/tool", "tool\n")
        .with_command(
            OWNED_SET_QUERY,
            owned_set(&["/usr", "/usr/bin", "/usr/bin/bash", "/usr/local"]),
        );
    let mut warnings = Vec::new();

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut warnings,
    );

    let entries: Vec<(&str, u64)> = result
        .usr_entries
        .iter()
        .map(|e| (e.path.as_str(), e.total_size_bytes))
        .collect();
    assert_eq!(entries, vec![("/usr/bin/acme-stray", 6)]);
    assert!(!usr_walk_skipped(&warnings), "{warnings:?}");
}

// ── Test 11: The /opt, /srv, /usr/local walk needs the RPM file list ─

/// `rpm -qf`'s answer for every path once the rpmdb cannot be opened: it
/// cannot tell that apart from a file no package owns, and says so.
fn rpm_qf_on_unreadable_rpmdb() -> ExecResult {
    ExecResult {
        stdout: "file /opt/acme/agent is not owned by any package\n".into(),
        stderr: "error: cannot open Packages database in /var/lib/rpm\n".into(),
        exit_code: 1,
    }
}

/// Whether `warnings` says the /opt, /srv and /usr/local walk was skipped
/// for lack of RPM ownership.
fn tier2_walk_skipped(warnings: &[inspectah_core::types::warnings::Warning]) -> bool {
    warnings.iter().any(|w| {
        w.inspector == "unmanaged_files"
            && w.message
                .contains("unmanaged file scan of /opt, /srv and /usr/local was skipped")
    })
}

/// A host with a third-party package's files under every scan root: a regular
/// file and a symlink in each, all of them RPM-owned, and every stat and
/// type check answered so nothing but ownership keeps them out.
fn acme_host() -> MockExecutor {
    let mut exec = base_mock();
    for root in ["/opt", "/srv", "/usr/local"] {
        let dir = format!("{root}/acme");
        let file = format!("{dir}/agent");
        let link = format!("{dir}/agent-link");
        exec = exec
            .with_dir(root, vec!["acme"])
            .with_dir(&dir, vec!["agent", "agent-link"])
            .with_file(&file, "agent\n")
            .with_link(&link, &file)
            .with_command(&format!("test -L {link}"), ExecResult::default())
            .with_command(&format!("rpm -qf {file}"), rpm_qf_on_unreadable_rpmdb())
            .with_command(&format!("rpm -qf {link}"), rpm_qf_on_unreadable_rpmdb())
            .with_command(
                &format!("stat -c %s %Y {file}"),
                stat_result(1024, 1700000000),
            )
            .with_command(
                &format!("stat -c %s %Y {link}"),
                stat_result(30, 1700000000),
            )
            .with_command(&format!("file -b {file}"), file_elf_result());
    }
    exec
}

/// With the RPM file list unreadable, nothing under /opt, /srv or
/// /usr/local is reported, so nothing is bundled, neither files nor
/// symlinks, and a warning says the scan was skipped. `rpm -qf` answers
/// as it does on such a host, so a walk that still asked it would report
/// every file. Unreadable covers a failed query and an empty answer.
#[test]
fn tier2_walk_is_skipped_with_a_warning_when_rpm_ownership_is_unavailable() {
    for owned_query in [owned_set_unreadable(), owned_set_empty()] {
        let exec = acme_host().with_command(OWNED_SET_QUERY, owned_query);
        let mut warnings = Vec::new();

        let result = scan_unmanaged_files(
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            &[],
            &[],
            &mut warnings,
        );

        assert!(result.items.is_empty(), "{:?}", result.items);
        assert!(result.withheld.is_empty(), "{:?}", result.withheld);
        assert_eq!(result.total_count, 0);
        assert_eq!(result.total_size, 0);
        assert!(tier2_walk_skipped(&warnings), "{warnings:?}");
        assert!(usr_walk_skipped(&warnings), "{warnings:?}");
    }
}

/// Control: with the RPM file list read, an owned file and an owned link
/// are skipped while their unowned neighbours are reported, under each
/// scan root, and no skip warning is recorded.
#[test]
fn tier2_walk_skips_owned_entries_and_reports_unowned_ones_when_ownership_is_read() {
    let mut exec = acme_host();
    let mut owned = Vec::new();
    for root in ["/opt", "/srv", "/usr/local"] {
        let dir = format!("{root}/acme");
        owned.push(format!("{dir}/agent"));
        owned.push(format!("{dir}/agent-link"));
        let tool = format!("{dir}/tool");
        let tool_link = format!("{dir}/tool-link");
        exec = exec
            .with_dir(&dir, vec!["agent", "agent-link", "tool", "tool-link"])
            .with_file(&tool, "tool\n")
            .with_link(&tool_link, &format!("{dir}/agent"))
            .with_command(&format!("test -L {tool_link}"), ExecResult::default())
            .with_command(
                &format!("stat -c %s %Y {tool}"),
                stat_result(512, 1700000000),
            )
            .with_command(
                &format!("stat -c %s %Y {tool_link}"),
                stat_result(30, 1700000000),
            )
            .with_command(&format!("file -b {tool}"), file_script_result());
    }
    let owned: Vec<&str> = owned.iter().map(String::as_str).collect();
    let exec = exec.with_command(OWNED_SET_QUERY, owned_set(&owned));
    let mut warnings = Vec::new();

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut warnings,
    );

    let mut reported: Vec<(&str, &FileType)> = result
        .items
        .iter()
        .map(|i| (i.path.as_str(), &i.file_type))
        .collect();
    reported.sort_by_key(|(path, _)| *path);
    // A link someone made to a packaged file is not itself packaged.
    assert_eq!(
        reported,
        vec![
            ("/opt/acme/tool", &FileType::Script),
            ("/opt/acme/tool-link", &FileType::Symlink),
            ("/srv/acme/tool", &FileType::Script),
            ("/srv/acme/tool-link", &FileType::Symlink),
            ("/usr/local/acme/tool", &FileType::Script),
            ("/usr/local/acme/tool-link", &FileType::Symlink),
        ]
    );
    assert!(!tier2_walk_skipped(&warnings), "{warnings:?}");
    // The walk reads ownership from the one query, never per file.
    let per_file: Vec<String> = exec
        .command_log()
        .into_iter()
        .filter(|c| c.starts_with("rpm -qf "))
        .collect();
    assert!(per_file.is_empty(), "{per_file:?}");
}

/// RPM records a file by the path it installed it at, and the walk can
/// reach that directory by another spelling. As `rpm -qf` does, ownership
/// matches with the directory spelled through a symlink either way round:
/// RPM recording the link's spelling while the walk reaches the real
/// directory, and RPM recording the real directory while the walk reaches
/// it through a linked scan root.
#[test]
fn tier2_ownership_matches_through_a_symlinked_directory_either_way() {
    // `/srv/data` links to `/opt/data`; RPM recorded `/srv/data/owned`.
    let link_recorded = base_mock()
        .with_dir("/opt", vec!["data"])
        .with_dir("/opt/data", vec!["owned", "mine"])
        .with_file("/opt/data/owned", "x\n")
        .with_file("/opt/data/mine", "y\n")
        .with_dir("/srv", vec!["data"])
        .with_link("/srv/data", "/opt/data")
        .with_command("test -L /srv/data", ExecResult::default())
        .with_command(OWNED_SET_QUERY, owned_set(&["/srv/data/owned"]));
    // `/usr/local` is a link to `/var/usrlocal`; RPM recorded the real
    // directory's spelling.
    let real_recorded = base_mock()
        .with_dir("/opt", vec![])
        .with_link("/usr/local", "/var/usrlocal")
        .with_dir("/usr/local", vec!["owned", "mine"])
        .with_dir("/var/usrlocal", vec!["owned", "mine"])
        .with_file("/var/usrlocal/owned", "x\n")
        .with_file("/var/usrlocal/mine", "y\n")
        .with_command(OWNED_SET_QUERY, owned_set(&["/var/usrlocal/owned"]));

    let cases: [(&str, &MockExecutor, &[&str]); 2] = [
        (
            "link recorded",
            &link_recorded,
            &["/opt/data/mine", "/srv/data"],
        ),
        ("real recorded", &real_recorded, &["/usr/local/mine"]),
    ];
    for (name, exec, expected) in cases {
        let result = scan_unmanaged_files(
            &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            &[],
            &[],
            &mut Vec::new(),
        );
        let mut paths: Vec<&str> = result.items.iter().map(|i| i.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, expected, "{name}");
    }
}

/// Regression: a package can list a path it never installed (file state
/// 2, not installed: `--excludepath`, `--excludedocs`, `%_install_langs`).
/// `rpm -qf` does not match such a path, so a file someone later created
/// there is theirs and is reported, while the installed file beside it is
/// still skipped.
#[test]
fn tier2_walk_reports_a_path_rpm_lists_but_never_installed() {
    let exec = base_mock()
        .with_dir("/opt", vec!["acme"])
        .with_dir("/opt/acme", vec!["agent", "app.conf"])
        .with_file("/opt/acme/agent", "agent\n")
        .with_file("/opt/acme/app.conf", "conf\n")
        .with_command(
            OWNED_SET_QUERY,
            ExecResult {
                stdout: "0 /opt/acme\n0 /opt/acme/agent\n2 /opt/acme/app.conf\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

    let result = scan_unmanaged_files(
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        &[],
        &[],
        &mut Vec::new(),
    );

    let paths: Vec<&str> = result.items.iter().map(|i| i.path.as_str()).collect();
    assert_eq!(paths, vec!["/opt/acme/app.conf"]);
}

/// `/srv/acme` is bind-mounted at `/opt/acme`: one directory under two
/// spellings, with no link to resolve. As `rpm -qf` does, ownership
/// matches by the directory's device and inode and the entry's own name,
/// so the packaged agent is reported under neither spelling, whichever
/// one RPM recorded, while the unowned file beside it is reported.
#[test]
fn tier2_ownership_matches_through_a_directory_bind_mount() {
    const BIND_MOUNT_ID: u64 = 2;
    for recorded in ["/srv/acme/agent", "/opt/acme/agent"] {
        let exec = base_mock()
            .with_dir("/opt", vec!["acme"])
            .with_dir("/opt/acme", vec!["agent", "mine"])
            .with_bind_mount("/opt/acme", "/srv/acme", BIND_MOUNT_ID)
            .with_file("/opt/acme/agent", "agent\n")
            .with_file("/opt/acme/mine", "mine\n")
            .with_dir("/srv", vec!["acme"])
            .with_dir("/srv/acme", vec!["agent", "mine"])
            .with_file("/srv/acme/agent", "agent\n")
            .with_file("/srv/acme/mine", "mine\n")
            .with_command(OWNED_SET_QUERY, owned_set(&[recorded]));

        let result = scan_unmanaged_files(
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            &[],
            &[],
            &mut Vec::new(),
        );

        let paths: Vec<&str> = result.items.iter().map(|i| i.path.as_str()).collect();
        assert!(
            paths.contains(&"/opt/acme/mine"),
            "RPM records {recorded}: {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.ends_with("/agent")),
            "RPM records {recorded}: {paths:?}"
        );
    }
}
