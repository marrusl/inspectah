//! Archive extraction with full safety contract.
//!
//! Every forbidden condition from the spec produces a hard error:
//! - Path traversal (`../`)
//! - Absolute paths
//! - Duplicate path entries
//! - File-type replacement (e.g., file replacing symlink at same path)
//! - Special file types (device nodes, FIFOs, sockets) -- REJECTED, not skipped
//! - Hard links (all hardlinks are rejected; inspectah tarballs do not use them)
//! - Symlinks escaping extraction root
//!
//! Post-extraction defense-in-depth: canonicalize() on destinations
//! verifies entries remain under the extraction root.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::archive::{
    ArchiveViolation, DeferredDirectoryModes, EntryKind, confined_rel, create_confined_dir,
};
use crate::render::unmanaged::PAYLOAD_MODE_BITS;

/// Validated, safe tarball extractor.
///
/// Rejects ALL spec-forbidden conditions with hard errors.
/// Uses a two-pass approach: validate each entry before extracting it,
/// then canonicalize post-extraction as defense-in-depth.
pub struct TarballExtractor {
    extract_dir: PathBuf,
}

impl TarballExtractor {
    /// Create extractor targeting a specific directory.
    pub fn new(extract_dir: PathBuf) -> Self {
        Self { extract_dir }
    }

    /// Extract tarball with full safety validation.
    /// Returns the extraction directory path on success.
    pub fn extract(&self, tarball: &Path) -> Result<&Path> {
        std::fs::create_dir_all(&self.extract_dir)?;

        let f = std::fs::File::open(tarball)
            .with_context(|| format!("cannot open tarball: {}", tarball.display()))?;
        let gz = flate2::read::GzDecoder::new(f);
        let mut archive = tar::Archive::new(gz);

        let mut seen_paths: HashMap<String, EntryKind> = HashMap::new();
        let mut directory_modes = DeferredDirectoryModes::new();

        for entry_result in archive.entries()? {
            let mut entry = entry_result?;
            let raw_path = entry.path()?.to_path_buf();
            let path_str = raw_path.to_string_lossy().to_string();

            // Strip first component (tarball prefix directory).
            let stripped: PathBuf = raw_path.components().skip(1).collect();
            if stripped.as_os_str().is_empty() {
                continue;
            }
            let stripped_str = stripped.to_string_lossy().to_string();

            // SAFETY: path traversal
            if stripped_str.contains("..") {
                bail!("{}", ArchiveViolation::PathTraversal(path_str));
            }

            // SAFETY: absolute paths
            if stripped_str.starts_with('/') {
                bail!("{}", ArchiveViolation::AbsolutePath(path_str));
            }

            let entry_type = entry.header().entry_type();

            // SAFETY: hardlinks are not supported
            if entry_type == tar::EntryType::Link {
                bail!("{}", ArchiveViolation::Hardlink(path_str));
            }

            // SAFETY: special file types -- REJECT, don't skip
            let kind = match entry_type {
                tar::EntryType::Regular | tar::EntryType::GNUSparse => EntryKind::Regular,
                tar::EntryType::Directory => EntryKind::Directory,
                tar::EntryType::Symlink => EntryKind::Symlink,
                tar::EntryType::Char => {
                    bail!(
                        "{}",
                        ArchiveViolation::SpecialFileType {
                            path: path_str,
                            kind: "char device"
                        }
                    );
                }
                tar::EntryType::Block => {
                    bail!(
                        "{}",
                        ArchiveViolation::SpecialFileType {
                            path: path_str,
                            kind: "block device"
                        }
                    );
                }
                tar::EntryType::Fifo => {
                    bail!(
                        "{}",
                        ArchiveViolation::SpecialFileType {
                            path: path_str,
                            kind: "FIFO"
                        }
                    );
                }
                _ => {
                    bail!(
                        "{}",
                        ArchiveViolation::SpecialFileType {
                            path: path_str,
                            kind: "unknown"
                        }
                    );
                }
            };

            // SAFETY: duplicate path entries (file-type replacement detection)
            if let Some(prev_kind) = seen_paths.get(&stripped_str) {
                if *prev_kind != kind {
                    bail!(
                        "{}",
                        ArchiveViolation::TypeReplacement {
                            path: stripped_str,
                            was: prev_kind.label(),
                            now: kind.label(),
                        }
                    );
                }
                // Same type duplicate -- still reject (except directories)
                if kind != EntryKind::Directory {
                    bail!("{}", ArchiveViolation::DuplicatePath(stripped_str));
                }
                // Duplicate directory entries are OK (tar commonly emits these)
            }
            seen_paths.insert(stripped_str.clone(), kind);

            // SAFETY: symlink escape
            if entry_type == tar::EntryType::Symlink
                && let Some(link) = entry.link_name()?.map(|p| p.to_path_buf())
            {
                let link_str = link.to_string_lossy();
                if link_str.contains("..") || link_str.starts_with('/') {
                    bail!("symlink escape: {stripped_str} -> {link_str}");
                }
            }

            // Extract the entry to disk. No ancestor may be a symlink on
            // disk: one aliasing a directory would let a member's mode
            // land on a path outside it.
            let dest_rel = confined_rel(&stripped_str).map_err(|v| anyhow::anyhow!("{v}"))?;
            let cannot = || format!("cannot extract {path_str}");
            create_confined_dir(&self.extract_dir, dest_rel.parent()).with_context(cannot)?;
            let dest = self.extract_dir.join(dest_rel.as_path());
            match entry_type {
                tar::EntryType::Directory => {
                    directory_modes
                        .create(&self.extract_dir, dest_rel, entry.header().mode()?)
                        .with_context(cannot)?;
                }
                tar::EntryType::Regular | tar::EntryType::GNUSparse => {
                    // `create_new` refuses an existing leaf, including a
                    // symlink, rather than following it.
                    let mut outfile = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&dest)
                        .with_context(cannot)?;
                    std::io::copy(&mut entry, &mut outfile)?;
                    // `COPY` gives the image file this copy's mode, so
                    // every member keeps its permission bits: the tarball
                    // carries an unmanaged payload's host mode and each
                    // carried file's planned mode.
                    let mode = entry.header().mode()? & PAYLOAD_MODE_BITS;
                    outfile.set_permissions(std::fs::Permissions::from_mode(mode))?;

                    // Post-extraction defense-in-depth: canonicalize destination
                    // and verify it remains under the extraction root.
                    let canonical_dest = dest.canonicalize().with_context(|| {
                        format!("cannot canonicalize extracted path: {}", dest.display())
                    })?;
                    let canonical_root = self
                        .extract_dir
                        .canonicalize()
                        .unwrap_or_else(|_| self.extract_dir.clone());
                    if !canonical_dest.starts_with(&canonical_root) {
                        // Remove the escaped file immediately.
                        let _ = std::fs::remove_file(&canonical_dest);
                        bail!(
                            "extracted file escaped root: {} -> {}",
                            stripped_str,
                            canonical_dest.display()
                        );
                    }
                }
                tar::EntryType::Symlink => {
                    if let Some(link) = entry.link_name()?.map(|p| p.to_path_buf()) {
                        #[cfg(unix)]
                        std::os::unix::fs::symlink(&link, &dest).with_context(cannot)?;
                    }
                }
                _ => {}
            }
        }

        // `COPY` gives each image directory its build-context copy's
        // mode, so every directory member gets its header's, setgid
        // included.
        directory_modes.apply(&self.extract_dir)?;

        Ok(&self.extract_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::set_confined_dir_mode;
    use std::io::Write;

    /// Build a minimal valid .tar.gz in memory with a single file.
    fn build_valid_tarball(dir_prefix: &str, filename: &str, content: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());

        // Add the prefix directory entry.
        let mut dir_header = tar::Header::new_gnu();
        dir_header.set_entry_type(tar::EntryType::Directory);
        dir_header.set_path(format!("{dir_prefix}/")).unwrap();
        dir_header.set_size(0);
        dir_header.set_mode(0o755);
        dir_header.set_cksum();
        builder.append(&dir_header, std::io::empty()).unwrap();

        // Add the file.
        let full_path = format!("{dir_prefix}/{filename}");
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_path(&full_path).unwrap();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, content).unwrap();

        let tar_bytes = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn test_extract_valid_tarball() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("test.tar.gz");
        let gz_bytes = build_valid_tarball("myarchive", "hello.txt", b"hello world");
        std::fs::write(&tarball_path, &gz_bytes).unwrap();

        let extract_dir = tmp.path().join("output");
        let extractor = TarballExtractor::new(extract_dir.clone());
        let result = extractor.extract(&tarball_path);
        assert!(result.is_ok(), "extraction failed: {result:?}");
        assert!(extract_dir.join("hello.txt").exists());
        assert_eq!(
            std::fs::read_to_string(extract_dir.join("hello.txt")).unwrap(),
            "hello world"
        );
    }

    #[test]
    fn test_reject_path_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("evil.tar.gz");

        // Build a tarball with a path traversal entry.
        // We must write the path directly into the header bytes because
        // the tar crate's set_path() rejects `..` components.
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(5);
        header.set_mode(0o644);
        // Write path directly into the header's name field.
        let evil_path = b"prefix/sub/../../etc/passwd";
        let name_field = &mut header.as_gnu_mut().unwrap().name;
        name_field[..evil_path.len()].copy_from_slice(evil_path);
        header.set_cksum();

        let mut builder = tar::Builder::new(Vec::new());
        builder.append(&header, b"evil!" as &[u8]).unwrap();
        let tar_bytes = builder.into_inner().unwrap();

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("path traversal"), "unexpected error: {err}");
    }

    #[test]
    fn test_reject_absolute_path() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("abs.tar.gz");

        // Construct a tarball with a path-traversal entry that attempts
        // to reach an absolute filesystem location via `../`.
        // The raw header approach bypasses the tar crate's path validation.
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(4);
        header.set_mode(0o644);
        // After prefix stripping (skip first component), this becomes
        // "../../etc/shadow" which triggers the path traversal guard.
        let evil_path = b"prefix/../../etc/shadow";
        let name_field = &mut header.as_gnu_mut().unwrap().name;
        name_field[..evil_path.len()].copy_from_slice(evil_path);
        header.set_cksum();

        let mut builder = tar::Builder::new(Vec::new());
        builder.append(&header, b"bad!" as &[u8]).unwrap();
        let tar_bytes = builder.into_inner().unwrap();

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(
            result.is_err(),
            "path reaching absolute location must be rejected"
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("path traversal"),
            "expected path traversal error, got: {err}"
        );
    }

    #[test]
    fn test_reject_duplicate_file() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("dup.tar.gz");

        let mut builder = tar::Builder::new(Vec::new());
        for _ in 0..2 {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_path("prefix/same.txt").unwrap();
            header.set_size(3);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, b"dup" as &[u8]).unwrap();
        }
        let tar_bytes = builder.into_inner().unwrap();

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("duplicate entry"),
            "expected duplicate entry error"
        );
    }

    #[test]
    fn test_reject_type_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("replace.tar.gz");

        let mut builder = tar::Builder::new(Vec::new());

        // First entry: regular file
        let mut h1 = tar::Header::new_gnu();
        h1.set_entry_type(tar::EntryType::Regular);
        h1.set_path("prefix/target").unwrap();
        h1.set_size(4);
        h1.set_mode(0o644);
        h1.set_cksum();
        builder.append(&h1, b"file" as &[u8]).unwrap();

        // Second entry: symlink at same path
        let mut h2 = tar::Header::new_gnu();
        h2.set_entry_type(tar::EntryType::Symlink);
        h2.set_path("prefix/target").unwrap();
        h2.set_size(0);
        h2.set_mode(0o777);
        h2.set_link_name("elsewhere").unwrap();
        h2.set_cksum();
        builder.append(&h2, std::io::empty()).unwrap();

        let tar_bytes = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("type replacement"),
            "expected type replacement error, got: {err}"
        );
    }

    #[test]
    fn test_reject_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("escape.tar.gz");

        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_path("prefix/evil-link").unwrap();
        header.set_size(0);
        header.set_mode(0o777);
        header.set_link_name("/etc/shadow").unwrap();
        header.set_cksum();
        builder.append(&header, std::io::empty()).unwrap();
        let tar_bytes = builder.into_inner().unwrap();

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("symlink escape"),
            "expected symlink escape error"
        );
    }

    #[test]
    fn test_extract_rejects_hardlink() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("hardlink.tar.gz");

        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Link);
        header.set_path("prefix/some-hardlink").unwrap();
        header.set_size(0);
        header.set_mode(0o644);
        header.set_link_name("target.txt").unwrap();
        header.set_cksum();
        builder.append(&header, std::io::empty()).unwrap();
        let tar_bytes = builder.into_inner().unwrap();

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("hardlinks are not supported"),
            "expected hardlink rejection error, got: {err}"
        );
    }

    #[test]
    fn test_duplicate_directory_allowed() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball_path = tmp.path().join("dupdir.tar.gz");

        let mut builder = tar::Builder::new(Vec::new());
        // Emit the same directory entry twice (common in real tarballs).
        for _ in 0..2 {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_path("prefix/subdir/").unwrap();
            header.set_size(0);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append(&header, std::io::empty()).unwrap();
        }
        let tar_bytes = builder.into_inner().unwrap();

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(&tarball_path, gz.finish().unwrap()).unwrap();

        let extractor = TarballExtractor::new(tmp.path().join("out"));
        let result = extractor.extract(&tarball_path);
        assert!(result.is_ok(), "duplicate directories should be allowed");
    }

    /// One archive member for [`build_tarball`]: path, type, contents or
    /// link target, mode.
    type Member<'a> = (&'a str, tar::EntryType, &'a str, u32);

    fn build_tarball(path: &Path, members: &[Member<'_>]) {
        let mut builder = tar::Builder::new(Vec::new());
        for &(name, entry_type, data, mode) in members {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(entry_type);
            header.set_path(name).unwrap();
            header.set_mode(mode);
            if entry_type == tar::EntryType::Symlink {
                header.set_link_name(data).unwrap();
                header.set_size(0);
                header.set_cksum();
                builder.append(&header, std::io::empty()).unwrap();
            } else {
                header.set_size(data.len() as u64);
                header.set_cksum();
                builder.append(&header, data.as_bytes()).unwrap();
            }
        }
        let tar_bytes = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar_bytes).unwrap();
        std::fs::write(path, gz.finish().unwrap()).unwrap();
    }

    const VICTIM: &str = "config/example";
    const ORIGINAL: &str = "original contents";
    const VICTIM_MODE: u32 = 0o644;

    /// An extraction root holding a `config/example` the archive must not
    /// reach.
    fn root_with_victim(tmp: &Path) -> PathBuf {
        let out = tmp.join("out");
        std::fs::create_dir_all(out.join("config")).unwrap();
        std::fs::write(out.join(VICTIM), ORIGINAL).unwrap();
        std::fs::set_permissions(
            out.join(VICTIM),
            std::fs::Permissions::from_mode(VICTIM_MODE),
        )
        .unwrap();
        out
    }

    fn assert_victim_untouched(out: &Path) {
        assert_eq!(std::fs::read_to_string(out.join(VICTIM)).unwrap(), ORIGINAL);
        let mode = std::fs::metadata(out.join(VICTIM))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, VICTIM_MODE);
    }

    #[test]
    fn a_symlinked_ancestor_is_not_written_through() {
        // `unmanaged` aliases the root, so the lexical `unmanaged/` test
        // passes for a path that lands on `config/example`.
        let tmp = tempfile::tempdir().unwrap();
        let out = root_with_victim(tmp.path());
        let tarball = tmp.path().join("alias.tar.gz");
        build_tarball(
            &tarball,
            &[
                ("prefix/unmanaged", tar::EntryType::Symlink, ".", 0o777),
                (
                    "prefix/unmanaged/config/example",
                    tar::EntryType::Regular,
                    "PWNED",
                    0o777,
                ),
            ],
        );
        let result = TarballExtractor::new(out.clone())
            .extract(&tarball)
            .map(drop);
        assert!(result.is_err(), "symlinked ancestor was written through");
        assert_victim_untouched(&out);

        // With no victim there yet, nothing new appears outside either.
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        let tarball = tmp.path().join("fresh.tar.gz");
        build_tarball(
            &tarball,
            &[
                ("prefix/unmanaged", tar::EntryType::Symlink, ".", 0o777),
                (
                    "prefix/unmanaged/config/planted",
                    tar::EntryType::Regular,
                    "PWNED",
                    0o777,
                ),
            ],
        );
        assert!(
            TarballExtractor::new(out.clone())
                .extract(&tarball)
                .is_err()
        );
        assert!(
            !out.join("config").exists(),
            "a file was planted via the alias"
        );
    }

    #[test]
    fn a_symlink_already_at_the_leaf_is_not_written_through() {
        // No entry names the link, so the seen set cannot refuse it; only
        // opening the leaf exclusively does.
        let tmp = tempfile::tempdir().unwrap();
        let out = root_with_victim(tmp.path());
        std::fs::create_dir(out.join("unmanaged")).unwrap();
        std::os::unix::fs::symlink("../config/example", out.join("unmanaged/x")).unwrap();
        let tarball = tmp.path().join("leaf.tar.gz");
        build_tarball(
            &tarball,
            &[(
                "prefix/unmanaged/x",
                tar::EntryType::Regular,
                "PWNED",
                0o777,
            )],
        );
        let result = TarballExtractor::new(out.clone())
            .extract(&tarball)
            .map(drop);
        assert!(result.is_err(), "symlinked leaf was written through");
        assert_victim_untouched(&out);
    }

    /// Every regular member keeps its permission bits, special bits
    /// dropped: `COPY` gives the image file the build-context copy's mode,
    /// and the tarball stages each carried file with its planned mode
    /// (T16, the CLI half).
    #[test]
    fn t16_extract_keeps_every_member_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        let tarball = tmp.path().join("modes.tar.gz");
        let cases: &[(&str, u32, u32)] = &[
            ("unmanaged/opt/run", 0o4755, 0o755),
            ("config/etc/ssh/sshd_config", 0o600, 0o600),
            ("config/etc/named.conf", 0o2640, 0o640),
            (
                "drop-ins/etc/systemd/system/a.service.d/x.conf",
                0o640,
                0o640,
            ),
            ("config/etc/sssd/sssd.conf", 0o400, 0o400),
            ("Containerfile", 0o644, 0o644),
        ];
        let names: Vec<String> = cases.iter().map(|c| format!("prefix/{}", c.0)).collect();
        let members: Vec<Member<'_>> = cases
            .iter()
            .zip(&names)
            .map(|(&(_, mode, _), name)| (name.as_str(), tar::EntryType::Regular, "x", mode))
            .collect();
        build_tarball(&tarball, &members);
        TarballExtractor::new(out.clone())
            .extract(&tarball)
            .unwrap();
        for (rel, _, expected) in cases {
            let mode = std::fs::metadata(out.join(rel))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o7777, *expected, "{rel}");
        }
    }

    /// Every directory member ends at its header mode, setgid included,
    /// and a restrictive one still receives the members after it: a
    /// directory's mode is applied once every member is written.
    #[test]
    fn extract_keeps_every_directory_member_mode() {
        let tmp = crate::staging::StagingDir::new().unwrap();
        let out = tmp.path().join("out");
        let tarball = tmp.path().join("dirs.tar.gz");
        build_tarball(
            &tarball,
            &[
                ("prefix/", tar::EntryType::Directory, "", 0o755),
                ("prefix/config/", tar::EntryType::Directory, "", 0o755),
                ("prefix/config/ro/", tar::EntryType::Directory, "", 0o500),
                (
                    "prefix/config/ro/inner/",
                    tar::EntryType::Directory,
                    "",
                    0o700,
                ),
                (
                    "prefix/config/ro/inner/a.conf",
                    tar::EntryType::Regular,
                    "x",
                    0o644,
                ),
                (
                    "prefix/config/ro/b.conf",
                    tar::EntryType::Regular,
                    "y",
                    0o644,
                ),
                ("prefix/config/group/", tar::EntryType::Directory, "", 0o750),
                (
                    "prefix/config/shared/",
                    tar::EntryType::Directory,
                    "",
                    0o2775,
                ),
                (
                    "prefix/config/shared/c.conf",
                    tar::EntryType::Regular,
                    "z",
                    0o644,
                ),
            ],
        );
        TarballExtractor::new(out.clone())
            .extract(&tarball)
            .expect("a restrictive directory still receives its members");
        let mode = |rel: &str| {
            std::fs::symlink_metadata(out.join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777
        };
        for (rel, expected) in [
            ("config", 0o755),
            ("config/ro", 0o500),
            ("config/ro/inner", 0o700),
            ("config/group", 0o750),
            ("config/shared", 0o2775),
        ] {
            assert_eq!(mode(rel), expected, "{rel}");
        }
        for file in [
            "config/ro/inner/a.conf",
            "config/ro/b.conf",
            "config/shared/c.conf",
        ] {
            assert!(out.join(file).is_file(), "{file} is extracted");
        }
        tmp.close().expect("the staging directory is removed");
    }

    /// A directory member named through a link is refused, and its mode
    /// lands on nothing outside the link.
    #[test]
    fn a_directory_mode_never_lands_through_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let out = root_with_victim(tmp.path());
        let tarball = tmp.path().join("alias.tar.gz");
        build_tarball(
            &tarball,
            &[
                ("prefix/alias", tar::EntryType::Symlink, ".", 0o777),
                ("prefix/alias/config/", tar::EntryType::Directory, "", 0o000),
            ],
        );
        let result = TarballExtractor::new(out.clone())
            .extract(&tarball)
            .map(drop);
        assert!(
            result.is_err(),
            "a directory member was made through a link"
        );
        let config = std::fs::symlink_metadata(out.join("config"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(config & 0o7777, 0, "the mode landed through the link");
        assert_victim_untouched(&out);

        // The mode pass checks the chain again, link by link.
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("real", tmp.path().join("link")).unwrap();
        let err = set_confined_dir_mode(tmp.path(), confined_rel("link").unwrap(), 0o700)
            .expect_err("a link is not a directory");
        assert_eq!(err.kind(), std::io::ErrorKind::NotADirectory);
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755, "the link's target keeps its mode");
    }
}
