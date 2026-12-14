//! A scan tarball whose directories are recorded read-only opens in every
//! reader that unpacks it: refine, the aggregate, and the build
//! extraction. Each directory member carries its recorded mode (fix for
//! containerfile simplification spec § 7.4), and RHEL and Fedora ship
//! `/usr/lib` and `/usr/bin` as `0555`, so a reader that applied a
//! directory's mode before writing its children could not open a real
//! scan.

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use inspectah_pipeline::staging::StagingDir;

use crate::staging_cleanup_test::{
    FILES, READ_ONLY, SEALED, aggregate_prefix, assert_staged_restrictive, scan_tarball,
    writes_into_read_only_directories,
};

#[test]
fn read_only_directories_open_in_every_reader() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let dir = StagingDir::new().expect("a test directory");
    let scans: Vec<_> = ["web-1", "web-2"]
        .iter()
        .map(|host| scan_tarball(dir.path(), host))
        .collect();
    assert_staged_restrictive(&scans[0], "web-1");

    inspectah_refine::tarball::from_tarball(&scans[0]).expect("refine opens the scan");

    let aggregate = dir.path().join("aggregate.tar.gz");
    let output = Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .arg("aggregate")
        .args(&scans)
        .arg("--ack-sensitive")
        .arg("--output-file")
        .arg(&aggregate)
        .stdin(Stdio::null())
        .output()
        .expect("the aggregate runs");
    assert!(
        output.status.success(),
        "the aggregate loads the scans\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_staged_restrictive(&aggregate, &aggregate_prefix(&aggregate));
    inspectah_refine::tarball::from_tarball(&aggregate).expect("refine opens the aggregate");

    let staging = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        &scans[0],
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &staging,
    )
    .expect("the build extraction");
    let context = staging.path().to_path_buf();
    let config = context.join("config");
    for (path, bits) in [READ_ONLY, SEALED] {
        let on_disk = std::fs::symlink_metadata(config.join(path.trim_start_matches('/')))
            .expect("extracted")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(on_disk, u32::from(bits), "{path}: the build context's mode");
    }
    for file in FILES {
        assert!(
            config.join(file.trim_start_matches('/')).is_file(),
            "{file} is extracted"
        );
    }
    dir.close().expect("the test directory is removed");
}
