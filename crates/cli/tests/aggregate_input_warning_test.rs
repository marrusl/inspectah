//! `inspectah aggregate` stops on an input it cannot load, naming it once.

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
    crate::own_base::give_own_base(&mut snap);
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

/// One unloadable input among good ones stops the run, `--strict` or
/// not: the error names it once, by its file name alone, and nothing is
/// written.
#[test]
fn an_unloadable_input_fails_the_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bad = dir.path().join("broken.tar.gz");
    std::fs::write(&bad, b"not a tarball").expect("write the bad input");
    let inputs = vec![
        scan_tarball("web-1", dir.path()),
        scan_tarball("web-2", dir.path()),
        bad.clone(),
    ];
    let out = dir.path().join("fleet.json");
    for strict in [false, true] {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"));
        cmd.arg("aggregate")
            .args(&inputs)
            .arg("--json-only")
            .arg("--output-file")
            .arg(&out);
        if strict {
            cmd.arg("--strict");
        }
        let output = cmd
            .stdin(std::process::Stdio::null())
            .output()
            .expect("inspectah aggregate runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "the bad input stops the run:\n{stderr}"
        );
        assert_eq!(
            stderr.matches("broken.tar.gz").count(),
            1,
            "named once:\n{stderr}"
        );
        assert!(
            !stderr.contains(&*dir.path().to_string_lossy()),
            "by its file name alone:\n{stderr}"
        );
        assert!(!out.exists(), "nothing is written");
    }
}

/// A tarball at `path` holding `snapshot` as its top directory's
/// `inspection-snapshot.json`, then one empty regular member at each of
/// `extra` below the top directory.
fn tarball_with(path: &Path, top: &str, snapshot: &[u8], extra: &[String]) {
    let file = std::fs::File::create(path).expect("create the input");
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::fast(),
    ));
    let mut append = |name: &str, data: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("{top}/{name}"), data)
            .expect("append a member");
    };
    append("inspection-snapshot.json", snapshot);
    for name in extra {
        append(name, b"");
    }
    builder
        .into_inner()
        .expect("finish the tar")
        .finish()
        .expect("finish the gzip");
}

/// The snapshot a scan tarball holds.
fn snapshot_json(tarball: &Path) -> Vec<u8> {
    inspectah_pipeline::archive::read_snapshot(
        tarball,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball reads")
    .into_bytes()
}

/// An input past a read limit fails the run, naming the limit and the
/// member, and writes no tarball, `--strict` or not; so does an input the
/// reader refuses another way, naming the member.
#[test]
fn aggregate_limit_fails_the_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let good = vec![
        scan_tarball("web-1", dir.path()),
        scan_tarball("web-2", dir.path()),
    ];
    // A third host's snapshot, so no crafted input repeats a hostname.
    let snapshot = snapshot_json(&scan_tarball("web-3", dir.path()));
    let run = |inputs: &[PathBuf], out: &Path| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"))
            .arg("aggregate")
            .args(inputs)
            .arg("--output-file")
            .arg(out)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("inspectah aggregate runs");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // The snapshot and 10,000 more: one past the member count.
    let over = dir.path().join("over.tar.gz");
    let extra: Vec<String> = (0..10_000).map(|i| format!("misc/f{i:05}")).collect();
    tarball_with(&over, "over", &snapshot, &extra);
    let out = dir.path().join("fleet-over.tar.gz");
    let mut inputs = good.clone();
    inputs.push(over);
    let (ok, stderr) = run(&inputs, &out);
    assert!(!ok, "a limit fails the run:\n{stderr}");
    assert!(stderr.contains("member count limit of 10000"), "{stderr}");
    assert!(
        stderr.contains("misc/f09999"),
        "names the member:\n{stderr}"
    );
    assert!(!out.exists(), "no tarball is written");

    // A repeated member is refused, not a limit: the run stops too.
    let dup = dir.path().join("dup.tar.gz");
    tarball_with(&dup, "dup", &snapshot, &["misc/a".into(), "misc/a".into()]);
    let out = dir.path().join("fleet-dup.tar.gz");
    let mut inputs = good.clone();
    inputs.push(dup);
    let (ok, stderr) = run(&inputs, &out);
    assert!(!ok, "a refused input fails the run:\n{stderr}");
    let line = stderr
        .lines()
        .find(|l| l.contains("dup.tar.gz"))
        .unwrap_or_else(|| panic!("the error names the input:\n{stderr}"));
    assert!(line.contains("misc/a"), "{line}");
    assert!(!out.exists(), "no tarball is written");
}
