//! `inspectah build` status lines, run through the binary.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The stderr line that names a kept build context.
const KEPT_PREFIX: &str = "Build context kept at ";

/// A build tarball holding only a Containerfile under a prefix directory.
fn build_tarball(dir: &Path) -> PathBuf {
    let mut builder = tar::Builder::new(Vec::new());
    let containerfile = b"FROM registry.example/base:1\n";
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header
        .set_path("output/Containerfile")
        .expect("the entry path is valid");
    header.set_size(containerfile.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder
        .append(&header, &containerfile[..])
        .expect("the Containerfile entry appends");
    let tar_bytes = builder.into_inner().expect("the tar archive finishes");
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut gz, &tar_bytes).expect("the archive compresses");
    let tarball = dir.join("export.tar.gz");
    std::fs::write(&tarball, gz.finish().expect("gzip finishes")).expect("write the tarball");
    tarball
}

/// A `bin` directory under `dir` holding an executable `podman` script
/// with the given body.
#[cfg(unix)]
fn fake_podman(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("create the bin directory");
    let podman = bin.join("podman");
    std::fs::write(&podman, script).expect("write the fake podman");
    std::fs::set_permissions(&podman, std::fs::Permissions::from_mode(0o755))
        .expect("make the fake podman executable");
    bin
}

/// Runs `inspectah build` with `bin` first on PATH and HOME under `dir`,
/// so a kept context lands in the test's own directory.
fn run_build(dir: &Path, bin: &Path, tarball: &Path, extra: &[&str]) -> Output {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).expect("create HOME");
    Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .arg("build")
        .arg(tarball)
        .args(["--tag", "img:v1"])
        .args(extra)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .stdin(Stdio::null())
        .output()
        .expect("inspectah build runs")
}

/// A Podman that cannot be executed (its interpreter is missing) still
/// leaves a receipt for the kept context before the error.
#[cfg(unix)]
#[test]
fn a_podman_that_fails_to_execute_still_names_the_kept_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = fake_podman(dir.path(), "#!/nonexistent/interpreter\n");
    let tarball = build_tarball(dir.path());

    let output = run_build(dir.path(), &bin, &tarball, &["--keep-context"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("failed to execute podman"),
        "the exec error is reported:\n{stderr}"
    );
    let kept = stderr
        .lines()
        .find_map(|l| l.strip_prefix(KEPT_PREFIX))
        .unwrap_or_else(|| panic!("no kept-context receipt:\n{stderr}"));
    assert!(
        Path::new(kept).join("Containerfile").is_file(),
        "the named directory holds the context:\n{stderr}"
    );
}

/// A dry run without `--keep-context` does not point at the temporary
/// context it removed; it says so and how to keep it. With
/// `--keep-context` it still starts with `cd` into the kept directory.
#[cfg(unix)]
#[test]
fn a_dry_run_names_only_a_context_that_still_exists() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Never run: a dry run only looks podman up.
    let bin = fake_podman(dir.path(), "#!/bin/sh\nexit 99\n");
    let tarball = build_tarball(dir.path());

    let output = run_build(dir.path(), &bin, &tarball, &["--dry-run"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("podman build"), "{stdout}");
    assert!(
        !stdout.lines().any(|l| l.starts_with("cd ")),
        "no cd into a removed directory:\n{stdout}"
    );
    assert!(
        stderr.contains("Build context removed: pass --keep-context to keep it"),
        "{stderr}"
    );

    let output = run_build(dir.path(), &bin, &tarball, &["--dry-run", "--keep-context"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let kept = stderr
        .lines()
        .find_map(|l| l.strip_prefix(KEPT_PREFIX))
        .unwrap_or_else(|| panic!("no kept-context receipt:\n{stderr}"));
    assert!(
        stdout.lines().any(|l| l == format!("cd {kept}")),
        "the command starts in the kept directory:\n{stdout}"
    );
    assert!(!stderr.contains("Build context removed"), "{stderr}");
}
