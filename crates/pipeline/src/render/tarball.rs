//! Tarball construction — creates deterministic .tar.gz archives from output.
//!
//! Creates deterministic .tar.gz archives with path safety validation.

use flate2::Compression;
use flate2::write::GzEncoder;
use inspectah_core::traits::renderer::RenderError;
use regex::Regex;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};
use std::sync::LazyLock;
use tar::Header;

use super::configtree::{
    BASE_LINKS_DIR, DIRECTORY_MODE_BITS, QUADLET_STAGING_DIR, UNRECORDED_DIRECTORY_MODE,
    validate_tarball_entry,
};
use super::unmanaged::{PAYLOAD_MODE_BITS, is_unmanaged_payload};

/// Regex for unsafe filename characters — replaced during hostname sanitization.
static UNSAFE_FILENAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w.-]").unwrap());

/// Remove characters unsafe for filenames from a hostname.
pub fn sanitize_hostname(hostname: &str) -> String {
    let cleaned = UNSAFE_FILENAME_RE.replace_all(hostname, "").to_string();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// Returns "HOSTNAME-YYYYMMDD-HHMMSSZ" for tarball naming, the current
/// time in UTC.
///
/// UTC because the `time` crate refuses the local offset in a
/// multi-threaded Unix process, and because a fleet's tarballs then name
/// one clock wherever each host was scanned. The `Z` says so in the name.
pub fn get_output_stamp(hostname: &str) -> String {
    output_stamp_at(hostname, time::OffsetDateTime::now_utc())
}

/// [`get_output_stamp`] at a given instant, converted to UTC.
fn output_stamp_at(hostname: &str, at: time::OffsetDateTime) -> String {
    let resolved = sanitize_hostname(hostname);
    let at = at.to_offset(time::UtcOffset::UTC);
    format!(
        "{resolved}-{:04}{:02}{:02}-{:02}{:02}{:02}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// The export directories whose files are written with the mode the image
/// file gets: the config tree's two roots, the quadlet units', and the
/// files left out under a base link, which keep their mode for the `COPY`
/// a user writes for them. Unmanaged payloads are the fifth
/// ([`is_unmanaged_payload`]).
const MODE_CARRYING_ROOTS: [&str; 4] = ["config", "drop-ins", QUADLET_STAGING_DIR, BASE_LINKS_DIR];

/// Whether `rel`, a path relative to the export root, is a file or
/// directory a writer staged with the image path's mode: an unmanaged
/// payload, or a path below one of [`MODE_CARRYING_ROOTS`], compared by
/// component.
fn is_staged_member(rel: &Path) -> bool {
    if is_unmanaged_payload(rel) {
        return true;
    }
    let mut components = rel.components();
    let in_root = matches!(
        components.next(),
        Some(Component::Normal(first)) if MODE_CARRYING_ROOTS.iter().any(|r| first == *r)
    );
    in_root && components.next().is_some() && components.all(|c| matches!(c, Component::Normal(_)))
}

/// The bytes of the regular file at `path`, whose metadata is `meta`. A
/// staged copy can carry a mode with no owner read bit (a refused path
/// keeps its exact mode, never a `u+r` no `chmod` would take back), which
/// a packer not running as root cannot open: such a file is read under a
/// temporary `u+r` and its mode put back before the member is written.
fn read_member(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<Vec<u8>> {
    const OWNER_READ: u32 = 0o400;
    match std::fs::read(path) {
        Err(e)
            if e.kind() == std::io::ErrorKind::PermissionDenied
                && meta.permissions().mode() & OWNER_READ == 0 =>
        {
            let mode = meta.permissions().mode();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | OWNER_READ))?;
            let data = std::fs::read(path);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
            data
        }
        read => read,
    }
}

/// Create a gzipped tarball from source_dir with entries under prefix/.
///
/// Entries are sorted for deterministic output. Path safety is enforced:
/// entries with traversal components, absolute paths, or NUL bytes are
/// rejected.
pub fn create_tarball(
    source_dir: &Path,
    tarball_path: &Path,
    prefix: &str,
) -> Result<(), RenderError> {
    let f = std::fs::File::create(tarball_path)?;
    let gz = GzEncoder::new(f, Compression::default());
    let mut tar = tar::Builder::new(gz);

    // Collect and sort paths for deterministic output. A path the walk
    // cannot read stops the export, so nothing below it is left out
    // silently (spec § 7.4).
    let unreadable = |path: &Path| RenderError::Unreadable {
        path: path.to_path_buf(),
    };
    let mut paths = Vec::new();
    for entry in walkdir::WalkDir::new(source_dir) {
        let entry = entry.map_err(|e| unreadable(e.path().unwrap_or(source_dir)))?;
        paths.push(entry.into_path());
    }
    paths.sort();

    for path in &paths {
        // Use symlink_metadata to detect symlinks without following them.
        let meta = std::fs::symlink_metadata(path).map_err(|_| unreadable(path))?;

        let rel = match path.strip_prefix(source_dir) {
            Ok(r) => r.to_string_lossy().to_string(),
            Err(_) => continue,
        };

        let arcname = if rel == "." || rel.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}/{rel}")
        };

        // Validate the archive entry path
        if validate_tarball_entry(&arcname).is_err() {
            continue;
        }

        // A staged file or directory keeps the mode its writer gave it:
        // the ownership plan's staged mode, which the config tree, the
        // bundler and refine's re-extraction all set, a directory's
        // setgid and sticky bits included. Everything else the render
        // wrote ships 0644, or 0755 for a directory, so a restrictive
        // umask never reaches the image.
        let staged = is_staged_member(Path::new(&rel));
        let mode = if meta.is_dir() && staged {
            meta.permissions().mode() & DIRECTORY_MODE_BITS
        } else if meta.is_dir() {
            UNRECORDED_DIRECTORY_MODE
        } else if meta.is_file() && staged {
            meta.permissions().mode() & PAYLOAD_MODE_BITS
        } else {
            0o644
        };
        let mut header = Header::new_gnu();
        header.set_mode(mode);
        // Every member is owned by uid 0, never a host id: a root operator
        // running plain `tar x` would chown files to ids that mean other
        // accounts on the workstation.
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );

        if meta.is_dir() {
            let dir_name = if arcname.ends_with('/') {
                arcname.clone()
            } else {
                format!("{arcname}/")
            };
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_cksum();
            tar.append_data(&mut header, &dir_name, &[][..])?;
        } else if meta.file_type().is_symlink() {
            let target = std::fs::read_link(path)?;
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            tar.append_link(&mut header, &arcname, &target)?;
        } else {
            header.set_entry_type(tar::EntryType::Regular);
            let data = read_member(path, &meta)?;
            header.set_size(data.len() as u64);
            header.set_cksum();
            tar.append_data(&mut header, &arcname, &data[..])?;
        }
    }

    let gz = tar.into_inner()?;
    gz.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{ArchiveError, ArchiveLimits, read_archive};
    use tempfile::TempDir;

    /// Each member's path below the top directory, through the reader.
    fn list_tarball_entries(tarball_path: &Path) -> Vec<String> {
        let mut entries = Vec::new();
        read_archive(tarball_path, &ArchiveLimits::SCAN, |m| {
            entries.push(m.rel().as_path().display().to_string());
            Ok::<(), ArchiveError>(())
        })
        .expect("the tarball passes the reader");
        entries
    }

    #[test]
    fn test_sanitize_hostname() {
        assert_eq!(sanitize_hostname("myhost"), "myhost");
        assert_eq!(sanitize_hostname("my-host.local"), "my-host.local");
        assert_eq!(sanitize_hostname("host name!@#"), "hostname");
        assert_eq!(sanitize_hostname(""), "unknown");
        assert_eq!(sanitize_hostname("!!!"), "unknown");
    }

    #[test]
    fn test_create_tarball_basic() {
        let dir = TempDir::new().unwrap();
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("subdir")).unwrap();
        std::fs::write(source.join("file.txt"), "hello").unwrap();
        std::fs::write(source.join("subdir/nested.txt"), "world").unwrap();
        std::fs::write(source.join("inspection-snapshot.json"), "{}").unwrap();

        let tarball_path = dir.path().join("test.tar.gz");
        create_tarball(&source, &tarball_path, "prefix").unwrap();

        assert!(tarball_path.exists());
        let entries = list_tarball_entries(&tarball_path);
        assert!(!entries.is_empty());
        // Check that entries have the prefix
        assert!(entries.iter().any(|e| e.contains("file.txt")));
        assert!(entries.iter().any(|e| e.contains("nested.txt")));
    }

    #[test]
    fn test_tarball_entries_sorted() {
        let dir = TempDir::new().unwrap();
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        // Create files in reverse alphabetical order
        std::fs::write(source.join("z.txt"), "z").unwrap();
        std::fs::write(source.join("a.txt"), "a").unwrap();
        std::fs::write(source.join("m.txt"), "m").unwrap();
        std::fs::write(source.join("inspection-snapshot.json"), "{}").unwrap();

        let tarball_path = dir.path().join("sorted.tar.gz");
        create_tarball(&source, &tarball_path, "test").unwrap();

        let entries = list_tarball_entries(&tarball_path);
        // Filter to just files (not directories)
        let file_entries: Vec<_> = entries
            .iter()
            .filter(|e| !e.ends_with('/'))
            .cloned()
            .collect();
        // Should be sorted
        let mut sorted = file_entries.clone();
        sorted.sort();
        assert_eq!(file_entries, sorted);
    }

    #[test]
    fn test_tarball_with_all_artifacts() {
        let dir = TempDir::new().unwrap();
        let source = dir.path().join("output");
        std::fs::create_dir_all(source.join("config/etc")).unwrap();
        std::fs::create_dir_all(source.join("schema")).unwrap();

        // Write the 8 always-written artifacts
        std::fs::write(source.join("inspection-snapshot.json"), "{}").unwrap();
        std::fs::write(source.join("Containerfile"), "FROM ...").unwrap();
        std::fs::write(source.join("README.md"), "# Output").unwrap();
        std::fs::write(source.join("audit-report.html"), "<html>").unwrap();
        std::fs::write(source.join("audit-report.md"), "# Audit").unwrap();
        std::fs::write(source.join("secrets-review.md"), "# Secrets").unwrap();
        std::fs::write(source.join("kickstart-suggestion.ks"), "# KS").unwrap();
        std::fs::write(source.join("schema/snapshot.schema.json"), "{}").unwrap();

        let tarball_path = dir.path().join("output.tar.gz");
        create_tarball(&source, &tarball_path, "inspectah-testhost-20260510-120000").unwrap();

        let expected = [
            "inspection-snapshot.json",
            "Containerfile",
            "README.md",
            "audit-report.html",
            "audit-report.md",
            "secrets-review.md",
            "kickstart-suggestion.ks",
            "schema/snapshot.schema.json",
        ];
        let entries = list_tarball_entries(&tarball_path);
        for artifact in &expected {
            assert!(
                entries.iter().any(|e| e.ends_with(artifact)),
                "missing always-written artifact: {artifact}. entries: {entries:?}"
            );
        }
    }

    /// A staged member (an unmanaged payload, a `config/`, `drop-ins/` or
    /// `quadlet/` file) keeps its copy's permission bits, special bits dropped, and
    /// `inspectah build`'s extraction gives the build-context file that
    /// mode; every other file packs 0644, a sibling whose name only
    /// starts with `unmanaged` included.
    #[test]
    fn staged_members_keep_their_permission_bits() {
        use crate::build::extract::TarballExtractor;
        use std::os::unix::fs::PermissionsExt;
        let cases: &[(&str, u32, u32)] = &[
            ("unmanaged/opt/app/.env", 0o600, 0o600),
            ("unmanaged/opt/app/bin/run.sh", 0o755, 0o755),
            ("unmanaged/opt/app/bin/tool", 0o4755, 0o755),
            ("unmanaged/opt/app/shared", 0o2770, 0o770),
            ("config/etc/app.conf", 0o600, 0o600),
            ("config/etc/app/setgid.conf", 0o2640, 0o640),
            (
                "drop-ins/etc/systemd/system/a.service.d/x.conf",
                0o640,
                0o640,
            ),
            ("quadlet/app.container", 0o600, 0o600),
            ("unmanaged-notes.txt", 0o600, 0o644),
            ("configuration.txt", 0o600, 0o644),
        ];
        let dir = TempDir::new().unwrap();
        let source = dir.path().join("output");
        for (rel, mode, _) in cases {
            let path = source.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, rel).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(*mode)).unwrap();
        }
        let tarball_path = dir.path().join("output.tar.gz");
        create_tarball(&source, &tarball_path, "host").unwrap();

        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
            std::fs::File::open(&tarball_path).unwrap(),
        ));
        let members: std::collections::BTreeMap<String, u32> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                let name = e.path().unwrap().display().to_string();
                (name, e.header().mode().unwrap())
            })
            .collect();
        let context = dir.path().join("context");
        TarballExtractor::new(context.clone())
            .extract(&tarball_path)
            .unwrap();
        for (rel, _, expected) in cases {
            assert_eq!(members[&format!("host/{rel}")], *expected, "{rel} member");
            let on_disk = std::fs::metadata(context.join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(on_disk, *expected, "{rel} in the build context");
        }
    }

    /// Carried files reach the build context with the ownership plan's
    /// mode (spec § 5.2): `write_config_tree` stages each one with it,
    /// `create_tarball` packs it as uid 0, and `inspectah build`'s
    /// extraction keeps it.
    mod staged_modes {
        use super::*;
        use crate::build::extract::TarballExtractor;
        use crate::redaction::{RedactOptions, redact};
        use crate::render::configtree::write_config_tree;
        use inspectah_core::snapshot::InspectionSnapshot;
        use inspectah_core::types::account_name::AccountName;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection, ConfigShadow};
        use inspectah_core::types::containers::QuadletUnit;
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::finding::Disposition;
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        use inspectah_core::types::ownership::{
            AccountRef, AccountSource, ClampReason, GroupLookup, HostGroup, Mode, ModeClamp,
            Ownership, OwnershipSection, PathRecord,
        };
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};
        use std::collections::BTreeMap;

        fn account(name: &str, id: u32) -> AccountRef {
            AccountRef::Named {
                name: AccountName::parse(name).expect("valid account name"),
                id,
            }
        }

        fn root() -> AccountRef {
            account("root", 0)
        }

        fn mode(bits: u16) -> Mode {
            Mode::new(bits).expect("valid mode")
        }

        /// A hand-built host snapshot: each builder call adds the record
        /// and the scan's ownership entry for it.
        struct Host {
            snap: InspectionSnapshot,
        }

        impl Host {
            fn new() -> Self {
                Self {
                    snap: InspectionSnapshot {
                        config: Some(ConfigSection::default()),
                        rpm: Some(RpmSection::default()),
                        units: Some(UnitSection::default()),
                        unmanaged_files: Some(UnmanagedFileSection::default()),
                        ownership: Some(OwnershipSection::default()),
                        ..Default::default()
                    },
                }
            }

            fn section(&mut self) -> &mut OwnershipSection {
                self.snap.ownership.as_mut().expect("ownership section")
            }

            /// The host's ownership of `path`, `group` a local system
            /// group so it carries.
            fn owned(
                mut self,
                path: &str,
                group: &AccountRef,
                bits: u16,
                clamp: Option<u16>,
            ) -> Self {
                if let AccountRef::Named { name, id } = group
                    && *id != 0
                {
                    self.section().groups.insert(
                        name.clone(),
                        GroupLookup::Found(HostGroup {
                            gid: *id,
                            source: AccountSource::LocalFiles,
                            declared_by: None,
                        }),
                    );
                }
                let host = Ownership::Recorded {
                    owner: root(),
                    group: group.clone(),
                    mode: mode(bits),
                };
                let clamp = clamp.map(|c| ModeClamp {
                    mode: mode(c),
                    reason: ClampReason::WorldWritableUnderEtc,
                });
                self.section().paths.insert(
                    Destination::new(path).expect("valid destination"),
                    PathRecord::File { host, clamp },
                );
                self
            }

            fn entry(
                mut self,
                path: &str,
                content: &str,
                shadowed_by: Option<ConfigShadow>,
            ) -> Self {
                let disposition = if shadowed_by.is_some() {
                    Disposition::excluded()
                } else {
                    Disposition::included()
                };
                self.snap
                    .config
                    .as_mut()
                    .expect("config")
                    .files
                    .push(ConfigFileEntry {
                        path: path.into(),
                        content: content.into(),
                        disposition,
                        shadowed_by,
                        ..Default::default()
                    });
                self
            }

            fn config(self, path: &str, group: &AccountRef, bits: u16) -> Self {
                self.entry(path, "x = 1\n", None)
                    .owned(path, group, bits, None)
            }

            fn repo(mut self, path: &str, bits: u16) -> Self {
                self.snap
                    .rpm
                    .as_mut()
                    .expect("rpm")
                    .repo_files
                    .push(RepoFile {
                        path: path.into(),
                        content: "[custom]\nbaseurl=https://repo.example.com/\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                self.owned(path, &root(), bits, None)
            }

            fn drop_in(mut self, path: &str, bits: u16) -> Self {
                self.snap
                    .units
                    .as_mut()
                    .expect("units")
                    .drop_ins
                    .push(SystemdDropIn {
                        unit: "httpd.service".into(),
                        path: path.into(),
                        content: "[Service]\nLimitNOFILE=65536\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                self.owned(path, &root(), bits, None)
            }

            fn unmanaged(mut self, path: &str, bits: u16) -> Self {
                self.snap
                    .unmanaged_files
                    .as_mut()
                    .expect("unmanaged")
                    .items
                    .push(UnmanagedFile {
                        path: path.into(),
                        file_type: FileType::DataFile,
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                self.owned(path, &root(), bits, None)
            }

            /// A quadlet unit read from `path` and staged under
            /// `quadlet/` by its file name.
            fn quadlet(mut self, path: &str, bits: u16) -> Self {
                let name = path.rsplit('/').next().expect("a file name");
                self.snap
                    .containers
                    .get_or_insert_with(Default::default)
                    .quadlet_units
                    .push(QuadletUnit {
                        path: path.into(),
                        name: name.into(),
                        content: "[Container]\nImage=registry.example.com/app:1\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                self.owned(path, &root(), bits, None)
            }
        }

        /// Stage `snap` as the scan export does, with each unmanaged
        /// payload at the mode the bundler gives its copy, pack it, and
        /// extract it as `inspectah build` does. Every regular file's
        /// (member mode, member uid, build-context mode), by path below
        /// the export root.
        fn export(
            snap: &InspectionSnapshot,
            payloads: &[(&str, u32)],
        ) -> BTreeMap<String, (u32, u64, u32)> {
            let dir = TempDir::new().unwrap();
            let out = dir.path().join("out");
            write_config_tree(
                snap,
                &out,
                &inspectah_core::types::verified_upload::VerifiedUploads::new(),
            )
            .expect("the config tree stages");
            for (path, bits) in payloads {
                let copy = out.join("unmanaged").join(path.trim_start_matches('/'));
                std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
                std::fs::write(&copy, "payload").unwrap();
                std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(*bits)).unwrap();
            }
            let tarball = dir.path().join("export.tar.gz");
            create_tarball(&out, &tarball, "host").unwrap();
            let context = dir.path().join("context");
            TarballExtractor::new(context.clone())
                .extract(&tarball)
                .unwrap();
            let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
                std::fs::File::open(&tarball).unwrap(),
            ));
            archive
                .entries()
                .unwrap()
                .map(|e| e.unwrap())
                .filter(|e| e.header().entry_type() == tar::EntryType::Regular)
                .map(|e| {
                    let name = e.path().unwrap().display().to_string();
                    let rel = name
                        .strip_prefix("host/")
                        .expect("under the prefix")
                        .to_string();
                    let on_disk = std::fs::metadata(context.join(&rel))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o7777;
                    let member = (
                        e.header().mode().unwrap(),
                        e.header().uid().unwrap(),
                        on_disk,
                    );
                    (rel, member)
                })
                .collect()
        }

        /// T1, T3, T8, T9, T22, T23, T27 and T30, staged halves: the
        /// member and the build-context copy hold the plan's mode, owned
        /// by uid 0. A planned file with no owner read bit gets `u+r`
        /// (T30), a refused one keeps its exact `0040` or `0000`; a
        /// generated file keeps `0644`; an unrecorded host file fails
        /// closed at `0600`.
        #[test]
        fn carried_files_stage_with_the_planned_mode() {
            let named = account("named", 25);
            let app = account("app", 990);
            let mut host = Host::new()
                // T1
                .config("/etc/named.conf", &named, 0o640)
                // T3: a modified RPM config file
                .config("/etc/ssh/sshd_config", &root(), 0o600)
                // T8: clamped under /etc, carried elsewhere
                .entry("/etc/foo.conf", "x = 1\n", None)
                .owned("/etc/foo.conf", &root(), 0o666, Some(0o664))
                .unmanaged("/opt/foo", 0o666)
                // T9: redacted below
                .entry("/etc/app.conf", "password = Sup3rS3cretValue!\n", None)
                .owned("/etc/app.conf", &app, 0o640, None)
                // T22: an RPM-owned custom repository file, no config twin
                .repo("/etc/yum.repos.d/custom.repo", 0o640)
                // T23: a drop-in its config entry shadows, and a config
                // entry a repository shadows
                .entry(
                    "/etc/systemd/system/httpd.service.d/limits.conf",
                    "[Service]\n",
                    Some(ConfigShadow::Units),
                )
                .drop_in("/etc/systemd/system/httpd.service.d/limits.conf", 0o640)
                .entry(
                    "/etc/yum.repos.d/shadowed.repo",
                    "[shadowed]\n",
                    Some(ConfigShadow::Repositories),
                )
                .repo("/etc/yum.repos.d/shadowed.repo", 0o640)
                // T27
                .config("/etc/sssd/sssd.conf", &root(), 0o400)
                .config("/etc/sssd/conf.d/a.conf", &root(), 0o600)
                // T30
                .config("/etc/app/group-only.conf", &app, 0o040)
                // Refused paths no `chmod` can name: their exact mode
                .config("/etc/app/key's.conf", &root(), 0o040)
                .config("/etc/app/zero's.conf", &root(), 0o000)
                // An unrecorded host file
                .entry("/etc/unrecorded.conf", "x = 1\n", None)
                // A quadlet unit, staged apart from the config tree
                .quadlet("/etc/containers/systemd/app.container", 0o600);
            if let Some(config) = host.snap.config.as_mut()
                && let Some(sshd) = config
                    .files
                    .iter_mut()
                    .find(|f| f.path == "/etc/ssh/sshd_config")
            {
                sshd.kind = inspectah_core::types::config::ConfigFileKind::RpmOwnedModified;
                sshd.package = Some("openssh-server".into());
            }
            redact(&mut host.snap, &RedactOptions::default());
            let app_conf = host
                .snap
                .config
                .as_ref()
                .and_then(|c| c.files.iter().find(|f| f.path == "/etc/app.conf"))
                .expect("app.conf");
            assert!(
                !app_conf.content.contains("Sup3rS3cretValue!"),
                "T9 needs a redacted file: {}",
                app_conf.content
            );

            let members = export(&host.snap, &[("/opt/foo", 0o666)]);
            let cases: &[(&str, u32)] = &[
                ("config/etc/named.conf", 0o640),
                ("config/etc/ssh/sshd_config", 0o600),
                ("config/etc/foo.conf", 0o664),
                ("unmanaged/opt/foo", 0o666),
                ("config/etc/app.conf", 0o640),
                ("config/etc/yum.repos.d/custom.repo", 0o640),
                (
                    "drop-ins/etc/systemd/system/httpd.service.d/limits.conf",
                    0o640,
                ),
                ("config/etc/yum.repos.d/shadowed.repo", 0o640),
                ("config/etc/sssd/sssd.conf", 0o400),
                ("config/etc/sssd/conf.d/a.conf", 0o600),
                ("config/etc/app/group-only.conf", 0o440),
                ("config/etc/unrecorded.conf", 0o600),
                ("config/etc/app/key's.conf", 0o040),
                ("config/etc/app/zero's.conf", 0o000),
                ("quadlet/app.container", 0o600),
            ];
            for (rel, expected) in cases {
                let (member, uid, on_disk) = members
                    .get(*rel)
                    .unwrap_or_else(|| panic!("{rel} is not staged: {members:#?}"));
                assert_eq!(
                    (*member, *on_disk),
                    (*expected, *expected),
                    "{rel}: member, build context"
                );
                assert_eq!(*uid, 0, "{rel} member owner");
            }
        }

        /// A generated file (a cron unit) has no plan entry and keeps
        /// `0644`, and the tarball's directories stay `0755`.
        #[test]
        fn generated_files_and_directories_keep_their_defaults() {
            use inspectah_core::types::scheduled::{GeneratedTimerUnit, ScheduledTaskSection};
            let mut host = Host::new().config("/etc/named.conf", &account("named", 25), 0o640);
            host.snap.scheduled_tasks = Some(ScheduledTaskSection {
                generated_timer_units: vec![GeneratedTimerUnit {
                    name: "backup".into(),
                    timer_content: "[Timer]\nOnCalendar=daily\n".into(),
                    service_content: "[Service]\nExecStart=/usr/bin/true\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let members = export(&host.snap, &[]);
            for rel in [
                "config/etc/systemd/system/backup.timer",
                "config/etc/systemd/system/backup.service",
            ] {
                let (member, _, on_disk) = members[rel];
                assert_eq!((member, on_disk), (0o644, 0o644), "{rel}");
            }

            let dir = TempDir::new().unwrap();
            let out = dir.path().join("out");
            write_config_tree(
                &host.snap,
                &out,
                &inspectah_core::types::verified_upload::VerifiedUploads::new(),
            )
            .unwrap();
            let tarball = dir.path().join("export.tar.gz");
            create_tarball(&out, &tarball, "host").unwrap();
            let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
                std::fs::File::open(&tarball).unwrap(),
            ));
            for entry in archive.entries().unwrap().map(|e| e.unwrap()) {
                if entry.header().entry_type() == tar::EntryType::Directory {
                    assert_eq!(
                        entry.header().mode().unwrap(),
                        0o755,
                        "{}",
                        entry.path().unwrap().display()
                    );
                }
            }
        }
    }

    #[test]
    fn test_output_stamp_is_utc_with_z_suffix() {
        // 2026-11-23T07:05:02 UTC, given at +05:30 to show the conversion.
        let at = time::OffsetDateTime::from_unix_timestamp(1_795_417_502)
            .expect("a valid timestamp")
            .to_offset(time::UtcOffset::from_hms(5, 30, 0).expect("a valid offset"));
        assert_eq!(output_stamp_at("myhost", at), "myhost-20261123-070502Z");
    }

    #[test]
    fn test_get_output_stamp_format() {
        let stamp = get_output_stamp("myhost");
        let time_part = stamp
            .strip_prefix("myhost-")
            .expect("the stamp starts with the hostname");
        let bytes = time_part.as_bytes();
        assert_eq!(bytes.len(), "YYYYMMDD-HHMMSSZ".len(), "{stamp}");
        assert_eq!(bytes[8], b'-', "{stamp}");
        assert_eq!(bytes[15], b'Z', "{stamp}");
        assert!(
            bytes[..8]
                .iter()
                .chain(&bytes[9..15])
                .all(u8::is_ascii_digit),
            "{stamp}"
        );
    }
}
