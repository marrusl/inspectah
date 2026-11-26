//! § 10.1 T12 over every snapshot the ownership contract matrix builds,
//! and T16's refine half.
//!
//! Each snapshot is exported as `inspectah scan` writes it (payloads
//! bundled from the host, `render_all`, the tarball), imported the way
//! `inspectah refine <tarball>` does (`from_tarball`, then the tarball
//! path set so the export reads the payloads), and exported untouched.
//! The two tarballs agree on the Containerfile, every staged mode and
//! the `ownership` section, and § 0's switch is unchanged. An aggregate
//! has no host to bundle from, so its CLI side renders the snapshot and
//! its refine side imports the same tarball.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;

#[path = "../../pipeline/tests/ownership_support/mod.rs"]
mod ownership_support;

use ownership_support::{Built, matrix_snapshots};

/// Every regular member: mode (permission and special bits) and bytes.
type Members = BTreeMap<String, (u32, Vec<u8>)>;

/// The CLI tarball of `built`, under `dir`.
fn cli_tarball(built: &Built, dir: &Path) -> PathBuf {
    let out = dir.join("scan");
    let mut snap = built.snapshot.clone();
    if let Some(host) = &built.host {
        let root = host.payload_root();
        let exec = host.executor();
        bundle_unmanaged_files(&mut snap, &out, root.path(), &ScreenedExecutor::new(&exec))
            .expect("bundle");
    }
    render_all(&snap, &RenderContext { target: None }, &out).expect("render");
    let tarball = dir.join("scan.tar.gz");
    create_tarball(&out, &tarball, "host").expect("pack");
    tarball
}

/// `tarball` imported into a refine session and exported untouched.
fn refine_tarball(tarball: &Path, dir: &Path) -> PathBuf {
    let mut session = inspectah_refine::tarball::from_tarball(tarball).expect("the import");
    session.set_tarball_path(tarball.to_path_buf());
    let export = dir.join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export)
        .expect("the export writes");
    export
}

fn members(tarball: &Path) -> Members {
    let file = std::fs::File::open(tarball).expect("the tarball opens");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut out = BTreeMap::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let raw = entry.path().expect("path").to_string_lossy().to_string();
        let path = raw.split_once('/').map_or(raw.clone(), |(_, p)| p.into());
        let mode = entry.header().mode().expect("mode") & 0o7777;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
        out.insert(path, (mode, bytes));
    }
    out
}

/// The staged tree's modes: every member under `config/`, `drop-ins/`
/// and `unmanaged/`.
fn staged_modes(members: &Members) -> BTreeMap<&str, u32> {
    members
        .iter()
        .filter(|(path, _)| {
            ["config/", "drop-ins/", "unmanaged/"]
                .iter()
                .any(|root| path.starts_with(root))
        })
        .map(|(path, (mode, _))| (path.as_str(), *mode))
        .collect()
}

fn snapshot_json(members: &Members) -> serde_json::Value {
    serde_json::from_slice(&members["inspection-snapshot.json"].1).expect("the snapshot parses")
}

/// The matrix snapshot T12 does not hold: it carries refine include
/// edits (an RPM-modified config and the SSSD files excluded), and refine
/// re-applies its tier defaults to config includes on import
/// (`normalize_config_defaults`), so an untouched export of it includes
/// them again. That is the backlog item
/// `inspectah-scan-tarball-and-refine-export-disagree-on-defaults`, not
/// ownership's parity; the matrix's T29 row reads this snapshot.
const REDEFAULTED: &str = "main-edited";

fn containerfile(members: &Members) -> String {
    String::from_utf8(members["Containerfile"].1.clone()).expect("utf-8")
}

/// § 10.1 T12: an unedited export equals the CLI tarball, for every
/// snapshot the matrix builds.
#[test]
fn ownership_parity_every_matrix_snapshot() {
    for built in matrix_snapshots() {
        let name = built.name;
        if name == REDEFAULTED {
            continue;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let tarball = cli_tarball(&built, dir.path());
        let cli = members(&tarball);
        let refine = members(&refine_tarball(&tarball, dir.path()));

        let (cli_snap, refine_snap) = (snapshot_json(&cli), snapshot_json(&refine));
        assert_eq!(
            containerfile(&refine),
            containerfile(&cli),
            "{name}: the Containerfiles differ"
        );
        assert_eq!(
            staged_modes(&refine),
            staged_modes(&cli),
            "{name}: the staged modes differ"
        );
        assert!(cli_snap["ownership"].is_object(), "{name}: no ownership");
        assert_eq!(
            refine_snap["ownership"], cli_snap["ownership"],
            "{name}: the ownership sections differ"
        );
        let delivery = |s: &serde_json::Value| s["users_groups"]["local_user_delivery"].clone();
        assert_eq!(delivery(&refine_snap), delivery(&cli_snap), "{name}");
        assert_eq!(
            delivery(&cli_snap),
            serde_json::to_value(
                built
                    .snapshot
                    .users_groups
                    .as_ref()
                    .expect("users")
                    .local_user_delivery
            )
            .expect("json"),
            "{name}: § 0's value is the snapshot's"
        );
    }
}

/// § 10.1 T16, refine half: the refine download of the collected host
/// keeps a `0600` config file at `0600`.
#[test]
fn ownership_parity_refine_download_keeps_0600() {
    let built = matrix_snapshots()
        .into_iter()
        .find(|b| b.name == "main")
        .expect("the main snapshot");
    let dir = tempfile::tempdir().expect("tempdir");
    let export = members(&refine_tarball(
        &cli_tarball(&built, dir.path()),
        dir.path(),
    ));
    assert_eq!(export["config/etc/ssh/sshd_config"].0, 0o600);
}
