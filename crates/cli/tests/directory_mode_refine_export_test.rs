//! Directory modes through refine's download (containerfile
//! simplification spec § 7.4, first bullet; § 11.1 "Directory modes
//! through export and build").
//!
//! Refine opens the scan's tarball, stages the config tree again and
//! re-extracts the unmanaged payloads; its download carries each staged
//! directory at its final mode, setgid included, as the scan's tarball
//! does, and `inspectah build`'s extraction leaves each at that mode with
//! its file inside.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, OwnershipSection, PathRecord};
use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};
use inspectah_pipeline::render;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;
use inspectah_pipeline::staging::StagingDir;

/// The scan tarball's top-level directory.
const SCAN_PREFIX: &str = "scan";
/// The download's top-level directory, from its file name.
const EXPORT_PREFIX: &str = "export";

/// Each staged directory, below the export root, with its final mode and
/// the one file it holds. A quoted name is one no build instruction may
/// name, so the ownership plan refuses it; it is still staged, and keeps
/// its mode.
const DIRS: [(&str, u16, &str); 8] = [
    ("config/etc/dm-private", 0o700, "app.conf"),
    ("config/etc/dm-group", 0o750, "app.conf"),
    ("config/etc/dm-shared", 0o2775, "app.conf"),
    ("config/etc/dm-app's", 0o700, "app.conf"),
    ("unmanaged/opt/dm-private", 0o700, "data.bin"),
    ("unmanaged/opt/dm-group", 0o750, "data.bin"),
    ("unmanaged/opt/dm-shared", 0o2775, "data.bin"),
    ("unmanaged/opt/dm-app's", 0o700, "data.bin"),
];

fn recorded(bits: u16) -> Ownership {
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("valid account name"),
        id: 0,
    };
    Ownership::Recorded {
        owner: root.clone(),
        group: root,
        mode: Mode::new(bits).expect("valid mode"),
    }
}

/// A host snapshot carrying every file of [`DIRS`], each directory
/// recorded at its mode and each file at `0644`.
fn snapshot() -> InspectionSnapshot {
    let mut ownership = OwnershipSection::default();
    let mut files = Vec::new();
    let mut items = Vec::new();
    for (staged, bits, name) in DIRS {
        let (kind, dir) = staged.split_once('/').expect("a kind directory");
        let dir = format!("/{dir}");
        let file = format!("{dir}/{name}");
        for (path, record) in [
            (
                dir.as_str(),
                PathRecord::Directory {
                    host: recorded(bits),
                    clamp: None,
                },
            ),
            (
                file.as_str(),
                PathRecord::File {
                    host: recorded(0o644),
                    clamp: None,
                },
            ),
        ] {
            ownership
                .paths
                .insert(Destination::new(path).expect("valid destination"), record);
        }
        if kind == "config" {
            files.push(ConfigFileEntry {
                path: file,
                content: "x = 1\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            });
        } else {
            items.push(UnmanagedFile {
                path: file,
                file_type: FileType::DataFile,
                disposition: Disposition::included(),
                ..Default::default()
            });
        }
    }
    InspectionSnapshot {
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files,
        }),
        unmanaged_files: Some(UnmanagedFileSection {
            items,
            ..Default::default()
        }),
        ownership: Some(ownership),
        ..InspectionSnapshot::new()
    }
}

/// The scan's tarball for `snap`, written as `inspectah scan` writes it:
/// the unmanaged payloads bundled from a host root, `render_all`, then
/// the tarball.
fn scan_tarball(snap: &InspectionSnapshot, dir: &Path) -> std::path::PathBuf {
    let host_root = dir.join("host");
    let mut host = MockExecutor::new();
    for item in snap.unmanaged_files.iter().flat_map(|s| &s.items) {
        let on_disk = host_root.join(item.path.trim_start_matches('/'));
        std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("host dir");
        std::fs::write(&on_disk, b"payload\n").expect("host file");
        host = host.with_file_bytes(&item.path, b"payload\n");
    }
    let tree = dir.join(SCAN_PREFIX);
    let mut snap = crate::own_base::with_own_base(snap.clone());
    bundle_unmanaged_files(&mut snap, &tree, &host_root, &ScreenedExecutor::new(&host))
        .expect("bundle");
    render::render_all(&snap, &RenderContext { target: None }, &tree).expect("render");
    let tarball = dir.join("scan.tar.gz");
    create_tarball(
        &tree,
        &tarball,
        SCAN_PREFIX,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    tarball
}

/// Every directory member below `prefix`, by path, with its mode.
fn directory_members(tarball: &Path, prefix: &str) -> BTreeMap<String, u32> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(tarball).expect("the tarball opens"),
    ));
    archive
        .entries()
        .expect("entries")
        .map(|e| e.expect("an entry"))
        .filter(|e| e.header().entry_type() == tar::EntryType::Directory)
        .filter_map(|e| {
            let name = e.path().expect("a path").display().to_string();
            let rel = name
                .trim_end_matches('/')
                .strip_prefix(&format!("{prefix}/"))?
                .to_owned();
            Some((rel, e.header().mode().expect("a mode") & 0o7777))
        })
        .collect()
}

#[test]
fn refine_download_keeps_directory_modes() {
    let dir = StagingDir::new().expect("a staging directory");
    let scan = scan_tarball(&snapshot(), dir.path());
    // Opened as `inspectah refine` opens it, which names the source
    // tarball the export re-extracts the payloads from.
    let mut session =
        inspectah_refine::tarball::from_tarball(&scan).expect("refine opens the scan");
    session.set_tarball_path(scan.clone());
    let download = dir.path().join(format!("{EXPORT_PREFIX}.tar.gz"));
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&download)
        .expect("the export writes");

    let scan_members = directory_members(&scan, SCAN_PREFIX);
    let members = directory_members(&download, EXPORT_PREFIX);
    let staging = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        &download,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &staging,
    )
    .expect("the build extraction");
    let context = staging.path().to_path_buf();
    for (rel, bits, file) in DIRS {
        let bits = u32::from(bits);
        assert_eq!(
            members.get(rel).copied(),
            Some(bits),
            "{rel}: the download's member, of {members:?}"
        );
        assert_eq!(
            scan_members.get(rel).copied(),
            Some(bits),
            "{rel}: the scan tarball's member"
        );
        let on_disk = std::fs::symlink_metadata(context.join(rel))
            .expect("extracted")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(on_disk, bits, "{rel}: the build context's mode");
        assert!(
            context.join(rel).join(file).is_file(),
            "{rel}/{file} is extracted"
        );
    }
    dir.close().expect("the staging directory is removed");
}

/// Whether this process writes into a directory it has no write bit on,
/// as root does: a `0555` directory does not stop it.
fn writes_into_read_only_directories() -> bool {
    let dir = tempfile::tempdir().expect("tempdir");
    let probe = dir.path().join("probe");
    std::fs::create_dir(&probe).expect("probe dir");
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let writes = std::fs::create_dir(probe.join("child")).is_ok();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    writes
}

/// Refine's export writes the generated `/var` fragment into a staged
/// `/usr` the scan recorded read-only, `0555`, after the carried
/// `/usr/local` file: the export succeeds, `/usr` keeps its mode and the
/// fragment is there.
#[test]
fn refine_read_only_directory_takes_a_generated_file() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let mut ownership = OwnershipSection::default();
    for (path, record) in [
        (
            "/usr",
            PathRecord::Directory {
                host: recorded(0o555),
                clamp: None,
            },
        ),
        (
            "/usr/local/etc/dm-app/app.conf",
            PathRecord::File {
                host: recorded(0o644),
                clamp: None,
            },
        ),
    ] {
        ownership
            .paths
            .insert(Destination::new(path).expect("valid destination"), record);
    }
    let snap = InspectionSnapshot {
        config: Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/usr/local/etc/dm-app/app.conf".into(),
                content: "x = 1\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        }),
        storage: Some(StorageSection {
            var_directories: vec![VarDirectory {
                path: "/var/lib/dm-app".into(),
                ownership: recorded(0o750),
                backing: Some(VarDirBacking::Unbacked),
            }],
            ..Default::default()
        }),
        ownership: Some(ownership),
        ..InspectionSnapshot::new()
    };
    let dir = StagingDir::new().expect("a staging directory");
    let download = dir.path().join(format!("{EXPORT_PREFIX}.tar.gz"));
    inspectah_refine::session::render_refine_export(&snap, &download, None, None, None, None)
        .expect("the export writes");

    let members = directory_members(&download, EXPORT_PREFIX);
    assert_eq!(
        members.get("config/usr").copied(),
        Some(0o555),
        "{members:?}"
    );
    assert_eq!(
        members.get("config/usr/lib/tmpfiles.d").copied(),
        Some(0o755),
        "{members:?}"
    );
    let fragment = format!("{EXPORT_PREFIX}/config/usr/lib/tmpfiles.d/migrated-var.conf");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&download).expect("the download opens"),
    ));
    let packed = archive
        .entries()
        .expect("entries")
        .map(|e| e.expect("an entry"))
        .any(|e| e.path().expect("a path").display().to_string() == fragment);
    assert!(packed, "{fragment} is packed");
    dir.close().expect("the staging directory is removed");
}
