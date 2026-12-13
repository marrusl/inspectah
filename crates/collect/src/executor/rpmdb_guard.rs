//! Keeps a scan from writing a new rpm database to the host.
//!
//! Run as root against a host whose rpm database is missing, every rpm
//! query and every dnf command, `dnf --version` included, creates a new,
//! empty database where `%_dbpath` points and exits 0 (measured on RHEL
//! 9.8 with rpm 4.16 and RHEL 10.2 with rpm 4.19, 2026-12-13). A scan
//! is read-only, so [`RpmDbGuard`] checks once that the database is
//! there and, when it is not, runs no command that opens it. Each caller
//! then sees a failed command and takes its own unknown path; the guard's
//! [`warning`](RpmDbGuard::warning) says why, once.

use inspectah_core::traits::executor::{
    ExecResult, Executor, FileKind, FileMagic, FileMetadata, HostRead,
};
use inspectah_core::types::warnings::{WARNING_CODE_KEY, Warning, WarningSeverity};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Asks rpm where its database is and which backend reads it. `--eval`
/// expands macros without opening the database (measured: it creates
/// nothing when the database is missing).
const DATABASE_LOCATION_QUERY: &[&str] = &["--eval", "%{_dbpath} %{_db_backend}"];

/// Commands that open the rpm database, and so create it when it is
/// missing. rpm and dnf were measured; yum is dnf on every release that
/// ships dnf, and dnf5 opens it through the same library.
const DATABASE_COMMANDS: &[&str] = &["rpm", "dnf", "dnf5", "yum"];

/// The exit code of a command the guard did not run.
const NOT_RUN_EXIT: i32 = 1;

/// The warning code consumers match on.
pub const RPM_DATABASE_MISSING_CODE: &str = "rpm_database_missing";

/// The file a backend keeps its packages in, for the backends that create
/// one: `bdb_ro` and `dummy` never write, so nothing is checked for them.
fn database_file(backend: &str) -> Option<&'static str> {
    match backend {
        "sqlite" => Some("rpmdb.sqlite"),
        "bdb" => Some("Packages"),
        "ndb" => Some("Packages.db"),
        _ => None,
    }
}

/// An executor that runs no rpm or dnf command when the host's rpm
/// database is missing, and passes everything else to `inner`. The scan
/// wraps the real executor in it before the machine-state read gate, so
/// every collector's command goes through it.
pub struct RpmDbGuard<'a> {
    inner: &'a dyn HostRead,
    /// The database file rpm would open, when it does not exist.
    missing: Option<PathBuf>,
}

impl<'a> RpmDbGuard<'a> {
    /// Wraps `inner`, asking rpm once where its database is and checking
    /// that file under the executor's host root. When rpm cannot say, or
    /// names a backend that never writes, nothing is blocked: a host with
    /// no rpm to run has nothing it could write.
    pub fn new(inner: &'a dyn HostRead) -> Self {
        let missing = missing_database(inner);
        Self { inner, missing }
    }

    /// The database file rpm would open, when it is missing.
    pub fn missing_database(&self) -> Option<&Path> {
        self.missing.as_deref()
    }

    /// The scan's one warning that no rpm or dnf command ran, when the
    /// database is missing.
    pub fn warning(&self) -> Option<Warning> {
        let path = self.missing.as_ref()?;
        Some(Warning {
            inspector: "rpm".into(),
            message: format!(
                "The rpm database was not found at {}, so no rpm or dnf command was run: \
                 run against a missing database, rpm creates a new empty one, and a scan \
                 does not write to the host. Installed packages, package file ownership \
                 and package verification are unknown.",
                path.display()
            ),
            severity: Some(WarningSeverity::Warning),
            extra: HashMap::from([(
                WARNING_CODE_KEY.into(),
                serde_json::Value::String(RPM_DATABASE_MISSING_CODE.into()),
            )]),
        })
    }

    /// The result for `cmd` when the guard does not run it.
    fn refusal(&self, cmd: &str, args: &[&str]) -> Option<ExecResult> {
        let path = self.missing.as_ref()?;
        opens_rpm_database(cmd, args).then(|| ExecResult {
            stderr: format!(
                "not run: the rpm database {} is missing, and {cmd} would create it",
                path.display()
            ),
            exit_code: NOT_RUN_EXIT,
            ..Default::default()
        })
    }
}

/// The database file `%_dbpath` and `%_db_backend` name under the host
/// root, when it does not exist.
fn missing_database(exec: &dyn Executor) -> Option<PathBuf> {
    let result = exec.run("rpm", DATABASE_LOCATION_QUERY);
    if !result.success() {
        return None;
    }
    let mut fields = result.stdout.split_whitespace();
    let (dbpath, backend) = (fields.next()?, fields.next()?);
    let file = database_file(backend)?;
    let path = exec
        .host_root()
        .join(dbpath.trim_start_matches('/'))
        .join(file);
    (!exec.file_exists(&path)).then_some(path)
}

/// Whether `cmd args` runs a program that opens the rpm database,
/// directly or as `env NAME=value ... program`.
fn opens_rpm_database(cmd: &str, args: &[&str]) -> bool {
    let is_database_command = |program: &str| {
        Path::new(program)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| DATABASE_COMMANDS.contains(&name))
    };
    if is_database_command(cmd) {
        return true;
    }
    Path::new(cmd).file_name().and_then(|name| name.to_str()) == Some("env")
        && args
            .iter()
            .find(|arg| !arg.starts_with('-') && !arg.contains('='))
            .is_some_and(|program| is_database_command(program))
}

impl Executor for RpmDbGuard<'_> {
    fn run(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.refusal(cmd, args)
            .unwrap_or_else(|| self.inner.run(cmd, args))
    }

    fn run_with_timeout(&self, cmd: &str, args: &[&str], timeout: Duration) -> ExecResult {
        self.refusal(cmd, args)
            .unwrap_or_else(|| self.inner.run_with_timeout(cmd, args, timeout))
    }

    fn run_passthrough_stderr(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.refusal(cmd, args)
            .unwrap_or_else(|| self.inner.run_passthrough_stderr(cmd, args))
    }

    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult {
        self.refusal(cmd, args)
            .unwrap_or_else(|| self.inner.run_with_line_callback(cmd, args, on_stderr_line))
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.inner.read_file(path)
    }

    fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>> {
        self.inner.read_file_bytes(path, max)
    }

    fn file_magic(&self, path: &Path) -> io::Result<FileMagic> {
        self.inner.file_magic(path)
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.inner.file_exists(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        self.inner.read_dir(path)
    }

    fn read_dir_strict(&self, path: &Path) -> io::Result<Vec<String>> {
        self.inner.read_dir_strict(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<String> {
        self.inner.read_link(path)
    }

    fn file_kind(&self, path: &Path) -> io::Result<FileKind> {
        self.inner.file_kind(path)
    }

    fn host_root(&self) -> &Path {
        self.inner.host_root()
    }

    fn resolve_final_target(&self, path: &Path) -> io::Result<PathBuf> {
        self.inner.resolve_final_target(path)
    }

    fn file_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.inner.file_metadata(path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.inner.symlink_metadata(path)
    }
}

impl HostRead for RpmDbGuard<'_> {
    fn read_head(&self, path: &Path, n: usize) -> io::Result<Vec<u8>> {
        self.inner.read_head(path, n)
    }

    fn open_regular(&self, path: &Path) -> io::Result<(FileMetadata, Box<dyn io::Read + '_>)> {
        self.inner.open_regular(path)
    }

    fn read_dir_raw(&self, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
        self.inner.read_dir_raw(path)
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + '_>> {
        self.inner.open_read(path)
    }

    fn mount_id(&self, path: &Path) -> Option<u64> {
        self.inner.mount_id(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;

    const LOCATION_QUERY: &str = "rpm --eval %{_dbpath} %{_db_backend}";
    const SQLITE_DB: &str = "/var/lib/rpm/rpmdb.sqlite";

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    /// A host whose rpm keeps a sqlite database in /var/lib/rpm, where
    /// every rpm, dnf and env command succeeds.
    fn host() -> MockExecutor {
        MockExecutor::new()
            .with_command(LOCATION_QUERY, ok("/var/lib/rpm sqlite\n"))
            .with_command_prefix("rpm ", ok("bash\n"))
            .with_command_prefix("dnf", ok("4.20.0\n"))
            .with_command_prefix("env ", ok(""))
            .with_command_prefix("systemctl ", ok(""))
    }

    /// Every way a collector runs a command, with one database command
    /// and one other.
    fn run_each(guard: &RpmDbGuard<'_>) {
        guard.run("rpm", &["-qa"]);
        guard.run_with_timeout("dnf", &["makecache"], Duration::from_secs(1));
        guard.run_passthrough_stderr("/usr/bin/rpm", &["-Va"]);
        guard.run_with_line_callback("dnf", &["--version"], &mut |_| {});
        guard.run("env", &["DNF_VAR_x=1", "dnf", "-C", "repoquery"]);
        guard.run("systemctl", &["list-unit-files"]);
    }

    #[test]
    fn a_missing_database_runs_no_rpm_or_dnf_command() {
        let exec = host();
        let guard = RpmDbGuard::new(&exec);
        run_each(&guard);
        assert_eq!(
            exec.command_log(),
            [LOCATION_QUERY, "systemctl list-unit-files"],
            "only the location query and the unrelated command run"
        );
        assert_eq!(guard.missing_database(), Some(Path::new(SQLITE_DB)));
        let refused = guard.run("rpm", &["-qa"]);
        assert_eq!(refused.exit_code, NOT_RUN_EXIT);
        assert!(refused.stdout.is_empty());
    }

    #[test]
    fn a_present_database_runs_every_command() {
        let exec = host().with_file(SQLITE_DB, "");
        let guard = RpmDbGuard::new(&exec);
        run_each(&guard);
        assert_eq!(
            exec.command_log(),
            [
                LOCATION_QUERY,
                "rpm -qa",
                "dnf makecache",
                "/usr/bin/rpm -Va",
                "dnf --version",
                "env DNF_VAR_x=1 dnf -C repoquery",
                "systemctl list-unit-files",
            ]
        );
        assert_eq!(guard.missing_database(), None);
        assert_eq!(guard.warning(), None);
    }

    #[test]
    fn the_warning_names_the_missing_file_once() {
        let exec = host();
        let guard = RpmDbGuard::new(&exec);
        let warning = guard.warning().expect("a missing database is warned about");
        assert_eq!(warning.inspector, "rpm");
        assert_eq!(warning.code(), Some(RPM_DATABASE_MISSING_CODE));
        assert_eq!(warning.severity, Some(WarningSeverity::Warning));
        assert!(warning.message.contains(SQLITE_DB), "{}", warning.message);
    }

    #[test]
    fn the_backend_names_the_file_checked() {
        struct Case {
            location: &'static str,
            present: Option<&'static str>,
            missing: Option<&'static str>,
        }
        let cases = [
            Case {
                location: "/usr/lib/sysimage/rpm sqlite",
                present: None,
                missing: Some("/usr/lib/sysimage/rpm/rpmdb.sqlite"),
            },
            Case {
                location: "/usr/lib/sysimage/rpm sqlite",
                present: Some("/usr/lib/sysimage/rpm/rpmdb.sqlite"),
                missing: None,
            },
            // A leftover bdb file does not stand for the sqlite one rpm opens.
            Case {
                location: "/var/lib/rpm sqlite",
                present: Some("/var/lib/rpm/Packages"),
                missing: Some(SQLITE_DB),
            },
            Case {
                location: "/var/lib/rpm bdb",
                present: None,
                missing: Some("/var/lib/rpm/Packages"),
            },
            Case {
                location: "/var/lib/rpm ndb",
                present: None,
                missing: Some("/var/lib/rpm/Packages.db"),
            },
            // These backends never write, so there is nothing to keep from.
            Case {
                location: "/var/lib/rpm bdb_ro",
                present: None,
                missing: None,
            },
            Case {
                location: "/var/lib/rpm dummy",
                present: None,
                missing: None,
            },
        ];
        for case in cases {
            let mut exec = MockExecutor::new().with_command(LOCATION_QUERY, ok(case.location));
            if let Some(file) = case.present {
                exec = exec.with_file(file, "");
            }
            let guard = RpmDbGuard::new(&exec);
            assert_eq!(
                guard.missing_database(),
                case.missing.map(Path::new),
                "{} with {:?}",
                case.location,
                case.present
            );
        }
    }

    #[test]
    fn rpm_that_cannot_say_where_its_database_is_blocks_nothing() {
        for location in [
            ExecResult {
                exit_code: 127,
                ..Default::default()
            },
            ok(""),
            ok("/var/lib/rpm"),
        ] {
            let exec = MockExecutor::new()
                .with_command(LOCATION_QUERY, location.clone())
                .with_command_prefix("rpm -qa", ok("bash\n"));
            let guard = RpmDbGuard::new(&exec);
            assert_eq!(guard.missing_database(), None, "{location:?}");
            assert!(guard.run("rpm", &["-qa"]).success());
        }
    }

    #[test]
    fn only_programs_that_open_the_database_are_matched() {
        let cases: &[(&str, &[&str], bool)] = &[
            ("rpm", &["-qf", "/etc/passwd"], true),
            ("/usr/bin/rpm", &["-qa"], true),
            ("dnf", &["history", "list"], true),
            ("dnf5", &["--version"], true),
            ("yum", &["repolist"], true),
            ("env", &["LC_ALL=C", "dnf", "-C", "repoquery"], true),
            ("env", &["LC_ALL=C", "podman", "images"], false),
            ("podman", &["exec", "ctr", "rpm", "-qa"], false),
            ("rpm-ostree", &["status"], false),
            ("systemctl", &["is-enabled", "dnf-makecache.timer"], false),
        ];
        for (cmd, args, expected) in cases {
            assert_eq!(
                opens_rpm_database(cmd, args),
                *expected,
                "{cmd} {}",
                args.join(" ")
            );
        }
    }
}
