//! § 10.1 T12 over every snapshot the ownership contract matrix builds,
//! and T16's refine half.
//!
//! Each snapshot is exported as `inspectah scan` writes it (payloads
//! bundled from the host, `render_all`, the tarball), imported the way
//! `inspectah refine <tarball>` does (`from_tarball`, then the tarball
//! path set so the export reads the payloads), and exported untouched.
//! The two tarballs agree on the Containerfile, every staged mode and
//! the `ownership` section, and § 0's switch is unchanged; the warnings
//! the export returns carry the ownership notice and § 5.8's
//! after-deployment text once (T19's refine half). An aggregate
//! has no host to bundle from, so its CLI side renders the snapshot and
//! stages its payloads from a store as the aggregate command does, and
//! its refine side imports the same tarball.

use inspectah_core::types::verified_upload::VerifiedUploads;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use inspectah_pipeline::export_warning::ExportWarning;
use inspectah_pipeline::render::ownership::OwnershipPlan;
use inspectah_pipeline::render::ownership_notice::after_deployment_notice;

use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_pipeline::fleet_payloads::FLEET_PAYLOAD_STORE_DIR;
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::{bundle_unmanaged_files, stage_fleet_unmanaged};

#[path = "../../pipeline/tests/ownership_support/mod.rs"]
pub(crate) mod ownership_support;

use ownership_support::{AFTER_DEPLOYMENT_ITEMS, Built, Members, matrix_snapshots, members};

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
    if built.host.is_none() && snap.aggregate_meta.is_some() {
        fleet_payload_store(&snap, &out);
    }
    render_all(&snap, &RenderContext { target: None }, &out).expect("render");
    if built.host.is_none() && snap.aggregate_meta.is_some() {
        stage_fleet_unmanaged(
            &snap,
            &out.join(FLEET_PAYLOAD_STORE_DIR),
            &out,
            &VerifiedUploads::new(),
        )
        .expect("the fleet stages");
    }
    let tarball = dir.join("scan.tar.gz");
    create_tarball(
        &out,
        &tarball,
        "host",
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("pack");
    tarball
}

/// The matrix fleet's payload store, as the aggregate command writes it
/// into `out`: the bytes of every key the fleet offers, read from the
/// fleet's two hosts bundled as their scans bundle them, held once under
/// `aggregate/unmanaged/`. The matrix merges bundled inputs, so its rows
/// carry these keys; refine's export of a fleet stages `unmanaged/` from
/// this store, so the fleet's CLI side needs it as the aggregate tarball
/// has it.
fn fleet_payload_store(snap: &inspectah_core::snapshot::InspectionSnapshot, out: &Path) {
    use inspectah_pipeline::render::configtree::unmanaged_file_withheld;
    let offered: std::collections::BTreeSet<&str> = snap
        .unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| f.is_offered() && unmanaged_file_withheld(f).is_none())
        .map(|f| f.content_hash.as_str())
        .collect();
    let store = out.join(FLEET_PAYLOAD_STORE_DIR);
    std::fs::create_dir_all(&store).expect("the store");
    for host in [
        ownership_support::acl_host(),
        ownership_support::main_host(),
    ] {
        let mut input = ownership_support::scan(&host);
        let root = host.payload_root();
        let exec = host.executor();
        let bundled = tempfile::tempdir().expect("the bundle dir");
        bundle_unmanaged_files(
            &mut input,
            bundled.path(),
            root.path(),
            &ScreenedExecutor::new(&exec),
        )
        .expect("bundle");
        for row in input.unmanaged_files.iter().flat_map(|s| &s.items) {
            let key = row.content_hash.as_str();
            if !offered.contains(key) || store.join(key).exists() {
                continue;
            }
            let copy = bundled
                .path()
                .join("unmanaged")
                .join(row.path.trim_start_matches('/'));
            std::fs::copy(copy, store.join(key)).expect("the store file");
        }
    }
    for key in offered {
        assert!(store.join(key).exists(), "no input holds {key}");
    }
}

/// `tarball` imported into a refine session and exported untouched, with
/// the warnings the export returns.
fn refine_tarball(tarball: &Path, dir: &Path) -> (PathBuf, Vec<ExportWarning>) {
    let mut session = inspectah_refine::tarball::from_tarball(tarball).expect("the import");
    session.set_tarball_path(tarball.to_path_buf());
    let export = dir.join("export.tar.gz");
    let warnings = session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export)
        .expect("the export writes");
    (export, warnings)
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

/// The matrix snapshot whose Containerfile and staged modes T12 does not
/// compare: it carries refine include edits (an RPM-modified config and
/// the SSSD files excluded), and refine re-applies its tier defaults to
/// config includes on import (`normalize_config_defaults`), so an
/// untouched export of it carries those files again. That is the backlog
/// item `inspectah-scan-tarball-and-refine-export-disagree-on-defaults`,
/// not ownership's parity. Its `ownership` section, § 0's switch and the
/// export's warnings are still compared; the matrix's T29 row reads this
/// snapshot.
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
        let dir = tempfile::tempdir().expect("tempdir");
        let tarball = cli_tarball(&built, dir.path());
        let cli = members(&tarball);
        let (export, warnings) = refine_tarball(&tarball, dir.path());
        let refine = members(&export);

        if name != REDEFAULTED {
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
            let notice = OwnershipPlan::from_snapshot(&built.snapshot, &Default::default())
                .export_notice()
                .expect("every matrix plan has notes");
            assert_eq!(
                warnings.iter().filter(|w| **w == notice).count(),
                1,
                "{name}: the ownership notice: {warnings:?}"
            );
        }

        let (cli_snap, refine_snap) = (snapshot_json(&cli), snapshot_json(&refine));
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

        // T19, refine half: the returned warnings carry the
        // after-deployment text once, all four items.
        assert_eq!(
            warnings
                .iter()
                .filter(|w| **w == after_deployment_notice())
                .count(),
            1,
            "{name}: {warnings:?}"
        );
        let text: String = warnings
            .iter()
            .map(|w| format!("{}\n", w.text().expect("a text entry")))
            .collect();
        for item in AFTER_DEPLOYMENT_ITEMS {
            assert_eq!(text.matches(item).count(), 1, "{name}: {item:?}");
        }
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
    let (export, _) = refine_tarball(&cli_tarball(&built, dir.path()), dir.path());
    let export = members(&export);
    assert_eq!(export["config/etc/ssh/sshd_config"].0, 0o600);
}
