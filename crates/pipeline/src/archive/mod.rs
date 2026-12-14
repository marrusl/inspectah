//! The one reader of inspectah tarballs.
//!
//! Refine's load and export, the aggregate command's snapshot and
//! payload reads and `inspectah build`'s extraction go through
//! [`read_archive`], which streams each member once and checks every
//! reader rule on it, whatever the caller then selects. The rules:
//!
//! - exactly one top-level directory, every member below it; top-level
//!   `._*` and `.DS_Store` members (a macOS repack) are skipped;
//! - below it, at any depth, a regular `._*` member that starts with the
//!   AppleDouble magic and a regular `.DS_Store` that starts with the
//!   Finder magic (a macOS repack) are checked by every rule, counted,
//!   and skipped;
//! - every path ordinary components only ([`confined_path`]);
//! - regular, directory and symlink members only ([`EntryKind::classify`]),
//!   a PAX sparse file refused as a GNU sparse one is;
//! - extension records (GNU long names and link names, PAX headers)
//!   applied by the reader itself, each counted and size-checked as a
//!   member and every PAX record parsed (`archive/extension.rs`);
//! - a link only below a link zone ([`LINK_ZONES`]), its target kept as-is,
//!   and present: not empty and holding no NUL;
//! - no path twice, no member below a link or a regular file
//!   ([`SeenPaths`]);
//! - exactly one `inspection-snapshot.json`, a regular member directly
//!   below the top directory;
//! - the [`ArchiveLimits`]: decompressed stream, member count, member size;
//! - the tar's end-of-archive marker, both zero blocks of it;
//! - the decompressed stream read to its end, every gzip member of it,
//!   so trailing data counts against the stream limit and gzip's length
//!   and CRC check runs on each member.
//!
//! [`extract`] writes the accepted members under a [`StagingDir`], and
//! [`read_snapshot`] keeps the snapshot's text.

mod confine;
mod extension;

pub use confine::ArchiveViolation;
pub use confine::{
    BudgetProbe, BudgetReader, ConfinedRel, DeferredDirectoryModes, EntryKind, SeenPaths,
    SourceProbe, SourceReader, confined_path, confined_rel, create_confined_dir,
    is_single_normal_component, member_name,
};

use std::ffi::OsString;
use std::io::{self, Read};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::render::unmanaged::PAYLOAD_MODE_BITS;
use crate::staging::StagingDir;
use extension::{ExtensionKind, Pending, check_record_name};

/// The snapshot's name, directly below the top directory.
pub const SNAPSHOT_NAME: &str = "inspection-snapshot.json";

/// The directories, below the top directory, that may hold link members.
///
/// `unmanaged/` is not one: the links a directory `COPY unmanaged/...`
/// carried travel in `unmanaged-links.tar`, a regular member the renderer
/// writes beside the Containerfile, so no writer stages a link there.
pub const LINK_ZONES: &[&str] = &["base-links"];

/// The link zones as a refusal names them: `base-links/`.
pub(crate) fn link_zones_text() -> String {
    let zones: Vec<String> = LINK_ZONES.iter().map(|z| format!("{z}/")).collect();
    match zones.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// Top-level member names a macOS repack adds, skipped by the reader.
fn is_macos_repack_member(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name == ".DS_Store" || name.starts_with("._")
}

/// The magic a macOS AppleDouble file (`._name`, a file's metadata
/// beside it) starts with.
const APPLE_DOUBLE_MAGIC: &[u8] = &[0x00, 0x05, 0x16, 0x07];

/// The magic a Finder `.DS_Store` file starts with: a version word of 1,
/// then `Bud1`.
const DS_STORE_MAGIC: &[u8] = b"\x00\x00\x00\x01Bud1";

/// The most bytes [`macos_metadata_magic`] asks the reader to look at.
const MAGIC_MAX: usize = DS_STORE_MAGIC.len();

/// The magic a regular member named `name` (its final component) starts
/// with when macOS `tar` added it: AppleDouble for `._*`, Finder's for
/// `.DS_Store`. A member with the name and other content is a host file
/// and is kept; the name alone does not decide.
fn macos_metadata_magic(name: &std::ffi::OsStr) -> Option<&'static [u8]> {
    use std::os::unix::ffi::OsStrExt;
    let name = name.as_bytes();
    if name == b".DS_Store" {
        Some(DS_STORE_MAGIC)
    } else if name.starts_with(b"._") {
        Some(APPLE_DOUBLE_MAGIC)
    } else {
        None
    }
}

/// Read into `buf` until it is full or the reader ends; the bytes read.
fn read_up_to(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match reader.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

/// The limits one archive read holds to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveLimits {
    /// Decompressed bytes in the whole stream, headers, padding, extension
    /// records and trailing bytes included.
    pub stream_bytes: u64,
    /// Tar records: members, skipped macOS members and the extension
    /// records (GNU long names and link names, PAX headers) included.
    pub members: u32,
    /// Bytes in any one member or extension record, as its header (or a
    /// PAX `size`) states.
    pub member_bytes: u64,
}

/// Bytes in one MiB.
const MIB: u64 = 1024 * 1024;

/// Bytes in one tar block: a header, a unit of member data, half the
/// end-of-archive marker.
const TAR_BLOCK: usize = 512;

impl ArchiveLimits {
    /// The limits every production reader and writer uses: a stream of
    /// 512 MiB plus 8 KiB of headers for each of 10,000 members (about
    /// 590.1 MiB), 10,000 members, and 256 MiB per member.
    pub const SCAN: Self = Self {
        stream_bytes: 512 * MIB + 10_000 * 8 * 1024,
        members: 10_000,
        member_bytes: 256 * MIB,
    };
}

/// Which of the [`ArchiveLimits`] was crossed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    /// [`ArchiveLimits::stream_bytes`].
    Stream,
    /// [`ArchiveLimits::members`].
    Members,
    /// [`ArchiveLimits::member_bytes`].
    Member,
}

impl LimitKind {
    /// The limit, and its value as a message prints it: bytes with their
    /// MiB value to one decimal, or the count.
    pub fn describe(self, limit: u64) -> String {
        match self {
            Self::Stream => format!("decompressed stream limit of {}", bytes_text(limit)),
            Self::Members => format!("member count limit of {limit}"),
            Self::Member => format!("member size limit of {}", bytes_text(limit)),
        }
    }
}

/// `n` bytes, with their MiB value to one decimal.
fn bytes_text(n: u64) -> String {
    format!("{n} bytes ({:.1} MiB)", n as f64 / MIB as f64)
}

/// Where a limit was crossed. A stream limit can be crossed inside an
/// extension record or the trailing bytes, before or after any member
/// exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitAt {
    /// At this member, below the top directory.
    Member(String),
    /// In the headers or trailing bytes after this member, or before the
    /// first member when `None`.
    HeaderAfter(Option<String>),
}

impl std::fmt::Display for LimitAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Member(m) => write!(f, "at {m}"),
            Self::HeaderAfter(Some(m)) => write!(f, "after {m}"),
            Self::HeaderAfter(None) => write!(f, "before the first member"),
        }
    }
}

/// Why an archive could not be read. Each names the tarball by its file
/// name, not its directory.
///
/// A filesystem or decoder failure keeps its cause as the error's
/// [`source`](std::error::Error::source), and its message does not repeat
/// it: print it with its causes ([`error_text`], or `{:#}` through
/// `anyhow`) where a reader sees it.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The filesystem: the file cannot be opened.
    #[error("cannot open {file}")]
    Open { file: String, source: io::Error },
    /// The filesystem: a read of the file itself failed (`SourceProbe` saw it).
    #[error("cannot read {file}")]
    SourceRead { file: String, source: io::Error },
    /// The content: corrupt gzip, a bad CRC or length, truncated tar, a malformed header.
    #[error("{file} is not a readable gzip-compressed tar archive")]
    Malformed { file: String, source: io::Error },
    /// A reader rule refused a member.
    #[error("{file} is not an inspectah tarball: {violation}")]
    Violation {
        file: String,
        violation: ArchiveViolation,
    },
    /// A limit was crossed.
    #[error("{file} exceeds the {} {at}", kind.describe(*limit))]
    Limit {
        file: String,
        kind: LimitKind,
        limit: u64,
        at: LimitAt,
    },
    /// The filesystem: `extract` could not write below the staging root.
    #[error("cannot extract {member} from {file}")]
    Write {
        file: String,
        member: String,
        source: io::Error,
    },
}

impl ArchiveError {
    /// `Malformed`, `Violation` and `Limit`: the archive is refused.
    /// The other variants are filesystem failures.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::Malformed { .. } | Self::Violation { .. } | Self::Limit { .. }
        )
    }
}

/// `error` and each of its causes, joined with `: `, as one line: how a
/// caller that shows an archive error as text, not through `anyhow`,
/// prints it.
///
/// A cause can name a member as the tar header holds it (the `tar`
/// crate's "when getting mode for ..."), so each cause's control
/// characters are escaped as [`member_name`] escapes them. Only control
/// characters are: a label already escaped holds none, and its
/// backslashes are not escaped again.
pub fn error_text(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(e) = cause {
        text.push_str(": ");
        for c in e.to_string().chars() {
            if c.is_control() {
                text.extend(c.escape_debug());
            } else {
                text.push(c);
            }
        }
        cause = e.source();
    }
    text
}

/// One accepted member, below the top directory.
pub enum Member<'e> {
    /// A directory member, with its header mode.
    Directory { rel: ConfinedRel<'e>, mode: u32 },
    /// A regular member, with its header mode, its size, and its bytes.
    Regular {
        rel: ConfinedRel<'e>,
        mode: u32,
        size: u64,
        data: &'e mut dyn Read,
    },
    /// A link member, only ever in a link zone, with its target as the
    /// archive holds it.
    Symlink {
        rel: ConfinedRel<'e>,
        target: &'e Path,
    },
}

impl<'e> Member<'e> {
    /// The member's path below the top directory.
    pub fn rel(&self) -> ConfinedRel<'e> {
        match self {
            Self::Directory { rel, .. } | Self::Regular { rel, .. } | Self::Symlink { rel, .. } => {
                *rel
            }
        }
    }
}

/// A member's data, counting what is read and keeping the first read
/// error, so the reader can classify a failure the visitor saw and tell a
/// member cut short.
struct MemberData<'a, R> {
    inner: &'a mut R,
    read: u64,
    failed: Option<io::Error>,
}

impl<R: Read> Read for MemberData<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.inner.read(buf) {
            Ok(n) => {
                self.read += n as u64;
                Ok(n)
            }
            Err(e) => {
                self.failed
                    .get_or_insert_with(|| io::Error::new(e.kind(), e.to_string()));
                Err(e)
            }
        }
    }
}

/// The file name of `path`, as an error names the tarball.
fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| member_name(Path::new(n)))
        .unwrap_or_else(|| member_name(path))
}

/// A member's path as a limit names it: below the top directory when it
/// has more than one component, else as the archive holds it.
fn limit_name(path: &Path) -> String {
    let mut components = path.components();
    components.next();
    let below = components.as_path();
    if below.as_os_str().is_empty() {
        member_name(path)
    } else {
        member_name(below)
    }
}

/// Stream every member of `path` once, checking every reader rule on it,
/// and pass each accepted member to `visit`.
///
/// `rel` is below the top directory. Every reader rule has passed for a
/// member before `visit` sees it; the end-of-stream rules (a missing
/// snapshot, trailing bytes over the stream limit, a gzip CRC error) are
/// checked after the last member, before `read_archive` returns `Ok`. The
/// top directory member and skipped macOS members, top-level or below,
/// are not visited.
///
/// A read failure the visitor meets in a member's data is reported as the
/// reader's own error, whatever the visitor returned for it.
pub fn read_archive<E: From<ArchiveError>>(
    path: &Path,
    limits: &ArchiveLimits,
    mut visit: impl FnMut(Member<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let file = file_label(path);
    let opened = std::fs::File::open(path).map_err(|source| ArchiveError::Open {
        file: file.clone(),
        source,
    })?;
    let (source, source_probe) = SourceReader::new(opened);
    // Every gzip member, not only the first: a gzip file is a series of
    // members (RFC 1952) and `tar xzf` decodes them all, so the stream
    // checked here is the stream another reader of the file would see, and
    // a later member counts against the stream limit and has its CRC
    // checked. `GzDecoder` would stop after the first member and leave the
    // rest of the file unread.
    let (bounded, budget) = BudgetReader::new(
        flate2::read::MultiGzDecoder::new(source),
        limits.stream_bytes,
    );
    let mut archive = tar::Archive::new(bounded);

    // An I/O failure from the decoder or the parser, classified: the
    // file's own read, the stream limit, or a malformed archive.
    let classify = |e: io::Error, at: LimitAt| -> ArchiveError {
        if let Some(source) = source_probe.take() {
            ArchiveError::SourceRead {
                file: file.clone(),
                source,
            }
        } else if budget.exhausted() {
            ArchiveError::Limit {
                file: file.clone(),
                kind: LimitKind::Stream,
                limit: limits.stream_bytes,
                at,
            }
        } else {
            ArchiveError::Malformed {
                file: file.clone(),
                source: e,
            }
        }
    };
    let violation = |violation: ArchiveViolation| ArchiveError::Violation {
        file: file.clone(),
        violation,
    };

    let malformed = |message: String| ArchiveError::Malformed {
        file: file.clone(),
        source: io::Error::new(io::ErrorKind::InvalidData, message),
    };
    let members_limit = u64::from(limits.members);
    let over = |kind: LimitKind, at: LimitAt| ArchiveError::Limit {
        file: file.clone(),
        kind,
        limit: match kind {
            LimitKind::Stream => limits.stream_bytes,
            LimitKind::Members => members_limit,
            LimitKind::Member => limits.member_bytes,
        },
        at,
    };

    let mut top: Option<PathBuf> = None;
    let mut top_seen = false;
    let mut seen = SeenPaths::new();
    let mut count: u64 = 0;
    let mut snapshot = false;
    let mut last: Option<String> = None;
    let mut pending = Pending::default();

    // Raw entries: every record as the tar holds it, extension records
    // included, which this loop applies itself (`extension.rs` says why).
    let mut entries = archive
        .entries()
        .map_err(|e| classify(e, LimitAt::HeaderAfter(None)))?
        .raw(true);
    loop {
        let mut entry = match entries.next() {
            None => break,
            Some(Ok(entry)) => entry,
            Some(Err(e)) => return Err(classify(e, LimitAt::HeaderAfter(last.clone())).into()),
        };
        // Every record is a member: extension records count, as the
        // writer counts the ones it writes.
        count += 1;

        if let Some(record) = ExtensionKind::of(entry.header().entry_type()) {
            if count > members_limit {
                return Err(over(LimitKind::Members, LimitAt::HeaderAfter(last.clone())).into());
            }
            check_record_name(&entry.header().path_bytes()).map_err(violation)?;
            // Checked before the body is read into memory.
            let size = entry.size();
            if size > limits.member_bytes {
                return Err(over(LimitKind::Member, LimitAt::HeaderAfter(last.clone())).into());
            }
            let mut body = Vec::new();
            entry
                .read_to_end(&mut body)
                .map_err(|e| classify(e, LimitAt::HeaderAfter(last.clone())))?;
            if (body.len() as u64) < size {
                return Err(malformed("an extension record is cut short".into()).into());
            }
            pending.add(record, body).map_err(malformed)?;
            continue;
        }

        let described = std::mem::take(&mut pending).finish().map_err(malformed)?;
        let raw_name = match described.name {
            Some(name) => name,
            None => entry.header().path_bytes().into_owned(),
        };
        if raw_name.contains(&0) {
            return Err(malformed("a member name holds a NUL byte".into()).into());
        }
        let raw = PathBuf::from(OsString::from_vec(raw_name));
        let name = limit_name(&raw);
        last = Some(name.clone());

        if count > members_limit {
            return Err(over(LimitKind::Members, LimitAt::Member(name)).into());
        }
        // Raw entries are read at the header's size, so a PAX `size` must
        // agree with it: an inspectah member always fits the header's own
        // size field, so a PAX `size` is only ever redundant or crafted.
        let size = entry.size();
        if let Some(pax_size) = described.size {
            if pax_size > limits.member_bytes {
                return Err(over(LimitKind::Member, LimitAt::Member(name)).into());
            }
            if pax_size != size {
                return Err(malformed(format!(
                    "{name} has a PAX size record that disagrees with its header"
                ))
                .into());
            }
        }
        if size > limits.member_bytes {
            return Err(over(LimitKind::Member, LimitAt::Member(name)).into());
        }

        let whole = confined_path(&raw).map_err(violation)?;
        let mut components = whole.as_path().components();
        let first = match components.next() {
            Some(Component::Normal(first)) => first,
            _ => unreachable!("confined_path accepts one or more normal components only"),
        };
        let rel_path = components.as_path();
        let entry_type = entry.header().entry_type();
        if rel_path.as_os_str().is_empty() && is_macos_repack_member(first) {
            continue;
        }
        match &top {
            None => top = Some(PathBuf::from(first)),
            Some(t) if t.as_os_str() == first => {}
            Some(_) => {
                return Err(
                    violation(ArchiveViolation::OutsideTopDirectory(member_name(&raw))).into(),
                );
            }
        }
        let kind = EntryKind::classify(entry_type, &member_name(&raw)).map_err(violation)?;
        // A PAX sparse file is a regular header with `GNU.sparse.*`
        // records, refused as a `GNUSparse` member is.
        if described.sparse {
            return Err(violation(ArchiveViolation::SpecialFileType {
                path: member_name(&raw),
                kind: "sparse file",
            })
            .into());
        }
        if rel_path.as_os_str().is_empty() {
            // The top directory's own member.
            if kind != EntryKind::Directory {
                return Err(
                    violation(ArchiveViolation::OutsideTopDirectory(member_name(&raw))).into(),
                );
            }
            if top_seen {
                return Err(violation(ArchiveViolation::DuplicatePath(member_name(&raw))).into());
            }
            top_seen = true;
            continue;
        }
        let rel = confined_path(rel_path).map_err(violation)?;
        if kind == EntryKind::Symlink && !in_link_zone(rel) {
            return Err(
                violation(ArchiveViolation::LinkOutsideZones(member_name(rel_path))).into(),
            );
        }
        seen.record(rel, kind).map_err(violation)?;
        if rel_path == Path::new(SNAPSHOT_NAME) {
            if kind != EntryKind::Regular {
                return Err(violation(ArchiveViolation::SnapshotNotRegular).into());
            }
            snapshot = true;
        }

        let header_mode = |entry: &tar::Entry<'_, _>| {
            entry.header().mode().map_err(|e| ArchiveError::Malformed {
                file: file.clone(),
                source: e,
            })
        };
        match kind {
            EntryKind::Directory => {
                let mode = header_mode(&entry)?;
                visit(Member::Directory { rel, mode })?;
            }
            EntryKind::Symlink => {
                let target_bytes = match described.link {
                    Some(link) => link,
                    None => entry
                        .header()
                        .link_name_bytes()
                        .map(|t| t.into_owned())
                        .unwrap_or_default(),
                };
                // `symlink` is given this target as-is: one it cannot take
                // refuses the archive here, not a caller's write later.
                if target_bytes.is_empty() {
                    return Err(malformed(format!("{name} is a link with no target")).into());
                }
                if target_bytes.contains(&0) {
                    return Err(malformed(format!(
                        "{name} is a link whose target holds a NUL byte"
                    ))
                    .into());
                }
                let target = PathBuf::from(OsString::from_vec(target_bytes));
                visit(Member::Symlink {
                    rel,
                    target: &target,
                })?;
            }
            EntryKind::Regular => {
                let mode = header_mode(&entry)?;
                let mut data = MemberData {
                    inner: &mut entry,
                    read: 0,
                    failed: None,
                };
                // A macOS metadata member is told by its first bytes, which
                // the visitor of a kept member is given back ahead of the
                // rest. A skipped one has passed every rule and is counted;
                // its data is read below like any member's.
                let mut head = [0u8; MAGIC_MAX];
                let mut got = 0;
                let mut skip = false;
                if let Some(magic) = rel.as_path().file_name().and_then(macos_metadata_magic) {
                    got = read_up_to(&mut data, &mut head[..magic.len()])
                        .map_err(|e| classify(e, LimitAt::Member(name.clone())))?;
                    skip = head[..got] == *magic;
                }
                let mut whole = (&head[..got]).chain(&mut data);
                if !skip {
                    let visited = visit(Member::Regular {
                        rel,
                        mode,
                        size,
                        data: &mut whole,
                    });
                    if let Some(e) = whole.get_mut().1.failed.take() {
                        return Err(classify(e, LimitAt::Member(name)).into());
                    }
                    visited?;
                }
                // Read what the visitor left, so a stream limit crossed in
                // a member's data names that member.
                io::copy(&mut whole, &mut io::sink())
                    .map_err(|e| classify(e, LimitAt::Member(name.clone())))?;
                if data.read < size {
                    return Err(ArchiveError::Malformed {
                        file: file.clone(),
                        source: io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            format!("{name} is cut short"),
                        ),
                    }
                    .into());
                }
            }
        }
    }

    // The end-of-archive marker is two zero blocks. `tar`'s iterator ends
    // at the first zero block, and also at EOF on a block boundary, which
    // a cut archive reaches as well; so the second zero block is read
    // here, and anything short of it is a cut archive, not a complete one.
    if !pending.is_empty() {
        return Err(malformed("extension records with no member after them".into()).into());
    }
    let mut rest = archive.into_inner();
    let mut second = [0u8; TAR_BLOCK];
    let mut got = 0;
    while got < TAR_BLOCK {
        match rest.read(&mut second[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(classify(e, LimitAt::HeaderAfter(last.clone())).into()),
        }
    }
    if got < TAR_BLOCK || second.iter().any(|b| *b != 0) {
        return Err(ArchiveError::Malformed {
            file: file.clone(),
            source: io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the archive ends without its end-of-archive marker",
            ),
        }
        .into());
    }
    // Past the end-of-archive marker, to the end of the decompressed
    // stream: trailing bytes count against the stream limit, and the gzip
    // trailer's length and CRC are checked.
    io::copy(&mut rest, &mut io::sink())
        .map_err(|e| classify(e, LimitAt::HeaderAfter(last.clone())))?;

    if top.is_none() {
        return Err(violation(ArchiveViolation::NoTopDirectory).into());
    }
    if !snapshot {
        return Err(violation(ArchiveViolation::SnapshotMissing).into());
    }
    Ok(())
}

/// Whether `rel` is strictly below one of the [`LINK_ZONES`].
fn in_link_zone(rel: ConfinedRel<'_>) -> bool {
    let mut components = rel.as_path().components();
    matches!(components.next(), Some(Component::Normal(first)) if LINK_ZONES.iter().any(|z| first == *z))
        && components.next().is_some()
}

/// Write the members `want` accepts under `root`, with the confinement
/// primitives and the header modes ([`DeferredDirectoryModes`],
/// [`PAYLOAD_MODE_BITS`]).
///
/// `want` selects what is written, never what is checked: it runs inside
/// a [`read_archive`] visitor, so every member is checked whatever `want`
/// returns. A link is written with its target as-is and never followed.
pub fn extract(
    path: &Path,
    limits: &ArchiveLimits,
    root: &StagingDir,
    mut want: impl FnMut(&Path) -> bool,
) -> Result<(), ArchiveError> {
    let file = file_label(path);
    let root = root.path();
    let mut directory_modes = DeferredDirectoryModes::new();
    read_archive(path, limits, |member| {
        let rel = member.rel();
        if !want(rel.as_path()) {
            return Ok(());
        }
        let cannot = |source: io::Error| ArchiveError::Write {
            file: file.clone(),
            member: member_name(rel.as_path()),
            source,
        };
        match member {
            Member::Directory { rel, mode } => {
                directory_modes.create(root, rel, mode).map_err(cannot)?;
            }
            Member::Regular {
                rel, mode, data, ..
            } => {
                create_confined_dir(root, rel.parent()).map_err(cannot)?;
                // `create_new` refuses an existing leaf, including a
                // symlink, rather than following it.
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(root.join(rel.as_path()))
                    .map_err(cannot)?;
                io::copy(data, &mut out).map_err(cannot)?;
                // `COPY` gives the image file this copy's mode.
                out.set_permissions(std::fs::Permissions::from_mode(mode & PAYLOAD_MODE_BITS))
                    .map_err(cannot)?;
            }
            Member::Symlink { rel, target } => {
                create_confined_dir(root, rel.parent()).map_err(cannot)?;
                std::os::unix::fs::symlink(target, root.join(rel.as_path())).map_err(cannot)?;
            }
        }
        Ok(())
    })?;
    directory_modes
        .apply(root)
        .map_err(|source| ArchiveError::Write {
            file,
            member: "directory modes".to_string(),
            source,
        })
}

/// The snapshot's text (decision 10: exactly one, a regular member
/// directly below the top directory), after every member has been checked.
pub fn read_snapshot(path: &Path, limits: &ArchiveLimits) -> Result<String, ArchiveError> {
    let file = file_label(path);
    let mut text: Option<Vec<u8>> = None;
    read_archive(path, limits, |member| {
        if let Member::Regular { rel, data, .. } = member
            && rel.as_path() == Path::new(SNAPSHOT_NAME)
        {
            let mut bytes = Vec::new();
            data.read_to_end(&mut bytes)
                .map_err(|source| ArchiveError::Malformed {
                    file: file.clone(),
                    source,
                })?;
            text = Some(bytes);
        }
        Ok::<(), ArchiveError>(())
    })?;
    let bytes = text.ok_or_else(|| ArchiveError::Violation {
        file: file.clone(),
        violation: ArchiveViolation::SnapshotMissing,
    })?;
    String::from_utf8(bytes).map_err(|e| ArchiveError::Malformed {
        file,
        source: io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{SNAPSHOT_NAME} is not UTF-8: {e}"),
        ),
    })
}
