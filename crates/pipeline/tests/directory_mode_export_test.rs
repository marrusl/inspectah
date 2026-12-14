//! Directory modes through the scan export and `inspectah build`
//! (containerfile simplification spec § 7.4, first two bullets; § 11.1
//! "Directory modes through export and build").
//!
//! A carried directory is staged at its final mode, the tarball carries
//! each directory member at that mode, setgid included, and the build
//! extraction leaves each directory at it with its file inside. A staged
//! directory the exporter cannot search stops the export with an error
//! naming it (§ 7.11).
//!
//! Each export is rendered as `inspectah scan` writes it: the unmanaged
//! payloads bundled from a host root, `render_all`, then the tarball.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::{RenderContext, RenderError};
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, OwnershipSection, PathRecord};
use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::tarball::PackError;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;
use inspectah_pipeline::staging::StagingDir;

/// The tarball's top-level directory.
const PREFIX: &str = "export";

/// The carried directories and their final modes, one per mode the
/// spec names: each holds one configuration file. The quoted name is one
/// no build instruction may name, so the ownership plan refuses it; it is
/// still staged, and keeps its mode.
const CONFIG_DIRS: [(&str, u16); 4] = [
    ("/etc/dm-private", 0o700),
    ("/etc/dm-group", 0o750),
    ("/etc/dm-shared", 0o2775),
    ("/etc/dm-app's", 0o700),
];

/// The same modes on directories holding one unmanaged payload each.
const UNMANAGED_DIRS: [(&str, u16); 4] = [
    ("/opt/dm-private", 0o700),
    ("/opt/dm-group", 0o750),
    ("/opt/dm-shared", 0o2775),
    ("/opt/dm-app's", 0o700),
];

fn root() -> AccountRef {
    AccountRef::Named {
        name: AccountName::parse("root").expect("valid account name"),
        id: 0,
    }
}

fn recorded(bits: u16) -> Ownership {
    Ownership::Recorded {
        owner: root(),
        group: root(),
        mode: Mode::new(bits).expect("valid mode"),
    }
}

/// A host snapshot carrying one configuration file in each of `config`
/// and one unmanaged payload in each of `unmanaged`, every directory
/// recorded at its mode and every file at `0644`.
fn snapshot(config: &[(&str, u16)], unmanaged: &[(&str, u16)]) -> InspectionSnapshot {
    let mut ownership = OwnershipSection::default();
    let mut record = |path: &str, record: PathRecord| {
        ownership
            .paths
            .insert(Destination::new(path).expect("valid destination"), record);
    };
    let mut files = Vec::new();
    for (dir, bits) in config {
        let file = format!("{dir}/app.conf");
        record(
            dir,
            PathRecord::Directory {
                host: recorded(*bits),
                clamp: None,
            },
        );
        record(
            &file,
            PathRecord::File {
                host: recorded(0o644),
                clamp: None,
            },
        );
        files.push(ConfigFileEntry {
            path: file,
            content: "x = 1\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    }
    let mut items = Vec::new();
    for (dir, bits) in unmanaged {
        let file = format!("{dir}/data.bin");
        record(
            dir,
            PathRecord::Directory {
                host: recorded(*bits),
                clamp: None,
            },
        );
        record(
            &file,
            PathRecord::File {
                host: recorded(0o644),
                clamp: None,
            },
        );
        items.push(UnmanagedFile {
            path: file,
            file_type: FileType::DataFile,
            disposition: Disposition::included(),
            ..Default::default()
        });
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

/// Stage `snap` as the scan does, with each unmanaged payload read from
/// a host root, and pack it. The export tree, the tarball, and the
/// staging directory holding both, which removes them whatever their
/// modes.
fn scan_export(
    snap: &InspectionSnapshot,
) -> (
    std::path::PathBuf,
    Result<std::path::PathBuf, PackError>,
    StagingDir,
) {
    let dir = StagingDir::new().expect("a staging directory");
    let host_root = dir.path().join("host");
    let mut host = MockExecutor::new();
    for item in snap.unmanaged_files.iter().flat_map(|s| &s.items) {
        let on_disk = host_root.join(item.path.trim_start_matches('/'));
        std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("host dir");
        std::fs::write(&on_disk, b"payload\n").expect("host file");
        host = host.with_file_bytes(&item.path, b"payload\n");
    }
    let out = dir.path().join(PREFIX);
    let mut snap = snap.clone();
    bundle_unmanaged_files(&mut snap, &out, &host_root, &ScreenedExecutor::new(&host))
        .expect("bundle");
    render_all(&snap, &RenderContext { target: None }, &out).expect("render");
    let tarball = dir.path().join("export.tar.gz");
    let packed = create_tarball(
        &out,
        &tarball,
        PREFIX,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .map(|()| tarball);
    (out, packed, dir)
}

/// `tarball` extracted as `inspectah build` extracts it.
fn build_extraction(tarball: &Path) -> inspectah_pipeline::staging::StagingDir {
    let staging = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        tarball,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &staging,
    )
    .expect("the build extraction");
    staging
}

/// Every directory member below the prefix, by path, with its mode.
fn directory_members(tarball: &Path) -> BTreeMap<String, u32> {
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
                .strip_prefix(&format!("{PREFIX}/"))?
                .to_owned();
            Some((rel, e.header().mode().expect("a mode") & 0o7777))
        })
        .collect()
}

fn mode_on_disk(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o7777
}

#[test]
fn directory_modes_survive_export_and_build() {
    let snap = snapshot(&CONFIG_DIRS, &UNMANAGED_DIRS);
    let (_, packed, dir) = scan_export(&snap);
    let tarball = packed.expect("the export packs");
    let members = directory_members(&tarball);
    let staging = build_extraction(&tarball);
    let context = staging.path();

    let staged = CONFIG_DIRS
        .iter()
        .map(|(d, m)| (format!("config{d}"), "app.conf", *m))
        .chain(
            UNMANAGED_DIRS
                .iter()
                .map(|(d, m)| (format!("unmanaged{d}"), "data.bin", *m)),
        );
    for (rel, file, bits) in staged {
        let bits = u32::from(bits);
        assert_eq!(
            members.get(&rel).copied(),
            Some(bits),
            "{rel}: the tarball member's mode, of {members:?}"
        );
        assert_eq!(
            mode_on_disk(&context.join(&rel)),
            bits,
            "{rel}: the build context's mode"
        );
        assert!(
            context.join(&rel).join(file).is_file(),
            "{rel}/{file} is extracted"
        );
    }
    // A directory with no record stays `0755`, whatever the umask.
    for rel in ["config/etc", "unmanaged/opt"] {
        assert_eq!(members.get(rel).copied(), Some(0o755), "{rel}");
    }
    dir.close().expect("the staging directory is removed");
}

/// Whether this process reads a directory whatever its mode, as root
/// does: a `0000` directory does not stop it.
fn reads_unsearchable_directories() -> bool {
    let dir = tempfile::tempdir().expect("tempdir");
    let probe = dir.path().join("probe");
    std::fs::create_dir(&probe).expect("probe dir");
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let reads = std::fs::read_dir(&probe).is_ok();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    reads
}

#[test]
fn unsearchable_directory_stops_export() {
    if reads_unsearchable_directories() {
        eprintln!("skipped: running with root's access, a 0000 directory is searchable");
        return;
    }
    let snap = snapshot(&[("/etc/dm-sealed", 0o000)], &[]);
    let (out, packed, dir) = scan_export(&snap);
    let sealed = out.join("config/etc/dm-sealed");
    let err = packed.expect_err("an unsearchable staged directory stops the export");
    match &err {
        PackError::Render(RenderError::Unreadable { path }) => assert_eq!(path, &sealed, "{err}"),
        other => panic!("expected Unreadable, got {other:?}"),
    }
    assert!(
        err.to_string().contains(&sealed.display().to_string()),
        "the message names the path: {err}"
    );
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

/// A host whose `/usr` the scan recorded read-only, `0555`, carrying a
/// file below `/usr/local`, and whose one `/var` directory the export
/// provisions with a generated `/usr/lib/tmpfiles.d/migrated-var.conf`:
/// the generated file is written into the staged `/usr` after the
/// carried files.
fn read_only_usr_snapshot() -> InspectionSnapshot {
    let mut snap = snapshot(&[("/usr/local/etc/dm-app", 0o755)], &[]);
    snap.ownership
        .as_mut()
        .expect("the ownership section")
        .paths
        .insert(
            Destination::new("/usr").expect("valid destination"),
            PathRecord::Directory {
                host: recorded(0o555),
                clamp: None,
            },
        );
    snap.storage = Some(StorageSection {
        var_directories: vec![VarDirectory {
            path: "/var/lib/dm-app".into(),
            ownership: recorded(0o750),
            backing: Some(VarDirBacking::Unbacked),
        }],
        ..Default::default()
    });
    snap
}

#[test]
fn read_only_directory_takes_a_generated_file() {
    if writes_into_read_only_directories() {
        eprintln!("skipped: running with root's access, a 0555 directory is writable");
        return;
    }
    let snap = read_only_usr_snapshot();
    let (_, packed, dir) = scan_export(&snap);
    let tarball = packed.expect("the export packs");
    let members = directory_members(&tarball);
    let staging = build_extraction(&tarball);
    let context = staging.path();
    let fragment = "config/usr/lib/tmpfiles.d/migrated-var.conf";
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
    assert!(context.join(fragment).is_file(), "{fragment} is extracted");
    dir.close().expect("the staging directory is removed");
}
