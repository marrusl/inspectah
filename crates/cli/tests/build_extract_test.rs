//! `inspectah build` extracts through the shared reader: the extracted
//! tree is the build context as the tarball holds it, the links files
//! included, a link is accepted only under `base-links/`, and a refused
//! tarball is a preflight failure naming the member and the rule, before
//! any podman command is built.
//!
//! The dry runs and `--keep-context` runs go through the binary with a
//! stand-in `podman` first on `PATH`, since a build looks podman up before
//! it extracts, so they run on every machine. `HOME` and `XDG_CACHE_HOME`
//! point into each test's own [`StagingDir`], so a kept context never
//! lands in the user's cache, and the whole tree, read-only directories
//! included, is removed when the test ends, passing or failing.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::fake_podman::fake_podman;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_pipeline::archive::{ArchiveError, ArchiveLimits, error_text};
use inspectah_pipeline::build::extract_context;
use inspectah_pipeline::render::links_tar::{UNMANAGED_LINKS_LIST, UNMANAGED_LINKS_TAR};
use inspectah_pipeline::staging::StagingDir;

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

/// The stdout line a dry run prints before its podman command.
const DRY_RUN_PREFIX: &str = "Dry run, would execute:\n";

/// The stderr prefix of a preflight failure.
const PREFLIGHT_PREFIX: &str = "error: preflight check failed: ";

/// What a preflight reason for a refused tarball starts with.
const EXTRACTION_FAILED: &str = "tarball extraction failed: ";

/// The stderr line that names a kept build context.
const KEPT_PREFIX: &str = "Build context kept at ";

/// The stand-in `podman`: a dry run only looks it up, so it is never run.
const NEVER_RUN: &str = "#!/bin/sh\nexit 99\n";

/// The test's own directory, removed with every read-only directory
/// below it when the test ends, however it ends.
fn test_root() -> StagingDir {
    StagingDir::new().expect("the test directory is made")
}

/// `HOME` for a run below `root`, holding the cache a kept context goes in.
fn home(root: &Path) -> PathBuf {
    root.join("home")
}

/// The directory a kept context goes in below `root`'s `HOME`: the
/// `dirs` crate's cache directory, then `inspectah/builds`.
fn builds_dir(root: &Path) -> PathBuf {
    let cache = if cfg!(target_os = "macos") {
        home(root).join("Library/Caches")
    } else {
        home(root).join(".cache")
    };
    cache.join("inspectah/builds")
}

/// `inspectah build --dry-run <tarball> <extra>` run with the stand-in
/// podman first on `PATH` and `HOME` below `root`. With `occupy`, the run
/// first fills `build-<its pid>` in the builds directory: `sh` makes it
/// with its own pid and `exec`s the binary, which keeps that pid.
fn run_build(root: &Path, tarball: &Path, extra: &[&str], occupy: bool) -> Output {
    let bin = fake_podman(root, NEVER_RUN);
    let home = home(root);
    std::fs::create_dir_all(&home).expect("create HOME");
    let script = if occupy {
        "mkdir -p \"$1/build-$$\" && : > \"$1/build-$$/occupied\" && shift && exec \"$@\""
    } else {
        "shift && exec \"$@\""
    };
    Command::new("/bin/sh")
        .args(["-c", script, "sh"])
        .arg(builds_dir(root))
        .arg(env!("CARGO_BIN_EXE_inspectah"))
        .arg("build")
        .arg(tarball)
        .args(["--tag", "img:v1", "--dry-run"])
        .args(extra)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .stdin(Stdio::null())
        .output()
        .expect("inspectah build runs")
}

/// The dry run's podman command. A run that does not succeed fails here.
fn dry_run_command(tarball: &Path) -> String {
    let root = test_root();
    let output = run_build(root.path(), tarball, &[], false);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    stdout
        .split_once(DRY_RUN_PREFIX)
        .unwrap_or_else(|| panic!("no dry-run command:\n{stdout}"))
        .1
        .trim_end()
        .to_owned()
}

/// The preflight reason in `output`'s stderr. A run that succeeds, or
/// fails any other way, fails here.
fn preflight_reason(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    stderr
        .lines()
        .find_map(|l| l.strip_prefix(PREFLIGHT_PREFIX))
        .unwrap_or_else(|| panic!("no preflight failure:\n{stderr}"))
        .to_owned()
}

/// The preflight reason a dry run refuses `tarball` with.
fn dry_run_refusal(tarball: &Path) -> String {
    let root = test_root();
    preflight_reason(&run_build(root.path(), tarball, &[], false))
}

/// `tarball` extracted as a build extracts it.
fn extracted(tarball: &Path) -> Result<StagingDir, ArchiveError> {
    let staging = StagingDir::new().unwrap();
    extract_context(tarball, &ArchiveLimits::SCAN, &staging).map(|()| staging)
}

/// The reason `tarball` is refused with: by [`extract_context`], a typed
/// refusal printed with its causes, and by a dry run, the same text after
/// the preflight's prefix. Review finding: `extract_context` returned a
/// `String`, so a library caller could not tell a refusal from a
/// filesystem failure.
fn refusals(tarball: &Path) -> [String; 2] {
    let refusal = extracted(tarball).err().expect("refused");
    assert!(refusal.is_refusal(), "{refusal:?}");
    let text = error_text(&refusal);
    let dry_run = dry_run_refusal(tarball);
    assert_eq!(
        dry_run,
        format!("{EXTRACTION_FAILED}{text}"),
        "the dry run names the refusal"
    );
    [text, dry_run]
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
    let dir = test_root();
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
    let command = dry_run_command(&tarball);
    assert!(!command.starts_with("cd "), "{command}");
    assert!(command.ends_with("-f Containerfile ."), "{command}");
}

/// The driftify links and an escaping relative link under `base-links/`
/// extract as inert links with their targets.
#[test]
fn build_accepts_base_links_links() {
    let dir = test_root();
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
    let command = dry_run_command(&tarball);
    assert!(command.ends_with("-f Containerfile ."), "{command}");
}

/// A link under `unmanaged/`, as a tarball written before the links
/// archive holds, is refused naming the member and the rule.
#[test]
fn build_refuses_an_unmanaged_link() {
    let dir = test_root();
    let member = "unmanaged/opt/myapp/lib";
    let tarball = crafted(
        dir.path(),
        "unmanaged-link",
        &[("T/unmanaged/opt/myapp/lib", K::Link("/usr/lib64/myapp"))],
    );
    let reasons = refusals(&tarball);
    for reason in reasons {
        assert!(reason.contains(member), "{reason}");
        assert!(reason.contains(LINK_RULE), "{reason}");
        assert!(reason.contains("unmanaged-link.tar.gz"), "{reason}");
    }
}

/// `..` inside one component is an ordinary name.
#[test]
fn build_accepts_dotdot_in_a_name() {
    let dir = test_root();
    let tarball = crafted(
        dir.path(),
        "dotdot",
        &[("T/config/etc/foo..bar", K::File(b"x"))],
    );
    let context = extracted(&tarball).expect("a foo..bar name extracts");
    assert!(context.path().join("config/etc/foo..bar").is_file());
    let command = dry_run_command(&tarball);
    assert!(command.ends_with("-f Containerfile ."), "{command}");
}

/// A GNU sparse member is refused, not written as a regular file.
#[test]
fn build_refuses_sparse() {
    let dir = test_root();
    let tarball = crafted(dir.path(), "sparse", &[("T/config/etc/sparse", K::Sparse)]);
    let reasons = refusals(&tarball);
    for reason in reasons {
        assert!(reason.contains("config/etc/sparse"), "{reason}");
        assert!(reason.contains("sparse file"), "{reason}");
    }
}

/// A link at the subscription bundle's path is refused before a podman
/// command is built, so no `-v` mount reads through it.
#[test]
fn subscription_link_is_refused_before_podman() {
    let dir = test_root();
    let tarball = crafted(
        dir.path(),
        "subscription-link",
        &[
            ("T/subscription/", K::Dir(0o755)),
            ("T/subscription/entitlement", K::Link("/home")),
        ],
    );
    let reasons = refusals(&tarball);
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

/// The kept-context receipt in `output`'s stderr, if any.
fn kept_receipt(output: &Output) -> Option<PathBuf> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .find_map(|l| l.strip_prefix(KEPT_PREFIX))
        .map(PathBuf::from)
}

/// `--keep-context` extracts into staging beside the kept directory and
/// renames it to `build-<pid>`: the kept directory holds the tree, the
/// links files included, and no staging directory is left beside it. A
/// `build-<pid>` that already holds something fails with the preflight
/// message, keeps nothing and gains nothing. A tarball refused after a
/// regular member was written leaves neither a kept context nor staging.
/// Review finding: the test skipped without podman, and passed against a
/// flow that left a partly written context when a later member was
/// refused.
#[test]
fn keep_context_extracts_through_staging() {
    let root = test_root();
    let builds = builds_dir(root.path());
    let tarball = carrying_scan_tarball(root.path());

    let output = run_build(root.path(), &tarball, &["--keep-context"], false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let kept = kept_receipt(&output).unwrap_or_else(|| panic!("no receipt:\n{stderr}"));
    assert_eq!(kept.parent(), Some(builds.as_path()), "{stderr}");
    let kept_name = kept.file_name().unwrap().to_string_lossy().into_owned();
    assert!(kept_name.starts_with("build-"), "{kept_name}");
    let members = regular_members(&tarball);
    for name in ["Containerfile", UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
        assert_eq!(
            std::fs::read(kept.join(name)).unwrap(),
            members[name],
            "{name}"
        );
    }
    let mut want = std::collections::BTreeSet::from([kept_name]);
    assert_eq!(names_in(&builds), want, "only the kept directory is made");

    let output = run_build(root.path(), &tarball, &["--keep-context"], true);
    let reason = preflight_reason(&output);
    assert_eq!(
        kept_receipt(&output),
        None,
        "the directory was there before"
    );
    assert!(
        reason.contains("already exists and is non-empty"),
        "{reason}"
    );
    let names = names_in(&builds);
    let occupied: Vec<&String> = names.difference(&want).collect();
    assert_eq!(
        occupied.len(),
        1,
        "only the occupied directory is new: {names:?}"
    );
    let occupied = builds.join(occupied[0]);
    assert!(reason.contains(&occupied.display().to_string()), "{reason}");
    assert_eq!(
        names_in(&occupied),
        std::collections::BTreeSet::from(["occupied".to_owned()]),
        "nothing is written into it"
    );
    want = names;

    let refused = crafted(
        root.path(),
        "refused-late",
        &[
            ("T/config/etc/a.conf", K::File(b"x")),
            ("T/unmanaged/opt/myapp/lib", K::Link("/usr/lib64/myapp")),
        ],
    );
    let output = run_build(root.path(), &refused, &["--keep-context"], false);
    let reason = preflight_reason(&output);
    assert!(reason.contains(LINK_RULE), "{reason}");
    assert_eq!(kept_receipt(&output), None, "nothing is kept");
    assert_eq!(
        names_in(&builds),
        want,
        "neither a kept context nor staging is left"
    );
}

/// Whether this process writes into a directory it has no write bit on,
/// as root does: a `0555` directory does not stop it.
fn writes_into_read_only_directories() -> bool {
    let dir = test_root();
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
    let dir = test_root();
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
