//! A fleet's unmanaged payloads in the aggregate command (convergence spec
//! § 6.2, "Where a fleet's bytes come from"): the command reads each
//! input's `unmanaged/` beside its snapshot, holds a keyed row's bytes only
//! when they hash to the row's key, keeps each held key's bytes once in a
//! store under `aggregate/unmanaged/`, and stages the fleet's `unmanaged/`
//! from that store. A key whose bytes no input held is withheld as
//! `payload_not_in_inputs`. Refine's export of the aggregate carries the
//! store and stages `unmanaged/` from it with the same function.

use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::staging::StagingDir;
use std::path::{Path, PathBuf};

use crate::sysctl_hosts::SysctlHost;
use crate::unmanaged_redaction_test::{
    ELF, Exported, export, export_snapshot, hashing_host, host_with, scan, sha256_hex,
};
use inspectah_core::baseline::{BasePath, BaselineData, ResolutionStrategy, TargetImageIdentity};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::VariantSelection;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_pipeline::fleet_payloads::{FLEET_PAYLOAD_STORE_DIR, PayloadStore, PayloadWarning};
use inspectah_pipeline::render::configtree::{WithheldWhy, unmanaged_file_withheld};
use inspectah_pipeline::render::unmanaged::{StageError, stage_fleet_unmanaged};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ContentHash, ItemId, RefineError, RefinementOp};

/// The binary payload every case ships: binary, so it ships byte for byte.
const TOOL: &str = "/opt/app/bin/tool";

/// A second path in the same scan root.
const COPY_OF_TOOL: &str = "/opt/app/bin/tool-copy";

/// A redacted text payload.
const SERVICE_CONF: &str = "/opt/app/service.conf";

/// An unmanaged link and its own target.
const LINK: &str = "/opt/app/bin/run";
const LINK_TARGET: &str = "/usr/local/bin/run-tool";

/// A distinct binary: [`ELF`] with one trailing byte, so each is not UTF-8
/// and ships as read.
fn binary(tag: u8) -> Vec<u8> {
    let mut bytes = ELF.to_vec();
    bytes.push(tag);
    bytes
}

/// A scanned and bundled host named `hostname` holding `files`.
fn scanned(hostname: &str, files: &[(&str, Vec<u8>)]) -> Exported {
    let (exec, root) = hashing_host(hostname, files);
    let exported = export(&exec, root.path(), false);
    drop(root);
    exported
}

/// The scan tarball [`export`] packed for `host`.
pub(crate) fn scan_tarball(host: &Exported) -> PathBuf {
    host._packed.path().join("scan.tar.gz")
}

/// `tree` packed as a scan tarball at `dir/<name>.tar.gz`.
fn pack(tree: &Path, dir: &Path, name: &str) -> PathBuf {
    let tarball = dir.join(format!("{name}.tar.gz"));
    inspectah_pipeline::render::tarball::create_tarball(
        tree,
        &tarball,
        name,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the tarball packs");
    tarball
}

/// A refined host tarball of `host` that excluded `path`, at
/// `dir/<name>.tar.gz`: refine's own export of the host's scan after the
/// operator's exclusion, whose payload extraction carries only the
/// included rows' bytes.
fn refined_excluding(mut host: Exported, path: &str, dir: &Path, name: &str) -> PathBuf {
    set_unmanaged_include(&mut host.session, path, false);
    let tarball = dir.join(format!("{name}.tar.gz"));
    host.session
        .export_plan(host.session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the refined host tarball writes");
    tarball
}

/// `inspectah aggregate` over `tarballs`: its stderr and the unpacked
/// aggregate tarball's root.
pub(crate) fn aggregate(dir: &Path, tarballs: &[PathBuf]) -> (String, PathBuf) {
    let out = dir.join("aggregate.tar.gz");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .arg("aggregate")
        .args(tarballs)
        .arg("--ack-sensitive")
        .arg("--output-file")
        .arg(&out)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("inspectah aggregate runs");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    let unpacked = dir.join("aggregate");
    tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&out).expect("the aggregate tarball"),
    ))
    .unpack(&unpacked)
    .expect("the aggregate tarball unpacks");
    let root = std::fs::read_dir(&unpacked)
        .expect("the unpacked tree")
        .next()
        .expect("one top-level directory")
        .expect("a directory entry")
        .path();
    (stderr, root)
}

/// The snapshot in an unpacked tree.
fn snapshot_of(root: &Path) -> InspectionSnapshot {
    let json = std::fs::read_to_string(root.join("inspection-snapshot.json"))
        .expect("the tree holds a snapshot");
    InspectionSnapshot::load(&crate::own_base::own_base_json(&json)).expect("the snapshot loads")
}

/// Every unmanaged row at `path`.
fn rows_at<'a>(snap: &'a InspectionSnapshot, path: &str) -> Vec<&'a UnmanagedFile> {
    snap.unmanaged_files
        .iter()
        .flat_map(|s| &s.items)
        .filter(|f| f.path == path)
        .collect()
}

/// The one row at `path` whose key is `key`.
fn row_keyed<'a>(snap: &'a InspectionSnapshot, path: &str, key: &str) -> &'a UnmanagedFile {
    rows_at(snap, path)
        .into_iter()
        .find(|f| f.content_hash == key)
        .unwrap_or_else(|| panic!("a row at {path} keyed {key}"))
}

/// The store's files under `root`, by name, with their bytes.
fn store_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    let store = root.join(FLEET_PAYLOAD_STORE_DIR);
    let Ok(entries) = std::fs::read_dir(&store) else {
        return Vec::new();
    };
    let mut files: Vec<(String, Vec<u8>)> = entries
        .map(|e| e.expect("a store entry"))
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).expect("a store file reads"),
            )
        })
        .collect();
    files.sort();
    files
}

/// Every regular file under `dir`, with its bytes.
fn all_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(&d).expect("a directory").flatten() {
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).expect("metadata");
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file() {
                out.push((path.clone(), std::fs::read(&path).expect("a file reads")));
            }
        }
    }
    out
}

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The shipped copy of `path` under an export root.
fn shipped(root: &Path, path: &str) -> PathBuf {
    root.join("unmanaged").join(path.trim_start_matches('/'))
}

/// An input whose `unmanaged/` entry does not hash to its row's key is a
/// warning naming the host and the path, and its bytes are not held: the
/// row is an observation (`bytes_held: false`), the store has no copy, and
/// no file of the aggregate holds either the tarball's bytes or the key's.
#[test]
fn input_payload_hash_mismatch_warned_not_held() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (x, y, tampered) = (binary(b'X'), binary(b'Y'), binary(b'Z'));
    let a = scanned("host-a", &[(TOOL, x.clone())]);
    let b = scanned("host-b", &[(TOOL, y.clone())]);
    std::fs::write(shipped(a.scan_tree.path(), TOOL), &tampered).expect("the copy is replaced");
    let a_tarball = pack(a.scan_tree.path(), dir.path(), "host-a");

    let (stderr, root) = aggregate(dir.path(), &[a_tarball.clone(), scan_tarball(&b)]);

    let warned: Vec<&str> = stderr
        .lines()
        .filter(|l| l.starts_with("warning:") && l.contains(TOOL))
        .collect();
    assert_eq!(warned.len(), 1, "{stderr}");
    assert!(warned[0].contains("host-a"), "{stderr}");
    assert!(!warned[0].contains("host-b"), "{stderr}");
    // Hostnames need not be unique, and an unnamed host's label is not:
    // the input's own path finds the tarball.
    assert!(
        warned[0].contains(&a_tarball.display().to_string()),
        "{stderr}"
    );

    let snap = snapshot_of(&root);
    let x_row = row_keyed(&snap, TOOL, &sha256_hex(&x));
    assert_eq!(x_row.bytes_held, Some(false), "{x_row:#?}");
    assert!(!x_row.is_offered());
    assert_eq!(
        row_keyed(&snap, TOOL, &sha256_hex(&y)).bytes_held,
        Some(true)
    );
    assert_eq!(store_files(&root), vec![(sha256_hex(&y), y)]);
    for (path, bytes) in all_files(&root) {
        assert!(
            !holds(&bytes, &tampered),
            "{} holds the tampered bytes",
            path.display()
        );
        assert!(!holds(&bytes, &x), "{} holds X's bytes", path.display());
    }
}

/// Each held key's bytes are in the store once, named by their digest,
/// however many hosts and paths hold them and in whatever order the
/// inputs are given.
#[test]
fn store_holds_each_held_key_once_from_first_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let x = binary(b'X');
    let hosts: Vec<Exported> = ["host-c", "host-b", "host-a"]
        .into_iter()
        .map(|h| scanned(h, &[(TOOL, x.clone()), (COPY_OF_TOOL, x.clone())]))
        .collect();
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();

    let (stderr, root) = aggregate(dir.path(), &tarballs);

    assert!(!stderr.contains("not held"), "{stderr}");
    assert_eq!(store_files(&root), vec![(sha256_hex(&x), x.clone())]);
    let snap = snapshot_of(&root);
    for path in [TOOL, COPY_OF_TOOL] {
        let rows = rows_at(&snap, path);
        assert_eq!(rows.len(), 1, "{rows:#?}");
        assert_eq!(rows[0].bytes_held, Some(true), "{path}");
    }
}

/// The aggregate tarball ships the bytes of each included path's selected
/// offered variant from the store, and keeps every offered variant there:
/// on three hosts, X on two and Y on one, X ships and the store holds both.
#[test]
fn aggregate_tarball_stages_selected_offered_payload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (x, y) = (binary(b'X'), binary(b'Y'));
    let hosts = [
        scanned("host-a", &[(TOOL, x.clone())]),
        scanned("host-b", &[(TOOL, y.clone())]),
        scanned("host-c", &[(TOOL, x.clone())]),
    ];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();

    let (stderr, root) = aggregate(dir.path(), &tarballs);

    let snap = snapshot_of(&root);
    let selected = row_keyed(&snap, TOOL, &sha256_hex(&x));
    assert_eq!(selected.variant_selection, VariantSelection::Selected);
    assert!(
        selected.disposition.is_included(),
        "{selected:#?}\n{stderr}"
    );
    assert_eq!(
        std::fs::read(shipped(&root, TOOL)).expect("the selected variant ships"),
        x
    );
    let mut want = vec![(sha256_hex(&x), x), (sha256_hex(&y), y)];
    want.sort();
    assert_eq!(store_files(&root), want);
    crate::copy_source_exists_test::assert_every_copy_source_exists("aggregate", &root);
    let containerfile = std::fs::read_to_string(root.join("Containerfile")).unwrap();
    assert!(
        containerfile.contains(&format!("COPY unmanaged{TOOL} {TOOL}")),
        "{containerfile}"
    );
}

/// A forced include of the row at `path` in `snap`, as an operator's
/// override would set it.
fn force_include(snap: &mut InspectionSnapshot, path: &str) {
    for row in snap
        .unmanaged_files
        .as_mut()
        .expect("a section")
        .items
        .iter_mut()
        .filter(|f| f.path == path)
    {
        row.disposition = Disposition::included();
    }
}

/// `snap` rendered and its unmanaged payloads staged from `store`, as the
/// aggregate command writes its tree.
fn render_fleet(snap: &InspectionSnapshot, store: &Path) -> StagingDir {
    let tree = crate::sysctl_hosts::render_export(snap);
    stage_fleet_unmanaged(snap, store, tree.path(), &VerifiedUploads::new())
        .expect("the fleet stages");
    tree
}

/// A keyed entry whose bytes no input held (two refined host tarballs
/// that excluded a redacted payload, so neither holds it) is withheld as
/// `payload_not_in_inputs`, whatever its include: no `COPY`, no staged
/// copy, and no shipped-copy advice in `secrets-review.md`. The same row
/// marked held is the control: it is not withheld and its advice names the
/// shipped copy.
#[test]
fn entry_with_no_input_bytes_is_payload_not_in_inputs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conf = b"[db]\nport=5432\nuser=svc\npassword=alpha-secret-1\n".to_vec();
    let tarballs: Vec<PathBuf> = ["host-a", "host-b"]
        .into_iter()
        .map(|h| {
            let host = scanned(h, &[(SERVICE_CONF, conf.clone())]);
            refined_excluding(host, SERVICE_CONF, dir.path(), h)
        })
        .collect();

    let (_stderr, root) = aggregate(dir.path(), &tarballs);
    let mut snap = snapshot_of(&root);
    let rows = rows_at(&snap, SERVICE_CONF);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert!(!rows[0].content_hash.is_empty(), "the key is kept");
    assert_eq!(rows[0].bytes_held, Some(false));
    assert!(!shipped(&root, SERVICE_CONF).exists());

    force_include(&mut snap, SERVICE_CONF);
    let row = rows_at(&snap, SERVICE_CONF)[0].clone();
    assert_eq!(
        unmanaged_file_withheld(&row),
        Some(WithheldWhy::PayloadNotInInputs)
    );
    let tree = render_fleet(&snap, &root.join(FLEET_PAYLOAD_STORE_DIR));
    let containerfile = std::fs::read_to_string(tree.path().join("Containerfile")).unwrap();
    assert!(
        !containerfile
            .lines()
            .any(|l| l.starts_with("COPY") && l.contains(SERVICE_CONF)),
        "{containerfile}"
    );
    assert!(!shipped(tree.path(), SERVICE_CONF).exists());
    let review = std::fs::read_to_string(tree.path().join("secrets-review.md")).unwrap();
    let shipped_copy = format!("`unmanaged{SERVICE_CONF}`");
    assert!(!review.contains(&shipped_copy), "{review}");

    // The control: the row held, nothing else changed.
    let mut held = snap.clone();
    for row in &mut held.unmanaged_files.as_mut().unwrap().items {
        row.bytes_held = Some(true);
    }
    let row = rows_at(&held, SERVICE_CONF)[0];
    assert_eq!(unmanaged_file_withheld(row), None);
    let review = std::fs::read_to_string(
        crate::sysctl_hosts::render_export(&held)
            .path()
            .join("secrets-review.md"),
    )
    .unwrap();
    assert!(review.contains(&shipped_copy), "{review}");
}

/// Spec § 12.1, the § 6.2 row's aggregate half: refined host tarballs A
/// and B excluded a binary payload X, the only hosts holding it, beside
/// C's scan tarball holding Y at the path. X's key is kept and not held,
/// the path is excluded with `entry_kinds_differ`, the store holds Y's
/// bytes, nothing is staged at the path, and no file holds X's bytes.
#[test]
fn refined_hosts_that_excluded_x_beside_c_holding_y() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (x, y) = (binary(b'X'), binary(b'Y'));
    let mut tarballs: Vec<PathBuf> = ["host-a", "host-b"]
        .into_iter()
        .map(|h| refined_excluding(scanned(h, &[(TOOL, x.clone())]), TOOL, dir.path(), h))
        .collect();
    let c = scanned("host-c", &[(TOOL, y.clone())]);
    tarballs.push(scan_tarball(&c));

    let (stderr, root) = aggregate(dir.path(), &tarballs);

    let snap = snapshot_of(&root);
    let x_row = row_keyed(&snap, TOOL, &sha256_hex(&x));
    assert_eq!(x_row.bytes_held, Some(false), "{x_row:#?}");
    assert_eq!(
        x_row.aggregate.as_ref().expect("prevalence").hosts,
        vec!["host-a".to_string(), "host-b".to_string()]
    );
    let y_row = row_keyed(&snap, TOOL, &sha256_hex(&y));
    assert_eq!(y_row.bytes_held, Some(true));
    for row in rows_at(&snap, TOOL) {
        assert!(!row.disposition.is_included(), "{row:#?}");
        assert_eq!(
            serde_json::to_value(&row.disposition).unwrap()["reason"],
            serde_json::json!({"kind": "entry_kinds_differ"}),
            "{row:#?}\n{stderr}"
        );
    }
    assert_eq!(store_files(&root), vec![(sha256_hex(&y), y)]);
    assert!(!shipped(&root, TOOL).exists());
    for (path, bytes) in all_files(&root) {
        assert!(!holds(&bytes, &x), "{} holds X's bytes", path.display());
    }
}

/// The same with C absent: X is the only entry, offered nowhere, so no
/// option, no `COPY` naming the path and no staged copy whatever the
/// include.
#[test]
fn refined_hosts_that_excluded_x_without_c() {
    let dir = tempfile::tempdir().expect("tempdir");
    let x = binary(b'X');
    let tarballs: Vec<PathBuf> = ["host-a", "host-b"]
        .into_iter()
        .map(|h| refined_excluding(scanned(h, &[(TOOL, x.clone())]), TOOL, dir.path(), h))
        .collect();

    let (_stderr, root) = aggregate(dir.path(), &tarballs);

    let mut snap = snapshot_of(&root);
    let rows = rows_at(&snap, TOOL);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert!(!rows[0].is_offered(), "no option: {rows:#?}");
    assert!(store_files(&root).is_empty());
    for include in [false, true] {
        if include {
            force_include(&mut snap, TOOL);
        }
        let tree = render_fleet(&snap, &root.join(FLEET_PAYLOAD_STORE_DIR));
        let containerfile = std::fs::read_to_string(tree.path().join("Containerfile")).unwrap();
        assert!(
            !containerfile
                .lines()
                .any(|l| l.starts_with("COPY") && l.contains(TOOL)),
            "include {include}: {containerfile}"
        );
        assert!(!shipped(tree.path(), TOOL).exists(), "include {include}");
    }
    assert!(!shipped(&root, TOOL).exists());
}

/// A host with an unmanaged link at [`LINK`] to [`LINK_TARGET`].
fn link_host(hostname: &str) -> Exported {
    let root = tempfile::tempdir().expect("a host root");
    let on_disk = root.path().join(&LINK[1..]);
    std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(LINK_TARGET, &on_disk).unwrap();
    let host = SysctlHost::new()
        .file("/etc/hostname", &format!("{hostname}\n"))
        .link(LINK, LINK_TARGET)
        .command(&format!("test -L {LINK}"), 0, "", "");
    let (exec, files_root) = host_with(host, &[]);
    drop(files_root);
    export(&exec, root.path(), false)
}

/// How a fleet output tree carries [`LINK`], alone in its directory: its
/// directory staged, no link staged under `unmanaged/`, no links archive,
/// and an `ln -sfn` line with its recorded target.
fn assert_lone_link_carried_by_ln(via: &str, root: &Path) {
    let staged = shipped(root, LINK);
    assert!(
        staged.parent().unwrap().is_dir(),
        "{via}: the link's directory is staged"
    );
    assert!(
        std::fs::symlink_metadata(&staged).is_err(),
        "{via}: no link is staged under unmanaged/"
    );
    assert!(!root.join("unmanaged-links.tar").exists(), "{via}");
    let containerfile = std::fs::read_to_string(root.join("Containerfile")).unwrap();
    let ln = format!("ln -sfn -- '{LINK_TARGET}' '{LINK}'");
    assert!(containerfile.contains(&ln), "{via}:\n{containerfile}");
}

/// An included link that wins its path is carried in the aggregate
/// tarball as the bundler carries one alone in its directory: an
/// `ln -sfn` line with its recorded target.
#[test]
fn included_link_recreated_in_aggregate_tarball() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hosts = [link_host("host-a"), link_host("host-b")];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();

    let (stderr, root) = aggregate(dir.path(), &tarballs);

    let snap = snapshot_of(&root);
    let rows = rows_at(&snap, LINK);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].file_type, FileType::Symlink);
    assert!(rows[0].disposition.is_included(), "{rows:#?}\n{stderr}");
    assert_lone_link_carried_by_ln("aggregate", &root);
}

/// A host named `hostname` with [`TOOL`] and [`COPY_OF_TOOL`], so the
/// directory `COPY` of `/opt/app/bin/` carries the link at [`LINK`].
pub(crate) fn carrying_host(hostname: &str) -> Exported {
    let files = [(TOOL, binary(b'T')), (COPY_OF_TOOL, binary(b'C'))];
    let mut host = SysctlHost::new()
        .file("/etc/hostname", &format!("{hostname}\n"))
        .link(LINK, LINK_TARGET)
        .command(&format!("test -L {LINK}"), 0, "", "");
    for (path, bytes) in &files {
        host = host.command(
            &format!("sha256sum {path}"),
            0,
            &format!("{}  {path}\n", sha256_hex(bytes)),
            "",
        );
    }
    let (exec, root) = host_with(host, &files);
    let exported = export(&exec, root.path(), false);
    drop(root);
    exported
}

/// The aggregate tarball writes the links archive and its listing from
/// the merged snapshot, and holds no link under `unmanaged/`.
#[test]
fn aggregate_tarball_carries_links() {
    use inspectah_pipeline::render::links_tar::{UNMANAGED_LINKS_LIST, UNMANAGED_LINKS_TAR};
    let dir = tempfile::tempdir().expect("tempdir");
    let hosts = [carrying_host("host-a"), carrying_host("host-b")];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();

    let (stderr, root) = aggregate(dir.path(), &tarballs);

    let snap = snapshot_of(&root);
    let carried: Vec<(String, String)> =
        inspectah_pipeline::render::unmanaged::carried_unmanaged_links(&snap)
            .iter()
            .map(|f| {
                (
                    f.path.trim_start_matches('/').to_owned(),
                    f.link_target.clone(),
                )
            })
            .collect();
    assert_eq!(
        carried,
        vec![(LINK[1..].to_owned(), LINK_TARGET.to_owned())],
        "{stderr}"
    );
    let archive = std::fs::read(root.join(UNMANAGED_LINKS_TAR)).expect("the links archive");
    let archived: Vec<(String, String)> = tar::Archive::new(&archive[..])
        .entries()
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            assert_eq!(e.header().entry_type(), tar::EntryType::Symlink);
            (
                e.path().unwrap().display().to_string(),
                e.link_name().unwrap().unwrap().display().to_string(),
            )
        })
        .collect();
    assert_eq!(archived, carried);
    assert_eq!(
        std::fs::read_to_string(root.join(UNMANAGED_LINKS_LIST)).expect("the listing"),
        format!("{LINK} -> {LINK_TARGET}\n")
    );
    let mut aggregate = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(dir.path().join("aggregate.tar.gz")).unwrap(),
    ));
    let unmanaged_links: Vec<String> = aggregate
        .entries()
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.header().entry_type() == tar::EntryType::Symlink)
        .map(|e| e.path().unwrap().display().to_string())
        .filter(|p| {
            p.split_once('/')
                .is_some_and(|(_, rest)| rest.starts_with("unmanaged/"))
        })
        .collect();
    assert!(unmanaged_links.is_empty(), "{unmanaged_links:?}");
}

// ── Reading an input's payloads (Review focus 1) ─────────────────────

/// What one crafted tarball entry is.
enum Kind<'a> {
    File(&'a [u8]),
    Dir,
    Link(&'a str),
    HardLink(&'a str),
    Char,
    Fifo,
}

/// A gzipped tarball of `entries`, each name written into the header's
/// name field directly, since `Header::set_path` refuses `..`.
fn crafted_tarball(path: &Path, entries: &[(&str, Kind<'_>)]) {
    let file = std::fs::File::create(path).unwrap();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::fast(),
    ));
    // The reader needs a snapshot member to accept the input; its bytes
    // are not read here.
    let snapshot = [("host/inspection-snapshot.json", Kind::File(b"{}"))];
    for (name, kind) in snapshot.iter().chain(entries) {
        let mut header = tar::Header::new_old();
        let field = &mut header.as_old_mut().name;
        field[..name.len()].copy_from_slice(name.as_bytes());
        header.set_mode(0o644);
        let data: &[u8] = match kind {
            Kind::File(bytes) => {
                header.set_entry_type(tar::EntryType::Regular);
                bytes
            }
            Kind::Dir => {
                header.set_entry_type(tar::EntryType::Directory);
                &[]
            }
            Kind::Link(target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_link_name(target).unwrap();
                &[]
            }
            Kind::HardLink(target) => {
                header.set_entry_type(tar::EntryType::Link);
                header.set_link_name(target).unwrap();
                &[]
            }
            Kind::Char => {
                header.set_entry_type(tar::EntryType::Char);
                &[]
            }
            Kind::Fifo => {
                header.set_entry_type(tar::EntryType::Fifo);
                &[]
            }
        };
        header.set_size(data.len() as u64);
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap();
}

/// A path whose name holds `..` inside one component: an ordinary name.
const DOTTED: &str = "/opt/app/foo..bar";

/// A snapshot holding keyed rows for [`TOOL`] and [`DOTTED`].
fn keyed_snapshot(tool: &[u8], dotted: &[u8]) -> InspectionSnapshot {
    let row = |path: &str, bytes: &[u8]| UnmanagedFile {
        path: path.into(),
        file_type: FileType::ElfBinary,
        content_hash: sha256_hex(bytes),
        disposition: Disposition::included(),
        ..Default::default()
    };
    InspectionSnapshot {
        unmanaged_files: Some(UnmanagedFileSection {
            items: vec![row(TOOL, tool), row(DOTTED, dotted)],
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Every path under `dir` except those under `skip`, with its kind and
/// bytes, so a test sees anything created or changed outside the store.
fn walk_outside(dir: &Path, skip: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            if path.starts_with(skip) {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let what = if meta.is_dir() {
                dirs.push(path.clone());
                "dir".to_string()
            } else if meta.file_type().is_symlink() {
                format!("link {}", std::fs::read_link(&path).unwrap().display())
            } else {
                format!("file {:?}", std::fs::read(&path).unwrap())
            };
            out.push((path, what));
        }
    }
    out.sort();
    out
}

/// Spec Review focus 1, under `archive-extraction-confinement.md`: the
/// payload read holds only regular-file entries at a keyed row's path
/// under `unmanaged/` whose bytes hash to the key. A link at the path is a
/// warning and is not held; a hard link, a device or a FIFO anywhere, an
/// entry that escapes (`..` or an absolute name) or a second entry at one
/// path refuses the whole input, with nothing held from it, entries read
/// before it included. Nothing outside the store is created or changed, and the
/// store holds only digest-named files. Positive cases: the plain input,
/// and a `foo..bar` name.
#[test]
fn fleet_payload_read_refuses_non_regular_and_escaping_entries() {
    let (x, y) = (binary(b'X'), binary(b'Y'));
    let snap = keyed_snapshot(&x, &y);
    let tool = "host/unmanaged/opt/app/bin/tool";
    let dotted = "host/unmanaged/opt/app/foo..bar";

    // (name, entries, X held, Y held, the one warning, if any)
    type Case<'a> = (
        &'a str,
        Vec<(&'a str, Kind<'a>)>,
        bool,
        bool,
        Option<fn(&PayloadWarning) -> bool>,
    );
    let none = None;
    let not_regular: Option<fn(&PayloadWarning) -> bool> =
        Some(|w| matches!(w, PayloadWarning::NotRegular { .. }));
    let refused: Option<fn(&PayloadWarning) -> bool> =
        Some(|w| matches!(w, PayloadWarning::InputRefused { .. }));
    let cases: Vec<Case<'_>> = vec![
        (
            "plain",
            vec![(tool, Kind::File(&x)), (dotted, Kind::File(&y))],
            true,
            true,
            none,
        ),
        (
            // A link under `unmanaged/` is outside the link zones: the
            // reader refuses the whole input.
            "symlink at the path",
            vec![(tool, Kind::Link("/etc/shadow")), (dotted, Kind::File(&y))],
            false,
            false,
            refused,
        ),
        (
            "directory at the path",
            vec![(tool, Kind::Dir), (dotted, Kind::File(&y))],
            false,
            true,
            not_regular,
        ),
        (
            "hard link at the path",
            vec![
                (dotted, Kind::File(&y)),
                (tool, Kind::HardLink("host/unmanaged/opt/app/foo..bar")),
            ],
            false,
            false,
            refused,
        ),
        (
            "char device at the path",
            vec![(tool, Kind::Char), (dotted, Kind::File(&y))],
            false,
            false,
            refused,
        ),
        (
            "FIFO at the path",
            vec![(tool, Kind::Fifo), (dotted, Kind::File(&y))],
            false,
            false,
            refused,
        ),
        (
            "traversal after a held entry",
            vec![
                (tool, Kind::File(&x)),
                (
                    "host/unmanaged/../../victim/authorized_keys",
                    Kind::File(b"pwned"),
                ),
            ],
            false,
            false,
            refused,
        ),
        (
            "traversal back into the path",
            vec![("host/unmanaged/opt/../opt/app/bin/tool", Kind::File(&x))],
            false,
            false,
            refused,
        ),
        (
            "absolute entry",
            vec![
                (dotted, Kind::File(&y)),
                ("/victim/authorized_keys", Kind::File(b"pwned")),
            ],
            false,
            false,
            refused,
        ),
        (
            "second entry at the path",
            vec![(tool, Kind::File(&x)), (tool, Kind::File(&x))],
            false,
            false,
            refused,
        ),
    ];

    for (name, entries, x_held, y_held, warned) in cases {
        let sandbox = tempfile::tempdir().unwrap();
        let victim = sandbox.path().join("victim/authorized_keys");
        std::fs::create_dir_all(victim.parent().unwrap()).unwrap();
        std::fs::write(&victim, "original").unwrap();
        let tarball = sandbox.path().join("input.tar.gz");
        crafted_tarball(&tarball, &entries);
        let store_dir = sandbox.path().join("store");
        std::fs::create_dir(&store_dir).unwrap();
        let before = walk_outside(sandbox.path(), &store_dir);

        let mut store = PayloadStore::new(store_dir.clone());
        let warnings = store
            .read_input(&tarball, &snap, "host-a")
            .expect("no limit is crossed");

        assert_eq!(
            walk_outside(sandbox.path(), &store_dir),
            before,
            "{name}: nothing outside the store changes"
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "original");
        assert_eq!(store.holds(&sha256_hex(&x)), x_held, "{name}: X");
        assert_eq!(store.holds(&sha256_hex(&y)), y_held, "{name}: Y");
        match warned {
            Some(is_expected) => {
                assert_eq!(warnings.len(), 1, "{name}: {warnings:?}");
                assert!(is_expected(&warnings[0]), "{name}: {warnings:?}");
                assert!(warnings[0].to_string().contains("host-a"), "{name}");
            }
            None => assert!(warnings.is_empty(), "{name}: {warnings:?}"),
        }
        let mut names: Vec<String> = std::fs::read_dir(&store_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut want: Vec<String> = [(x_held, &x), (y_held, &y)]
            .into_iter()
            .filter(|(held, _)| *held)
            .map(|(_, bytes)| sha256_hex(bytes))
            .collect();
        want.sort();
        assert_eq!(names, want, "{name}: the store holds only held keys");
    }
}

/// The logical size of the sparse entry below: far past the small stream
/// budget the read is given, from an archive a few KiB long.
const SPARSE_REAL_SIZE: u64 = 16 * 1024 * 1024;

/// The stream budget the sparse read is held to.
const SPARSE_STREAM_BUDGET: u64 = 64 * 1024;

/// One tar block: the stored data of the sparse entry below.
const TAR_BLOCK: usize = 512;

/// `value` as a GNU header's 12-byte octal field.
fn octal12(field: &mut [u8; 12], value: u64) {
    field[..11].copy_from_slice(format!("{value:011o}").as_bytes());
    field[11] = 0;
}

/// A gzipped tarball holding one GNU sparse entry at `name`: `data` (one
/// tar block) stored at the end of a `real_size`-byte file whose leading
/// hole the `tar` crate fills with zeros as it reads.
fn sparse_tarball(path: &Path, name: &str, data: &[u8; TAR_BLOCK], real_size: u64) {
    let mut header = tar::Header::new_gnu();
    let gnu = header.as_gnu_mut().expect("a GNU header");
    gnu.name[..name.len()].copy_from_slice(name.as_bytes());
    octal12(&mut gnu.sparse[0].offset, real_size - TAR_BLOCK as u64);
    octal12(&mut gnu.sparse[0].numbytes, TAR_BLOCK as u64);
    octal12(&mut gnu.realsize, real_size);
    header.set_entry_type(tar::EntryType::GNUSparse);
    header.set_mode(0o644);
    header.set_size(TAR_BLOCK as u64);
    header.set_cksum();
    let file = std::fs::File::create(path).unwrap();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::fast(),
    ));
    builder.append(&header, &data[..]).unwrap();
    builder.into_inner().unwrap().finish().unwrap();
}

/// A GNU sparse entry at a keyed path is not read: the `tar` crate makes
/// its holes out of zeros above the stream budget, so reading one would
/// let a few KiB of archive write and hash a file of any size. The
/// scan's packer never writes one, and the reader refuses the input. The
/// entry's logical bytes hash to the row's key here, so a read that
/// followed them would hold the key.
#[test]
fn fleet_payload_read_refuses_sparse_entries() {
    let data = [b'S'; TAR_BLOCK];
    let mut logical = vec![0u8; SPARSE_REAL_SIZE as usize - TAR_BLOCK];
    logical.extend_from_slice(&data);
    let snap = keyed_snapshot(&logical, &binary(b'Y'));

    let sandbox = tempfile::tempdir().unwrap();
    let tarball = sandbox.path().join("input.tar.gz");
    sparse_tarball(
        &tarball,
        "host/unmanaged/opt/app/bin/tool",
        &data,
        SPARSE_REAL_SIZE,
    );
    assert!(std::fs::metadata(&tarball).unwrap().len() < SPARSE_STREAM_BUDGET);
    let store_dir = sandbox.path().join("store");
    std::fs::create_dir(&store_dir).unwrap();

    let mut store = PayloadStore::new(store_dir.clone());
    let limits = inspectah_pipeline::archive::ArchiveLimits {
        stream_bytes: SPARSE_STREAM_BUDGET,
        ..inspectah_pipeline::archive::ArchiveLimits::SCAN
    };
    let warnings = store
        .read_input_with_limits(&tarball, &snap, "host-a", &limits)
        .expect("no limit is crossed");

    let stored: Vec<(String, u64)> = std::fs::read_dir(&store_dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                e.metadata().unwrap().len(),
            )
        })
        .collect();
    assert!(stored.is_empty(), "the store holds {stored:?}");
    assert!(!store.holds(&sha256_hex(&logical)));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        matches!(&warnings[0], PayloadWarning::InputRefused { reason, .. } if reason.contains("sparse")),
        "{warnings:?}"
    );
}

/// Staging refuses a store entry that is missing or does not hash to the
/// selected variant's key, naming the path, and a snapshot path that
/// escapes the export root; it writes nothing outside `unmanaged/`.
#[test]
fn stage_fleet_unmanaged_refuses_a_missing_or_mismatched_store_entry() {
    let x = binary(b'X');
    let key = sha256_hex(&x);
    let snapshot = |path: &str| InspectionSnapshot {
        unmanaged_files: Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: path.into(),
                file_type: FileType::ElfBinary,
                content_hash: key.clone(),
                bytes_held: Some(true),
                disposition: Disposition::included(),
                variant_selection: VariantSelection::Only,
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };

    let sandbox = tempfile::tempdir().unwrap();
    let store = sandbox.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let out = sandbox.path().join("out");
    std::fs::create_dir(&out).unwrap();

    let err =
        stage_fleet_unmanaged(&snapshot(TOOL), &store, &out, &VerifiedUploads::new()).unwrap_err();
    assert!(matches!(err, StageError::Missing { .. }), "{err}");
    assert!(err.to_string().contains(TOOL), "{err}");

    std::fs::write(store.join(&key), binary(b'Z')).unwrap();
    let err =
        stage_fleet_unmanaged(&snapshot(TOOL), &store, &out, &VerifiedUploads::new()).unwrap_err();
    assert!(matches!(err, StageError::Mismatch { .. }), "{err}");
    assert!(err.to_string().contains(TOOL), "{err}");
    assert!(!shipped(&out, TOOL).exists());

    std::fs::write(store.join(&key), &x).unwrap();
    let err = stage_fleet_unmanaged(
        &snapshot("/opt/../../escaped"),
        &store,
        &out,
        &VerifiedUploads::new(),
    )
    .unwrap_err();
    assert!(matches!(err, StageError::Path { .. }), "{err}");
    assert!(!sandbox.path().join("escaped").exists());

    stage_fleet_unmanaged(&snapshot(TOOL), &store, &out, &VerifiedUploads::new())
        .expect("a held key stages");
    assert_eq!(std::fs::read(shipped(&out, TOOL)).unwrap(), x);
}

// ── Refine's include of an unmanaged file ────────────────────────────

/// `tarball` unpacked under `dir/<name>`: the root of its one top-level
/// directory.
fn unpack(tarball: &Path, dir: &Path, name: &str) -> PathBuf {
    let unpacked = dir.join(name);
    tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).expect("the tarball opens"),
    ))
    .unpack(&unpacked)
    .expect("the tarball unpacks");
    std::fs::read_dir(&unpacked)
        .expect("the unpacked tree")
        .next()
        .expect("one top-level directory")
        .expect("a directory entry")
        .path()
}

/// `session` exported at its current generation, unpacked under
/// `dir/<name>`.
fn export_of(session: &RefineSession, dir: &Path, name: &str) -> PathBuf {
    let tarball = dir.join(format!("{name}.tar.gz"));
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    unpack(&tarball, dir, name)
}

/// `include` of the unmanaged file at `path`, as the UI sends it.
fn set_unmanaged_include(session: &mut RefineSession, path: &str, include: bool) {
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::UnmanagedFile { path: path.into() },
            include,
            acknowledged: false,
        })
        .expect("refine applies the include");
}

/// Whether the export at `root` carries `path`: a staged copy, and a
/// `COPY` whose source is `unmanaged<path>` or a directory above it.
fn carries(root: &Path, path: &str) -> (bool, bool) {
    let containerfile = std::fs::read_to_string(root.join("Containerfile")).unwrap();
    let copied = containerfile.lines().any(|l| {
        l.strip_prefix("COPY unmanaged")
            .and_then(|rest| rest.split_whitespace().next())
            .is_some_and(|src| src == path || (src.ends_with('/') && path.starts_with(src)))
    });
    (shipped(root, path).exists(), copied)
}

/// On a single host, excluding an unmanaged file in refine takes it out of
/// the export's `unmanaged/` and its Containerfile, and including it again
/// brings both back with the scan's bytes. The other file is untouched.
#[test]
fn refine_exclude_of_an_unmanaged_file_changes_the_export() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (x, other) = (binary(b'X'), binary(b'O'));
    let mut host = scanned(
        "host-a",
        &[(TOOL, x.clone()), (COPY_OF_TOOL, other.clone())],
    );

    let before = export_of(&host.session, dir.path(), "untouched");
    assert_eq!(carries(&before, TOOL), (true, true));

    set_unmanaged_include(&mut host.session, TOOL, false);
    let row = rows_at(&host.session.snapshot_projected(), TOOL)[0].clone();
    assert!(!row.disposition.is_included(), "{row:#?}");
    assert!(
        matches!(row.disposition, Disposition::Decided { edited: true, .. }),
        "the operator's edit is recorded: {row:#?}"
    );
    let excluded = export_of(&host.session, dir.path(), "excluded");
    assert_eq!(carries(&excluded, TOOL), (false, false));
    assert_eq!(carries(&excluded, COPY_OF_TOOL), (true, true));
    assert_eq!(
        std::fs::read(shipped(&excluded, COPY_OF_TOOL)).unwrap(),
        other
    );

    set_unmanaged_include(&mut host.session, TOOL, true);
    let restored = export_of(&host.session, dir.path(), "restored");
    assert_eq!(carries(&restored, TOOL), (true, true));
    assert_eq!(std::fs::read(shipped(&restored, TOOL)).unwrap(), x);
}

/// The same on a fleet: excluding the path in refine's aggregate session
/// takes it out of the view's projection and the export, and including it
/// brings it back.
#[test]
fn refine_exclude_of_a_fleet_unmanaged_file_changes_the_export() {
    let dir = tempfile::tempdir().expect("tempdir");
    let x = binary(b'X');
    let hosts = [
        scanned("host-a", &[(TOOL, x.clone())]),
        scanned("host-b", &[(TOOL, x.clone())]),
    ];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();
    let (_stderr, root) = aggregate(dir.path(), &tarballs);
    let mut session = inspectah_refine::tarball::from_tarball(&dir.path().join("aggregate.tar.gz"))
        .expect("refine opens the aggregate");
    session.set_tarball_path(dir.path().join("aggregate.tar.gz"));
    assert_eq!(carries(&root, TOOL), (true, true));

    set_unmanaged_include(&mut session, TOOL, false);
    for row in rows_at(&session.snapshot_projected(), TOOL) {
        assert!(!row.disposition.is_included(), "{row:#?}");
    }
    let excluded = export_of(&session, dir.path(), "excluded");
    assert_eq!(carries(&excluded, TOOL), (false, false));

    set_unmanaged_include(&mut session, TOOL, true);
    let restored = export_of(&session, dir.path(), "restored");
    assert_eq!(carries(&restored, TOOL), (true, true));
    assert_eq!(std::fs::read(shipped(&restored, TOOL)).unwrap(), x);
}

// ── Refine's export of a fleet (convergence plan Task 28) ────────────

/// Refine opened on the aggregate tarball `aggregate` writes at
/// `dir/aggregate.tar.gz`.
fn open_aggregate(dir: &Path) -> RefineSession {
    let tarball = dir.join("aggregate.tar.gz");
    let mut session =
        inspectah_refine::tarball::from_tarball(&tarball).expect("refine opens the aggregate");
    session.set_tarball_path(tarball);
    session
}

/// `SelectVariant` of the unmanaged entry at `path` keyed `key`.
fn select(session: &mut RefineSession, path: &str, key: &str) -> Result<(), RefineError> {
    session.apply(RefinementOp::SelectVariant {
        item_id: ItemId::UnmanagedFile { path: path.into() },
        target: ContentHash::new(key.to_owned()).expect("a digest"),
        acknowledged: false,
    })
}

/// Spec § 12.1, the § 6.2 row's export half: refined host tarballs A and
/// B excluded X, beside C's scan holding Y. In refine, `SelectVariant` of
/// X is refused, since no input held its bytes; after selecting and
/// including Y the export's `unmanaged/<path>` holds Y's bytes, X's row
/// stays excluded, and no file in the aggregate tarball or the export
/// holds X's bytes.
#[test]
fn refined_fleet_export_ships_the_selected_offered_payload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (x, y) = (binary(b'X'), binary(b'Y'));
    let mut tarballs: Vec<PathBuf> = ["host-a", "host-b"]
        .into_iter()
        .map(|h| refined_excluding(scanned(h, &[(TOOL, x.clone())]), TOOL, dir.path(), h))
        .collect();
    let c = scanned("host-c", &[(TOOL, y.clone())]);
    tarballs.push(scan_tarball(&c));
    let (_stderr, root) = aggregate(dir.path(), &tarballs);
    let mut session = open_aggregate(dir.path());

    let refused = select(&mut session, TOOL, &sha256_hex(&x)).unwrap_err();
    assert!(
        matches!(refused, RefineError::UnknownTarget(_)),
        "a SelectVariant of an entry not offered is 422: {refused:?}"
    );
    select(&mut session, TOOL, &sha256_hex(&y)).expect("Y is offered");
    set_unmanaged_include(&mut session, TOOL, true);

    let projected = session.snapshot_projected();
    assert!(
        !row_keyed(&projected, TOOL, &sha256_hex(&x))
            .disposition
            .is_included()
    );
    assert!(
        row_keyed(&projected, TOOL, &sha256_hex(&y))
            .disposition
            .is_included()
    );
    let export = export_of(&session, dir.path(), "refined-fleet");
    assert_eq!(std::fs::read(shipped(&export, TOOL)).unwrap(), y);
    assert_eq!(carries(&export, TOOL), (true, true));
    assert_eq!(store_files(&export), vec![(sha256_hex(&y), y)]);
    for tree in [&root, &export] {
        for (path, bytes) in all_files(tree) {
            assert!(!holds(&bytes, &x), "{} holds X's bytes", path.display());
        }
    }
    crate::copy_source_exists_test::assert_every_copy_source_exists("refined fleet", &export);
}

/// The aggregate tarball of `hosts` with its store edited by `edit`,
/// repacked at `dir/aggregate.tar.gz`.
fn aggregate_with_store(dir: &Path, tarballs: &[PathBuf], edit: impl Fn(&Path)) {
    let built = dir.join("built");
    std::fs::create_dir(&built).unwrap();
    let (_stderr, root) = aggregate(&built, tarballs);
    edit(&root.join(FLEET_PAYLOAD_STORE_DIR));
    pack(&root, dir, "aggregate");
}

/// Refine's export of a fleet stages `unmanaged/` from the store the
/// aggregate tarball carries, so a store entry that is missing or does not
/// hash to the selected variant's key refuses the export and names the
/// path, as the aggregate command's own staging does.
#[test]
fn export_refuses_missing_or_mismatched_store_entry() {
    let (x, y) = (binary(b'X'), binary(b'Y'));
    let hosts = [
        scanned("host-a", &[(TOOL, x.clone())]),
        scanned("host-b", &[(TOOL, y.clone())]),
        scanned("host-c", &[(TOOL, x.clone())]),
    ];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();
    let key = sha256_hex(&x);
    for case in ["missing", "mismatched"] {
        let dir = tempfile::tempdir().expect("tempdir");
        aggregate_with_store(dir.path(), &tarballs, |store| match case {
            "missing" => std::fs::remove_file(store.join(&key)).unwrap(),
            _ => std::fs::write(store.join(&key), binary(b'Z')).unwrap(),
        });
        let session = open_aggregate(dir.path());
        let err = session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&dir.path().join("export.tar.gz"))
            .expect_err(case);
        assert!(err.to_string().contains(TOOL), "{case}: {err}");
        assert!(!dir.path().join("export.tar.gz").exists(), "{case}");
    }
}

/// An included link that wins its path is carried in refine's export of
/// the fleet as the aggregate tarball carries it.
#[test]
fn included_link_recreated_in_export() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hosts = [link_host("host-a"), link_host("host-b")];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();
    aggregate(dir.path(), &tarballs);
    let session = open_aggregate(dir.path());
    let export = export_of(&session, dir.path(), "refined-fleet");
    assert_lone_link_carried_by_ln("refine", &export);
}

/// Spec § 6.2: an included regular-file fleet entry with no key is an
/// observation whose bytes no input held, so it ships nothing. It is
/// withheld, never refused: a fleet holding one beside an included offered
/// payload exports, ships the offered payload, and has no `COPY` and no
/// staged copy for the keyless one, which reads as withheld in the render.
#[test]
fn keyless_fleet_observation_is_withheld_beside_an_offered_payload() {
    const KEYLESS: &str = "/opt/app/bin/unbundled";
    let dir = tempfile::tempdir().expect("tempdir");
    let x = binary(b'X');
    let hosts = [
        scanned("host-a", &[(TOOL, x.clone())]),
        scanned("host-b", &[(TOOL, x.clone())]),
    ];
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();
    let built = dir.path().join("built");
    std::fs::create_dir(&built).unwrap();
    let (_stderr, root) = aggregate(&built, &tarballs);

    // The offered row's twin at another path, as a fleet holds a row the
    // bundler wrote no bytes for: included, regular, no key.
    let mut snap = snapshot_of(&root);
    let section = snap.unmanaged_files.as_mut().expect("a section");
    let mut keyless = section
        .items
        .iter()
        .find(|f| f.path == TOOL)
        .expect("the offered row")
        .clone();
    keyless.path = KEYLESS.into();
    keyless.content_hash.clear();
    keyless.bytes_held = None;
    keyless.variant_selection = VariantSelection::Only;
    assert!(keyless.disposition.is_included());
    section.items.push(keyless.clone());
    assert_eq!(
        unmanaged_file_withheld(&keyless),
        Some(WithheldWhy::PayloadNotInInputs)
    );
    std::fs::write(
        root.join("inspection-snapshot.json"),
        serde_json::to_string(&snap).expect("the snapshot serializes"),
    )
    .unwrap();
    pack(&root, dir.path(), "aggregate");

    let session = open_aggregate(dir.path());
    let export = export_of(&session, dir.path(), "refined-fleet");
    assert_eq!(std::fs::read(shipped(&export, TOOL)).unwrap(), x);
    assert_eq!(carries(&export, TOOL), (true, true));
    assert_eq!(carries(&export, KEYLESS), (false, false));
    crate::copy_source_exists_test::assert_every_copy_source_exists("refined fleet", &export);
}

// ── Payloads under a base link (containerfile simplification § 7.5) ──

/// The directory every case's payloads live under, which the base image
/// of [`scanned_under_base_link`] holds as a link.
const LINKED_DIR: &str = "/opt/app";

/// A scanned and bundled host named `hostname` holding `files`, whose base
/// image holds [`LINKED_DIR`] as a directory link: the bundler stages its
/// payloads under `base-links/`, not `unmanaged/`. Each host is aimed at
/// the same base, so the aggregate keeps that base's paths.
fn scanned_under_base_link(hostname: &str, files: &[(&str, Vec<u8>)]) -> Exported {
    let (exec, root) = hashing_host(hostname, files);
    let mut snap = scan(&exec, false, Vec::new());
    snap.target_image = Some(TargetImageIdentity {
        image_ref: "registry.example/base:1".into(),
        strategy: ResolutionStrategy::OsRelease,
    });
    snap.baseline = Some(BaselineData {
        image_digest: "sha256:0".into(),
        packages: Default::default(),
        extracted_at: "2026-12-06T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: [(
            Destination::new(LINKED_DIR).expect("a path"),
            BasePath::DirectoryLink {
                target: "/usr/share/app".into(),
            },
        )]
        .into(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    });
    let exported = export_snapshot(snap, &exec, root.path());
    drop(root);
    exported
}

/// A payload under a directory the base holds as a link is read from the
/// input's `base-links/`, where the bundler staged it, as one under
/// `unmanaged/` is: two hosts holding it aggregate to a held key whose
/// bytes the store keeps, the aggregate stages it under `base-links/`, and
/// refine's export of the aggregate carries it there and nowhere under
/// `unmanaged/`.
#[test]
fn payload_under_a_base_link_is_held_and_exported_under_base_links() {
    let dir = tempfile::tempdir().expect("tempdir");
    let x = binary(b'X');
    let hosts = [
        scanned_under_base_link("host-a", &[(TOOL, x.clone())]),
        scanned_under_base_link("host-b", &[(TOOL, x.clone())]),
    ];
    for host in &hosts {
        assert_eq!(
            std::fs::read(host.scan_tree.path().join("base-links").join(&TOOL[1..]))
                .expect("the scan stages the payload under base-links/"),
            x
        );
    }
    let tarballs: Vec<PathBuf> = hosts.iter().map(scan_tarball).collect();

    let (stderr, root) = aggregate(dir.path(), &tarballs);

    let snap = snapshot_of(&root);
    let rows = rows_at(&snap, TOOL);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0].bytes_held, Some(true), "{rows:#?}\n{stderr}");
    assert_eq!(store_files(&root), vec![(sha256_hex(&x), x.clone())]);
    let session = open_aggregate(dir.path());
    let export = export_of(&session, dir.path(), "refined-fleet");
    for tree in [&root, &export] {
        assert_eq!(
            std::fs::read(tree.join("base-links").join(&TOOL[1..]))
                .expect("the payload is staged under base-links/"),
            x,
            "{}",
            tree.display()
        );
        assert!(!shipped(tree, TOOL).exists(), "{}", tree.display());
    }
}
