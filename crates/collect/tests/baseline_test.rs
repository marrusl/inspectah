//! Integration tests for baseline extraction.
//!
//! Verifies the extract_baseline function against MockExecutor,
//! including happy path, command ordering, cleanup behavior,
//! digest capture, and mixed-arch keying.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use inspectah_collect::baseline::{
    ContainerStep, ExtractedBaseline, ExtractionError, ImageSource, extract_baseline,
};
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_core::baseline::{BaseModule, PortLabelKey};
use inspectah_core::baseline::{BasePath, NormalizedImageRef};
use inspectah_core::traits::executor::{
    ExecResult, Executor, FileKind, FileMagic, FileMetadata, FinalLink,
};
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::Mode;
use inspectah_core::types::selinux::{
    CilDigest, FcontextFileType, FcontextRule, SelinuxContext, SelinuxMode,
};
use std::collections::BTreeMap;
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TEST_IMAGE: &str = "registry.redhat.io/rhel9/rhel-bootc:9.4";

const NEVRA_OUTPUT: &str = "\
bash\t0\t5.2.26\t3.el9\tx86_64
coreutils\t0\t9.1\t13.el9\tx86_64
glibc\t0\t2.34\t83.el9\tx86_64
";

const TEST_DIGEST: &str = "sha256:abc123def456";

fn ok_result() -> ExecResult {
    ExecResult {
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 0,
    }
}

fn ok_with_stdout(s: &str) -> ExecResult {
    ExecResult {
        stdout: s.to_string(),
        stderr: String::new(),
        exit_code: 0,
    }
}

fn fail_result(msg: &str) -> ExecResult {
    ExecResult {
        stdout: String::new(),
        stderr: msg.to_string(),
        exit_code: 1,
    }
}

/// Build a MockExecutor wired for the happy path.
fn happy_mock() -> MockExecutor {
    MockExecutor::new()
        // which podman — pre-check for podman availability
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        // pull
        .with_command_prefix(
            &format!("nsenter -t 1 -m -u -i -n -- podman pull {}", TEST_IMAGE),
            ok_result(),
        )
        // create — use prefix because container name includes timestamp
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create --name inspectah-baseline-",
            ok_with_stdout("container-id-abc123\n"),
        )
        // start — prefix match on container name
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman start inspectah-baseline-",
            ok_result(),
        )
        // exec rpm -qa — prefix match on container name
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman exec inspectah-baseline-",
            ok_with_stdout(NEVRA_OUTPUT),
        )
        // rm -f — prefix match on container name
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman rm -f inspectah-baseline-",
            ok_result(),
        )
        // inspect image digest — exact image ref
        .with_command(
            &format!(
                "nsenter -t 1 -m -u -i -n -- podman inspect --format {{{{.Digest}}}} {}",
                TEST_IMAGE
            ),
            ok_with_stdout(&format!("{}\n", TEST_DIGEST)),
        )
}

#[test]
fn baseline_happy_path_extracts_packages_and_digest() {
    let mock = happy_mock();
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_ok(), "expected Ok, got {:?}", result);

    let data = result.unwrap().data;
    assert_eq!(data.packages.len(), 3);
    assert!(data.packages.contains_key("bash.x86_64"));
    assert!(data.packages.contains_key("coreutils.x86_64"));
    assert!(data.packages.contains_key("glibc.x86_64"));
    assert_eq!(data.image_digest, TEST_DIGEST);
    assert!(!data.extracted_at.is_empty());

    // Verify package fields.
    let bash = &data.packages["bash.x86_64"];
    assert_eq!(bash.name, "bash");
    assert_eq!(bash.epoch, Some("0".to_string())); // epoch "0" kept as Some("0") to match host RPM parser
    assert_eq!(bash.version, "5.2.26");
    assert_eq!(bash.release, "3.el9");
    assert_eq!(bash.arch, "x86_64");
}

#[test]
fn baseline_command_ordering() {
    // Register the image as absent explicitly so this test keeps covering the
    // pull path even if `happy_mock` later gains an `image exists` entry.
    let mock =
        happy_mock().with_command(&format!("{IMAGE_EXISTS_KEY} {TEST_IMAGE}"), absent_result());
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_ok());

    let log = mock.command_log();
    // Verify ordering: which, image exists, pull, create, start, exec of
    // rpm, the six base reads, the locale read and the nine SELinux reads
    // (none of them a module or kargs.d file here), rm, inspect.
    let mut expected = vec![
        "which podman",
        "podman image exists",
        "podman pull",
        "podman create",
        "podman start",
    ];
    expected.extend(["podman exec"; 1 + 6 + 1 + 9]);
    expected.extend(["podman rm -f", "podman inspect"]);
    assert!(
        log.len() >= expected.len(),
        "expected at least {} commands, got {:?}",
        expected.len(),
        log
    );
    for (i, want) in expected.iter().enumerate() {
        assert!(
            log[i].contains(want),
            "command {i} should be {want}, got: {}",
            log[i]
        );
    }
    assert!(
        log[5].contains("rpm"),
        "exec should run rpm, got: {}",
        log[5]
    );
    // The inspect is on the IMAGE ref, not the container name.
    let inspect = expected.len() - 1;
    assert!(
        log[inspect].contains(TEST_IMAGE),
        "inspect should target the image, got: {}",
        log[inspect]
    );
}

#[test]
fn baseline_create_includes_entrypoint_and_network_none() {
    let mock = happy_mock();
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_ok());

    let log = mock.command_log();
    let create_cmd = log
        .iter()
        .find(|c| c.contains("podman create"))
        .expect("create should run");
    assert!(
        create_cmd.contains("--entrypoint"),
        "create must include --entrypoint, got: {}",
        create_cmd
    );
    assert!(
        create_cmd.contains("--network none"),
        "create must include --network none, got: {}",
        create_cmd
    );
}

#[test]
fn baseline_pull_fails_no_rm_attempted() {
    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman pull",
            fail_result("pull failed: unauthorized"),
        );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_err());

    // The error says how the pull ended, never its stderr.
    match result.unwrap_err() {
        ExtractionError::PullFailed { reason, .. } => assert_eq!(reason, "exit status 1"),
        other => panic!("expected PullFailed, got {:?}", other),
    }

    // No rm should have been attempted (no container was created).
    let log = mock.command_log();
    assert!(
        !log.iter().any(|c| c.contains("podman rm")),
        "rm should not be attempted when pull fails"
    );
}

#[test]
fn baseline_create_fails_no_rm_attempted() {
    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman pull", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create",
            fail_result("create failed: quota exceeded"),
        );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_err());

    match result.unwrap_err() {
        ExtractionError::ContainerFailed {
            step: ContainerStep::Create,
            ..
        } => {}
        other => panic!("expected ContainerFailed at Create, got {:?}", other),
    }

    let log = mock.command_log();
    assert!(
        !log.iter().any(|c| c.contains("podman rm")),
        "rm should not be attempted when create fails"
    );
}

#[test]
fn baseline_start_fails_rm_runs() {
    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman pull", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create",
            ok_with_stdout("ctr-id\n"),
        )
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman start",
            fail_result("start failed: OCI runtime error"),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman rm -f", ok_result());
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_err());

    match result.unwrap_err() {
        ExtractionError::ContainerFailed {
            step: ContainerStep::Start,
            ..
        } => {}
        other => panic!("expected ContainerFailed at Start, got {:?}", other),
    }

    let log = mock.command_log();
    assert!(
        log.iter().any(|c| c.contains("podman rm -f")),
        "rm -f should run when start fails (cleanup guard)"
    );
}

#[test]
fn baseline_exec_fails_rm_runs() {
    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman pull", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create",
            ok_with_stdout("ctr-id\n"),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman start", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman exec",
            fail_result("exec failed: rpm not found"),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman rm -f", ok_result());
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_err());

    match result.unwrap_err() {
        ExtractionError::ContainerFailed {
            step: ContainerStep::Exec,
            ..
        } => {}
        other => panic!("expected ContainerFailed at Exec, got {:?}", other),
    }

    let log = mock.command_log();
    assert!(
        log.iter().any(|c| c.contains("podman rm -f")),
        "rm -f should run when exec fails (cleanup guard)"
    );
}

#[test]
fn baseline_digest_fallback_repo_digests() {
    // Primary digest returns empty, fallback returns repo digest with @.
    let mock = MockExecutor::new()
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- which podman",
            ok_result(),
        )
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman pull",
            ok_result(),
        )
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create",
            ok_with_stdout("ctr-id\n"),
        )
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman start",
            ok_result(),
        )
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman exec",
            ok_with_stdout(NEVRA_OUTPUT),
        )
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman rm -f",
            ok_result(),
        )
        // Primary digest returns empty.
        .with_command(
            &format!(
                "nsenter -t 1 -m -u -i -n -- podman inspect --format {{{{.Digest}}}} {}",
                TEST_IMAGE
            ),
            ok_with_stdout("\n"),
        )
        // Fallback returns repo digest.
        .with_command(
            &format!(
                "nsenter -t 1 -m -u -i -n -- podman inspect --format {{{{index .RepoDigests 0}}}} {}",
                TEST_IMAGE
            ),
            ok_with_stdout("registry.redhat.io/rhel9/rhel-bootc@sha256:fallback999\n"),
        );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_ok(), "expected Ok, got {:?}", result);

    let data = result.unwrap().data;
    assert_eq!(data.image_digest, "sha256:fallback999");
}

#[test]
fn baseline_mixed_arch_keys() {
    let mixed_output = "\
bash\t0\t5.2.26\t3.el9\taarch64
coreutils\t0\t9.1\t13.el9\taarch64
glibc\t0\t2.34\t83.el9\taarch64
";

    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman pull", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create",
            ok_with_stdout("ctr-id\n"),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman start", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman exec",
            ok_with_stdout(mixed_output),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman rm -f", ok_result())
        .with_command(
            &format!(
                "nsenter -t 1 -m -u -i -n -- podman inspect --format {{{{.Digest}}}} {}",
                TEST_IMAGE
            ),
            ok_with_stdout(&format!("{}\n", TEST_DIGEST)),
        );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_ok());

    let data = result.unwrap().data;
    // Keys should use the arch from the output, not host arch.
    assert!(
        data.packages.contains_key("bash.aarch64"),
        "expected bash.aarch64 key"
    );
    assert!(
        !data.packages.contains_key("bash.x86_64"),
        "should not have bash.x86_64 key"
    );
    assert_eq!(data.packages.len(), 3);
}

const IMAGE_EXISTS_KEY: &str = "nsenter -t 1 -m -u -i -n -- podman image exists";

fn absent_result() -> ExecResult {
    // `podman image exists` exits 1 with no output when the image is absent.
    ExecResult {
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 1,
    }
}

#[test]
fn baseline_local_image_present_skips_pull() {
    let mock = happy_mock().with_command(&format!("{IMAGE_EXISTS_KEY} {TEST_IMAGE}"), ok_result());
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let mut lines: Vec<String> = Vec::new();
    let result = extract_baseline(&mock, &normalized, &mut |l| lines.push(l.to_string()));
    assert!(result.is_ok(), "expected Ok, got {:?}", result);
    let extracted = result.unwrap();
    assert_eq!(extracted.source, ImageSource::Local);
    assert_eq!(extracted.data.packages.len(), 3);

    let log = mock.command_log();
    assert!(
        !log.iter().any(|c| c.contains("podman pull")),
        "no pull should run when the image is present locally, got: {:?}",
        log
    );
    assert!(
        log.iter().any(|c| c.contains("podman create")),
        "extraction should proceed from the local image, got: {:?}",
        log
    );
    // The caller reports the local image from `source`; the pull-progress
    // callback carries pull output only, so nothing reaches it here.
    assert!(
        lines.is_empty(),
        "no pull ran, so the pull-progress callback should be silent, got: {:?}",
        lines
    );
}

#[test]
fn baseline_local_image_absent_pulls() {
    let mock =
        happy_mock().with_command(&format!("{IMAGE_EXISTS_KEY} {TEST_IMAGE}"), absent_result());
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    assert!(result.is_ok(), "expected Ok, got {:?}", result);
    assert_eq!(result.unwrap().source, ImageSource::Pulled);

    let log = mock.command_log();
    let exists_pos = log
        .iter()
        .position(|c| c.contains("podman image exists"))
        .expect("existence check should run");
    let pull_pos = log
        .iter()
        .position(|c| c.contains(&format!("podman pull {TEST_IMAGE}")))
        .expect("pull should run when the image is absent");
    assert!(
        exists_pos < pull_pos,
        "existence check must precede the pull, got: {:?}",
        log
    );
}

#[test]
fn baseline_local_image_absent_pull_fails_returns_pull_failed() {
    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command_prefix(IMAGE_EXISTS_KEY, absent_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman pull",
            fail_result("pull failed: dial tcp: lookup registry.redhat.io: no such host"),
        );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    match result {
        Err(ExtractionError::PullFailed { .. }) => {}
        other => panic!("expected PullFailed, got {:?}", other),
    }
}

#[test]
fn baseline_local_image_without_digest_returns_digest_failed() {
    // A stored image whose inspect reports neither `.Digest` nor a
    // `RepoDigests` entry. On a RHEL 9.8 host with podman 5.8.2, an image
    // restored with `podman load` from a `podman save` archive did carry
    // both, so this pins the existing contract rather than a measured case:
    // extraction still fails with DigestFailed instead of recording an
    // empty digest.
    let mock = MockExecutor::new()
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- which podman", ok_result())
        .with_command(&format!("{IMAGE_EXISTS_KEY} {TEST_IMAGE}"), ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman create",
            ok_with_stdout("ctr-id\n"),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman start", ok_result())
        .with_command_prefix(
            "nsenter -t 1 -m -u -i -n -- podman exec",
            ok_with_stdout(NEVRA_OUTPUT),
        )
        .with_command_prefix("nsenter -t 1 -m -u -i -n -- podman rm -f", ok_result())
        .with_command(
            &format!(
                "nsenter -t 1 -m -u -i -n -- podman inspect --format {{{{.Digest}}}} {}",
                TEST_IMAGE
            ),
            ok_with_stdout("\n"),
        )
        .with_command(
            &format!(
                "nsenter -t 1 -m -u -i -n -- podman inspect --format {{{{index .RepoDigests 0}}}} {}",
                TEST_IMAGE
            ),
            ok_with_stdout("\n"),
        );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

    let result = extract_baseline(&mock, &normalized, &mut |_| {});
    match result {
        Err(ExtractionError::DigestFailed(_)) => {}
        other => panic!("expected DigestFailed, got {:?}", other),
    }

    let log = mock.command_log();
    assert!(
        !log.iter().any(|c| c.contains("podman pull")),
        "the local branch should not pull, got: {:?}",
        log
    );
    assert_eq!(
        log.iter().filter(|c| c.contains("podman inspect")).count(),
        2,
        "both digest lookups should run before giving up, got: {:?}",
        log
    );
}

/// Each container step that can fail after the image is in hand, with the
/// happy-mock prefix that runs it.
const CONTAINER_STEPS: &[(ContainerStep, &str)] = &[
    (
        ContainerStep::Create,
        "nsenter -t 1 -m -u -i -n -- podman create --name inspectah-baseline-",
    ),
    (
        ContainerStep::Start,
        "nsenter -t 1 -m -u -i -n -- podman start inspectah-baseline-",
    ),
    (
        ContainerStep::Exec,
        "nsenter -t 1 -m -u -i -n -- podman exec inspectah-baseline-",
    ),
];

#[test]
fn baseline_container_step_failure_names_the_step_and_image_source() {
    for (exists, expected_source) in [
        (ok_result(), ImageSource::Local),
        (absent_result(), ImageSource::Pulled),
    ] {
        for (step, prefix) in CONTAINER_STEPS {
            let mock = happy_mock()
                .with_command(&format!("{IMAGE_EXISTS_KEY} {TEST_IMAGE}"), exists.clone())
                .with_command_prefix(prefix, fail_result("Error: step broke"));
            let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());

            match extract_baseline(&mock, &normalized, &mut |_| {}) {
                Err(ExtractionError::ContainerFailed {
                    step: got_step,
                    image_ref,
                    image_source,
                    reason,
                }) => {
                    assert_eq!(got_step, *step);
                    assert_eq!(image_source, expected_source, "step {step:?}");
                    assert_eq!(image_ref, TEST_IMAGE);
                    assert_eq!(reason, "exit status 1", "step {step:?}");
                }
                other => panic!(
                    "{step:?} failing with {expected_source:?} image: expected ContainerFailed, got {other:?}"
                ),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Base facts: release, accounts, directories, weak dependencies
// ---------------------------------------------------------------------------

/// The container name every command reaches the mock with: extraction
/// names the container `inspectah-baseline-<seconds>`, and
/// [`NamedContainerExecutor`] rewrites the suffix so each base read has
/// one exact key.
const CONTAINER: &str = "inspectah-baseline-ctr";

/// Each base read after `rpm -qa`, by the step name the failure test
/// uses, with the command it runs in the container and the fixture file
/// that holds its recorded output.
const BASE_READS: &[(&str, &str, &str)] = &[
    ("os-release", "cat /etc/os-release", "os-release"),
    ("getent passwd", "getent passwd", "passwd"),
    ("getent group", "getent group", "group"),
    (
        "find /etc",
        "find /etc /opt /usr/local -xdev ( -type d -o ( -type l -xtype d ) ) \
         -printf %y\\0%m\\0%U\\0%G\\0%l\\0%p\\0",
        "paths.tsv",
    ),
    (
        "find /",
        "find / -mindepth 1 -maxdepth 1 -type l -printf %y\\0%m\\0%U\\0%G\\0%l\\0%p\\0",
        "toplevel.tsv",
    ),
    ("dnf.conf", "cat /etc/dnf/dnf.conf", "dnf.conf"),
];

/// Wraps the mock executor so the timestamped container name reaches it
/// as [`CONTAINER`]. Everything else is passed through unchanged.
struct NamedContainerExecutor(MockExecutor);

impl NamedContainerExecutor {
    /// Whether some command the extraction ran contains `needle`.
    fn ran(&self, needle: &str) -> bool {
        self.0.command_log().iter().any(|c| c.contains(needle))
    }
}

fn rename_container(args: &[&str]) -> Vec<String> {
    args.iter()
        .map(|a| {
            if a.starts_with("inspectah-baseline-") {
                CONTAINER.to_string()
            } else {
                a.to_string()
            }
        })
        .collect()
}

impl Executor for NamedContainerExecutor {
    fn run(&self, cmd: &str, args: &[&str]) -> ExecResult {
        let args = rename_container(args);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.0.run(cmd, &args)
    }
    fn run_with_timeout(&self, cmd: &str, args: &[&str], timeout: Duration) -> ExecResult {
        let args = rename_container(args);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.0.run_with_timeout(cmd, &args, timeout)
    }
    fn run_with_line_callback(
        &self,
        cmd: &str,
        args: &[&str],
        on_stderr_line: &mut dyn FnMut(&str),
    ) -> ExecResult {
        let args = rename_container(args);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.0.run_with_line_callback(cmd, &args, on_stderr_line)
    }
    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.0.read_file(path)
    }
    fn read_file_bytes(&self, path: &Path, max: usize) -> io::Result<Vec<u8>> {
        self.0.read_file_bytes(path, max)
    }
    fn file_magic(&self, path: &Path, links: FinalLink) -> io::Result<FileMagic> {
        self.0.file_magic(path, links)
    }
    fn file_exists(&self, path: &Path) -> bool {
        self.0.file_exists(path)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<String>> {
        self.0.read_dir(path)
    }
    fn read_dir_strict(&self, path: &Path) -> io::Result<Vec<String>> {
        self.0.read_dir_strict(path)
    }
    fn read_link(&self, path: &Path) -> io::Result<String> {
        self.0.read_link(path)
    }
    fn file_kind(&self, path: &Path) -> io::Result<FileKind> {
        self.0.file_kind(path)
    }
    fn host_root(&self) -> &Path {
        self.0.host_root()
    }
    fn resolve_final_target(&self, path: &Path) -> io::Result<PathBuf> {
        self.0.resolve_final_target(path)
    }
    fn file_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.0.file_metadata(path)
    }
    fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
        self.0.symlink_metadata(path)
    }
}

/// The key the mock answers for `command` run in the baseline container.
fn exec_key(command: &str) -> String {
    format!("nsenter -t 1 -m -u -i -n -- podman exec {CONTAINER} {command}")
}

/// One recorded base read from the repository's baseline fixtures.
// Reads the repository's recorded fixtures, not host files.
#[allow(clippy::disallowed_methods)]
fn fixture(release: &str, file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/fixtures/baseline")
        .join(release)
        .join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A recorded base read as the extraction receives it. The two `find`
/// reads print NUL after every field and record, but their fixtures were
/// captured with tab and newline framing; no name in them holds a tab or a
/// newline, so mapping both to NUL gives exactly what the NUL-framed
/// command prints.
fn served(release: &str, file: &str) -> String {
    let recorded = fixture(release, file);
    if file.ends_with(".tsv") {
        recorded.replace(['\t', '\n'], "\0")
    } else {
        recorded
    }
}

/// The happy mock with every base read answered: from `release`'s
/// fixtures and its SELinux recording ([`selinux_recording`]), except the
/// steps `answers` overrides.
fn base_facts_mock(release: &str, answers: &[(&str, ExecResult)]) -> NamedContainerExecutor {
    base_facts_mock_with(release, answers, &[])
}

/// [`base_facts_mock`], with `extra` answered as well: the commands the
/// extraction runs only for what a listing names, keyed as [`exec_key`]
/// gives them.
fn base_facts_mock_with(
    release: &str,
    answers: &[(&str, ExecResult)],
    extra: &[(String, ExecResult)],
) -> NamedContainerExecutor {
    let mut mock = happy_mock().with_command(
        &exec_key(
            "rpm -qa --queryformat %{NAME}\\t%{EPOCH}\\t%{VERSION}\\t%{RELEASE}\\t%{ARCH}\\n",
        ),
        ok_with_stdout(NEVRA_OUTPUT),
    );
    let answer = |step: &str| {
        answers
            .iter()
            .find(|(s, _)| *s == step)
            .map(|(_, r)| r.clone())
    };
    for (step, command, file) in BASE_READS {
        let result = answer(step).unwrap_or_else(|| ok_with_stdout(&served(release, file)));
        mock = mock.with_command(&exec_key(command), result);
    }
    // The recorded fixtures hold no locale.conf read, so the base's file
    // is served as absent unless a test answers it.
    mock = mock.with_command(
        &read_key(LOCALE_CONF),
        answer("locale.conf").unwrap_or_else(|| ok_with_stdout("")),
    );
    let recording = selinux_recording(release);
    for (step, key) in selinux_reads() {
        let result =
            answer(step).unwrap_or_else(|| ok_with_stdout(&served_selinux(recording, step)));
        mock = mock.with_command(&key, result);
    }
    if recording == "base-10.3" {
        mock = mock.with_command(
            &cil_key("400", "extra_varrun"),
            ok_with_stdout(
                &BASE64.encode(selinux_fixture_bytes(recording, "extra_varrun.cil.bz2")),
            ),
        );
    }
    for (key, result) in extra {
        mock = mock.with_command(key, result.clone());
    }
    NamedContainerExecutor(mock)
}

/// The active policy store of every recorded base: `store-root=/etc/selinux`
/// and `SELINUXTYPE=targeted`.
const STORE: &str = "/etc/selinux/targeted/active";

/// The script each SELinux file read runs, with the path as `$1`: the
/// file's text, or nothing when it is not there.
const READ_IF_PRESENT: &str = r#"test ! -e "$1" || cat -- "$1""#;

/// The script that lists the store's `modules/` two levels down, with the
/// directory as `$1`: `<priority>/<name>` and `disabled/<name>`.
const LIST_MODULES: &str = r#"test ! -e "$1" || find "$1" -mindepth 2 -maxdepth 2 -printf '%P\0'"#;

/// The script that lists the base's kargs.d files, with the directory as
/// `$1`.
const LIST_KARGS: &str =
    r#"test ! -e "$1" || find "$1" -mindepth 1 -maxdepth 1 -name '*.toml' -printf '%f\0'"#;

/// The base's locale file.
const LOCALE_CONF: &str = "/etc/locale.conf";

/// The key the mock answers for reading `path` in the baseline container.
fn read_key(path: &str) -> String {
    exec_key(&format!("sh -c {READ_IF_PRESENT} sh {path}"))
}

/// The key the mock answers for the CIL of the module `name` in the
/// priority directory `priority`, spelled as the store names it (`050`).
fn cil_key(priority: &str, name: &str) -> String {
    exec_key(&format!("base64 -w0 {STORE}/modules/{priority}/{name}/cil"))
}

/// The key the mock answers for the kargs.d file `name`.
fn kargs_key(name: &str) -> String {
    read_key(&format!("/usr/lib/bootc/kargs.d/{name}"))
}

/// Each SELinux read, by step name, with its key.
fn selinux_reads() -> Vec<(&'static str, String)> {
    vec![
        ("config", read_key("/etc/selinux/config")),
        ("semanage.conf", read_key("/etc/selinux/semanage.conf")),
        (
            "booleans.local",
            read_key(&format!("{STORE}/booleans.local")),
        ),
        (
            "file_contexts.local",
            read_key(&format!("{STORE}/file_contexts.local")),
        ),
        (
            "file_contexts.subs",
            read_key(&format!("{STORE}/file_contexts.subs")),
        ),
        (
            "file_contexts.subs_dist",
            read_key("/etc/selinux/targeted/contexts/files/file_contexts.subs_dist"),
        ),
        ("ports.local", read_key(&format!("{STORE}/ports.local"))),
        (
            "modules",
            exec_key(&format!("sh -c {LIST_MODULES} sh {STORE}/modules")),
        ),
        (
            "kargs.d",
            exec_key(&format!("sh -c {LIST_KARGS} sh /usr/lib/bootc/kargs.d")),
        ),
    ]
}

/// The SELinux recording a baseline fixture release is served with: the
/// RHEL 9.8 base's for `rhel-9.8`, and the 10.3 base's, the closest
/// measured, for `rhel-10.2`.
fn selinux_recording(release: &str) -> &'static str {
    if release == "rhel-9.8" {
        "base-9.8"
    } else {
        "base-10.3"
    }
}

/// One recorded base store file's bytes.
// Reads the repository's recorded fixtures, not host files.
#[allow(clippy::disallowed_methods)]
fn selinux_fixture_bytes(recording: &str, file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/fixtures/selinux")
        .join(recording)
        .join(file);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A recorded SELinux read as the extraction receives it. The store
/// files the base does not have (`file_contexts.local`, `.subs`,
/// `ports.local`) read as nothing, as the script prints for an absent
/// file. The module listing was recorded as full paths, one per line;
/// the extraction's `find` prints each path below `modules/` with a NUL
/// after it.
fn served_selinux(recording: &str, step: &str) -> String {
    let text = |file: &str| String::from_utf8(selinux_fixture_bytes(recording, file)).unwrap();
    match step {
        "config" | "semanage.conf" | "booleans.local" | "file_contexts.subs_dist" => text(step),
        "modules" => text("modules.txt")
            .lines()
            .map(|line| {
                let entry = line
                    .strip_prefix(&format!("{STORE}/modules/"))
                    .unwrap_or_else(|| panic!("{line}"));
                format!("{entry}\0")
            })
            .collect(),
        "kargs.d" => {
            assert!(text("kargs.txt").is_empty(), "{recording}: kargs.d files");
            String::new()
        }
        _ => String::new(),
    }
}

/// Extraction against `release`'s recorded base reads.
fn extract_with_fixture(release: &str) -> Result<ExtractedBaseline, ExtractionError> {
    let exec = base_facts_mock(release, &[]);
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
    extract_baseline(&exec, &normalized, &mut |_| {})
}

/// Extraction where the base read `step` fails, with the executor that
/// ran it.
fn extract_failing_at(
    step: &str,
) -> (
    Result<ExtractedBaseline, ExtractionError>,
    NamedContainerExecutor,
) {
    assert!(
        BASE_READS.iter().any(|(s, _, _)| *s == step),
        "no base read named {step}"
    );
    let exec = base_facts_mock("rhel-10.2", &[(step, fail_result("Error: exec broke"))]);
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
    let result = extract_baseline(&exec, &normalized, &mut |_| {});
    (result, exec)
}

fn name(account: &str) -> AccountName {
    AccountName::parse(account).unwrap()
}

fn dest(path: &str) -> Destination {
    Destination::new(path).unwrap()
}

#[test]
fn extraction_reads_base_facts_rhel10() {
    let data = extract_with_fixture("rhel-10.2").unwrap().data;
    assert_eq!(data.release.version_id, "10.2");
    assert_eq!(data.release.id, "rhel");
    assert_eq!(data.release_label(), "RHEL 10.2");
    assert!(data.accounts.groups.contains_key(&name("sssd")));
    assert_eq!(data.accounts.users[&name("nfsnobody")], 65534);
    assert_eq!(data.accounts.users[&name("root")], 0);
    assert_eq!(data.accounts.users.len(), 38);
    // 67 lines, five of them (`adm`, `wheel`, ...) listed again from the
    // image's `/usr/lib/group` with the same id.
    assert_eq!(data.accounts.groups.len(), 62);
    assert_eq!(
        data.paths[&dest("/etc/sssd")],
        BasePath::Directory {
            mode: Mode::new(0o750).unwrap(),
            uid: 0,
            gid: 993
        }
    );
    assert!(data.installs_weak_deps);
    // Every row of both finds, none dropped.
    assert_eq!(data.paths.len(), 658 + 10);
}

/// The base's `/etc/locale.conf` is read whole, every setting it holds;
/// an absent file is a base that sets no locale, and a failed read fails
/// the extraction as every other base read does.
#[test]
fn extraction_reads_the_base_locale() {
    let absent = extract_with_fixture("rhel-10.2").unwrap().data;
    assert!(absent.locale.is_empty(), "{:?}", absent.locale);

    let exec = base_facts_mock(
        "rhel-10.2",
        &[(
            "locale.conf",
            ok_with_stdout("LANG=C.UTF-8\nLC_TIME=en_GB.UTF-8\n"),
        )],
    );
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
    let data = extract_baseline(&exec, &normalized, &mut |_| {})
        .unwrap()
        .data;
    let settings: Vec<String> = data.locale.assignments().collect();
    assert_eq!(settings, ["LANG=C.UTF-8", "LC_TIME=en_GB.UTF-8"]);

    let exec = base_facts_mock(
        "rhel-10.2",
        &[("locale.conf", fail_result("Error: exec broke"))],
    );
    match extract_baseline(&exec, &normalized, &mut |_| {}) {
        Err(ExtractionError::ContainerFailed { step, .. }) => {
            assert_eq!(step, ContainerStep::Exec)
        }
        other => panic!("expected ContainerFailed, got {other:?}"),
    }
}

#[test]
fn extraction_reads_base_facts_rhel9() {
    let extracted = extract_with_fixture("rhel-9.8").unwrap();
    assert!(extracted.warnings.is_empty(), "{:?}", extracted.warnings);
    let data = extracted.data;
    assert_eq!(data.release_label(), "RHEL 9.8");
    assert_eq!(
        data.paths[&dest("/etc/sssd")],
        BasePath::Directory {
            mode: Mode::new(0o700).unwrap(),
            uid: 995,
            gid: 993
        }
    );
    assert_eq!(
        data.paths[&dest("/etc/ssl/certs")],
        BasePath::DirectoryLink {
            target: "/etc/pki/tls/certs".into()
        }
    );
    assert_eq!(data.paths.len(), 721 + 10);
}

/// The fixtures' top-level links on both bases, `/srv -> var/srv` among
/// them: its `/var` target does not exist in the image, and the link is
/// still recorded.
#[test]
fn extraction_records_top_level_links() {
    for release in ["rhel-9.8", "rhel-10.2"] {
        let data = extract_with_fixture(release).unwrap().data;
        for (link, expected) in [
            ("/srv", "var/srv"),
            ("/root", "var/roothome"),
            ("/bin", "usr/bin"),
        ] {
            assert!(
                matches!(&data.paths[&dest(link)],
                    BasePath::DirectoryLink { target } if target == expected),
                "{release}: {link}"
            );
        }
    }
}

/// A directory whose name holds a newline is one NUL-framed record. Its
/// path is refused as a whole: it creates no entry for the part after the
/// newline and leaves the real `/etc/private` with its own metadata,
/// whichever order `find` prints them in. A trailing partial record is
/// left out the same way.
#[test]
fn a_newline_in_a_base_path_neither_aliases_nor_overwrites() {
    let private = "d\x00755\x000\x000\x00\x00/etc/private\x00";
    let newline = "d\x00700\x001\x002\x00\x00/etc/private\nsuffix\x00";
    let partial = "d\x00700\x001\x002\x00";
    for output in [
        format!("{private}{newline}"),
        format!("{newline}{private}"),
        format!("{private}{partial}"),
    ] {
        let exec = base_facts_mock("rhel-10.2", &[("find /etc", ok_with_stdout(&output))]);
        let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
        let extracted = extract_baseline(&exec, &normalized, &mut |_| {}).unwrap();
        let under_etc: Vec<_> = extracted
            .data
            .paths
            .iter()
            .filter(|(path, _)| path.as_str().starts_with("/etc"))
            .collect();
        assert_eq!(
            under_etc,
            [(
                &dest("/etc/private"),
                &BasePath::Directory {
                    mode: Mode::new(0o755).unwrap(),
                    uid: 0,
                    gid: 0
                }
            )],
            "{output:?}"
        );
        assert!(
            !extracted
                .data
                .paths
                .keys()
                .any(|path| path.as_str().contains("suffix")),
            "{output:?}"
        );
        assert_eq!(extracted.warnings.len(), 1, "{:?}", extracted.warnings);
        assert!(
            extracted.warnings[0].message.starts_with("1 path entries"),
            "{:?}",
            extracted.warnings
        );
    }
}

#[test]
fn extraction_step_failure_leaves_no_baseline() {
    for step in [
        "os-release",
        "getent passwd",
        "getent group",
        "find /etc",
        "find /",
        "dnf.conf",
    ] {
        let (result, exec) = extract_failing_at(step);
        match result {
            Err(ExtractionError::ContainerFailed {
                step: ContainerStep::Exec,
                reason,
                ..
            }) => assert_eq!(reason, "exit status 1", "{step}"),
            other => panic!("{step}: expected an exec failure, got {other:?}"),
        }
        assert!(exec.ran("podman rm -f"), "{step}: container removed");
        assert!(!exec.ran("podman inspect"), "{step}: no digest read");
    }
}

#[test]
fn weak_dependencies_follow_dnf_conf() {
    for (conf, expected) in [
        ("[main]\ngpgcheck=1\n", true),
        ("[main]\ninstall_weak_deps=False\n", false),
        ("[main]\ninstall_weak_deps = 0\n", false),
        ("[main]\ninstall_weak_deps=no\n", false),
        ("[main]\ninstall_weak_deps=True\n", true),
        ("[main]\ninstall_weak_deps=1\n", true),
        // Only `[main]` sets dnf's own options.
        ("[main]\n[other]\ninstall_weak_deps=False\n", true),
        ("[main]\n# install_weak_deps=False\n", true),
    ] {
        let exec = base_facts_mock("rhel-10.2", &[("dnf.conf", ok_with_stdout(conf))]);
        let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
        let data = extract_baseline(&exec, &normalized, &mut |_| {})
            .unwrap()
            .data;
        assert_eq!(data.installs_weak_deps, expected, "{conf:?}");
    }
}

/// A name `AccountName` refuses is left out, and the warning gives the
/// count, never the name.
#[test]
fn refused_account_names_are_counted_not_named() {
    let passwd = "root:x:0:0:root:/root:/bin/bash\nbad name:x:5000:5000::/:/sbin/nologin\n-dash:x:5001:5001::/:/sbin/nologin\n";
    let exec = base_facts_mock("rhel-10.2", &[("getent passwd", ok_with_stdout(passwd))]);
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
    let extracted = extract_baseline(&exec, &normalized, &mut |_| {}).unwrap();
    assert_eq!(
        extracted.data.accounts.users.keys().collect::<Vec<_>>(),
        [&name("root")]
    );
    assert_eq!(extracted.warnings.len(), 1, "{:?}", extracted.warnings);
    let message = &extracted.warnings[0].message;
    assert!(message.contains('2'), "{message}");
    assert!(
        !message.contains("bad name") && !message.contains("-dash"),
        "{message}"
    );
}

#[test]
fn base_reads_run_between_rpm_and_rm() {
    let exec = base_facts_mock("rhel-10.2", &[]);
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
    extract_baseline(&exec, &normalized, &mut |_| {}).unwrap();
    let log = exec.0.command_log();
    let pos = |needle: &str| {
        log.iter()
            .position(|c| c.contains(needle))
            .unwrap_or_else(|| panic!("{needle} not run: {log:?}"))
    };
    let rpm = pos("rpm -qa");
    let rm = pos("podman rm -f");
    for (_, command, _) in BASE_READS {
        let at = pos(&exec_key(command));
        assert!(rpm < at && at < rm, "{command}: {log:?}");
    }
}

// ---------------------------------------------------------------------------
// The base's SELinux store
// ---------------------------------------------------------------------------

/// A recorded bzip2 module's decompressed CIL.
fn decompressed_cil(recording: &str, file: &str) -> String {
    let bytes = selinux_fixture_bytes(recording, file);
    let mut text = String::new();
    bzip2::read::BzDecoder::new(bytes.as_slice())
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// Extraction with the SELinux reads `answers` and `extra` override, on
/// the RHEL 10 fixtures.
fn extract_selinux(
    answers: &[(&str, ExecResult)],
    extra: &[(String, ExecResult)],
) -> (
    Result<ExtractedBaseline, ExtractionError>,
    NamedContainerExecutor,
) {
    let exec = base_facts_mock_with("rhel-10.2", answers, extra);
    let normalized = NormalizedImageRef::from_validated(TEST_IMAGE.to_string());
    let result = extract_baseline(&exec, &normalized, &mut |_| {});
    (result, exec)
}

/// The recorded 10.3 base: its two virt booleans, the policy's own
/// equivalences with no `/var/srv` among them, the generated
/// `extra_varrun` as a local module with the digest of its recorded CIL,
/// configured enforcing, and no kernel argument.
#[test]
fn base_store_rhel10() {
    let extracted = extract_with_fixture("rhel-10.2").unwrap();
    assert!(extracted.warnings.is_empty(), "{:?}", extracted.warnings);
    let selinux = extracted.data.selinux;
    assert_eq!(
        selinux.booleans,
        BTreeMap::from([
            ("virt_sandbox_use_all_caps".to_string(), true),
            ("virt_use_nfs".to_string(), true),
        ])
    );
    assert!(
        !selinux.policy_equivalences.contains_key("/var/srv"),
        "{:?}",
        selinux.policy_equivalences
    );
    // R8: the 10.3 file's comment header, its extra lines and its
    // whitespace-run separators all read.
    for (subject, target) in [
        ("/var/lib/selinux", "/etc/selinux"),
        ("/var/etc", "/etc"),
        ("/var/opt", "/opt"),
        ("/var/named/chroot/var", "/var"),
        ("/home", "/var/home"),
    ] {
        assert_eq!(
            selinux.policy_equivalences.get(subject).map(String::as_str),
            Some(target),
            "{subject}"
        );
    }
    assert_eq!(selinux.policy_equivalences.len(), 31);
    assert_eq!(
        selinux.modules,
        BTreeMap::from([(
            "extra_varrun".to_string(),
            BaseModule::Local(CilDigest::of(&decompressed_cil(
                "base-10.3",
                "extra_varrun.cil.bz2"
            ))),
        )])
    );
    assert_eq!(selinux.configured, Some(SelinuxMode::Enforcing));
    assert_eq!(selinux.policy_type.as_deref(), Some("targeted"));
    assert!(selinux.kernel_args.is_empty());
    assert!(selinux.fcontext_rules.is_empty());
    assert!(selinux.port_labels.is_empty());
}

/// The recorded 9.8 base: no module at a local priority and nothing
/// disabled, so an empty inventory; the same two booleans.
#[test]
fn base_store_rhel9() {
    let extracted = extract_with_fixture("rhel-9.8").unwrap();
    assert!(extracted.warnings.is_empty(), "{:?}", extracted.warnings);
    let selinux = extracted.data.selinux;
    assert!(selinux.modules.is_empty(), "{:?}", selinux.modules);
    assert_eq!(selinux.booleans.len(), 2);
    assert_eq!(selinux.configured, Some(SelinuxMode::Enforcing));
    assert!(!selinux.policy_equivalences.contains_key("/var/srv"));
}

/// The base's module inventory over a store listing: every name in
/// effect at a local priority, generated ones included, and every name
/// turned off, at any priority; nothing else.
#[test]
fn base_inventory_rules() {
    let listing = [
        "100/base",
        "200/packaged",
        // Turned off: in at whatever priority.
        "200/offbypkg",
        "disabled/offbypkg",
        // Generated, in effect at 400.
        "400/extra_varrun",
        // A local copy shadowed by a packaged one above it.
        "150/shadowed",
        "200/shadowed",
        // A local copy over a packaged one.
        "200/overridden",
        "500/overridden",
        // A name turned off with no copy left.
        "disabled/gone",
        // Priorities below 100 are three-digit directories.
        "001/one",
        "050/fifty",
        "050/twice",
        "099/twice",
    ]
    .map(|entry| format!("{entry}\0"))
    .concat();
    let varrun = "(filecon \"/run/x\" any (system_u object_r var_run_t ((s0) (s0))))\n";
    let overridden = "(type overridden_t)\n";
    let (one, fifty, twice) = ("(type one_t)\n", "(type fifty_t)\n", "(type twice_t)\n");
    let (result, _) = extract_selinux(
        &[("modules", ok_with_stdout(&listing))],
        &[
            (
                cil_key("400", "extra_varrun"),
                ok_with_stdout(&BASE64.encode(varrun)),
            ),
            (
                cil_key("500", "overridden"),
                ok_with_stdout(&BASE64.encode(overridden)),
            ),
            (cil_key("001", "one"), ok_with_stdout(&BASE64.encode(one))),
            (
                cil_key("050", "fifty"),
                ok_with_stdout(&BASE64.encode(fifty)),
            ),
            (
                cil_key("099", "twice"),
                ok_with_stdout(&BASE64.encode(twice)),
            ),
        ],
    );
    let modules = result.unwrap().data.selinux.modules;
    assert_eq!(
        modules,
        BTreeMap::from([
            (
                "extra_varrun".to_string(),
                BaseModule::Local(CilDigest::of(varrun))
            ),
            ("gone".to_string(), BaseModule::Disabled),
            ("offbypkg".to_string(), BaseModule::Disabled),
            (
                "overridden".to_string(),
                BaseModule::Local(CilDigest::of(overridden))
            ),
            ("fifty".to_string(), BaseModule::Local(CilDigest::of(fifty))),
            ("one".to_string(), BaseModule::Local(CilDigest::of(one))),
            ("twice".to_string(), BaseModule::Local(CilDigest::of(twice))),
        ])
    );
}

/// No `/etc/selinux/config` in the base, and one with no `SELINUX=`
/// line: `configured` is `None` and the rest is still read.
#[test]
fn base_config_missing_or_lineless() {
    for config in ["", "SELINUXTYPE=targeted\n"] {
        let (result, _) = extract_selinux(&[("config", ok_with_stdout(config))], &[]);
        let selinux = result.unwrap().data.selinux;
        assert_eq!(selinux.configured, None, "{config:?}");
        assert_eq!(selinux.booleans.len(), 2, "{config:?}");
        assert!(selinux.modules.contains_key("extra_varrun"), "{config:?}");
    }
}

/// A local module whose CIL does not decompress fails the extraction:
/// no baseline, and the container is removed.
#[test]
fn base_module_decompress_failure_leaves_no_baseline() {
    let (result, exec) = extract_selinux(
        &[],
        &[(
            cil_key("400", "extra_varrun"),
            ok_with_stdout(&BASE64.encode(b"BZh9 not a bzip2 stream")),
        )],
    );
    match result {
        Err(ExtractionError::ContainerFailed {
            step: ContainerStep::Exec,
            reason,
            ..
        }) => assert!(reason.contains("extra_varrun"), "{reason}"),
        other => panic!("expected an exec failure, got {other:?}"),
    }
    assert!(exec.ran("podman rm -f"), "container removed");
    assert!(!exec.ran("podman inspect"), "no digest read");
}

/// A failed SELinux read fails the extraction like every other base
/// read, naming what it read and not passing the tool's stderr on.
#[test]
fn base_selinux_read_failure_leaves_no_baseline() {
    const STDERR: &str = "cat: /stderr-sentinel: Permission denied";
    for (step, _) in selinux_reads() {
        let (result, exec) = extract_selinux(&[(step, fail_result(STDERR))], &[]);
        match result {
            Err(ExtractionError::ContainerFailed {
                step: ContainerStep::Exec,
                reason,
                ..
            }) => {
                assert!(reason.contains(step), "{step}: {reason}");
                assert!(!reason.contains("stderr-sentinel"), "{step}: {reason}");
            }
            other => panic!("{step}: expected an exec failure, got {other:?}"),
        }
        assert!(exec.ran("podman rm -f"), "{step}: container removed");
    }
}

/// A store read that fails names the entry it read by its place in the
/// store, never by the store's path, and passes no stderr on: `store-root`
/// is configuration that runs to the end of its line, and the tools' errors
/// name the path. A file read, the module listing and a module's CIL each
/// fail under a `store-root` holding a sentinel; the extraction fails, the
/// container is removed, and the sentinel is nowhere in the error.
#[test]
fn base_store_failures_name_no_store_path() {
    const SENTINEL: &str = "password=sentinel-4f2a";
    let root = format!("/var/lib/selinux # {SENTINEL}");
    let store = format!("{root}/targeted/active");
    let booleans = format!("{store}/booleans.local");
    let modules = format!("{store}/modules");
    let cil = format!("{store}/modules/400/extra_varrun/cil");
    let cases = [
        (
            "file read",
            vec![(
                read_key(&booleans),
                fail_result(&format!("cat: {booleans}: Permission denied")),
            )],
            "booleans.local in the base image's active policy store",
        ),
        (
            "listing",
            vec![(
                exec_key(&format!("sh -c {LIST_MODULES} sh {modules}")),
                fail_result(&format!("find: '{modules}': Permission denied")),
            )],
            "modules/ in the base image's active policy store",
        ),
        (
            "CIL read",
            vec![
                (
                    exec_key(&format!("sh -c {LIST_MODULES} sh {modules}")),
                    ok_with_stdout("400/extra_varrun\0"),
                ),
                (
                    exec_key(&format!("base64 -w0 {cil}")),
                    fail_result(&format!("base64: {cil}: Input/output error")),
                ),
            ],
            "modules/400/extra_varrun/cil in the base image's active policy store",
        ),
    ];
    let conf = format!("store-root={root}\n");
    for (case, extra, entry) in cases {
        let (result, exec) = extract_selinux(&[("semanage.conf", ok_with_stdout(&conf))], &extra);
        let error = match result {
            Err(
                error @ ExtractionError::ContainerFailed {
                    step: ContainerStep::Exec,
                    ..
                },
            ) => error,
            other => panic!("{case}: expected an exec failure, got {other:?}"),
        };
        let shown = error.to_string();
        assert!(shown.contains(entry), "{case}: {shown}");
        assert!(!shown.contains(SENTINEL), "{case}: {shown}");
        assert!(!shown.contains("/var/lib/selinux"), "{case}: {shown}");
        assert!(exec.ran("podman rm -f"), "{case}: container removed");
        assert!(!exec.ran("podman inspect"), "{case}: no digest read");
    }
}

/// The `selinux=` and `enforcing=` arguments of the base's kargs.d
/// files, in file order, and nothing else.
#[test]
fn base_kargs_selinux_args() {
    let (result, _) = extract_selinux(
        &[("kargs.d", ok_with_stdout("10-selinux.toml\0"))],
        &[(
            kargs_key("10-selinux.toml"),
            ok_with_stdout("kargs = [\"enforcing=1\", \"quiet\"]\n"),
        )],
    );
    assert_eq!(result.unwrap().data.selinux.kernel_args, ["enforcing=1"]);
}

/// The store's own local settings: label rules and equivalences in file
/// order, and port labels as keys.
#[test]
fn base_store_local_settings() {
    let (result, _) = extract_selinux(
        &[
            (
                "file_contexts.local",
                ok_with_stdout(
                    "/srv/www(/.*)? system_u:object_r:httpd_sys_content_t:s0\n\
                     /srv/cache -d <<none>>\n",
                ),
            ),
            ("file_contexts.subs", ok_with_stdout("/data2 /data\n")),
            (
                "ports.local",
                ok_with_stdout(
                    "# header\nportcon tcp 8443 system_u:object_r:http_port_t:s0\n\
                     portcon tcp 9000 - 9010 system_u:object_r:http_port_t:s0\n",
                ),
            ),
        ],
        &[],
    );
    let selinux = result.unwrap().data.selinux;
    assert_eq!(
        selinux.fcontext_rules,
        [
            FcontextRule::Label {
                spec: "/srv/www(/.*)?".into(),
                file_type: FcontextFileType::All,
                context: SelinuxContext {
                    user: "system_u".into(),
                    role: "object_r".into(),
                    type_: "httpd_sys_content_t".into(),
                    level: Some("s0".into()),
                },
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            },
            FcontextRule::Unlabel {
                spec: "/srv/cache".into(),
                file_type: FcontextFileType::Directory,
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            },
            FcontextRule::Equivalence {
                subject: "/data2".into(),
                labeled_like: "/data".into(),
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            },
        ]
    );
    assert_eq!(
        selinux.port_labels.into_iter().collect::<Vec<_>>(),
        [
            PortLabelKey {
                protocol: "tcp".into(),
                port: "8443".into(),
                label_type: "http_port_t".into(),
            },
            // A range as libsemanage writes it, `low - high`, is kept as
            // `low-high`.
            PortLabelKey {
                protocol: "tcp".into(),
                port: "9000-9010".into(),
                label_type: "http_port_t".into(),
            },
        ]
    );
}
