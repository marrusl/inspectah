//! `inspectah build` extracts through the shared reader: the extracted
//! tree is the build context as the tarball holds it, the links files
//! included, a link is accepted only under `base-links/`, and a refused
//! tarball is a preflight failure naming the member and the rule, before
//! any podman command is built.
//!
//! The dry runs need `podman` on `PATH`, since a build looks it up before
//! it extracts; without one they say so and check only the extraction.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_pipeline::archive::ArchiveLimits;
use inspectah_pipeline::build::{
    BuildConfig, BuildOutcome, BuildReport, extract_context, plan_and_execute,
};
use inspectah_pipeline::render::links_tar::{UNMANAGED_LINKS_LIST, UNMANAGED_LINKS_TAR};
use inspectah_pipeline::staging::{StagingDir, remove_tree};

/// The text the reader refuses a link outside `base-links/` with.
const LINK_RULE: &str = "links are only accepted under base-links/";

/// What one crafted member is.
enum K {
    Dir(u32),
    File(&'static [u8]),
    Link(&'static str),
    Sparse,
}

/// A gzipped tarball at `dir/<name>.tar.gz` holding `T/` with a snapshot
/// and a Containerfile, then `extra`. Names are written into the header's
/// name field directly, since `Header::set_path` refuses `..`.
fn crafted(dir: &Path, name: &str, extra: &[(&str, K)]) -> PathBuf {
    let base = [
        ("T/", K::Dir(0o755)),
        ("T/inspection-snapshot.json", K::File(b"{}")),
        (
            "T/Containerfile",
            K::File(b"FROM registry.example/base:1\n"),
        ),
    ];
    let mut builder = tar::Builder::new(Vec::new());
    for (member, kind) in base.iter().chain(extra) {
        let mut header = tar::Header::new_gnu();
        let field = &mut header.as_gnu_mut().unwrap().name;
        field[..member.len()].copy_from_slice(member.as_bytes());
        let data: &[u8] = match kind {
            K::Dir(mode) => {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(*mode);
                &[]
            }
            K::File(bytes) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(0o644);
                bytes
            }
            K::Link(target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_mode(0o777);
                header.set_link_name(target).unwrap();
                &[]
            }
            K::Sparse => {
                header.set_entry_type(tar::EntryType::GNUSparse);
                header.set_mode(0o644);
                // A sparse header's real size, which the parser reads first.
                header.as_gnu_mut().unwrap().realsize = *b"00000000000\0";
                &[]
            }
        };
        header.set_size(data.len() as u64);
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&builder.into_inner().unwrap()).unwrap();
    let path = dir.join(format!("{name}.tar.gz"));
    std::fs::write(&path, gz.finish().unwrap()).unwrap();
    path
}

fn podman_present() -> bool {
    std::process::Command::new("which")
        .arg("podman")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn dry_run(tarball: &Path, keep_context: bool) -> BuildReport {
    plan_and_execute(&BuildConfig {
        tarball: tarball.to_path_buf(),
        tag: "img:v1".into(),
        dry_run: true,
        keep_context,
        podman_args: vec![],
    })
}

/// The dry run's podman command, `None` without podman on `PATH`.
fn dry_run_command(tarball: &Path) -> Option<String> {
    if !podman_present() {
        eprintln!("no podman on PATH: the dry run is not checked");
        return None;
    }
    match dry_run(tarball, false).outcome.expect("an outcome") {
        BuildOutcome::DryRun { command } => Some(command),
        other => panic!("expected a dry run, got {other:?}"),
    }
}

/// The preflight reason a dry run refuses `tarball` with, `None` without
/// podman on `PATH`. A dry run that builds a command fails here.
fn dry_run_refusal(tarball: &Path) -> Option<String> {
    if !podman_present() {
        eprintln!("no podman on PATH: the dry run is not checked");
        return None;
    }
    match dry_run(tarball, false).outcome.expect("an outcome") {
        BuildOutcome::PreflightFailed { reason } => Some(reason),
        other => panic!("expected a preflight failure, got {other:?}"),
    }
}

/// `tarball` extracted as a build extracts it.
fn extracted(tarball: &Path) -> Result<StagingDir, String> {
    let staging = StagingDir::new().unwrap();
    extract_context(tarball, &ArchiveLimits::SCAN, &staging).map(|()| staging)
}

/// Each regular member of `tarball`, by its path under the top directory.
fn regular_members(tarball: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).unwrap(),
    ));
    let mut out = std::collections::BTreeMap::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let rel = name.split_once('/').unwrap().1.to_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        out.insert(rel, bytes);
    }
    out
}

fn included(mut item: UnmanagedFile) -> UnmanagedFile {
    item.disposition = Disposition::included();
    item
}

/// A scan tarball written by the scan's render and pack path whose
/// directory `COPY` of `/opt/myapp/` carries two links, one dangling.
fn carrying_scan_tarball(dir: &Path) -> PathBuf {
    let file = |path: &str| {
        included(UnmanagedFile {
            path: path.into(),
            file_type: FileType::DataFile,
            ..Default::default()
        })
    };
    let link = |path: &str, target: &str, mtime: u64| {
        let mut item = included(UnmanagedFile {
            path: path.into(),
            file_type: FileType::Symlink,
            link_target: target.into(),
            ..Default::default()
        });
        item.provenance.last_modified = mtime;
        item
    };
    let snap = InspectionSnapshot {
        unmanaged_files: Some(UnmanagedFileSection {
            items: vec![
                file("/opt/myapp/a.conf"),
                file("/opt/myapp/b.conf"),
                link("/opt/myapp/lib", "/usr/lib64/myapp", 1_700_000_101),
                link("/opt/myapp/bin/run", "../lib/run", 1_700_000_102),
            ],
            ..Default::default()
        }),
        ..InspectionSnapshot::new()
    };
    let out = dir.join("render");
    std::fs::create_dir(&out).unwrap();
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, &out)
        .expect("the scan renders");
    for rel in ["a.conf", "b.conf"] {
        let path = out.join("unmanaged/opt/myapp").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, rel).unwrap();
    }
    std::fs::create_dir_all(out.join("unmanaged/opt/myapp/bin")).unwrap();
    let tarball = dir.join("scan.tar.gz");
    inspectah_pipeline::render::tarball::create_tarball(
        &out,
        &tarball,
        "scan",
        &ArchiveLimits::SCAN,
    )
    .expect("the scan packs");
    tarball
}

/// The Containerfile and both links files extract byte-identical to their
/// members, and the dry run builds from the extracted directory.
#[test]
fn build_extracts_the_links_files() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = carrying_scan_tarball(dir.path());
    let members = regular_members(&tarball);
    let context = extracted(&tarball).expect("the scan tarball extracts");
    for name in ["Containerfile", UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
        let member = members
            .get(name)
            .unwrap_or_else(|| panic!("the tarball holds {name}: {members:?}"));
        assert_eq!(
            &std::fs::read(context.path().join(name)).unwrap(),
            member,
            "{name}"
        );
    }
    assert_eq!(
        String::from_utf8_lossy(&members[UNMANAGED_LINKS_LIST]),
        "/opt/myapp/bin/run -> ../lib/run\n/opt/myapp/lib -> /usr/lib64/myapp\n"
    );
    if let Some(command) = dry_run_command(&tarball) {
        assert!(!command.starts_with("cd "), "{command}");
        assert!(command.ends_with("-f Containerfile ."), "{command}");
    }
}

/// The driftify links and an escaping relative link under `base-links/`
/// extract as inert links with their targets.
#[test]
fn build_accepts_base_links_links() {
    let dir = tempfile::tempdir().unwrap();
    let links = [
        (
            "T/base-links/usr/local/bin/pm2",
            "../lib/node_modules/pm2/bin/pm2",
        ),
        ("T/base-links/opt/myapp/lib", "/usr/lib64/myapp"),
        ("T/base-links/b", "../../../x"),
    ];
    let extra: Vec<(&str, K)> = links.iter().map(|(n, t)| (*n, K::Link(t))).collect();
    let tarball = crafted(dir.path(), "base-links", &extra);
    let context = extracted(&tarball).expect("base-links links extract");
    for (name, target) in links {
        let rel = name.strip_prefix("T/").unwrap();
        assert_eq!(
            std::fs::read_link(context.path().join(rel)).unwrap(),
            Path::new(target),
            "{rel}"
        );
    }
    dry_run_command(&tarball);
}

/// A link under `unmanaged/`, as a tarball written before the links
/// archive holds, is refused naming the member and the rule.
#[test]
fn build_refuses_an_unmanaged_link() {
    let dir = tempfile::tempdir().unwrap();
    let member = "unmanaged/opt/myapp/lib";
    let tarball = crafted(
        dir.path(),
        "unmanaged-link",
        &[("T/unmanaged/opt/myapp/lib", K::Link("/usr/lib64/myapp"))],
    );
    let refusal = extracted(&tarball).err().expect("refused");
    let mut reasons = vec![refusal];
    reasons.extend(dry_run_refusal(&tarball));
    for reason in reasons {
        assert!(reason.contains(member), "{reason}");
        assert!(reason.contains(LINK_RULE), "{reason}");
        assert!(reason.contains("unmanaged-link.tar.gz"), "{reason}");
    }
}

/// `..` inside one component is an ordinary name.
#[test]
fn build_accepts_dotdot_in_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = crafted(
        dir.path(),
        "dotdot",
        &[("T/config/etc/foo..bar", K::File(b"x"))],
    );
    let context = extracted(&tarball).expect("a foo..bar name extracts");
    assert!(context.path().join("config/etc/foo..bar").is_file());
    dry_run_command(&tarball);
}

/// A GNU sparse member is refused, not written as a regular file.
#[test]
fn build_refuses_sparse() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = crafted(dir.path(), "sparse", &[("T/config/etc/sparse", K::Sparse)]);
    let refusal = extracted(&tarball).err().expect("refused");
    let mut reasons = vec![refusal];
    reasons.extend(dry_run_refusal(&tarball));
    for reason in reasons {
        assert!(reason.contains("config/etc/sparse"), "{reason}");
        assert!(reason.contains("sparse file"), "{reason}");
    }
}

/// A link at the subscription bundle's path is refused before a podman
/// command is built, so no `-v` mount reads through it.
#[test]
fn subscription_link_is_refused_before_podman() {
    let dir = tempfile::tempdir().unwrap();
    let tarball = crafted(
        dir.path(),
        "subscription-link",
        &[
            ("T/subscription/", K::Dir(0o755)),
            ("T/subscription/entitlement", K::Link("/home")),
        ],
    );
    let refusal = extracted(&tarball).err().expect("refused");
    let mut reasons = vec![refusal];
    reasons.extend(dry_run_refusal(&tarball));
    for reason in reasons {
        assert!(reason.contains("subscription/entitlement"), "{reason}");
        assert!(reason.contains(LINK_RULE), "{reason}");
    }
}

/// The names in `dir`, or none when it does not exist.
fn names_in(dir: &Path) -> std::collections::BTreeSet<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// `--keep-context` extracts into staging beside the kept directory and
/// renames it to `build-<pid>`: the kept directory holds the tree, the
/// links files included, and no staging directory is left beside it. A
/// `build-<pid>` that already holds something fails with the preflight
/// message and keeps nothing.
#[test]
fn keep_context_extracts_through_staging() {
    if !podman_present() {
        eprintln!("skipped: a build looks podman up before it extracts");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tarball = carrying_scan_tarball(dir.path());
    let builds = dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("inspectah/builds");
    let kept = builds.join(format!("build-{}", std::process::id()));
    remove_tree(&kept).unwrap();
    let before = names_in(&builds);

    let report = dry_run(&tarball, true);
    assert!(
        matches!(report.outcome, Ok(BuildOutcome::DryRun { .. })),
        "{:?}",
        report.outcome
    );
    assert_eq!(report.kept_context.as_deref(), Some(kept.as_path()));
    let members = regular_members(&tarball);
    for name in ["Containerfile", UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
        assert_eq!(
            std::fs::read(kept.join(name)).unwrap(),
            members[name],
            "{name}"
        );
    }
    let mut want = before.clone();
    want.insert(format!("build-{}", std::process::id()));
    assert_eq!(names_in(&builds), want, "only the kept directory is new");

    let report = dry_run(&tarball, true);
    assert_eq!(report.kept_context, None, "the directory was there before");
    match report.outcome.expect("an outcome") {
        BuildOutcome::PreflightFailed { reason } => {
            assert!(
                reason.contains("already exists and is non-empty"),
                "{reason}"
            );
            assert!(reason.contains(&kept.display().to_string()), "{reason}");
        }
        other => panic!("expected a preflight failure, got {other:?}"),
    }
    assert_eq!(names_in(&builds), want, "no staging directory is left");
    remove_tree(&kept).unwrap();
}

/// Whether this process writes into a directory it has no write bit on,
/// as root does: a `0555` directory does not stop it.
fn writes_into_read_only_directories() -> bool {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe");
    std::fs::create_dir(&probe).unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).unwrap();
    let writes = std::fs::create_dir(probe.join("child")).is_ok();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    writes
}

/// A directory member's mode is applied once every member is written,
/// so a read-only directory still receives the file below it, and each
/// directory ends at its member's mode.
#[test]
fn read_only_directories_receive_their_files_and_keep_their_modes() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tarball = crafted(
        dir.path(),
        "read-only",
        &[
            ("T/ro/", K::Dir(0o555)),
            ("T/ro/app.conf", K::File(b"x")),
            ("T/ro/sealed/", K::Dir(0o500)),
            ("T/ro/sealed/key.conf", K::File(b"x")),
        ],
    );
    let context = extracted(&tarball).expect("the tarball extracts");
    for (rel, bits, file) in [("ro", 0o555, "app.conf"), ("ro/sealed", 0o500, "key.conf")] {
        let path = context.path().join(rel);
        let mode = std::fs::symlink_metadata(&path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, bits, "{rel}");
        assert!(path.join(file).is_file(), "{rel}/{file}");
    }
    context.close().expect("the tree is removed");
}

/// Every `*.tar.gz` below `INSPECTAH_REAL_TARBALLS` passes build's
/// extraction and holds a Containerfile, and both links files when that
/// Containerfile `ADD`s the archive. Fails when it finds no tarball.
#[test]
#[ignore = "reads real scan tarballs from INSPECTAH_REAL_TARBALLS"]
fn real_scan_tarballs_build_extract() {
    let root = std::env::var_os("INSPECTAH_REAL_TARBALLS")
        .map(PathBuf::from)
        .expect("INSPECTAH_REAL_TARBALLS names a directory");
    let mut pending = vec![root.clone()];
    let mut tarballs = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.to_string_lossy().ends_with(".tar.gz") {
                tarballs.push(path);
            }
        }
    }
    assert!(!tarballs.is_empty(), "no tarball below {}", root.display());
    let mut carrying = 0;
    for tarball in &tarballs {
        let context =
            extracted(tarball).unwrap_or_else(|e| panic!("{}: refused: {e}", tarball.display()));
        let containerfile = std::fs::read_to_string(context.path().join("Containerfile"))
            .unwrap_or_else(|e| panic!("{}: no Containerfile: {e}", tarball.display()));
        if containerfile
            .lines()
            .any(|l| l == format!("ADD {UNMANAGED_LINKS_TAR} /"))
        {
            carrying += 1;
            for name in [UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
                assert!(
                    context.path().join(name).is_file(),
                    "{}: no {name}",
                    tarball.display()
                );
            }
        }
    }
    eprintln!(
        "{} tarballs extracted, {carrying} carrying links",
        tarballs.len()
    );
}
