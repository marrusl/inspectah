//! The launch check (autosave spec § 2.2), run through the real binary
//! with stdin closed and `--yes`: it never reads input, warns before the
//! server starts when the session file cannot be written, and lets the
//! server start either way.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::refine_shutdown_test::{STARTUP_BOUND, copy_fixture, spawn_refine};
use crate::staging_cleanup_test::writes_into_read_only_directories;

/// Printed once the server is listening.
const STARTING: &str = "Starting refine server on";
const START_LINE: &str = "Session saved to";
const WARNING: &str = "Warning: refine cannot write the session file";
const FRESH_ADVICE: &str = "run it on a copy of the tarball";
const RESUMED_ADVICE: &str = "The session you resumed is still in that file";

/// Makes `dir` read-only until dropped.
struct ReadOnly<'a>(&'a Path);

impl<'a> ReadOnly<'a> {
    fn new(dir: &'a Path) -> Self {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).expect("chmod");
        Self(dir)
    }
}

impl Drop for ReadOnly<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// Everything refine prints before it says the server is starting.
fn launch_output(tarball: &Path, extra: &[&str]) -> String {
    let server = spawn_refine(tarball, extra, &[]);
    server.lines_through(STARTING, STARTUP_BOUND).join("\n")
}

#[test]
fn a_writable_fresh_session_prints_the_start_line() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = copy_fixture(dir.path());
    let sidecar = inspectah_refine::autosave::session_file_path(&tarball);

    let out = launch_output(&tarball, &[]);
    assert!(
        out.contains(&format!(
            "{START_LINE} {} after each change.",
            sidecar.display()
        )),
        "{out}"
    );
    assert!(!out.contains(WARNING), "{out}");
}

#[test]
fn a_read_only_fresh_session_warns_and_the_server_starts() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tarball = copy_fixture(dir.path());
    let _ro = ReadOnly::new(dir.path());

    let out = launch_output(&tarball, &[]);
    assert!(out.contains(WARNING), "{out}");
    assert!(out.contains(FRESH_ADVICE), "{out}");
    assert!(!out.contains(START_LINE), "{out}");
}

#[test]
fn a_resumed_session_whose_resume_write_fails_gets_the_resumed_warning() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tarball = copy_fixture(dir.path());
    let state = inspectah_refine::autosave::SessionState {
        schema_version: 3,
        tarball_path: tarball.clone(),
        tarball_hash: inspectah_refine::autosave::compute_tarball_hash(&tarball).unwrap(),
        timeline: vec![],
        cursor: 0,
        saved_at: "1795153386s".into(),
    };
    inspectah_refine::autosave::save_session(&state, &tarball).unwrap();
    let _ro = ReadOnly::new(dir.path());

    let out = launch_output(&tarball, &[]);
    assert!(out.contains("Resuming the saved session (--yes)."), "{out}");
    assert!(out.contains(WARNING), "{out}");
    assert!(out.contains(RESUMED_ADVICE), "{out}");
    assert!(!out.contains(START_LINE), "{out}");
}
