use assert_cmd::Command;
use predicates::prelude::*;

/// The --no-baseline flag must be rejected by clap after removal.
/// Runs without root — clap validates args before the root check.
#[test]
fn no_baseline_flag_rejected() {
    Command::cargo_bin("inspectah")
        .unwrap()
        .args(["scan", "--no-baseline"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"))
        .code(2);
}

// ---------------------------------------------------------------------------
// A failed base-fact read stops the scan
// ---------------------------------------------------------------------------
//
// `run_scan` needs root and builds the real executor itself, so no test in
// this crate can drive a scan to its baseline step. These tests drive the
// call it makes there, `extract_baseline`, through the mock executor: the
// scan exits 3 on any error from it, before collecting, so an error here is
// a scan that does not complete.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use inspectah_collect::baseline::{ContainerStep, ExtractionError, extract_baseline};
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_core::baseline::NormalizedImageRef;
use inspectah_core::traits::executor::{
    ExecResult, Executor, FileKind, FileMagic, FileMetadata, FinalLink,
};

const BASE_IMAGE: &str = "registry.redhat.io/rhel10/rhel-bootc:10.2";
const NSENTER: &str = "nsenter -t 1 -m -u -i -n --";

/// Each read of a base fact, by a part of its command no other read has.
const BASE_FACT_READS: &[&str] = &[
    "cat /etc/os-release",
    "getent passwd",
    "getent group",
    "find /etc /opt /usr/local",
    "find / -mindepth 1",
    "cat /etc/dnf/dnf.conf",
];

fn answered(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        ..Default::default()
    }
}

/// Every step of an extraction answered. The container name carries a
/// timestamp, so every `podman exec` gets the same answer by prefix.
fn extraction_mock() -> MockExecutor {
    MockExecutor::new()
        .with_command_prefix(&format!("{NSENTER} which podman"), answered(""))
        .with_command_prefix(&format!("{NSENTER} podman pull"), answered(""))
        .with_command_prefix(
            &format!("{NSENTER} podman create --name inspectah-baseline-"),
            answered("container-id\n"),
        )
        .with_command_prefix(
            &format!("{NSENTER} podman start inspectah-baseline-"),
            answered(""),
        )
        .with_command_prefix(
            &format!("{NSENTER} podman exec inspectah-baseline-"),
            answered("bash\t0\t5.2.26\t3.el10\tx86_64\n"),
        )
        .with_command_prefix(
            &format!("{NSENTER} podman rm -f inspectah-baseline-"),
            answered(""),
        )
        .with_command_prefix(
            &format!("{NSENTER} podman inspect --format {{{{.Digest}}}} {BASE_IMAGE}"),
            answered("sha256:abc123\n"),
        )
}

/// The mock, except that any command naming `read` fails.
struct FailingRead {
    mock: MockExecutor,
    read: &'static str,
}

impl FailingRead {
    fn fails(&self, args: &[&str]) -> Option<ExecResult> {
        args.join(" ").contains(self.read).then(|| ExecResult {
            stderr: "Error: read broke".into(),
            exit_code: 1,
            ..Default::default()
        })
    }
}

impl Executor for FailingRead {
    fn run(&self, cmd: &str, args: &[&str]) -> ExecResult {
        self.fails(args).unwrap_or_else(|| self.mock.run(cmd, args))
    }
    fn run_with_timeout(&self, cmd: &str, args: &[&str], timeout: Duration) -> ExecResult {
        self.fails(args)
            .unwrap_or_else(|| self.mock.run_with_timeout(cmd, args, timeout))
    }
    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult {
        self.fails(args)
            .unwrap_or_else(|| self.mock.run_with_line_callback(cmd, args, on_stderr_line))
    }
    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.mock.read_file(path)
    }
    fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>> {
        self.mock.read_file_bytes(path, max)
    }
    fn file_magic(&self, path: &Path, links: FinalLink) -> io::Result<FileMagic> {
        self.mock.file_magic(path, links)
    }
    fn file_exists(&self, path: &Path) -> bool {
        self.mock.file_exists(path)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        self.mock.read_dir(path)
    }
    fn read_dir_strict(&self, path: &Path) -> io::Result<Vec<String>> {
        self.mock.read_dir_strict(path)
    }
    fn read_link(&self, path: &Path) -> io::Result<String> {
        self.mock.read_link(path)
    }
    fn file_kind(&self, path: &Path) -> io::Result<FileKind> {
        self.mock.file_kind(path)
    }
    fn host_root(&self) -> &Path {
        self.mock.host_root()
    }
    fn resolve_final_target(&self, path: &Path) -> io::Result<PathBuf> {
        self.mock.resolve_final_target(path)
    }
    fn file_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.mock.file_metadata(path)
    }
    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.mock.symlink_metadata(path)
    }
}

/// The extraction the scan runs at its baseline step, with `read` failing.
fn extract_with_failing(read: &'static str) -> (Result<(), ExtractionError>, Vec<String>) {
    let exec = FailingRead {
        mock: extraction_mock(),
        read,
    };
    let image = NormalizedImageRef::from_validated(BASE_IMAGE.to_string());
    let result = extract_baseline(&exec, &image, &mut |_| {}).map(|_| ());
    (result, exec.mock.command_log())
}

/// The mock answers every step, so the extraction completes when no read
/// fails: each failure below is the failed read's doing.
#[test]
fn the_baseline_step_completes_when_every_read_answers() {
    let (result, _) = extract_with_failing("no such read");
    assert!(result.is_ok(), "{result:?}");
}

/// Each base fact is required: a failed read of any one is an error, and
/// the scan exits on it instead of completing with a partial baseline.
#[test]
fn a_failed_base_fact_read_stops_the_scan() {
    for read in BASE_FACT_READS {
        let (result, log) = extract_with_failing(read);
        assert!(
            matches!(
                result,
                Err(ExtractionError::ContainerFailed {
                    step: ContainerStep::Exec,
                    ..
                })
            ),
            "{read}: {result:?}"
        );
        assert!(
            log.iter().any(|c| c.contains("podman rm -f")),
            "{read}: container removed"
        );
    }
}
