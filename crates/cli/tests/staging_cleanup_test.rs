//! Every export removes its temporary staging tree, including one holding
//! directories staged without the owner write bit (containerfile
//! simplification spec § 7.4: a staged directory keeps its recorded
//! mode).
//!
//! Each case runs the export in a child process whose `TMPDIR` is a
//! fresh directory, and checks that directory is empty once it ends.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, OwnershipSection, PathRecord};
use inspectah_pipeline::render;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::staging::StagingDir;

/// Set only in the child process: where its refine export writes.
const CHILD_DOWNLOAD: &str = "INSPECTAH_TEST_STAGING_DOWNLOAD";

/// The child test, by its path in this binary.
const CHILD_TEST: &str = "staging_cleanup_test::refine_export_in_a_child_process";

/// The read-only directory, holding a file and [`SEALED`].
pub(crate) const READ_ONLY: (&str, u16) = ("/etc/dm-ro", 0o555);

/// The directory below [`READ_ONLY`] only its owner may read.
pub(crate) const SEALED: (&str, u16) = ("/etc/dm-ro/sealed", 0o500);

/// Each carried file.
pub(crate) const FILES: [&str; 2] = ["/etc/dm-ro/app.conf", "/etc/dm-ro/sealed/key.conf"];

fn recorded(bits: u16) -> Ownership {
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("valid account name"),
        id: 0,
    };
    Ownership::Recorded {
        owner: root.clone(),
        group: root,
        mode: Mode::new(bits).expect("valid mode"),
    }
}

/// A host carrying [`FILES`], with [`READ_ONLY`] and [`SEALED`] recorded
/// at their modes.
fn snapshot(hostname: &str) -> InspectionSnapshot {
    let mut ownership = OwnershipSection::default();
    for (path, bits) in [READ_ONLY, SEALED] {
        ownership.paths.insert(
            Destination::new(path).expect("valid destination"),
            PathRecord::Directory {
                host: recorded(bits),
                clamp: None,
            },
        );
    }
    for path in FILES {
        ownership.paths.insert(
            Destination::new(path).expect("valid destination"),
            PathRecord::File {
                host: recorded(0o644),
                clamp: None,
            },
        );
    }
    let mut snap = InspectionSnapshot {
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: FILES
                .iter()
                .map(|path| ConfigFileEntry {
                    path: (*path).into(),
                    content: "x = 1\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                })
                .collect(),
        }),
        ownership: Some(ownership),
        ..InspectionSnapshot::new()
    };
    snap.meta
        .insert("hostname".into(), serde_json::Value::from(hostname));
    snap
}

/// Whether this process writes into a directory it has no write bit on,
/// as root does: then a `0555` directory never stops a removal.
pub(crate) fn writes_into_read_only_directories() -> bool {
    let dir = tempfile::tempdir().expect("tempdir");
    let probe = dir.path().join("probe");
    std::fs::create_dir(&probe).expect("probe dir");
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let writes = std::fs::create_dir(probe.join("child")).is_ok();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    writes
}

/// Every directory member below `prefix`, by image path, with its mode.
fn directory_members(tarball: &Path, prefix: &str) -> BTreeMap<String, u32> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).expect("the tarball opens"),
    ));
    archive
        .entries()
        .expect("entries")
        .map(|e| e.expect("an entry"))
        .filter(|e| e.header().entry_type() == tar::EntryType::Directory)
        .filter_map(|e| {
            let name = e.path().expect("a path").display().to_string();
            let rel = name
                .trim_end_matches('/')
                .strip_prefix(&format!("{prefix}/config"))?
                .to_owned();
            Some((rel, e.header().mode().expect("a mode") & 0o7777))
        })
        .collect()
}

/// The staged directories reached the tarball at their recorded modes,
/// so the export did stage them.
pub(crate) fn assert_staged_restrictive(tarball: &Path, prefix: &str) {
    let members = directory_members(tarball, prefix);
    for (path, bits) in [READ_ONLY, SEALED] {
        assert_eq!(
            members.get(path).copied(),
            Some(u32::from(bits)),
            "{path}, of {members:?}"
        );
    }
}

/// What the child left in its temp directory.
fn leftovers(tmp: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(tmp)
        .expect("the child's temp directory")
        .map(|e| e.expect("an entry").path())
        .collect()
}

/// `command`, run with `tmp` as its temp directory, succeeds.
fn run_with_tmpdir(command: &mut Command, tmp: &Path) {
    let output = command
        .env("TMPDIR", tmp)
        .stdin(Stdio::null())
        .output()
        .expect("the child runs");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The child half of [`refine_export_removes_its_staging_tree`]: refine's
/// export of the snapshot, written where [`CHILD_DOWNLOAD`] names.
#[test]
#[ignore = "run in a child process by refine_export_removes_its_staging_tree"]
fn refine_export_in_a_child_process() {
    let Some(download) = std::env::var_os(CHILD_DOWNLOAD) else {
        eprintln!("skipped: {CHILD_DOWNLOAD} names no download");
        return;
    };
    inspectah_refine::session::render_refine_export(
        &snapshot("web-1"),
        Path::new(&download),
        None,
        None,
        None,
        None,
    )
    .expect("the export writes");
}

#[test]
fn refine_export_removes_its_staging_tree() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let dir = StagingDir::new().expect("a test directory");
    let tmp = dir.path().join("tmp");
    std::fs::create_dir(&tmp).expect("the child's temp directory");
    let download = dir.path().join("export.tar.gz");
    run_with_tmpdir(
        Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", CHILD_TEST, "--ignored", "--test-threads=1"])
            .env(CHILD_DOWNLOAD, &download),
        &tmp,
    );

    assert_staged_restrictive(&download, "export");
    assert_eq!(leftovers(&tmp), Vec::<PathBuf>::new(), "the staging tree");
    dir.close().expect("the test directory is removed");
}

#[test]
fn aggregate_removes_its_staging_trees() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let dir = StagingDir::new().expect("a test directory");
    let tmp = dir.path().join("tmp");
    std::fs::create_dir(&tmp).expect("the command's temp directory");
    let inputs: Vec<PathBuf> = ["web-1", "web-2"]
        .iter()
        .map(|host| scan_tarball(dir.path(), host))
        .collect();
    let out = dir.path().join("aggregate.tar.gz");
    run_with_tmpdir(
        Command::new(env!("CARGO_BIN_EXE_inspectah"))
            .arg("aggregate")
            .args(&inputs)
            .arg("--ack-sensitive")
            .arg("--output-file")
            .arg(&out),
        &tmp,
    );

    assert_staged_restrictive(&out, &aggregate_prefix(&out));
    assert_eq!(leftovers(&tmp), Vec::<PathBuf>::new(), "the staging trees");
    dir.close().expect("the test directory is removed");
}

/// The scan tarball of [`snapshot`] for `host`, packed in `dir`.
pub(crate) fn scan_tarball(dir: &Path, host: &str) -> PathBuf {
    let tree = dir.join(host);
    let snap = crate::own_base::with_own_base(snapshot(host));
    render::render_all(&snap, &RenderContext { target: None }, &tree).expect("render");
    let tarball = dir.join(format!("{host}.tar.gz"));
    create_tarball(
        &tree,
        &tarball,
        host,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    tarball
}

/// The aggregate tarball's top-level directory.
pub(crate) fn aggregate_prefix(tarball: &Path) -> String {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).expect("the tarball opens"),
    ));
    let first = archive
        .entries()
        .expect("entries")
        .next()
        .expect("a member")
        .expect("an entry");
    let path = first.path().expect("a path").into_owned();
    path.components()
        .next()
        .expect("a top-level component")
        .as_os_str()
        .to_string_lossy()
        .into_owned()
}
