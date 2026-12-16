//! A fleet's cached repo-less RPMs in the aggregate command: each input
//! scan tarball holds its host's cached RPM under `repoless-packages/`,
//! the aggregate tarball carries the ones its snapshot names, and a refine
//! export of the aggregate that includes the package stages the RPM its
//! `COPY` names. A cached RPM no input holds gets no `COPY`.

use std::path::{Path, PathBuf};

use crate::copy_source_exists_test::assert_every_copy_source_exists;
use crate::unit_hosts::{self, UnitHost};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_pipeline::redaction::{RedactOptions, redact};
use inspectah_pipeline::render;
use inspectah_refine::types::{ItemId, RefinementOp};

/// The repo-less package each host installed from a local RPM.
const PROBE: &str = "probe";
/// Its RPM's file name, as the host's dnf cache holds it and the
/// Containerfile copies it.
const PROBE_RPM: &str = "probe-1.0-1.el9.x86_64.rpm";
/// The `COPY` an included cached RPM renders.
const PROBE_COPY: &str = "COPY repoless-packages/probe-1.0-1.el9.x86_64.rpm /tmp/";

/// A host with `PROBE` installed from a local RPM its dnf cache keeps at
/// `cached`, and one configuration file, so the export has a `COPY` whatever
/// the probe's include.
fn host(hostname: &str, cached: &Path) -> UnitHost {
    UnitHost::new()
        .base_package("glibc")
        .enabled_repos(&["appstream", "baseos"])
        .package("httpd")
        .userinstalled(&["httpd"])
        .package_from(PROBE, "@commandline")
        .command(
            "find /var/cache/dnf -name *.rpm -type f",
            &format!("{}\n", cached.display()),
        )
        .file("/etc/hostname", &format!("{hostname}\n"))
        .dir("/etc/app")
        .file("/etc/app/app.conf", "workers=4\n")
}

/// `hostname`'s scan tarball in `dir`, written as `inspectah scan` writes
/// it: the snapshot scanned and decided, every artifact rendered and the
/// cached RPM, holding `rpm_bytes`, staged under `repoless-packages/`. With
/// `drop_rpm`, the tarball is packed without it, as a tarball whose RPM was
/// lost after the scan.
fn scan_tarball(hostname: &str, rpm_bytes: &[u8], drop_rpm: bool, dir: &Path) -> PathBuf {
    let cache = dir.join(format!("{hostname}-cache"));
    std::fs::create_dir_all(&cache).expect("the dnf cache");
    let cached = cache.join(PROBE_RPM);
    std::fs::write(&cached, rpm_bytes).expect("the cached RPM");
    let mut snap = unit_hosts::scan_unredacted(host(hostname, &cached));
    snap.meta.insert("hostname".into(), hostname.into());
    redact(&mut snap, &RedactOptions::default());
    inspectah_pipeline::orchestrate::finish_scan(&mut snap, &host(hostname, &cached).build());
    let tree = dir.join(format!("{hostname}-tree"));
    std::fs::create_dir_all(&tree).expect("the scan tree");
    render::render_all(&snap, &RenderContext { target: None }, &tree).expect("render");
    let refused = render::repoless::write_cached_rpms(&snap, &tree).expect("the RPM stages");
    assert!(refused.is_empty(), "{refused:?}");
    assert!(
        tree.join("repoless-packages").join(PROBE_RPM).is_file(),
        "the scan stages the cached RPM: the case under test"
    );
    if drop_rpm {
        std::fs::remove_dir_all(tree.join("repoless-packages")).expect("the RPM is dropped");
    }
    let tarball = dir.join(format!("{hostname}.tar.gz"));
    render::tarball::create_tarball(
        &tree,
        &tarball,
        hostname,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("pack");
    tarball
}

/// `tarball` unpacked into `dir`: the root under its one top-level
/// directory.
fn unpack(tarball: &Path, dir: &Path) -> PathBuf {
    tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).expect("the tarball"),
    ))
    .unpack(dir)
    .expect("the tarball unpacks");
    std::fs::read_dir(dir)
        .expect("the unpacked tree")
        .next()
        .expect("one top-level directory")
        .expect("a directory entry")
        .path()
}

/// `inspectah aggregate` over `inputs`, written into `dir`: its stderr
/// and the aggregate tarball.
fn aggregate(dir: &Path, inputs: &[PathBuf]) -> (String, PathBuf) {
    let out = dir.join("aggregate-fleet.tar.gz");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .arg("aggregate")
        .args(inputs)
        .arg("--ack-sensitive")
        .arg("--output-file")
        .arg(&out)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("inspectah aggregate runs");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    (stderr, out)
}

/// The aggregate's refine export with `PROBE` included, acknowledged as
/// the UI's confirmation acknowledges it, unpacked under `dir`.
fn export_including_probe(aggregate: &Path, dir: &Path) -> PathBuf {
    let mut session = inspectah_refine::tarball::from_tarball(aggregate).expect("refine opens it");
    session.set_tarball_path(aggregate.to_path_buf());
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: PROBE.into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: true,
        })
        .expect("the probe is included");
    let tarball = dir.join("fleet-refined.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let unpacked = dir.join("export");
    unpack(&tarball, &unpacked)
}

/// The probe's row in the snapshot at `root`.
fn probe_row(root: &Path) -> inspectah_core::types::rpm::PackageEntry {
    let json = std::fs::read_to_string(root.join("inspection-snapshot.json")).expect("a snapshot");
    let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(&json))
        .expect("the snapshot loads");
    snap.rpm
        .expect("an rpm section")
        .packages_added
        .into_iter()
        .find(|p| p.name == PROBE)
        .expect("the probe's row")
}

/// Two hosts' scans hold the probe's cached RPM: the aggregate carries it
/// under `repoless-packages/`, and an export that includes the probe
/// stages the file its `COPY` names.
#[test]
fn included_fleet_repoless_rpm_is_in_the_export() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rpm = b"probe RPM bytes\n";
    let inputs = [
        scan_tarball("web01", rpm, false, dir.path()),
        scan_tarball("web02", rpm, false, dir.path()),
    ];
    let (stderr, agg) = aggregate(dir.path(), &inputs);
    assert!(!stderr.contains(PROBE_RPM), "no RPM warning: {stderr}");

    let aggregate_root = unpack(&agg, &dir.path().join("aggregate"));
    assert_eq!(
        std::fs::read(aggregate_root.join("repoless-packages").join(PROBE_RPM)).ok(),
        Some(rpm.to_vec()),
        "the aggregate carries the hosts' cached RPM"
    );
    assert!(probe_row(&aggregate_root).repoless_cached);

    let export = export_including_probe(&agg, dir.path());
    let containerfile =
        std::fs::read_to_string(export.join("Containerfile")).expect("a Containerfile");
    assert!(
        containerfile.lines().any(|l| l == PROBE_COPY),
        "the included probe installs from its RPM:\n{containerfile}"
    );
    assert_eq!(
        std::fs::read(export.join("repoless-packages").join(PROBE_RPM)).ok(),
        Some(rpm.to_vec()),
        "the export stages the RPM its COPY names"
    );
    assert_every_copy_source_exists("fleet export with an included repo-less RPM", &export);
}

/// No input tarball holds the probe's RPM: the aggregate carries none,
/// warns naming each input, records the row as not cached, and an export
/// that includes the probe renders no `COPY` for it.
#[test]
fn fleet_repoless_rpm_no_input_holds_has_no_copy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let rpm = b"probe RPM bytes\n";
    let inputs = [
        scan_tarball("web01", rpm, true, dir.path()),
        scan_tarball("web02", rpm, true, dir.path()),
    ];
    let (stderr, agg) = aggregate(dir.path(), &inputs);
    for host in ["web01", "web02"] {
        assert!(
            stderr
                .lines()
                .any(|l| l.contains(PROBE_RPM) && l.contains(host) && l.contains("not in")),
            "the aggregate names the missing RPM of {host}: {stderr}"
        );
    }

    let aggregate_root = unpack(&agg, &dir.path().join("aggregate"));
    assert!(!aggregate_root.join("repoless-packages").exists());
    assert!(
        !probe_row(&aggregate_root).repoless_cached,
        "a row whose RPM no input holds is not cached in the fleet"
    );

    let export = export_including_probe(&agg, dir.path());
    let containerfile =
        std::fs::read_to_string(export.join("Containerfile")).expect("a Containerfile");
    assert!(
        !containerfile.contains("repoless-packages/"),
        "no COPY names an RPM no input holds:\n{containerfile}"
    );
    assert!(
        containerfile.contains("# MANUAL: probe (no repo source, RPM not in cache)"),
        "the Containerfile says how to supply it:\n{containerfile}"
    );
    assert_every_copy_source_exists("fleet export whose repo-less RPM no input holds", &export);
}

/// One input holds the RPM and the other lost it; then both hold it with
/// different bytes. The fleet carries the copy an input holds, from the
/// first host in hostname order, and warns about the copy that differs.
#[test]
fn fleet_repoless_rpm_is_carried_once_from_the_first_holder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let one = dir.path().join("one");
    std::fs::create_dir_all(&one).expect("case dir");
    let inputs = [
        scan_tarball("web01", b"first\n", true, &one),
        scan_tarball("web02", b"second\n", false, &one),
    ];
    let (stderr, agg) = aggregate(&one, &inputs);
    assert!(
        stderr
            .lines()
            .any(|l| l.contains(PROBE_RPM) && l.contains("web01") && l.contains("not in")),
        "{stderr}"
    );
    let root = unpack(&agg, &one.join("aggregate"));
    assert_eq!(
        std::fs::read(root.join("repoless-packages").join(PROBE_RPM)).ok(),
        Some(b"second\n".to_vec()),
        "the copy one input holds is carried"
    );
    assert!(probe_row(&root).repoless_cached);

    let both = dir.path().join("both");
    std::fs::create_dir_all(&both).expect("case dir");
    // Listed in reverse, so the order is the command's, not the caller's.
    let inputs = [
        scan_tarball("web02", b"second\n", false, &both),
        scan_tarball("web01", b"first\n", false, &both),
    ];
    let (stderr, agg) = aggregate(&both, &inputs);
    assert!(
        stderr
            .lines()
            .any(|l| l.contains(PROBE_RPM) && l.contains("web02") && l.contains("differs")),
        "{stderr}"
    );
    let root = unpack(&agg, &both.join("aggregate"));
    assert_eq!(
        std::fs::read(root.join("repoless-packages").join(PROBE_RPM)).ok(),
        Some(b"first\n".to_vec()),
        "the first host's copy, in hostname order, is carried"
    );
}
