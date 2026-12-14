//! The confinement primitives every reader and extractor of an inspectah
//! tarball shares.
//!
//! Together they keep each write inside a root without restricting
//! symlink *targets*: no `..` or absolute component ([`confined_rel`]), no
//! second member at one path and no member below a non-directory
//! ([`SeenPaths`]), no symlink or non-directory ancestor on disk
//! ([`create_confined_dir`]), and the caller opens the leaf with
//! `create_new`, which never follows a final symlink. A link written this
//! way is never dereferenced by the extraction, so it stays inert data
//! whatever it points at.
//!
//! The ancestor walk and the leaf open are not atomic. That is safe only
//! while the root is a private directory this process alone writes (a
//! fresh tempdir). A caller-supplied root would need `openat`-style
//! resolution instead.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::ops::Bound;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::render::configtree::DIRECTORY_MODE_BITS;

/// The kinds of archive entry an extractor will write. Everything else a
/// tar header can name is refused by [`EntryKind::classify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Regular,
    Directory,
    Symlink,
}

impl EntryKind {
    /// Classify a tar entry type, refusing hardlinks, special files and
    /// GNU sparse files.
    ///
    /// A sparse entry is refused because the `tar` crate fills its holes
    /// with zeros above any reader it is given, so a [`BudgetReader`] does
    /// not bound the bytes a read of it yields. No inspectah packer writes
    /// one.
    ///
    /// `path` only labels the refusal.
    pub fn classify(entry_type: tar::EntryType, path: &str) -> Result<Self, ArchiveViolation> {
        let special = |kind| {
            Err(ArchiveViolation::SpecialFileType {
                path: path.to_string(),
                kind,
            })
        };
        match entry_type {
            tar::EntryType::Regular => Ok(Self::Regular),
            tar::EntryType::Directory => Ok(Self::Directory),
            tar::EntryType::Symlink => Ok(Self::Symlink),
            tar::EntryType::Link => Err(ArchiveViolation::Hardlink(path.to_string())),
            tar::EntryType::Char => special("char device"),
            tar::EntryType::Block => special("block device"),
            tar::EntryType::Fifo => special("FIFO"),
            tar::EntryType::GNUSparse => special("sparse file"),
            _ => special("unknown"),
        }
    }

    /// What a refusal calls this kind.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
        }
    }
}

/// Archive validation error -- one per forbidden condition.
#[derive(Debug)]
pub enum ArchiveViolation {
    PathTraversal(String),
    AbsolutePath(String),
    DuplicatePath(String),
    TypeReplacement {
        path: String,
        was: &'static str,
        now: &'static str,
    },
    SpecialFileType {
        path: String,
        kind: &'static str,
    },
    Hardlink(String),
    /// An entry path with no components left once its prefix is removed.
    EmptyPath(String),
    /// The archive holds no member at all, so no top-level directory.
    NoTopDirectory,
    /// A member that is not below the archive's one top-level directory:
    /// a second top-level name, or a top-level member that is not a
    /// directory.
    OutsideTopDirectory(String),
    /// A link member outside the link zones ([`super::LINK_ZONES`]).
    LinkOutsideZones(String),
    /// A member below a path the archive holds as a link or a regular
    /// file, in either member order.
    AncestorNotDirectory {
        path: String,
        ancestor: String,
    },
    /// No `inspection-snapshot.json` directly under the top directory.
    SnapshotMissing,
    /// The member at the snapshot's name is a directory.
    SnapshotNotRegular,
}

impl std::fmt::Display for ArchiveViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PathTraversal(p) => write!(f, "path traversal: {p}"),
            Self::AbsolutePath(p) => write!(f, "absolute path: {p}"),
            Self::DuplicatePath(p) => write!(f, "duplicate entry: {p}"),
            Self::TypeReplacement { path, was, now } => {
                write!(f, "type replacement at {path}: {was} -> {now}")
            }
            Self::SpecialFileType { path, kind } => {
                write!(f, "forbidden file type at {path}: {kind}")
            }
            Self::Hardlink(p) => {
                write!(f, "hardlinks are not supported in inspectah tarballs: {p}")
            }
            Self::EmptyPath(p) => write!(f, "empty path: {p}"),
            Self::NoTopDirectory => write!(f, "the archive has no top-level directory"),
            Self::OutsideTopDirectory(p) => {
                write!(f, "{p} is outside the archive's one top-level directory")
            }
            Self::LinkOutsideZones(p) => write!(
                f,
                "{p} is a symbolic link; links are only accepted under {}",
                super::link_zones_text()
            ),
            Self::AncestorNotDirectory { path, ancestor } => {
                write!(f, "{path} is below {ancestor}, which is not a directory")
            }
            Self::SnapshotMissing => write!(
                f,
                "no inspection-snapshot.json directly under the top-level directory"
            ),
            Self::SnapshotNotRegular => write!(f, "inspection-snapshot.json is not a regular file"),
        }
    }
}

/// `path` as a member name in a message: lossy, with control characters
/// escaped, since member paths are archive-controlled.
pub fn member_name(path: &Path) -> String {
    path.to_string_lossy().escape_debug().to_string()
}

/// A relative path whose every component is [`Component::Normal`]: no
/// `..`, no root, no prefix, no leading `.`. Joining one onto a directory
/// cannot name anything outside it lexically; [`create_confined_dir`]
/// covers what is on disk.
///
/// [`Component::Normal`]: std::path::Component::Normal
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfinedRel<'a>(&'a Path);

impl<'a> ConfinedRel<'a> {
    /// The path itself.
    pub fn as_path(self) -> &'a Path {
        self.0
    }

    /// The path without its last component. Empty for a one-component
    /// path, which [`create_confined_dir`] treats as the root itself.
    pub fn parent(self) -> ConfinedRel<'a> {
        ConfinedRel(self.0.parent().unwrap_or(Path::new("")))
    }
}

/// Check that `rel` has at least one component and that every component
/// is an ordinary name.
///
/// This is a component test, not a substring test: `foo..bar` is a valid
/// name and passes. `Path::components` drops interior `.` and repeated
/// separators, so those are accepted and mean what they would on disk.
pub fn confined_rel(rel: &str) -> Result<ConfinedRel<'_>, ArchiveViolation> {
    confined_path(Path::new(rel))
}

/// [`confined_rel`] for a path that need not be UTF-8, such as a tar
/// member's own path. A refusal names the path lossily.
pub fn confined_path(path: &Path) -> Result<ConfinedRel<'_>, ArchiveViolation> {
    let rel = || member_name(path);
    let mut any = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => any = true,
            Component::RootDir | Component::Prefix(_) => {
                return Err(ArchiveViolation::AbsolutePath(rel()));
            }
            Component::ParentDir | Component::CurDir => {
                return Err(ArchiveViolation::PathTraversal(rel()));
            }
        }
    }
    if !any {
        return Err(ArchiveViolation::EmptyPath(rel()));
    }
    Ok(ConfinedRel(path))
}

/// True when `name` is exactly one ordinary path component: no `..`, no
/// root, no nesting, nothing that changes meaning when joined onto a
/// directory.
///
/// A snapshot field that names one file or directory beneath a fixed
/// export directory (a manifest file name, a user name, a unit name) must
/// pass this before it is joined: `Path::join` with an absolute name
/// replaces the base, and `..` leaves it.
pub fn is_single_normal_component(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Create `root/rel` as a directory chain one component at a time and
/// return it.
///
/// An existing component must be a real directory by `symlink_metadata`;
/// a symlink there is refused even when it resolves to a directory, which
/// is the case `create_dir_all` would silently write through. A missing
/// component is made with `create_dir`, so nothing is created before every
/// ancestor of it has passed. `root` itself is trusted.
pub fn create_confined_dir(root: &Path, rel: ConfinedRel<'_>) -> std::io::Result<PathBuf> {
    let mut dir = root.to_path_buf();
    for component in rel.as_path().components() {
        dir.push(component);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    format!(
                        "{} exists and is not a directory",
                        dir.strip_prefix(root).unwrap_or(&dir).display()
                    ),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(&dir)?,
            Err(e) => return Err(e),
        }
    }
    Ok(dir)
}

/// The paths one archive read has seen, so a second member at a path
/// already seen fails instead of replacing or writing through it.
///
/// Paths are compared by component, so `a//b` and `a/b` are one path.
/// Every repeat is refused, a repeated directory member included. A
/// member's ancestors are implied directories, so a member below a path
/// seen as a link or a regular file is refused, and so is a link or
/// regular member at a path an earlier member implied as a directory, in
/// either member order. An implied directory that later arrives as a
/// directory member is not a repeat. Name variants that only the
/// filesystem equates (case on a case-insensitive volume) are not caught
/// here, which is one reason the on-disk checks exist as well.
///
/// Only the members themselves are stored, each path once, so the record
/// grows with the bytes of the member names and never with a name's depth.
/// The ancestor checks are ordered-map lookups instead: `Path` orders by
/// component, so the paths below a path sort directly after it, before
/// any path that is not below it.
#[derive(Debug, Default)]
pub struct SeenPaths(BTreeMap<PathBuf, EntryKind>);

impl SeenPaths {
    /// An empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a member of `kind` at `rel`, refusing a repeat and a member
    /// whose ancestors are not all directories.
    pub fn record(
        &mut self,
        rel: ConfinedRel<'_>,
        kind: EntryKind,
    ) -> Result<(), ArchiveViolation> {
        let key: PathBuf = rel.as_path().components().collect();
        let name = || member_name(&key);
        if let Some(was) = self.0.get(&key) {
            return Err(if *was != kind {
                ArchiveViolation::TypeReplacement {
                    path: name(),
                    was: was.label(),
                    now: kind.label(),
                }
            } else {
                ArchiveViolation::DuplicatePath(name())
            });
        }
        // A link or regular member never has a member recorded below it
        // (this refuses one), so when one is an ancestor of `key` nothing
        // sorts between them: it is the path just before `key`.
        if let Some((before, was)) = self
            .0
            .range::<Path, _>((Bound::Unbounded, Bound::Excluded(key.as_path())))
            .next_back()
            && *was != EntryKind::Directory
            && key.starts_with(before)
        {
            return Err(ArchiveViolation::AncestorNotDirectory {
                path: name(),
                ancestor: member_name(before),
            });
        }
        // A member below `key` sorts directly after it.
        if kind != EntryKind::Directory
            && let Some((after, _)) = self
                .0
                .range::<Path, _>((Bound::Excluded(key.as_path()), Bound::Unbounded))
                .next()
            && after.starts_with(&key)
        {
            return Err(ArchiveViolation::AncestorNotDirectory {
                path: member_name(after),
                ancestor: name(),
            });
        }
        self.0.insert(key, kind);
        Ok(())
    }
}

/// A reader that yields at most a fixed number of bytes, for the
/// decompressed stream between a gzip decoder and `tar::Archive`.
///
/// Bounding the stream bounds every byte the tar parser consumes:
/// headers, padding, extension records, member data, and what follows the
/// end-of-archive marker.
///
/// Running out fails the read instead of ending the stream, so a
/// truncated archive is never taken for a complete one. That error
/// reaches the caller wrapped in `tar`'s own, so ask the [`BudgetProbe`]
/// whether a failure was this one.
#[derive(Debug)]
pub struct BudgetReader<R> {
    inner: R,
    remaining: u64,
    exhausted: Arc<AtomicBool>,
}

/// Reports whether a [`BudgetReader`] ran out. Kept by the caller after
/// the reader has moved into the archive.
#[derive(Debug, Clone)]
pub struct BudgetProbe(Arc<AtomicBool>);

impl BudgetProbe {
    /// True once a read was refused for exceeding the budget.
    pub fn exhausted(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl<R: Read> BudgetReader<R> {
    /// Wrap `inner`, allowing `budget` bytes in total.
    pub fn new(inner: R, budget: u64) -> (Self, BudgetProbe) {
        let exhausted = Arc::new(AtomicBool::new(false));
        let probe = BudgetProbe(Arc::clone(&exhausted));
        (
            Self {
                inner,
                remaining: budget,
                exhausted,
            },
            probe,
        )
    }
}

impl<R: Read> Read for BudgetReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // Ask for one byte past the budget, so a stream that ends exactly
        // at the budget is accepted and one that goes on is refused.
        let want = usize::try_from(self.remaining.saturating_add(1))
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let n = self.inner.read(&mut buf[..want])?;
        let n_u64 = n as u64;
        if n_u64 > self.remaining {
            self.exhausted.store(true, Ordering::Relaxed);
            return Err(std::io::Error::other(
                "archive stream exceeds its decompressed size budget",
            ));
        }
        self.remaining -= n_u64;
        Ok(n)
    }
}

/// The file under an archive's gzip decoder, recording an error from the
/// file's own read in its [`SourceProbe`], so a failure of the filesystem
/// is told apart from a malformed archive once `tar` and `flate2` have
/// wrapped it.
#[derive(Debug)]
pub struct SourceReader<R> {
    inner: R,
    failed: Arc<Mutex<Option<std::io::Error>>>,
}

/// Holds the error a [`SourceReader`]'s file read returned, if any. Kept
/// by the caller after the reader has moved into the decoder.
#[derive(Debug, Clone)]
pub struct SourceProbe(Arc<Mutex<Option<std::io::Error>>>);

impl SourceProbe {
    /// The file read's error, taken: a second call returns `None`.
    pub fn take(&self) -> Option<std::io::Error> {
        self.0.lock().ok().and_then(|mut failed| failed.take())
    }
}

impl<R: Read> SourceReader<R> {
    /// Wrap `inner`.
    pub fn new(inner: R) -> (Self, SourceProbe) {
        let failed = Arc::new(Mutex::new(None));
        let probe = SourceProbe(Arc::clone(&failed));
        (Self { inner, failed }, probe)
    }
}

impl<R: Read> Read for SourceReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf).inspect_err(|e| {
            let copy = std::io::Error::new(e.kind(), e.to_string());
            if let Ok(mut failed) = self.failed.lock() {
                failed.get_or_insert(copy);
            }
        })
    }
}

/// The modes of the directory members one extraction has written, set
/// once every member is written.
///
/// A directory given its member's mode as soon as it is created cannot
/// receive the members below it when that mode lacks the owner write bit,
/// and a scan records `/usr/lib` and `/usr/bin` as `0555`. So each
/// directory member is made by [`create`](Self::create), which leaves it
/// writable, and [`apply`](Self::apply) sets the recorded modes at the
/// end. Every extractor that writes an inspectah tarball's directories
/// uses this, so each one ends with the same tree.
#[derive(Debug, Default)]
pub struct DeferredDirectoryModes(HashMap<PathBuf, u32>);

impl DeferredDirectoryModes {
    /// An empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create the directory member `root/rel` with [`create_confined_dir`]
    /// and record its header mode, of which [`DIRECTORY_MODE_BITS`] are
    /// kept, setgid included. A repeated member's last mode stands.
    pub fn create(
        &mut self,
        root: &Path,
        rel: ConfinedRel<'_>,
        header_mode: u32,
    ) -> std::io::Result<()> {
        create_confined_dir(root, rel)?;
        self.0.insert(
            rel.as_path().components().collect(),
            header_mode & DIRECTORY_MODE_BITS,
        );
        Ok(())
    }

    /// Set every recorded mode below `root`, deepest first: a directory
    /// is narrowed only once nothing below it is still to be changed.
    /// Each goes through [`set_confined_dir_mode`], so a mode never lands
    /// through a link.
    pub fn apply(self, root: &Path) -> std::io::Result<()> {
        let mut directories: Vec<(PathBuf, u32)> = self.0.into_iter().collect();
        directories.sort_by(|(a, _), (b, _)| {
            b.components()
                .count()
                .cmp(&a.components().count())
                .then_with(|| a.cmp(b))
        });
        for (rel, mode) in directories {
            // Every key was collected from a `ConfinedRel`'s components,
            // so it is ordinary components only.
            set_confined_dir_mode(root, ConfinedRel(&rel), mode).map_err(|e| {
                std::io::Error::new(
                    e.kind(),
                    format!("cannot set the mode of {}: {e}", rel.display()),
                )
            })?;
        }
        Ok(())
    }
}

/// Set the mode of the directory `root/rel`, after checking every
/// component of the chain is still a real directory by
/// `symlink_metadata`, as [`create_confined_dir`] checks it, so the mode
/// never lands through a link on a path outside `root`. `root` itself is
/// trusted, and must be a private directory this process alone writes.
pub(crate) fn set_confined_dir_mode(
    root: &Path,
    rel: ConfinedRel<'_>,
    mode: u32,
) -> std::io::Result<()> {
    let mut dir = root.to_path_buf();
    for component in rel.as_path().components() {
        dir.push(component);
        if !std::fs::symlink_metadata(&dir)?.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!(
                    "{} is not a directory",
                    dir.strip_prefix(root).unwrap_or(&dir).display()
                ),
            ));
        }
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_reader_allows_exactly_its_budget() {
        const BUDGET: u64 = 1000;
        for (len, fits) in [(999, true), (1000, true), (1001, false)] {
            let data = vec![0u8; len];
            let (mut reader, probe) = BudgetReader::new(&data[..], BUDGET);
            let mut out = Vec::new();
            let result = reader.read_to_end(&mut out);
            assert_eq!(result.is_ok(), fits, "{len} bytes");
            assert_eq!(probe.exhausted(), !fits, "{len} bytes");
        }
    }

    #[test]
    fn test_archive_violation_display() {
        let v = ArchiveViolation::PathTraversal("../etc/passwd".into());
        assert!(v.to_string().contains("path traversal"));

        let v = ArchiveViolation::SpecialFileType {
            path: "dev/null".into(),
            kind: "char device",
        };
        assert!(v.to_string().contains("char device"));

        let v = ArchiveViolation::DuplicatePath("config/foo.conf".into());
        assert!(v.to_string().contains("duplicate entry"));

        let v = ArchiveViolation::TypeReplacement {
            path: "etc/foo".into(),
            was: "regular",
            now: "symlink",
        };
        assert!(v.to_string().contains("type replacement"));
        assert!(v.to_string().contains("regular -> symlink"));

        let v = ArchiveViolation::Hardlink("link".into());
        assert!(v.to_string().contains("hardlinks are not supported"));

        let v = ArchiveViolation::LinkOutsideZones("subscription/entitlement".into());
        assert_eq!(
            v.to_string(),
            "subscription/entitlement is a symbolic link; links are only accepted under \
             base-links/"
        );
    }

    #[test]
    fn confined_rel_accepts_only_ordinary_components() {
        let cases: &[(&str, bool)] = &[
            ("opt/app/run", true),
            ("opt/app/foo..bar", true),
            ("..foo", true),
            ("opt//app/./run", true),
            ("opt/app/", true),
            ("", false),
            ("/", false),
            ("./opt", false),
            ("..", false),
            ("opt/../etc", false),
            ("../../etc/passwd", false),
            ("/etc/passwd", false),
        ];
        for (rel, ok) in cases {
            assert_eq!(confined_rel(rel).is_ok(), *ok, "{rel:?}");
        }
    }

    #[test]
    fn seen_paths_refuses_a_repeat_by_component() {
        let mut seen = SeenPaths::new();
        let dir = confined_rel("opt").unwrap();
        seen.record(dir, EntryKind::Directory).unwrap();
        let repeated_dir = seen.record(dir, EntryKind::Directory).unwrap_err();
        assert!(matches!(repeated_dir, ArchiveViolation::DuplicatePath(_)));
        seen.record(confined_rel("opt/x").unwrap(), EntryKind::Symlink)
            .unwrap();
        let replaced = seen
            .record(confined_rel("opt//x").unwrap(), EntryKind::Regular)
            .unwrap_err();
        assert!(matches!(replaced, ArchiveViolation::TypeReplacement { .. }));
        seen.record(confined_rel("opt/y").unwrap(), EntryKind::Regular)
            .unwrap();
        let repeated = seen
            .record(confined_rel("opt/y").unwrap(), EntryKind::Regular)
            .unwrap_err();
        assert!(matches!(repeated, ArchiveViolation::DuplicatePath(_)));
    }

    /// Each pair, in both orders: a member below a link or a regular
    /// file, and a link or regular member at a path an earlier member
    /// implied as a directory, each name both paths.
    #[test]
    fn seen_paths_keeps_ancestors_directories_in_both_orders() {
        for (upper, kind) in [("d", EntryKind::Symlink), ("d", EntryKind::Regular)] {
            let below = "d/f";
            let mut first = SeenPaths::new();
            first.record(confined_rel(upper).unwrap(), kind).unwrap();
            let err = first
                .record(confined_rel(below).unwrap(), EntryKind::Regular)
                .unwrap_err();
            assert!(
                matches!(&err, ArchiveViolation::AncestorNotDirectory { path, ancestor }
                    if path == below && ancestor == upper),
                "{err}"
            );
            let mut second = SeenPaths::new();
            second
                .record(confined_rel(below).unwrap(), EntryKind::Regular)
                .unwrap();
            let err = second
                .record(confined_rel(upper).unwrap(), kind)
                .unwrap_err();
            assert!(
                matches!(&err, ArchiveViolation::AncestorNotDirectory { path, ancestor }
                    if path == below && ancestor == upper),
                "{err}"
            );
        }
        // An implied directory that later arrives as a member is no repeat.
        let mut seen = SeenPaths::new();
        seen.record(confined_rel("a/b/c").unwrap(), EntryKind::Regular)
            .unwrap();
        seen.record(confined_rel("a/b").unwrap(), EntryKind::Directory)
            .unwrap();
        seen.record(confined_rel("a").unwrap(), EntryKind::Directory)
            .unwrap();
        assert!(matches!(
            seen.record(confined_rel("a").unwrap(), EntryKind::Directory),
            Err(ArchiveViolation::DuplicatePath(_))
        ));
    }

    /// Siblings whose names sort between a path and the paths below it
    /// as bytes (`-` and `.` sort before `/`) do not hide an ancestor.
    #[test]
    fn seen_paths_finds_ancestors_past_sibling_names() {
        let mut seen = SeenPaths::new();
        for rel in ["a/b-x/y", "a/b.c", "a/b0"] {
            seen.record(confined_rel(rel).unwrap(), EntryKind::Regular)
                .unwrap();
        }
        seen.record(confined_rel("a/b").unwrap(), EntryKind::Symlink)
            .unwrap();
        let err = seen
            .record(confined_rel("a/b/c").unwrap(), EntryKind::Regular)
            .unwrap_err();
        assert!(
            matches!(&err, ArchiveViolation::AncestorNotDirectory { path, ancestor }
                if path == "a/b/c" && ancestor == "a/b"),
            "{err}"
        );

        let mut seen = SeenPaths::new();
        for rel in ["a/b-x", "a/b/c/d", "a/b.c"] {
            seen.record(confined_rel(rel).unwrap(), EntryKind::Regular)
                .unwrap();
        }
        let err = seen
            .record(confined_rel("a/b").unwrap(), EntryKind::Regular)
            .unwrap_err();
        assert!(
            matches!(&err, ArchiveViolation::AncestorNotDirectory { path, ancestor }
                if path == "a/b/c/d" && ancestor == "a/b"),
            "{err}"
        );
        seen.record(confined_rel("a/b").unwrap(), EntryKind::Directory)
            .unwrap();
    }

    /// The mode pass checks the chain again, link by link: a mode never
    /// lands through a link (moved from build's old extractor).
    #[test]
    fn set_confined_dir_mode_refuses_a_link() {
        let tmp = tempfile::tempdir().unwrap();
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

    #[test]
    fn create_confined_dir_refuses_a_non_directory_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).unwrap();
        std::fs::write(root.join("file"), b"").unwrap();

        let made = create_confined_dir(&root, confined_rel("real/a/b").unwrap()).unwrap();
        assert_eq!(made, root.join("real/a/b"));
        assert!(std::fs::symlink_metadata(&made).unwrap().is_dir());

        for rel in ["link/a", "link", "file/a"] {
            let err = create_confined_dir(&root, confined_rel(rel).unwrap()).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::NotADirectory, "{rel}");
        }
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert_eq!(
            create_confined_dir(&root, confined_rel("real/a").unwrap().parent()).unwrap(),
            root.join("real")
        );
        assert_eq!(
            create_confined_dir(&root, confined_rel("real").unwrap().parent()).unwrap(),
            root
        );
    }
}
