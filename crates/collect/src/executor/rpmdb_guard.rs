//! Keeps a scan from writing a new rpm database to the host.
//!
//! Run as root against a host whose rpm database is missing, every rpm
//! query and every dnf command, `dnf --version` included, creates a new,
//! empty database where `%_dbpath` points and exits 0 (measured on RHEL
//! 9.8 with rpm 4.16 and RHEL 10.2 with rpm 4.19, 2026-12-13). A scan
//! is read-only, so [`RpmDbGuard`] checks once that a database is
//! there and, when none is, runs no command that opens it. Each caller
//! then sees a failed command and takes its own unknown path; the guard's
//! [`warning`](RpmDbGuard::warning) says why, once.
//!
//! "There" means what rpm itself checks before it opens the database
//! (`dbDetectBackend` in `lib/backend/dbi.c`, the same in rpm 4.16 and
//! 4.19): when the configured backend's file is missing, rpm opens the
//! first file of any backend it was built with, and creates a new
//! database only when none of them exists. So the configured backend
//! does not matter: the guard asks rpm only for `%_dbpath` and blocks
//! when no backend's file is in it.

use inspectah_core::traits::executor::{
    ExecResult, Executor, FileKind, FileMagic, FileMetadata, FinalLink, HostRead,
};
use inspectah_core::types::warnings::{WARNING_CODE_KEY, Warning, WarningSeverity};
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Asks rpm which directory its database is in. `--eval` expands macros
/// without opening the database (measured: it creates nothing when the
/// database is missing). It prints the expansion and one newline, so the
/// whole answer, spaces included, is the path.
const DATABASE_LOCATION_QUERY: &[&str] = &["--eval", "%{_dbpath}"];

/// The file each backend rpm 4.16 and 4.19 know keeps its packages in,
/// from each backend's `rpmdbOps_s.path`: `rpmdb.sqlite` for sqlite,
/// `Packages.db` for ndb, `Packages` for bdb and bdb_ro. dummy has none.
/// RHEL 9, RHEL 10 and Fedora build sqlite, ndb and bdb_ro, so rpm opens
/// whichever of these it finds.
const DATABASE_FILES: &[&str] = &["rpmdb.sqlite", "Packages.db", "Packages"];

/// Commands that open the rpm database, and so create it when it is
/// missing. rpm and dnf were measured; yum is dnf on every release that
/// ships dnf, and dnf5 opens it through the same library.
const DATABASE_COMMANDS: &[&str] = &["rpm", "dnf", "dnf5", "yum"];

/// The exit code of a command the guard did not run.
const NOT_RUN_EXIT: i32 = 1;

/// The warning code consumers match on.
pub const RPM_DATABASE_MISSING_CODE: &str = "rpm_database_missing";

/// Why the guard runs no rpm or dnf command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// No backend's database file is in this directory, `%_dbpath` under
    /// the host root.
    Missing(PathBuf),
    /// `rpm --eval` succeeded but did not print an absolute path, so the
    /// guard cannot show that a database exists. Blocking costs no
    /// package data here: an rpm with no usable `%_dbpath` has no
    /// database to read either.
    UnknownLocation(String),
}

impl fmt::Display for Blocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(dir) => write!(f, "no rpm database was found in {}", dir.display()),
            Self::UnknownLocation(answer) => write!(
                f,
                "rpm did not name its database directory (`rpm --eval %{{_dbpath}}` printed {answer:?})"
            ),
        }
    }
}

/// An executor that runs no rpm or dnf command when the host's rpm
/// database is missing, and passes everything else to `inner`. The scan
/// wraps the real executor in it before the machine-state read gate, so
/// every collector's command goes through it.
pub struct RpmDbGuard<'a> {
    inner: &'a dyn HostRead,
    /// Why nothing that opens the database runs, when it does not.
    blocked: Option<Blocked>,
}

impl<'a> RpmDbGuard<'a> {
    /// Wraps `inner`, asking rpm once where its database is and checking
    /// that directory under the executor's host root. When rpm itself
    /// cannot run, nothing is blocked: a host with no rpm to run has
    /// nothing it could write.
    pub fn new(inner: &'a dyn HostRead) -> Self {
        let blocked = blocked(inner);
        Self { inner, blocked }
    }

    /// Why no rpm or dnf command runs, when none does.
    pub fn blocked(&self) -> Option<&Blocked> {
        self.blocked.as_ref()
    }

    /// The scan's one warning that no rpm or dnf command ran, when none
    /// does.
    pub fn warning(&self) -> Option<Warning> {
        let blocked = self.blocked.as_ref()?;
        Some(Warning {
            inspector: "rpm".into(),
            message: format!(
                "No rpm or dnf command was run because {blocked}: run without a \
                 database, rpm creates a new empty one, and a scan does not write to \
                 the host. Installed packages, package file ownership and package \
                 verification are unknown."
            ),
            severity: Some(WarningSeverity::Warning),
            extra: BTreeMap::from([(
                WARNING_CODE_KEY.into(),
                serde_json::Value::String(RPM_DATABASE_MISSING_CODE.into()),
            )]),
        })
    }

    /// The result for `cmd` when the guard does not run it.
    fn refusal(&self, cmd: &str, args: &[&str]) -> Option<ExecResult> {
        let blocked = self.blocked.as_ref()?;
        opens_rpm_database(cmd, args).then(|| ExecResult {
            stderr: format!("not run: {blocked}, and {cmd} could create one"),
            exit_code: NOT_RUN_EXIT,
            ..Default::default()
        })
    }
}

/// Why rpm commands must not run: `%_dbpath` under the host root holds
/// no backend's database file, or rpm ran but named no usable directory.
/// An answer the guard cannot read blocks, because a scan must not write
/// to the host and such an rpm has no database to read anyway.
fn blocked(exec: &dyn Executor) -> Option<Blocked> {
    let result = exec.run("rpm", DATABASE_LOCATION_QUERY);
    if !result.success() {
        return None;
    }
    let answer = result.stdout.strip_suffix('\n').unwrap_or(&result.stdout);
    let Some(relative) = answer.strip_prefix('/') else {
        return Some(Blocked::UnknownLocation(answer.to_owned()));
    };
    let dir = exec.host_root().join(relative);
    let present = DATABASE_FILES
        .iter()
        .any(|file| exec.file_exists(&dir.join(file)));
    (!present).then_some(Blocked::Missing(dir))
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

    fn file_magic(&self, path: &Path, links: FinalLink) -> io::Result<FileMagic> {
        self.inner.file_magic(path, links)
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

    fn open_regular(
        &self,
        path: &Path,
        links: FinalLink,
    ) -> io::Result<(FileMetadata, Box<dyn io::Read + '_>)> {
        self.inner.open_regular(path, links)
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

    const LOCATION_QUERY: &str = "rpm --eval %{_dbpath}";
    const DBPATH: &str = "/var/lib/rpm";
    const SQLITE_DB: &str = "/var/lib/rpm/rpmdb.sqlite";

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    fn missing(dir: &str) -> Option<Blocked> {
        Some(Blocked::Missing(PathBuf::from(dir)))
    }

    /// A host whose rpm keeps its database in /var/lib/rpm, where every
    /// rpm, dnf and env command succeeds.
    fn host() -> MockExecutor {
        MockExecutor::new()
            .with_command(LOCATION_QUERY, ok("/var/lib/rpm\n"))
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
        assert_eq!(guard.blocked(), missing(DBPATH).as_ref());
        let refused = guard.run("rpm", &["-qa"]);
        assert_eq!(refused.exit_code, NOT_RUN_EXIT);
        assert!(refused.stdout.is_empty());
        assert!(
            refused.stderr.starts_with("not run: "),
            "{}",
            refused.stderr
        );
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
        assert_eq!(guard.blocked(), None);
        assert_eq!(guard.warning(), None);
    }

    #[test]
    fn the_warning_names_the_database_directory_once() {
        let exec = host();
        let guard = RpmDbGuard::new(&exec);
        let warning = guard.warning().expect("a missing database is warned about");
        assert_eq!(warning.inspector, "rpm");
        assert_eq!(warning.code(), Some(RPM_DATABASE_MISSING_CODE));
        assert_eq!(warning.severity, Some(WarningSeverity::Warning));
        assert!(
            warning
                .message
                .contains("no rpm database was found in /var/lib/rpm:"),
            "{}",
            warning.message
        );
    }

    /// rpm opens any backend's file it finds when the configured one is
    /// missing (`dbDetectBackend`), so each counts as present, whatever
    /// `%_db_backend` says.
    #[test]
    fn any_backends_database_file_counts_as_present() {
        let cases: &[(&str, Option<&str>, Option<&str>)] = &[
            ("/usr/lib/sysimage/rpm", None, Some("/usr/lib/sysimage/rpm")),
            (
                "/usr/lib/sysimage/rpm",
                Some("/usr/lib/sysimage/rpm/rpmdb.sqlite"),
                None,
            ),
            // A bdb database next to a sqlite configuration: rpm reads it
            // with bdb_ro.
            (DBPATH, Some("/var/lib/rpm/Packages"), None),
            (DBPATH, Some("/var/lib/rpm/Packages.db"), None),
            // rpm checks only the main file, so a stray journal is not a
            // database.
            (DBPATH, Some("/var/lib/rpm/rpmdb.sqlite-wal"), Some(DBPATH)),
        ];
        for (dbpath, present, blocked) in cases {
            let mut exec =
                MockExecutor::new().with_command(LOCATION_QUERY, ok(&format!("{dbpath}\n")));
            if let Some(file) = present {
                exec = exec.with_file(file, "");
            }
            let guard = RpmDbGuard::new(&exec);
            assert_eq!(
                guard.blocked(),
                blocked.and_then(missing).as_ref(),
                "{dbpath} with {present:?}"
            );
        }
    }

    /// The whole answer is the path: a database directory with spaces is
    /// checked as itself, not as its first word.
    #[test]
    fn a_database_path_with_spaces_is_checked_whole() {
        const SPACED: &str = "/var/lib/rpm data";
        let cases: &[(Option<&str>, Option<&str>)] = &[
            (None, Some(SPACED)),
            (Some("/var/lib/rpm data/rpmdb.sqlite"), None),
            // The first word's database does not stand for the real one.
            (Some(SQLITE_DB), Some(SPACED)),
        ];
        for (present, blocked) in cases {
            let mut exec =
                MockExecutor::new().with_command(LOCATION_QUERY, ok(&format!("{SPACED}\n")));
            if let Some(file) = present {
                exec = exec.with_file(file, "");
            }
            let guard = RpmDbGuard::new(&exec);
            assert_eq!(
                guard.blocked(),
                blocked.and_then(missing).as_ref(),
                "{present:?}"
            );
        }
    }

    #[test]
    fn rpm_that_cannot_run_blocks_nothing() {
        let exec = MockExecutor::new()
            .with_command(
                LOCATION_QUERY,
                ExecResult {
                    exit_code: 127,
                    ..Default::default()
                },
            )
            .with_command_prefix("rpm -qa", ok("bash\n"));
        let guard = RpmDbGuard::new(&exec);
        assert_eq!(guard.blocked(), None);
        assert!(guard.run("rpm", &["-qa"]).success());
    }

    /// rpm ran but named no absolute directory: the guard cannot show a
    /// database is there, so it blocks.
    #[test]
    fn an_answer_that_is_not_a_path_blocks() {
        for answer in ["", "\n", "%{_dbpath}\n", "var/lib/rpm\n"] {
            let exec = MockExecutor::new()
                .with_command(LOCATION_QUERY, ok(answer))
                .with_command_prefix("rpm -qa", ok("bash\n"));
            let guard = RpmDbGuard::new(&exec);
            assert_eq!(
                guard.blocked(),
                Some(&Blocked::UnknownLocation(
                    answer.trim_end_matches('\n').to_owned()
                )),
                "{answer:?}"
            );
            assert!(!guard.run("rpm", &["-qa"]).success(), "{answer:?}");
            assert_eq!(exec.command_log(), [LOCATION_QUERY], "{answer:?}");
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
