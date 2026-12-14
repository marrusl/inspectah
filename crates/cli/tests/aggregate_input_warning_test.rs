//! `inspectah aggregate` reports each input it cannot load once.

use std::path::{Path, PathBuf};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::os::OsRelease;
use inspectah_pipeline::render;
use inspectah_pipeline::render::tarball::create_tarball;

/// A minimal scan tarball for `hostname` in `dir`.
fn scan_tarball(hostname: &str, dir: &Path) -> PathBuf {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!(hostname));
    snap.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    let tree = dir.join(hostname);
    render::render_all(&snap, &RenderContext { target: None }, &tree).expect("the host renders");
    let tarball = dir.join(format!("{hostname}.tar.gz"));
    create_tarball(
        &tree,
        &tarball,
        hostname,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    tarball
}

/// One unloadable input among good ones gets one warning line, and
/// `--strict` still counts it.
#[test]
fn an_unloadable_input_is_warned_about_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bad = dir.path().join("broken.tar.gz");
    std::fs::write(&bad, b"not a tarball").expect("write the bad input");
    let inputs = vec![
        scan_tarball("web-1", dir.path()),
        scan_tarball("web-2", dir.path()),
        bad.clone(),
    ];
    let run = |strict: bool| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"));
        cmd.arg("aggregate")
            .args(&inputs)
            .arg("--json-only")
            .arg("--output-file")
            .arg(dir.path().join("fleet.json"));
        if strict {
            cmd.arg("--strict");
        }
        let output = cmd
            .stdin(std::process::Stdio::null())
            .output()
            .expect("inspectah aggregate runs");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (ok, stderr) = run(false);
    assert!(ok, "{stderr}");
    let mentions = stderr
        .lines()
        .filter(|l| l.contains(&*bad.to_string_lossy()))
        .count();
    assert_eq!(mentions, 1, "one warning for the bad input:\n{stderr}");

    let (ok, stderr) = run(true);
    assert!(!ok, "--strict refuses a skipped input:\n{stderr}");
    assert!(stderr.contains("aborting due to --strict"), "{stderr}");
}
