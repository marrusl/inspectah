//! The links a directory `COPY unmanaged/...` carries reach the image
//! through `unmanaged-links.tar`, which the scan's render and refine's
//! export write beside the Containerfile: no tarball holds a link under
//! `unmanaged/`, and an extracted tarball builds with a plain
//! `podman build`.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::fake_podman::fake_podman;
use crate::sysctl_hosts::SysctlHost;
use crate::unmanaged_redaction_test::{Exported, export_snapshot, host_with};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, OwnershipSection, PathRecord};
use inspectah_pipeline::render::links_tar::{UNMANAGED_LINKS_LIST, UNMANAGED_LINKS_TAR};
use inspectah_pipeline::render::unmanaged::carried_unmanaged_links;

/// The regular files beside the carried links.
const FILES: [(&str, &[u8]); 2] = [
    ("/opt/myapp/a.conf", b"a = 1\n"),
    ("/opt/myapp/b.conf", b"b = 2\n"),
];

/// The links the directory `COPY` of `/opt/myapp/` carries: the dangling
/// driftify link and one in the link-only `bin/`.
const CARRIED: [(&str, &str, u64); 2] = [
    ("/opt/myapp/bin/run", "../lib/run", 1_700_000_102),
    ("/opt/myapp/lib", "/usr/lib64/myapp", 1_700_000_101),
];

/// A link no `COPY` carries: its `ln -sfn` line makes it.
const LN_LINK: (&str, &str, u64) = ("/opt/other/current", "v2", 1_700_000_103);

/// The planned modes of the carried links' parent directories: neither
/// 0755 nor a umask default.
const DIR_MODES: [(&str, u16); 2] = [("/opt/myapp", 0o750), ("/opt/myapp/bin", 0o710)];

fn root_owned(bits: u16) -> Ownership {
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("a name"),
        id: 0,
    };
    Ownership::Recorded {
        owner: root.clone(),
        group: root,
        mode: Mode::new(bits).expect("a mode"),
    }
}

fn link((path, target, mtime): (&str, &str, u64)) -> UnmanagedFile {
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

/// The host's snapshot: [`FILES`] and [`CARRIED`] under `/opt/myapp`,
/// and [`LN_LINK`], or only [`LN_LINK`] when `carrying` is false.
fn host_snapshot(carrying: bool) -> InspectionSnapshot {
    let mut items = Vec::new();
    let mut ownership = OwnershipSection::default();
    if carrying {
        for (path, _) in FILES {
            items.push(UnmanagedFile {
                path: path.into(),
                file_type: FileType::DataFile,
                disposition: Disposition::included(),
                ..Default::default()
            });
            ownership.paths.insert(
                Destination::new(path).unwrap(),
                PathRecord::File {
                    host: root_owned(0o644),
                    clamp: None,
                },
            );
        }
        items.extend(CARRIED.into_iter().map(link));
        for (path, bits) in DIR_MODES {
            ownership.paths.insert(
                Destination::new(path).unwrap(),
                PathRecord::Directory {
                    host: root_owned(bits),
                    clamp: None,
                },
            );
        }
    }
    items.push(link(LN_LINK));
    InspectionSnapshot {
        unmanaged_files: Some(UnmanagedFileSection {
            items,
            ..Default::default()
        }),
        ownership: Some(ownership),
        ..InspectionSnapshot::new()
    }
}

/// The host scanned with the bundler, rendered and packed as `inspectah
/// scan` writes it, and a refine session on the scan tarball.
pub(crate) fn scanned(carrying: bool) -> (Exported, tempfile::TempDir) {
    let files: Vec<(&str, Vec<u8>)> = if carrying {
        FILES.iter().map(|(p, b)| (*p, b.to_vec())).collect()
    } else {
        Vec::new()
    };
    let (exec, root) = host_with(SysctlHost::new(), &files);
    (
        export_snapshot(host_snapshot(carrying), &exec, root.path()),
        root,
    )
}

fn scan_tarball(host: &Exported) -> PathBuf {
    host._packed.path().join("scan.tar.gz")
}

/// Refine's untouched export of `host`.
pub(crate) fn refine_export(host: &Exported, dir: &Path) -> PathBuf {
    let tarball = dir.join("export.tar.gz");
    host.session
        .export_plan(host.session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    tarball
}

/// One member of a tarball, below its top directory.
struct Member {
    path: String,
    kind: tar::EntryType,
    mode: u32,
    data: Vec<u8>,
}

fn members(tarball: &Path) -> Vec<Member> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).expect("the tarball opens"),
    ));
    archive
        .entries()
        .expect("entries")
        .map(|e| {
            let mut e = e.expect("an entry");
            let name = e.path().unwrap().to_string_lossy().into_owned();
            let path = name
                .split_once('/')
                .map(|(_, rest)| rest.trim_end_matches('/').to_owned())
                .unwrap_or_default();
            let mut data = Vec::new();
            e.read_to_end(&mut data).unwrap();
            Member {
                path,
                kind: e.header().entry_type(),
                mode: e.header().mode().unwrap() & 0o7777,
                data,
            }
        })
        .collect()
}

fn member<'m>(members: &'m [Member], path: &str) -> Option<&'m Member> {
    members.iter().find(|m| m.path == path)
}

/// Each symlink entry of a links archive, with its target, and whether
/// anything else is in it.
fn links_in(archive: &[u8]) -> Vec<(String, String)> {
    tar::Archive::new(archive)
        .entries()
        .expect("the links archive reads")
        .map(|e| {
            let e = e.expect("an entry");
            assert_eq!(e.header().entry_type(), tar::EntryType::Symlink);
            (
                e.path().unwrap().to_string_lossy().into_owned(),
                e.link_name()
                    .unwrap()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            )
        })
        .collect()
}

/// The carried links of `snap`, as archive entries, in path order.
fn carried_entries(snap: &InspectionSnapshot) -> Vec<(String, String)> {
    let mut want: Vec<(String, String)> = carried_unmanaged_links(snap)
        .iter()
        .map(|f| {
            (
                f.path.trim_start_matches('/').to_owned(),
                f.link_target.clone(),
            )
        })
        .collect();
    want.sort();
    want
}

#[test]
fn unmanaged_links_on_both_export_paths() {
    let dir = tempfile::tempdir().unwrap();
    let (host, _root) = scanned(true);
    let scan = members(&scan_tarball(&host));
    let export = members(&refine_export(&host, dir.path()));
    for (via, tarball) in [("scan", &scan), ("refine", &export)] {
        for name in ["Containerfile", UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
            assert!(
                member(tarball, name).is_some_and(|m| m.kind == tar::EntryType::Regular),
                "{via}: {name} beside the Containerfile"
            );
        }
        let snap = InspectionSnapshot::load(&crate::own_base::own_base_json(
            std::str::from_utf8(&member(tarball, "inspection-snapshot.json").unwrap().data)
                .unwrap(),
        ))
        .unwrap();
        let want = carried_entries(&snap);
        assert_eq!(
            want.iter()
                .map(|(p, _)| format!("/{p}"))
                .collect::<Vec<_>>(),
            CARRIED
                .iter()
                .map(|(p, ..)| p.to_string())
                .collect::<Vec<_>>(),
            "{via}"
        );
        assert_eq!(
            links_in(&member(tarball, UNMANAGED_LINKS_TAR).unwrap().data),
            want,
            "{via}"
        );
        let unmanaged_links: Vec<&str> = tarball
            .iter()
            .filter(|m| m.kind == tar::EntryType::Symlink && m.path.starts_with("unmanaged/"))
            .map(|m| m.path.as_str())
            .collect();
        assert!(unmanaged_links.is_empty(), "{via}: {unmanaged_links:?}");
        for (path, bits) in DIR_MODES {
            let rel = format!("unmanaged{path}");
            let dir = member(tarball, &rel).unwrap_or_else(|| panic!("{via}: {rel} is a member"));
            assert_eq!(dir.kind, tar::EntryType::Directory, "{via}: {rel}");
            assert_eq!(dir.mode, u32::from(bits), "{via}: {rel}");
        }
    }
    for name in [UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
        assert_eq!(
            member(&export, name).unwrap().data,
            member(&scan, name).unwrap().data,
            "{name}: the export's is the scan's"
        );
    }

    let (plain, _root) = scanned(false);
    let scan = members(&scan_tarball(&plain));
    let export = members(&refine_export(&plain, dir.path()));
    for (via, tarball) in [("scan", &scan), ("refine", &export)] {
        for name in [UNMANAGED_LINKS_TAR, UNMANAGED_LINKS_LIST] {
            assert!(member(tarball, name).is_none(), "{via}: no {name}");
        }
    }
}

/// The in-repository stand-in for a plain `podman build` of an extracted
/// tarball: the scan tarball is extracted with the system `tar`, and a
/// `podman` stand-in runs in it with no inspectah process involved. The
/// stand-in copies the Containerfile and every `ADD` source, reading only
/// from the context, as the engine does.
#[cfg(unix)]
#[test]
fn plain_podman_build_of_the_extracted_tarball() {
    let dir = tempfile::tempdir().unwrap();
    let (host, _root) = scanned(true);
    let tarball = scan_tarball(&host);

    let extracted = dir.path().join("extracted");
    std::fs::create_dir_all(&extracted).unwrap();
    let tar = std::process::Command::new("tar")
        .arg("xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&extracted)
        .output()
        .expect("tar runs");
    assert!(tar.status.success(), "{tar:?}");
    let context = extracted.join("host");

    let log = dir.path().join("podman.log");
    let capture = dir.path().join("capture");
    std::fs::create_dir_all(&capture).unwrap();
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> '{log}'\n\
         [ \"$1\" = build ] || exit 3\n\
         cp Containerfile '{capture}/Containerfile'\n\
         grep '^ADD ' Containerfile | while read -r _add src _dest; do\n\
         \x20 cp -- \"$src\" '{capture}/'\"$(basename \"$src\")\"\n\
         done\n",
        log = log.display(),
        capture = capture.display(),
    );
    let bin = fake_podman(dir.path(), &script);
    let run = std::process::Command::new(bin.join("podman"))
        .args(["build", "."])
        .current_dir(&context)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the podman stand-in runs");
    assert!(run.status.success(), "{run:?}");

    let invocations = std::fs::read_to_string(&log).expect("the stand-in logged its run");
    let lines: Vec<&str> = invocations.lines().collect();
    assert_eq!(lines.len(), 1, "{invocations}");
    assert!(lines[0].starts_with("build"), "{invocations}");
    let containerfile = std::fs::read_to_string(capture.join("Containerfile")).unwrap();
    assert_eq!(
        containerfile
            .lines()
            .filter(|l| *l == "ADD unmanaged-links.tar /")
            .count(),
        1,
        "{containerfile}"
    );
    let archive = std::fs::read(capture.join(UNMANAGED_LINKS_TAR))
        .expect("the stand-in captured the links archive");
    let mut want: Vec<(String, String)> = CARRIED
        .iter()
        .map(|(p, t, _)| (p.trim_start_matches('/').to_owned(), t.to_string()))
        .collect();
    want.sort();
    assert_eq!(links_in(&archive), want);
}
