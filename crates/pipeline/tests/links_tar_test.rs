//! `unmanaged-links.tar` and `unmanaged-links.txt`: exactly the links a
//! directory `COPY` carries, with fixed header fields that come from the
//! snapshot alone, in path order, and a listing that matches the archive
//! line for line.

use std::io::Read;
use std::path::{Path, PathBuf};

use inspectah_core::baseline::{BasePath, BaselineData};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_pipeline::render::links_tar::{
    UNMANAGED_LINKS_LIST, UNMANAGED_LINKS_TAR, write_unmanaged_links,
};
use inspectah_pipeline::render::unmanaged::carried_unmanaged_links;

/// A target over 100 bytes, so the archive needs a GNU long-link record.
fn long_target() -> String {
    format!("/usr/lib64/{}", "t".repeat(120))
}

/// A path over 100 bytes, so the archive needs a GNU long-name record.
fn long_path() -> String {
    format!("/opt/myapp/{}", "p".repeat(110))
}

/// Sixteen levels up, then a file: the relative link Task 1 probed.
fn deep_relative() -> String {
    format!("{}etc/hostname", "../".repeat(16))
}

fn file(path: &str) -> UnmanagedFile {
    UnmanagedFile {
        path: path.into(),
        file_type: FileType::DataFile,
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// A link with its own mtime.
fn link(path: &str, target: &str, mtime: u64) -> UnmanagedFile {
    let mut item = UnmanagedFile {
        path: path.into(),
        file_type: FileType::Symlink,
        link_target: target.into(),
        disposition: Disposition::included(),
        ..Default::default()
    };
    item.provenance.last_modified = mtime;
    item
}

fn snapshot(items: Vec<UnmanagedFile>, base_links: &[&str]) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot {
        unmanaged_files: Some(UnmanagedFileSection {
            items,
            ..Default::default()
        }),
        ..InspectionSnapshot::new()
    };
    if !base_links.is_empty() {
        snap.baseline = Some(BaselineData {
            image_digest: "sha256:test".into(),
            packages: Default::default(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: base_links
                .iter()
                .map(|dir| {
                    (
                        Destination::new(dir).unwrap(),
                        BasePath::DirectoryLink {
                            target: format!("/usr/share{dir}"),
                        },
                    )
                })
                .collect(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        });
    }
    snap
}

/// Directory `COPY`s of `/opt/myapp` and `/usr/local/bin` carrying both
/// driftify links, a dangling absolute link, a 16-level relative link, a
/// target and a path each over 100 bytes and a target holding a line
/// break; beside them a link an `ln -sfn` line makes, a refused link no
/// `COPY` carries and a link staged under `base-links/`.
fn carrying_items() -> Vec<UnmanagedFile> {
    vec![
        file("/opt/myapp/a.conf"),
        file("/opt/myapp/b.conf"),
        link("/opt/myapp/lib", "/usr/lib64/myapp", 1_700_000_101),
        link("/opt/myapp/data", "/var/lib/myapp/data", 1_700_000_102),
        link("/opt/myapp/up", &deep_relative(), 1_700_000_103),
        link("/opt/myapp/long-target", &long_target(), 1_700_000_104),
        link(&long_path(), "short", 1_700_000_105),
        link("/opt/myapp/broken", "v1\nv2", 1_700_000_106),
        file("/usr/local/bin/tool-a"),
        file("/usr/local/bin/tool-b"),
        link(
            "/usr/local/bin/pm2",
            "../lib/node_modules/pm2/bin/pm2",
            1_700_000_107,
        ),
        file("/opt/other/data"),
        link("/opt/other/current", "v2", 1_700_000_108),
        link("/opt/other/refused", "a\nb", 1_700_000_109),
        file("/opt/linked/a"),
        file("/opt/linked/b"),
        link("/opt/linked/l", "/etc/l", 1_700_000_110),
    ]
}

fn carrying_snapshot() -> InspectionSnapshot {
    snapshot(carrying_items(), &["/opt/linked"])
}

/// What one entry of the archive is.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    path: String,
    kind: tar::EntryType,
    target: String,
    uid: u64,
    gid: u64,
    user: Vec<u8>,
    group: Vec<u8>,
    mode: u32,
    mtime: u64,
}

/// Every entry of the archive at `path`, read to its end.
fn entries(path: &Path) -> Vec<Entry> {
    let mut archive = tar::Archive::new(std::fs::File::open(path).expect("the archive opens"));
    let mut out = Vec::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("an entry");
        let header = entry.header().clone();
        out.push(Entry {
            path: entry.path().unwrap().to_string_lossy().into_owned(),
            kind: header.entry_type(),
            target: entry
                .link_name()
                .unwrap()
                .map(|t| t.to_string_lossy().into_owned())
                .unwrap_or_default(),
            uid: header.uid().unwrap(),
            gid: header.gid().unwrap(),
            user: header.username_bytes().unwrap_or_default().to_vec(),
            group: header.groupname_bytes().unwrap_or_default().to_vec(),
            mode: header.mode().unwrap(),
            mtime: header.mtime().unwrap(),
        });
        let mut rest = Vec::new();
        entry.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "a link entry holds no data");
    }
    out
}

/// The entries `snap`'s carried links must give, in path order.
fn expected(snap: &InspectionSnapshot) -> Vec<Entry> {
    let mut want: Vec<Entry> = carried_unmanaged_links(snap)
        .into_iter()
        .map(|f| Entry {
            path: f.path.trim_start_matches('/').to_owned(),
            kind: tar::EntryType::Symlink,
            target: f.link_target.clone(),
            uid: 0,
            gid: 0,
            user: Vec::new(),
            group: Vec::new(),
            mode: 0o777,
            mtime: f.provenance.last_modified,
        })
        .collect();
    want.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    want
}

fn write(snap: &InspectionSnapshot) -> (tempfile::TempDir, usize) {
    let dir = tempfile::tempdir().unwrap();
    let count = write_unmanaged_links(snap, dir.path()).expect("the links files write");
    (dir, count)
}

fn tar_path(dir: &Path) -> PathBuf {
    dir.join(UNMANAGED_LINKS_TAR)
}

#[test]
fn links_tar_matches_the_snapshot() {
    let snap = carrying_snapshot();
    let carried: Vec<&str> = carried_unmanaged_links(&snap)
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    let long = long_path();
    for path in [
        "/opt/myapp/lib",
        "/opt/myapp/data",
        "/opt/myapp/up",
        "/opt/myapp/long-target",
        long.as_str(),
        "/opt/myapp/broken",
        "/usr/local/bin/pm2",
    ] {
        assert!(carried.contains(&path), "{path} is carried: {carried:?}");
    }
    assert_eq!(carried.len(), 7, "{carried:?}");

    let (dir, count) = write(&snap);
    assert_eq!(count, 7);
    let got = entries(&tar_path(dir.path()));
    assert_eq!(got, expected(&snap));
    assert!(
        got.windows(2)
            .all(|w| w[0].path.as_bytes() < w[1].path.as_bytes()),
        "sorted by path bytes"
    );
}

#[test]
fn links_tar_is_byte_identical() {
    let snap = carrying_snapshot();
    let mut reversed = carrying_items();
    reversed.reverse();
    let reversed = snapshot(reversed, &["/opt/linked"]);
    let writes = [write(&snap), write(&snap), write(&reversed)];
    let read = |dir: &Path, name: &str| std::fs::read(dir.join(name)).expect("the file is written");
    for name in [UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
        let first = read(writes[0].0.path(), name);
        for (other, _) in &writes[1..] {
            assert_eq!(read(other.path(), name), first, "{name}");
        }
    }
}

#[test]
fn links_list_matches_the_tar() {
    let snap = carrying_snapshot();
    let (dir, _) = write(&snap);
    let list = std::fs::read_to_string(dir.path().join(UNMANAGED_LINKS_LIST)).unwrap();
    assert!(list.ends_with('\n'), "{list:?}");
    let lines: Vec<&str> = list.lines().collect();
    let tar_entries = entries(&tar_path(dir.path()));
    assert_eq!(lines.len(), tar_entries.len(), "{list}");
    for (line, entry) in lines.iter().zip(&tar_entries) {
        assert_eq!(
            *line,
            format!(
                "/{} -> {}",
                entry.path.escape_debug(),
                entry.target.escape_debug()
            )
        );
    }
    assert!(
        lines.contains(&"/opt/myapp/broken -> v1\\nv2"),
        "the line break is escaped on one line:\n{list}"
    );
}

#[test]
fn no_carried_links_no_files() {
    let ln_only = snapshot(
        vec![
            file("/opt/other/data"),
            link("/opt/other/current", "v2", 1_700_000_108),
        ],
        &[],
    );
    let no_link = snapshot(vec![file("/opt/a"), file("/opt/b")], &[]);
    for snap in [ln_only, no_link] {
        let (dir, count) = write(&snap);
        assert_eq!(count, 0);
        assert!(!dir.path().join(UNMANAGED_LINKS_TAR).exists());
        assert!(!dir.path().join(UNMANAGED_LINKS_LIST).exists());
    }
}

/// Host targets the tar crate's path setters would rewrite: a `.`
/// component, a doubled separator and a trailing `/`, short enough for
/// the header and long enough for a GNU long-link record, and one whose
/// literal bytes need the record though its normalized form would fit.
fn unnormalized_targets() -> Vec<String> {
    let long = "t".repeat(120);
    vec![
        "file/.".into(),
        "/etc//passwd".into(),
        "dir/".into(),
        "a/./b".into(),
        format!("/usr/lib64/{long}/."),
        format!("/usr//lib64/{long}"),
        format!("/usr/lib64/{long}/"),
        format!("x{}", "/".repeat(120)),
    ]
}

/// Every carried link's target reaches the archive, and so the
/// extracted link, byte for byte as the snapshot holds it, and the
/// listing names that same target. Review finding: `append_link`
/// normalized targets, so `file/.` (a dangling link when `file` is a
/// regular file) became a working link to `file`, and `//` collapsed.
#[test]
fn links_tar_keeps_targets_byte_for_byte() {
    let mut items = vec![file("/opt/myapp/a.conf"), file("/opt/myapp/b.conf")];
    let targets = unnormalized_targets();
    for (i, target) in targets.iter().enumerate() {
        items.push(link(&format!("/opt/myapp/l{i}"), target, 1_700_000_200));
    }
    let snap = snapshot(items, &[]);
    let (dir, count) = write(&snap);
    assert_eq!(count, targets.len());

    let mut archive =
        tar::Archive::new(std::fs::File::open(tar_path(dir.path())).expect("the archive opens"));
    let mut held = Vec::new();
    for entry in archive.entries().expect("entries") {
        let entry = entry.expect("an entry");
        let bytes = entry.link_name_bytes().expect("a target").into_owned();
        held.push(String::from_utf8(bytes).expect("a UTF-8 target"));
    }
    assert_eq!(held, targets, "the archive holds each target as-is");

    let root = tempfile::tempdir().unwrap();
    tar::Archive::new(std::fs::File::open(tar_path(dir.path())).unwrap())
        .unpack(root.path())
        .expect("the archive unpacks");
    let list = std::fs::read_to_string(dir.path().join(UNMANAGED_LINKS_LIST)).unwrap();
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), targets.len(), "{list}");
    for (i, target) in targets.iter().enumerate() {
        let extracted = std::fs::read_link(root.path().join(format!("opt/myapp/l{i}"))).unwrap();
        assert_eq!(
            std::os::unix::ffi::OsStrExt::as_bytes(extracted.as_os_str()),
            target.as_bytes(),
            "the extracted l{i}"
        );
        assert_eq!(
            lines[i],
            format!("/opt/myapp/l{i} -> {}", target.escape_debug())
        );
    }
}
