use inspectah_core::baseline::BaselineData;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::FindingKind;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_refine::session::RefineSession;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// Helper: Create a source tarball with the given directory structure.
/// Each entry is a (path, content) tuple. Paths should NOT have leading slashes.
/// The tarball includes a top-level directory prefix (like "hostname-inspectah/")
/// to match the format produced by the scan command.
fn create_source_tarball(
    tarball_path: &Path,
    entries: Vec<(&str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::fs::File::create(tarball_path)?;
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut archive = tar::Builder::new(encoder);

    // Add a top-level directory prefix to match real tarball format
    let prefix = "test-host-inspectah";

    for (path, content) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        // Prepend the prefix directory
        let full_path = format!("{}/{}", prefix, path);
        archive.append_data(&mut header, &full_path, content.as_bytes())?;
    }

    archive.into_inner()?.finish()?;
    Ok(())
}

/// Helper: Extract all file paths from a tarball (excluding directories).
/// Strips the tarball prefix directory.
fn tarball_file_set(tarball_path: &Path) -> BTreeSet<String> {
    let file = std::fs::File::open(tarball_path).unwrap();
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let stem = tarball_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let prefix = stem
        .strip_suffix(".tar.gz")
        .or_else(|| stem.strip_suffix(".tgz"))
        .unwrap_or(&stem);
    let prefix_slash = format!("{prefix}/");

    let mut files = BTreeSet::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        if entry.header().entry_type() == tar::EntryType::Regular {
            let raw = entry.path().unwrap().to_string_lossy().to_string();
            let stripped = raw.strip_prefix(&prefix_slash).unwrap_or(&raw).to_string();
            files.insert(stripped);
        }
    }
    files
}

/// Helper: Extract Containerfile content from export tarball.
fn extract_containerfile(tarball_path: &Path) -> String {
    let file = std::fs::File::open(tarball_path).unwrap();
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().to_string();
        if path.ends_with("Containerfile") {
            let mut content = String::new();
            std::io::Read::read_to_string(&mut entry, &mut content).unwrap();
            return content;
        }
    }
    panic!("Containerfile not found in export tarball");
}

/// Helper: Extract all COPY source paths from Containerfile that start with the given prefix.
fn extract_copy_paths(containerfile: &str, prefix: &str) -> Vec<String> {
    containerfile
        .lines()
        .filter_map(|line| {
            // Match "COPY <prefix>/path dest" or "COPY <prefix>/path/ dest/"
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("COPY ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if let Some(src) = parts.first()
                    && src.starts_with(prefix)
                {
                    return Some(src.to_string());
                }
            }
            None
        })
        .collect()
}

#[test]
fn containerfile_unmanaged_copy_paths_match_export_layout() {
    // Build a snapshot with unmanaged files (include: true).
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        withheld: Vec::new(),
        items: vec![
            UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".into(),
                size: 1024 * 1024,
                file_type: FileType::ElfBinary,
                disposition: FindingKind::included().into(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/opt/splunk/bin/btool".into(),
                size: 512 * 1024,
                file_type: FileType::ElfBinary,
                disposition: FindingKind::included().into(),
                ..Default::default()
            },
            UnmanagedFile {
                path: "/usr/local/bin/custom-script".into(),
                size: 4096,
                file_type: FileType::Script,
                disposition: FindingKind::included().into(),
                ..Default::default()
            },
        ],
        usr_entries: Vec::new(),
        total_size: 1024 * 1024 + 512 * 1024 + 4096,
        total_count: 3,
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    snap.baseline = Some(BaselineData {
        image_digest: "sha256:test".into(),
        packages: HashMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
    });

    // Create a source tarball with those files under unmanaged/.
    let tempdir = tempfile::tempdir().unwrap();
    let source_tarball = tempdir.path().join("source.tar.gz");
    create_source_tarball(
        &source_tarball,
        vec![
            (
                "unmanaged/opt/splunk/bin/splunkd",
                "fake ELF binary content",
            ),
            ("unmanaged/opt/splunk/bin/btool", "fake tool binary"),
            (
                "unmanaged/usr/local/bin/custom-script",
                "#!/bin/bash\necho hello",
            ),
        ],
    )
    .unwrap();

    // Create session and set the source tarball path.
    let mut session = RefineSession::new(snap);
    session.set_tarball_path(source_tarball.clone());

    // Export with the source tarball.
    let export_tarball = tempdir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export_tarball)
        .unwrap();

    // Extract Containerfile and verify COPY lines.
    let containerfile = extract_containerfile(&export_tarball);
    let copy_paths = extract_copy_paths(&containerfile, "unmanaged/");

    // Verify that COPY lines exist for unmanaged files.
    // The renderer groups by directory, so we expect either individual
    // COPY lines or directory-level COPY lines.
    assert!(
        !copy_paths.is_empty(),
        "Containerfile must contain COPY lines for unmanaged files"
    );

    // Extract all files from the export tarball.
    let export_files = tarball_file_set(&export_tarball);

    // Every COPY source path must exist in the export tarball.
    for copy_path in &copy_paths {
        // Directory COPY lines end with '/' — strip it for file lookups.
        let normalized = copy_path.trim_end_matches('/');

        // For directory COPY, verify at least one file under that prefix exists.
        if copy_path.ends_with('/') {
            assert!(
                export_files.iter().any(|f| f.starts_with(normalized)),
                "COPY {copy_path} exists in Containerfile but no files under {normalized}/ in export"
            );
        } else {
            // For file COPY, verify the exact file exists.
            assert!(
                export_files.contains(normalized),
                "COPY {copy_path} exists in Containerfile but file {normalized} not in export"
            );
        }
    }

    // Verify that specific expected files are present.
    assert!(
        export_files.contains("unmanaged/opt/splunk/bin/splunkd")
            || export_files
                .iter()
                .any(|f| f.starts_with("unmanaged/opt/splunk/bin/")),
        "export must contain unmanaged/opt/splunk/bin/splunkd or directory"
    );
}

#[test]
fn containerfile_repoless_copy_paths_match_export_layout() {
    // Build a snapshot with a repoless RPM (disposition: FindingKind::included().into(), cached: true).
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "custom-tool".into(),
            version: "1.2.3".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: String::new(),
            disposition: FindingKind::included().into(),
            repoless_cached: true,
            repoless_annotation: "No repo source — cached RPM bundled".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    snap.baseline = Some(BaselineData {
        image_digest: "sha256:test".into(),
        packages: HashMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
    });

    // Create a source tarball with the RPM under repoless-packages/.
    let tempdir = tempfile::tempdir().unwrap();
    let source_tarball = tempdir.path().join("source.tar.gz");
    let rpm_filename = "custom-tool-1.2.3-1.el9.x86_64.rpm";
    create_source_tarball(
        &source_tarball,
        vec![(
            &format!("repoless-packages/{rpm_filename}"),
            "fake RPM binary content",
        )],
    )
    .unwrap();

    // Create session and set the source tarball path.
    let mut session = RefineSession::new(snap);
    session.set_tarball_path(source_tarball.clone());

    // Repoless packages are pre-excluded by the classifier (Task 9).
    // Explicitly include it to test the active COPY rendering.
    session
        .apply(inspectah_refine::types::RefinementOp::SetInclude {
            item_id: inspectah_refine::types::ItemId::Package {
                name: "custom-tool".into(),
                arch: "x86_64".into(),
            },
            include: true,
        })
        .unwrap();

    // Export with the source tarball.
    let export_tarball = tempdir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export_tarball)
        .unwrap();

    // Extract Containerfile and verify COPY lines.
    let containerfile = extract_containerfile(&export_tarball);

    let copy_paths = extract_copy_paths(&containerfile, "repoless-packages/");

    // Verify that COPY lines exist for repoless packages.
    // After explicit inclusion, repoless packages should render active COPY lines.
    assert!(
        !copy_paths.is_empty(),
        "Containerfile must contain active COPY lines for explicitly-included repoless packages"
    );

    // Extract all files from the export tarball.
    let export_files = tarball_file_set(&export_tarball);

    // Every COPY source path must exist in the export tarball.
    for copy_path in &copy_paths {
        let normalized = copy_path.trim_end_matches('/');
        assert!(
            export_files.contains(normalized),
            "COPY {copy_path} exists in Containerfile but file {normalized} not in export"
        );
    }

    // Verify that the specific RPM file is present.
    assert!(
        export_files.contains(&format!("repoless-packages/{rpm_filename}")),
        "export must contain repoless-packages/{rpm_filename}"
    );
}

#[test]
fn excluded_items_absent_from_both_containerfile_and_export() {
    // Build a snapshot with an unmanaged file (include: false) and
    // a repoless RPM (include: false).
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        withheld: Vec::new(),
        items: vec![UnmanagedFile {
            path: "/opt/excluded/binary".into(),
            size: 1024,
            file_type: FileType::ElfBinary,
            disposition: FindingKind::excluded().into(), // Excluded
            ..Default::default()
        }],
        usr_entries: Vec::new(),
        total_size: 1024,
        total_count: 1,
    });
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "excluded-tool".into(),
            version: "2.0".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: String::new(),
            disposition: FindingKind::excluded().into(), // Excluded
            repoless_cached: true,
            repoless_annotation: "No repo source — cached RPM bundled".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    snap.baseline = Some(BaselineData {
        image_digest: "sha256:test".into(),
        packages: HashMap::new(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
    });

    // Create a source tarball with these items (even though they're excluded).
    let tempdir = tempfile::tempdir().unwrap();
    let source_tarball = tempdir.path().join("source.tar.gz");
    create_source_tarball(
        &source_tarball,
        vec![
            ("unmanaged/opt/excluded/binary", "fake binary content"),
            (
                "repoless-packages/excluded-tool-2.0-1.el9.x86_64.rpm",
                "fake RPM content",
            ),
        ],
    )
    .unwrap();

    // Create session and set the source tarball path.
    let mut session = RefineSession::new(snap);
    session.set_tarball_path(source_tarball.clone());

    // Export with the source tarball.
    let export_tarball = tempdir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&export_tarball)
        .unwrap();

    // Extract Containerfile.
    let containerfile = extract_containerfile(&export_tarball);

    // Assert: no active COPY lines reference these excluded items.
    // Pre-excluded repoless packages may appear as commented-out COPY lines,
    // but unmanaged files should not appear at all when include=false.
    assert!(
        !containerfile.contains("COPY unmanaged/opt/excluded/binary"),
        "excluded unmanaged file must not have active COPY line in Containerfile"
    );

    // Extract all files from the export tarball.
    let export_files = tarball_file_set(&export_tarball);

    // Assert: excluded items are not present in the export directory.
    assert!(
        !export_files.contains("unmanaged/opt/excluded/binary"),
        "excluded unmanaged file must not be in export tarball"
    );
    assert!(
        !export_files.contains("repoless-packages/excluded-tool-2.0-1.el9.x86_64.rpm"),
        "excluded repoless RPM must not be in export tarball"
    );

    // Verify that unmanaged/ and repoless-packages/ directories are either
    // absent or empty (no files under those prefixes).
    let has_unmanaged = export_files.iter().any(|f| f.starts_with("unmanaged/"));
    let has_repoless = export_files
        .iter()
        .any(|f| f.starts_with("repoless-packages/"));

    assert!(
        !has_unmanaged,
        "export must not contain any unmanaged/ files when all are excluded"
    );
    assert!(
        !has_repoless,
        "export must not contain any repoless-packages/ files when all are excluded"
    );
}

/// § 7 parity for the accounts carried tmpfiles.d fragments name: a
/// session imported from a bare snapshot, with no source tarball and so
/// no unmanaged payloads, plans the same accounts as the CLI export,
/// because the scan recorded each fragment's names in the snapshot.
#[test]
fn bare_snapshot_session_plans_fragment_accounts() {
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership,
        OwnershipSection, PathRecord, TmpfilesLine, UserLookup,
    };
    use inspectah_pipeline::render::ownership::{OwnershipPlan, SystemAccount};

    const FRAGMENT: &str = "/usr/local/lib/tmpfiles.d/appsvc.conf";
    let name = |s: &str| AccountName::parse(s).expect("valid name");
    let root = || AccountRef::Named {
        name: name("root"),
        id: 0,
    };
    let mut ownership = OwnershipSection::default();
    ownership.paths.insert(
        Destination::new(FRAGMENT).expect("path"),
        PathRecord::File {
            host: Ownership::Recorded {
                owner: root(),
                group: root(),
                mode: Mode::new(0o644).expect("mode"),
            },
            clamp: None,
        },
    );
    ownership.users.insert(
        name("appsvc"),
        UserLookup::Found(HostUser {
            uid: 985,
            primary_group: AccountRef::Named {
                name: name("appgrp"),
                id: 990,
            },
            home: "/var/lib/appsvc".into(),
            shell: "/sbin/nologin".into(),
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    ownership.groups.insert(
        name("appgrp"),
        GroupLookup::Found(HostGroup {
            gid: 990,
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    ownership.tmpfiles_accounts.insert(
        Destination::new(FRAGMENT).expect("path"),
        vec![TmpfilesLine {
            path: "/run/appsvc".into(),
            user: Some(name("appsvc")),
            group: Some(name("appgrp")),
            refused_user: None,
            refused_group: None,
        }],
    );
    let mut snap = InspectionSnapshot::new();
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items: vec![UnmanagedFile {
            path: FRAGMENT.into(),
            file_type: FileType::Config,
            disposition: FindingKind::included().into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snap.ownership = Some(ownership);

    let cli = OwnershipPlan::from_snapshot(&snap, &Default::default());
    let text = snap.to_validated_json().expect("serializes");
    let imported = InspectionSnapshot::load(&text).expect("loads");
    let session = RefineSession::new(imported);
    assert!(session.source_tarball_path().is_none());
    let refine = OwnershipPlan::from_snapshot(&session.snapshot_projected(), &Default::default());

    let created: Vec<&str> = cli
        .create
        .iter()
        .map(|a| match a {
            SystemAccount::Group { name, .. } | SystemAccount::User { name, .. } => name.as_str(),
        })
        .collect();
    assert_eq!(created, vec!["appgrp", "appsvc"]);
    assert_eq!(refine, cli);
}

// ── Carried-file ownership through a refine session (§ 7) ────────────

mod ownership {
    use super::*;
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::config::{
        ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
    };
    use inspectah_core::types::destination::Destination;
    use inspectah_core::types::network::{FirewallZone, NetworkSection};
    use inspectah_core::types::ownership::{
        AccountRef, AccountSource, ClampReason, GroupLookup, HostGroup, Mode, ModeClamp, Ownership,
        OwnershipSection, PathRecord,
    };
    use inspectah_core::types::rpm::RepoFile;
    use inspectah_core::types::units::{SystemdDropIn, UnitSection};
    use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
    use inspectah_pipeline::export_warning::ExportWarningKind;
    use inspectah_pipeline::render;
    use inspectah_refine::types::{ItemId, RefinementOp};
    use std::collections::BTreeMap;

    const PRIVATE: &str = "/etc/app/private.conf";
    const SHARED: &str = "/etc/app/shared.conf";
    const WIDE: &str = "/etc/app/wide.conf";
    const REPO: &str = "/etc/yum.repos.d/site.repo";
    const GPG_KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-site";
    const ZONE: &str = "/etc/firewalld/zones/public.xml";
    const DROP_IN: &str = "/etc/systemd/system/sshd.service.d/override.conf";
    const UNMANAGED: &str = "/opt/app/app.ini";
    /// A system group the host resolves, which the accounts block creates.
    const APP_GROUP: (&str, u32) = ("appgrp", 990);

    fn name(s: &str) -> AccountName {
        AccountName::parse(s).expect("valid name")
    }

    fn root() -> AccountRef {
        AccountRef::Named {
            name: name("root"),
            id: 0,
        }
    }

    fn app_group() -> AccountRef {
        AccountRef::Named {
            name: name(APP_GROUP.0),
            id: APP_GROUP.1,
        }
    }

    fn record(group: AccountRef, mode: u16, clamp: Option<ModeClamp>) -> PathRecord {
        PathRecord::File {
            host: Ownership::Recorded {
                owner: root(),
                group,
                mode: Mode::new(mode).expect("mode"),
            },
            clamp,
        }
    }

    fn config(path: &str) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            category: ConfigCategory::Other,
            content: format!("# {path}\n"),
            disposition: FindingKind::included().into(),
            ..Default::default()
        }
    }

    /// Carried config files at `0600` and `0640`, a world-writable one the
    /// scan clamped, a repo file, a GPG key, a firewall zone, a drop-in and
    /// an unmanaged file, each with its record in `ownership.paths`, and a
    /// users section at the scan's delivery value.
    fn scanned() -> InspectionSnapshot {
        let mut ownership = OwnershipSection::default();
        let clamp = ModeClamp {
            mode: Mode::new(0o664).expect("mode"),
            reason: ClampReason::WorldWritableUnderEtc,
        };
        for (path, record) in [
            (PRIVATE, record(root(), 0o600, None)),
            (SHARED, record(app_group(), 0o640, None)),
            (WIDE, record(root(), 0o666, Some(clamp))),
            (REPO, record(root(), 0o644, None)),
            (GPG_KEY, record(root(), 0o644, None)),
            (ZONE, record(root(), 0o640, None)),
            (DROP_IN, record(root(), 0o600, None)),
            (UNMANAGED, record(app_group(), 0o640, None)),
        ] {
            ownership
                .paths
                .insert(Destination::new(path).expect("path"), record);
        }
        ownership.groups.insert(
            name(APP_GROUP.0),
            GroupLookup::Found(HostGroup {
                gid: APP_GROUP.1,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );

        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            files: [PRIVATE, SHARED, WIDE].into_iter().map(config).collect(),
            ..Default::default()
        });
        snap.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: REPO.into(),
                content: format!(
                    "[site]\nname=Site\nbaseurl=https://repo.example.com/\nenabled=1\ngpgcheck=1\ngpgkey=file://{GPG_KEY}\n"
                ),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            gpg_keys: vec![RepoFile {
                path: GPG_KEY.into(),
                content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmQENBF\n-----END PGP PUBLIC KEY BLOCK-----\n"
                    .into(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.network = Some(NetworkSection {
            firewall_zones: vec![FirewallZone {
                path: ZONE.into(),
                name: "public".into(),
                content: "<zone/>\n".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "sshd.service".into(),
                path: DROP_IN.into(),
                content: "[Service]\nNice=5\n".into(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: UNMANAGED.into(),
                file_type: FileType::Config,
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.users_groups = Some(UserGroupSection::default());
        snap.ownership = Some(ownership);
        snap
    }

    /// The snapshot as a refine session imports it: through its JSON.
    fn imported(snap: &InspectionSnapshot) -> RefineSession {
        let text = snap.to_validated_json().expect("serializes");
        RefineSession::new(InspectionSnapshot::load(&text).expect("loads"))
    }

    /// Every regular member of a tarball, by its path under the single
    /// top-level directory, with its mode and content.
    fn members(tarball: &Path) -> BTreeMap<String, (u32, Vec<u8>)> {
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

    fn cli_tarball(snap: &InspectionSnapshot, dir: &Path) -> std::path::PathBuf {
        let staged = dir.join("scan");
        render::render_all(snap, &RenderContext { target: None }, &staged).expect("render");
        let tarball = dir.join("scan.tar.gz");
        render::tarball::create_tarball(&staged, &tarball, "host").expect("pack");
        tarball
    }

    fn refine_tarball(
        session: &RefineSession,
        dir: &Path,
    ) -> (
        std::path::PathBuf,
        Vec<inspectah_pipeline::export_warning::ExportWarning>,
    ) {
        let tarball = dir.join("export.tar.gz");
        let warnings = session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&tarball)
            .expect("the export writes");
        (tarball, warnings)
    }

    fn snapshot_json(members: &BTreeMap<String, (u32, Vec<u8>)>) -> serde_json::Value {
        let (_, bytes) = &members["inspection-snapshot.json"];
        serde_json::from_slice(bytes).expect("the snapshot parses")
    }

    fn config_modes(members: &BTreeMap<String, (u32, Vec<u8>)>) -> BTreeMap<String, u32> {
        members
            .iter()
            .filter(|(path, _)| path.starts_with("config/"))
            .map(|(path, (mode, _))| (path.clone(), *mode))
            .collect()
    }

    /// § 10.1 T12, single host: an unedited export of an imported snapshot
    /// equals the CLI tarball in its Containerfile, its staged modes and
    /// its `ownership` section, and § 0's switch is unchanged.
    #[test]
    fn t12_unedited_export_matches_tarball() {
        let snap = scanned();
        let dir = tempfile::tempdir().expect("tempdir");
        let cli = members(&cli_tarball(&snap, dir.path()));
        let (export, _) = refine_tarball(&imported(&snap), dir.path());
        let refine = members(&export);

        let text = |m: &BTreeMap<String, (u32, Vec<u8>)>| {
            String::from_utf8(m["Containerfile"].1.clone()).expect("utf-8")
        };
        assert_eq!(text(&refine), text(&cli), "the Containerfiles differ");
        assert!(
            text(&cli).contains(&format!("chown -h root:{} {SHARED}", APP_GROUP.0)),
            "the fixture's ownership block is the case under test:\n{}",
            text(&cli)
        );

        let modes = config_modes(&cli);
        assert_eq!(modes[&format!("config{PRIVATE}")], 0o600);
        assert_eq!(modes[&format!("config{SHARED}")], 0o640);
        assert_eq!(modes[&format!("config{WIDE}")], 0o664);
        assert_eq!(config_modes(&refine), modes, "the staged modes differ");

        let (cli_snap, refine_snap) = (snapshot_json(&cli), snapshot_json(&refine));
        assert_eq!(refine_snap["ownership"], cli_snap["ownership"]);
        assert!(cli_snap["ownership"]["paths"].as_object().is_some());
        let delivery = |s: &serde_json::Value| s["users_groups"]["local_user_delivery"].clone();
        assert_eq!(delivery(&refine_snap), delivery(&cli_snap));
        assert_eq!(delivery(&cli_snap), "provisioning");
    }

    /// § 10.1 T16, refine half: a `0600` config file is a `0600` member of
    /// the refine download.
    #[test]
    fn t16_refine_download_keeps_0600() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (export, _) = refine_tarball(&imported(&scanned()), dir.path());
        let members = members(&export);
        assert_eq!(members[&format!("config{PRIVATE}")].0, 0o600);
        assert_eq!(members[&format!("drop-ins{DROP_IN}")].0, 0o600);
    }

    /// § 5.8: the refine download's `x-export-warnings` carries the
    /// ownership notice the plan builds, then the after-deployment text.
    #[test]
    fn export_warnings_carry_the_ownership_notice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let snap = scanned();
        let (_, warnings) = refine_tarball(&imported(&snap), dir.path());
        let plan = inspectah_pipeline::render::ownership::OwnershipPlan::from_snapshot(
            &snap,
            &Default::default(),
        );
        let notice = plan.export_notice().expect("the fixture's plan has notes");
        assert_eq!(notice.kind(), ExportWarningKind::Notice);
        assert_eq!(
            notice.text(),
            "Carried file ownership: 1 account created at the source host's id; \
             1 world-writable path narrowed under /etc. See audit-report.md."
        );
        let at = warnings
            .iter()
            .position(|w| *w == notice)
            .unwrap_or_else(|| panic!("the ownership notice is missing: {warnings:?}"));
        assert_eq!(
            warnings.get(at + 1),
            Some(&inspectah_pipeline::render::ownership_notice::after_deployment_notice()),
            "{warnings:?}"
        );
    }

    /// § 7: each config, repository, GPG key, firewall zone, drop-in and
    /// unmanaged row carries the scan's record at its own path, read-only.
    #[test]
    fn ownership_detail_projected() {
        let snap = scanned();
        let session = imported(&snap);
        let recorded = |path: &str| {
            snap.ownership.as_ref().expect("section").paths[&Destination::new(path).expect("path")]
                .clone()
        };

        for path in [PRIVATE, SHARED, WIDE] {
            let row = session
                .view()
                .config_files
                .iter()
                .find(|c| c.entry.path == path)
                .unwrap_or_else(|| panic!("a config row at {path}"));
            assert_eq!(row.ownership, Some(recorded(path)), "config row {path}");
        }
        for path in [REPO, GPG_KEY] {
            let entry = session
                .repo_owned()
                .iter()
                .find(|e| e.destination == path)
                .unwrap_or_else(|| panic!("a repo-owned entry at {path}"));
            assert_eq!(entry.ownership, Some(recorded(path)), "repo-owned {path}");
        }
        let zone = &session.reference().network.firewall_zones[0];
        assert_eq!(zone.ownership, Some(recorded(ZONE)));
        let drop_in = &session.decisions().unit_dropins[0];
        assert_eq!(drop_in.ownership, Some(recorded(DROP_IN)));
        assert_eq!(
            inspectah_refine::projection::row_ownership(&session.snapshot_projected(), UNMANAGED),
            Some(recorded(UNMANAGED))
        );

        // The clamp travels with the host mode, and a path with no record
        // has no detail.
        assert!(matches!(
            recorded(WIDE),
            PathRecord::File { clamp: Some(_), .. }
        ));
        assert_eq!(
            inspectah_refine::projection::row_ownership(&snap, "/etc/app/absent.conf"),
            None
        );
    }

    /// § 7: refine never writes `ownership`. An include edit and the
    /// delivery switch leave the session's section byte-equal to the
    /// scan's. A guard: refine has no op that writes the section.
    #[test]
    fn refine_never_writes_ownership() {
        let snap = scanned();
        let mut session = imported(&snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::Config {
                    path: SHARED.into(),
                },
                include: false,
            })
            .expect("the include edit applies");
        session
            .apply(RefinementOp::SetLocalUserDelivery {
                delivery: LocalUserDelivery::Image,
            })
            .expect("the delivery switch applies");

        let json = |s: &InspectionSnapshot| {
            serde_json::to_string(&s.ownership).expect("the section serializes")
        };
        assert_eq!(json(&session.snapshot_projected()), json(&snap));
        assert_eq!(json(session.snapshot()), json(&snap));
    }
}
