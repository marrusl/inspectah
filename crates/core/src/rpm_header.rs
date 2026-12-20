//! The identity of a binary RPM, read from its header.
//!
//! Refine stages RPMs an operator uploads, and the file's name is not
//! evidence of what the file is. This reads the name, epoch, version,
//! release and arch rpm itself would report, and refuses a source RPM and
//! anything it cannot read.
//!
//! Written here rather than taken from the `rpm` crate for size and
//! safety: that crate adds 18 dependencies, and its header parser trusts
//! sizes and offsets from the file.
//!
//! The file is untrusted. Every count and offset is checked before use,
//! all arithmetic is checked or bounded by a value already checked, no
//! allocation is sized from a field, and the total read is capped, so no
//! input makes this panic or allocate more than the bytes it actually
//! read.
//!
//! Every main-header entry is held to the rules rpm applies to every
//! entry, not only the tags read here, and the scanning those rules need
//! is bounded by the store's size (see `decode`). The entry caps are
//! rpm's. The 64 MiB store cap is rpm's for the signature header and
//! inspectah's own resource limit for the main header, where rpm allows
//! 256 MiB. The identity fields have length limits rpm does not have, so
//! that what this returns is always short enough to echo.

use std::fmt;
use std::io::Read;

/// The lead's length and its magic.
const LEAD_LEN: usize = 96;
const LEAD_MAGIC: [u8; 4] = [0xed, 0xab, 0xee, 0xdb];
/// Where the lead's package type and signature type sit.
const LEAD_TYPE_AT: usize = 6;
const LEAD_SIGTYPE_AT: usize = 78;
const LEAD_TYPE_BINARY: u16 = 0;
const LEAD_TYPE_SOURCE: u16 = 1;
/// The only signature type rpm writes: a header.
const SIGTYPE_HEADERSIG: u16 = 5;

/// A header's intro: magic, four reserved bytes, entry count, store size.
const HEADER_INTRO_LEN: u64 = 16;
const HEADER_MAGIC: [u8; 4] = [0x8e, 0xad, 0xe8, 0x01];
const INDEX_ENTRY_LEN: u64 = 16;
/// The signature header's store is padded to this boundary.
const SIGNATURE_ALIGN: u64 = 8;

/// Most entries the main header may carry: rpm's own limit
/// (`HEADER_TAGS_MAX` in rpm's `lib/header.c`).
pub const MAX_ENTRIES: u32 = 0xffff;
/// Most entries the signature header may carry: rpm's own, lower limit
/// for it (`hdrblobVerifyLengths` in rpm's `lib/header.c`).
pub const MAX_SIGNATURE_ENTRIES: u32 = 32;
/// Largest data store either header may carry. For the signature header
/// this is rpm's own limit. For the main header rpm allows 256 MiB; 64
/// MiB is inspectah's resource limit, with headroom over real headers,
/// which are a few MiB with their file lists.
pub const MAX_STORE_BYTES: u32 = 64 * 1024 * 1024;
/// Most bytes one read takes from the file: the lead and two headers at
/// their caps, with the signature's padding.
pub const MAX_READ_BYTES: u64 = LEAD_LEN as u64
    + 2 * (HEADER_INTRO_LEN + MAX_STORE_BYTES as u64)
    + (MAX_SIGNATURE_ENTRIES as u64 + MAX_ENTRIES as u64) * INDEX_ENTRY_LEN
    + SIGNATURE_ALIGN;

/// Longest name the reader accepts, in bytes, and likewise for version,
/// release and arch. rpm sets no limit. Real names, versions and releases
/// are far shorter than 256 bytes, and rpm's own arch names are under 20,
/// so these leave wide headroom while keeping every message, session
/// field and Containerfile comment that echoes an identity short.
pub const MAX_NAME_LEN: usize = 256;
pub const MAX_VERSION_LEN: usize = 256;
pub const MAX_RELEASE_LEN: usize = 256;
pub const MAX_ARCH_LEN: usize = 64;
/// Longest `name-[E:]V-R.arch` an [`RpmIdentity`] displays: every field
/// at its limit and a ten-digit epoch.
pub const MAX_IDENTITY_DISPLAY_LEN: usize =
    MAX_NAME_LEN + 1 + 10 + 1 + MAX_VERSION_LEN + 1 + MAX_RELEASE_LEN + 1 + MAX_ARCH_LEN;

const TYPE_CHAR: u32 = 1;
const TYPE_INT8: u32 = 2;
const TYPE_INT16: u32 = 3;
const TYPE_INT32: u32 = 4;
const TYPE_INT64: u32 = 5;
const TYPE_STRING: u32 = 6;
const TYPE_BIN: u32 = 7;
const TYPE_STRING_ARRAY: u32 = 8;
const TYPE_I18NSTRING: u32 = 9;

/// The header tags this reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Name,
    Version,
    Release,
    Epoch,
    Arch,
    SourceRpm,
    /// rpm's SOURCEPACKAGE marker. Its presence alone makes a source
    /// package.
    SourcePackage,
}

impl Tag {
    const ALL: [Tag; 7] = [
        Tag::Name,
        Tag::Version,
        Tag::Release,
        Tag::Epoch,
        Tag::Arch,
        Tag::SourceRpm,
        Tag::SourcePackage,
    ];

    /// rpm's number for the tag.
    const fn number(self) -> i32 {
        match self {
            Tag::Name => 1000,
            Tag::Version => 1001,
            Tag::Release => 1002,
            Tag::Epoch => 1003,
            Tag::Arch => 1022,
            Tag::SourceRpm => 1044,
            Tag::SourcePackage => 1106,
        }
    }

    /// The tag's place in [`Tag::ALL`].
    const fn slot(self) -> usize {
        match self {
            Tag::Name => 0,
            Tag::Version => 1,
            Tag::Release => 2,
            Tag::Epoch => 3,
            Tag::Arch => 4,
            Tag::SourceRpm => 5,
            Tag::SourcePackage => 6,
        }
    }

    fn from_number(n: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.number() == n)
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Tag::Name => "name",
            Tag::Version => "version",
            Tag::Release => "release",
            Tag::Epoch => "epoch",
            Tag::Arch => "arch",
            Tag::SourceRpm => "source RPM name",
            Tag::SourcePackage => "source package marker",
        })
    }
}

/// Which of the two headers an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Signature,
    Main,
}

impl Section {
    /// Most entries rpm accepts in this header.
    fn max_entries(self) -> u32 {
        match self {
            Section::Signature => MAX_SIGNATURE_ENTRIES,
            Section::Main => MAX_ENTRIES,
        }
    }
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Section::Signature => "signature",
            Section::Main => "main",
        })
    }
}

/// Why a file is not a binary RPM this can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RpmHeaderError {
    #[error("the file ends inside its RPM header")]
    Truncated,
    #[error("the file could not be read: {0}")]
    Io(std::io::ErrorKind),
    #[error("the file does not start with an RPM lead")]
    NotRpm,
    #[error("it is a source RPM; upload the binary RPM")]
    SourcePackage,
    #[error("its RPM signature type {0} is not one rpm writes")]
    UnsupportedSignature(u16),
    #[error("its {0} header does not start with the RPM header magic")]
    BadHeaderMagic(Section),
    #[error("its {section} header claims {count} entries, more than {max}", max = .section.max_entries())]
    TooManyEntries { section: Section, count: u32 },
    #[error("its {section} header claims a {size}-byte store, more than {MAX_STORE_BYTES}")]
    StoreTooLarge { section: Section, size: u32 },
    #[error("its header entry for tag {tag} has unknown type {kind}")]
    UnknownType { tag: i32, kind: u32 },
    #[error("its header entry for tag {tag} points outside the header")]
    OutOfBounds { tag: i32 },
    #[error("its header entry for tag {tag} claims {count} items, which rpm does not accept")]
    BadCount { tag: i32, count: u32 },
    #[error("its header entry for tag {tag} overlaps the entry before it")]
    Overlap { tag: i32 },
    #[error("its header's region entry is not stored the way rpm stores it")]
    BadRegion,
    #[error("its header entry for tag {tag} overlaps the region trailer")]
    RegionTrailer { tag: i32 },
    #[error("its header entry for tag {tag} has a string with no terminator inside the header")]
    Unterminated { tag: i32 },
    #[error("its header carries the {0} twice")]
    DuplicateTag(Tag),
    #[error("its header has no {0}")]
    MissingTag(Tag),
    #[error("its header's {0} is not stored the way rpm stores it")]
    WrongType(Tag),
    #[error("its header's {0} is empty")]
    Empty(Tag),
    #[error("its header's {0} has a character inspectah does not accept")]
    ForbiddenCharacter(Tag),
    #[error("its header's {tag} is longer than {max} bytes")]
    TooLong { tag: Tag, max: usize },
}

impl From<std::io::Error> for RpmHeaderError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::UnexpectedEof => RpmHeaderError::Truncated,
            kind => RpmHeaderError::Io(kind),
        }
    }
}

/// A binary RPM's identity, as its header states it.
///
/// Only [`read_identity`] makes one, so every value has every field, holds
/// to rpm's character set, and came from a binary package: there is no
/// way to represent a source RPM or a missing tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpmIdentity {
    name: String,
    epoch: u32,
    version: String,
    release: String,
    arch: String,
}

impl RpmIdentity {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The EPOCH tag, 0 when the header has none, as rpm reads it.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn release(&self) -> &str {
        &self.release
    }

    pub fn arch(&self) -> &str {
        &self.arch
    }

    /// `E:V-R`, or `V-R` when the epoch is 0.
    pub fn evr(&self) -> String {
        if self.epoch == 0 {
            format!("{}-{}", self.version, self.release)
        } else {
            format!("{}:{}-{}", self.epoch, self.version, self.release)
        }
    }
}

/// A scanned package's epoch as rpm counts it: `""` and `(none)` both
/// mean 0 (see `rpm-epoch-normalization`). `None` for a value that is no
/// number, which then equals no header's epoch.
pub fn epoch_number(epoch: &str) -> Option<u32> {
    match epoch {
        "" | "(none)" => Some(0),
        e => e.parse().ok(),
    }
}

/// A scanned package's `[E:]V-R`, the epoch only when it is not 0, as
/// [`RpmIdentity::evr`] writes a header's.
pub fn scanned_evr(epoch: &str, version: &str, release: &str) -> String {
    match epoch_number(epoch) {
        Some(0) => format!("{version}-{release}"),
        _ => format!("{epoch}:{version}-{release}"),
    }
}

/// `name-[E:]V-R.arch`.
impl fmt::Display for RpmIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}.{}", self.name, self.evr(), self.arch)
    }
}

/// Read a binary RPM's identity from the start of `reader`.
///
/// Reads the lead, skips the signature header and its padding, and reads
/// the main header, never past [`MAX_READ_BYTES`]. Leaves `reader`
/// positioned after the main header; a caller that copies the file
/// afterwards seeks back first.
pub fn read_identity<R: Read>(reader: R) -> Result<RpmIdentity, RpmHeaderError> {
    let mut r = reader.take(MAX_READ_BYTES);

    let mut lead = [0u8; LEAD_LEN];
    r.read_exact(&mut lead)?;
    if lead[..LEAD_MAGIC.len()] != LEAD_MAGIC {
        return Err(RpmHeaderError::NotRpm);
    }
    match be_u16(&lead, LEAD_TYPE_AT) {
        LEAD_TYPE_BINARY => {}
        LEAD_TYPE_SOURCE => return Err(RpmHeaderError::SourcePackage),
        _ => return Err(RpmHeaderError::NotRpm),
    }
    let sigtype = be_u16(&lead, LEAD_SIGTYPE_AT);
    if sigtype != SIGTYPE_HEADERSIG {
        return Err(RpmHeaderError::UnsupportedSignature(sigtype));
    }

    // The signature header is skipped whole; nothing in it is used.
    let (entries, store) = read_intro(&mut r, Section::Signature)?;
    let store = u64::from(store);
    let padding = (SIGNATURE_ALIGN - store % SIGNATURE_ALIGN) % SIGNATURE_ALIGN;
    let skip = u64::from(entries)
        .checked_mul(INDEX_ENTRY_LEN)
        .and_then(|n| n.checked_add(store))
        .and_then(|n| n.checked_add(padding))
        .ok_or(RpmHeaderError::Truncated)?;
    let skipped = std::io::copy(&mut (&mut r).take(skip), &mut std::io::sink())?;
    if skipped != skip {
        return Err(RpmHeaderError::Truncated);
    }

    let (entries, store) = read_intro(&mut r, Section::Main)?;
    let index_len = u64::from(entries)
        .checked_mul(INDEX_ENTRY_LEN)
        .ok_or(RpmHeaderError::Truncated)?;
    let index = read_bounded(&mut r, index_len)?;
    let store = read_bounded(&mut r, u64::from(store))?;
    decode(&index, &store)
}

/// A header's intro, checked against the caps: (entry count, store size).
fn read_intro<R: Read>(r: &mut R, section: Section) -> Result<(u32, u32), RpmHeaderError> {
    let mut intro = [0u8; HEADER_INTRO_LEN as usize];
    r.read_exact(&mut intro)?;
    if intro[..HEADER_MAGIC.len()] != HEADER_MAGIC {
        return Err(RpmHeaderError::BadHeaderMagic(section));
    }
    let count = be_u32(&intro, 8);
    if count > section.max_entries() {
        return Err(RpmHeaderError::TooManyEntries { section, count });
    }
    let size = be_u32(&intro, 12);
    if size > MAX_STORE_BYTES {
        return Err(RpmHeaderError::StoreTooLarge { section, size });
    }
    Ok((count, size))
}

/// Exactly `len` bytes, in a buffer that grows only as bytes arrive, so a
/// size the file claims but does not carry allocates nothing.
fn read_bounded<R: Read>(r: &mut R, len: u64) -> Result<Vec<u8>, RpmHeaderError> {
    let mut buf = Vec::new();
    r.take(len).read_to_end(&mut buf)?;
    if buf.len() as u64 != len {
        return Err(RpmHeaderError::Truncated);
    }
    Ok(buf)
}

/// rpm's region tag for a package's main header, `HEADERIMMUTABLE`. As
/// the first entry its data is the region trailer at the end of the store,
/// so rpm's `hdrblobVerifyInfo` leaves it out of the ordering check.
const TAG_HEADERIMMUTABLE: i32 = 63;
/// The region entry's type and count as rpm requires them
/// (`hdrblobVerifyRegion` in rpm's `lib/header.c`): its data is one
/// 16-byte trailer, the length of an index entry.
const REGION_TAG_TYPE: u32 = TYPE_BIN;
const REGION_TRAILER_LEN: usize = INDEX_ENTRY_LEN as usize;

/// One index entry, held to the store: `data` is exactly its bytes, the
/// NULs of its strings included.
#[derive(Clone, Copy)]
struct Entry<'a> {
    kind: u32,
    count: u32,
    data: &'a [u8],
    /// Where its data starts and ends in the store.
    start: usize,
    end: usize,
}

/// The identity from a main header's index and store.
///
/// Every entry is checked as rpm's `hdrblobVerifyInfo` checks it, not
/// only the tags read here: a known type, a count of at least 1 and no
/// more than the store's bytes, a STRING of count 1, its data inside the
/// store, strings terminated inside it, its data starting no earlier
/// than the previous entry's ends, and, when the header opens with the
/// region entry, its data clear of the region trailer. The region entry
/// itself is held only to what places the trailer: rpm's type and count,
/// and 16 bytes inside the store.
///
/// The ordering rule is also what bounds the work. A string is found by
/// scanning for its NULs, and each scan starts at or after the end of the
/// one before, so successful scans visit disjoint ranges; a failed scan,
/// or one whose entry reaches the trailer, ends the read. The region
/// entry is binary and never scanned, so each store byte is scanned at
/// most twice.
fn decode(index: &[u8], store: &[u8]) -> Result<RpmIdentity, RpmHeaderError> {
    let mut found: [Option<Entry<'_>>; Tag::ALL.len()] = [None; Tag::ALL.len()];
    let mut next_free = 0usize;
    let (rows, _) = index.as_chunks::<{ INDEX_ENTRY_LEN as usize }>();
    let trailer = match rows.first() {
        Some(raw) if be_u32(raw, 0) as i32 == TAG_HEADERIMMUTABLE => {
            Some(region_trailer(raw, store)?)
        }
        _ => None,
    };
    let ordinary = &rows[usize::from(trailer.is_some())..];
    for raw in ordinary {
        let tag = be_u32(raw, 0) as i32;
        let entry = checked_entry(
            tag,
            be_u32(raw, 4),
            be_u32(raw, 8) as i32,
            be_u32(raw, 12),
            store,
            next_free,
        )?;
        // rpm refuses any entry whose data reaches into the trailer
        // (`hdrblobVerifyInfo`); without this a string could end at a
        // zero byte of the trailer.
        if let Some(trailer) = &trailer
            && entry.start < trailer.end
            && trailer.start < entry.end
        {
            return Err(RpmHeaderError::RegionTrailer { tag });
        }
        next_free = entry.end;
        if let Some(known) = Tag::from_number(tag) {
            let slot = &mut found[known.slot()];
            if slot.is_some() {
                return Err(RpmHeaderError::DuplicateTag(known));
            }
            *slot = Some(entry);
        }
    }
    let get = |tag: Tag| found[tag.slot()];

    // Whether this is a source package is decided first, as rpm's
    // `headerIsSource` decides it: the SOURCEPACKAGE marker makes one
    // whatever else the header says, and without it a header with no
    // SOURCERPM is one.
    if get(Tag::SourcePackage).is_some() || get(Tag::SourceRpm).is_none() {
        return Err(RpmHeaderError::SourcePackage);
    }
    string(get(Tag::SourceRpm), Tag::SourceRpm)?;

    let name = string(get(Tag::Name), Tag::Name)?;
    check_field(Tag::Name, name, MAX_NAME_LEN, is_name_byte, true)?;
    let version = string(get(Tag::Version), Tag::Version)?;
    check_field(
        Tag::Version,
        version,
        MAX_VERSION_LEN,
        is_verrel_byte,
        false,
    )?;
    let release = string(get(Tag::Release), Tag::Release)?;
    check_field(
        Tag::Release,
        release,
        MAX_RELEASE_LEN,
        is_verrel_byte,
        false,
    )?;
    let epoch = match get(Tag::Epoch) {
        None => 0,
        Some(e) if e.kind == TYPE_INT32 && e.count == 1 => be_u32(e.data, 0),
        Some(_) => return Err(RpmHeaderError::WrongType(Tag::Epoch)),
    };
    let arch = string(get(Tag::Arch), Tag::Arch)?;
    check_field(Tag::Arch, arch, MAX_ARCH_LEN, is_arch_byte, false)?;

    Ok(RpmIdentity {
        name: name.to_string(),
        epoch,
        version: version.to_string(),
        release: release.to_string(),
        arch: arch.to_string(),
    })
}

/// Where the region entry's trailer lies in the store, once the entry has
/// rpm's type and count and the trailer fits inside the store. Nothing in
/// the trailer is read.
fn region_trailer(raw: &[u8], store: &[u8]) -> Result<std::ops::Range<usize>, RpmHeaderError> {
    let (kind, offset, count) = (be_u32(raw, 4), be_u32(raw, 8) as i32, be_u32(raw, 12));
    if kind != REGION_TAG_TYPE || count as usize != REGION_TRAILER_LEN {
        return Err(RpmHeaderError::BadRegion);
    }
    let out_of_bounds = RpmHeaderError::OutOfBounds {
        tag: TAG_HEADERIMMUTABLE,
    };
    let start = usize::try_from(offset).map_err(|_| out_of_bounds)?;
    let end = start
        .checked_add(REGION_TRAILER_LEN)
        .filter(|end| *end <= store.len())
        .ok_or(out_of_bounds)?;
    Ok(start..end)
}

/// An index entry whose data lies inside the store and starts no earlier
/// than `min_start`, with rpm's rules on type and count. The order of the
/// checks matters: the start is held to `min_start` before any string is
/// scanned, which is what bounds the scanning (see [`decode`]).
fn checked_entry(
    tag: i32,
    kind: u32,
    offset: i32,
    count: u32,
    store: &[u8],
    min_start: usize,
) -> Result<Entry<'_>, RpmHeaderError> {
    let out_of_bounds = RpmHeaderError::OutOfBounds { tag };
    // `None` for the string types, whose length is found by scanning.
    let width: Option<u64> = match kind {
        TYPE_CHAR | TYPE_INT8 | TYPE_BIN => Some(1),
        TYPE_INT16 => Some(2),
        TYPE_INT32 => Some(4),
        TYPE_INT64 => Some(8),
        TYPE_STRING | TYPE_STRING_ARRAY | TYPE_I18NSTRING => None,
        _ => return Err(RpmHeaderError::UnknownType { tag, kind }),
    };
    // rpm's `hdrchkCount`, and a STRING is always exactly one.
    if count == 0 || u64::from(count) > store.len() as u64 || (kind == TYPE_STRING && count != 1) {
        return Err(RpmHeaderError::BadCount { tag, count });
    }
    let start = usize::try_from(offset).map_err(|_| out_of_bounds)?;
    let rest = store.get(start..).ok_or(out_of_bounds)?;
    if start < min_start {
        return Err(RpmHeaderError::Overlap { tag });
    }
    let len = match width {
        Some(width) => {
            let len = u64::from(count) * width;
            if len > rest.len() as u64 {
                return Err(out_of_bounds);
            }
            len as usize
        }
        None => strings_len(rest, count).ok_or(RpmHeaderError::Unterminated { tag })?,
    };
    Ok(Entry {
        kind,
        count,
        data: &rest[..len],
        start,
        end: start + len,
    })
}

/// The length of `count` NUL-terminated strings at the start of `bytes`,
/// NULs included, or `None` when `bytes` ends first. Visits each byte of
/// the result once, and on `None` each byte of `bytes` once.
fn strings_len(bytes: &[u8], count: u32) -> Option<usize> {
    let mut len = 0usize;
    for _ in 0..count {
        let nul = bytes.get(len..)?.iter().position(|b| *b == 0)?;
        len += nul + 1;
    }
    Some(len)
}

/// A STRING tag's value, without its NUL.
fn string(entry: Option<Entry<'_>>, tag: Tag) -> Result<&str, RpmHeaderError> {
    let entry = entry.ok_or(RpmHeaderError::MissingTag(tag))?;
    if entry.kind != TYPE_STRING {
        return Err(RpmHeaderError::WrongType(tag));
    }
    // A STRING's data is one string ending at its NUL, as
    // [`checked_entry`] measured it.
    let value = entry.data.strip_suffix(&[0]).unwrap_or(entry.data);
    std::str::from_utf8(value).map_err(|_| RpmHeaderError::ForbiddenCharacter(tag))
}

/// rpmbuild's character rules (`rpmCharCheck` in rpm's
/// `build/parsePreamble.cc`): a name, version or release with any other
/// byte, or with `..` in it, is refused, and so is a name that does not
/// start with a letter, a digit or `_`.
///
/// Two rules here are inspectah's stricter policy, not rpm's. rpmbuild
/// also permits `%`, `{` and `}` in all three, warning only that they may
/// be an unexpanded macro; they are refused here, since a version that
/// carries one is almost surely a packaging mistake and these characters
/// mean something to a shell and to rpm's own macro expansion. And
/// rpmbuild does not check arch at all; it takes the arch from rpm's
/// configuration, whose names are letters, digits and `_` (the obsolete
/// `hppa1.0` to `hppa2.0` aside), so that is the rule here, which also
/// keeps the `.` in `name.arch` unambiguous.
///
/// The length is checked first, against `max`, so nothing over a limit
/// is scanned further or copied.
fn check_field(
    tag: Tag,
    value: &str,
    max: usize,
    allowed: fn(u8) -> bool,
    is_name: bool,
) -> Result<(), RpmHeaderError> {
    if value.len() > max {
        return Err(RpmHeaderError::TooLong { tag, max });
    }
    let bytes = value.as_bytes();
    let Some(first) = bytes.first() else {
        return Err(RpmHeaderError::Empty(tag));
    };
    if !bytes.iter().all(|b| allowed(*b))
        || value.contains("..")
        || (is_name && !(first.is_ascii_alphanumeric() || *first == b'_'))
    {
        return Err(RpmHeaderError::ForbiddenCharacter(tag));
    }
    Ok(())
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+')
}

fn is_verrel_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'~' | b'^')
}

fn is_arch_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// A big-endian `u16` at `at`. Callers pass offsets inside fixed-size
/// buffers or offsets already held to the store.
fn be_u16(bytes: &[u8], at: usize) -> u16 {
    let mut out = [0u8; 2];
    if let Some(src) = bytes.get(at..at.saturating_add(2)) {
        out.copy_from_slice(src);
    }
    u16::from_be_bytes(out)
}

/// A big-endian `u32` at `at`, as [`be_u16`].
fn be_u32(bytes: &[u8], at: usize) -> u32 {
    let mut out = [0u8; 4];
    if let Some(src) = bytes.get(at..at.saturating_add(4)) {
        out.copy_from_slice(src);
    }
    u32::from_be_bytes(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::rpm::{TestRpm, TestValue};

    fn read(bytes: &[u8]) -> Result<RpmIdentity, RpmHeaderError> {
        read_identity(bytes)
    }

    /// Where the main header starts: the second header magic.
    fn main_header_at(bytes: &[u8]) -> usize {
        let mut found = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == HEADER_MAGIC)
            .map(|(i, _)| i);
        found.next().expect("a signature header");
        found.next().expect("a main header")
    }

    fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }

    fn get_u32(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    /// The byte offset of field `field` (0 tag, 1 type, 2 offset, 3
    /// count) of the main header's index entry for `tag`.
    fn field_of(bytes: &[u8], tag: i32, field: usize) -> usize {
        let main = main_header_at(bytes);
        let first = main + HEADER_INTRO_LEN as usize;
        (0..get_u32(bytes, main + 8) as usize)
            .map(|n| first + n * INDEX_ENTRY_LEN as usize)
            .find(|at| bytes[*at..*at + 4] == tag.to_be_bytes())
            .map(|at| at + field * 4)
            .expect("an entry for the tag")
    }

    /// The main header's store size.
    fn store_len(bytes: &[u8]) -> u32 {
        get_u32(bytes, main_header_at(bytes) + 12)
    }

    /// A tag no part of the reader decodes.
    const UNUSED_TAG: i32 = 5000;

    fn package() -> TestRpm {
        TestRpm::new("frobnicate", "2.4.1", "3.el9", "x86_64")
    }

    #[test]
    fn a_binary_rpm_reads_its_identity() {
        let got = read(&package().bytes()).unwrap();
        assert_eq!(got.name(), "frobnicate");
        assert_eq!(got.epoch(), 0);
        assert_eq!(got.version(), "2.4.1");
        assert_eq!(got.release(), "3.el9");
        assert_eq!(got.arch(), "x86_64");
        assert_eq!(got.evr(), "2.4.1-3.el9");
        assert_eq!(got.to_string(), "frobnicate-2.4.1-3.el9.x86_64");

        let with_epoch = read(&package().epoch(2).payload(b"payload").bytes()).unwrap();
        assert_eq!(with_epoch.epoch(), 2);
        assert_eq!(with_epoch.evr(), "2:2.4.1-3.el9");
        assert_eq!(with_epoch.to_string(), "frobnicate-2:2.4.1-3.el9.x86_64");

        // An explicit epoch of 0 reads as none, as rpm reads it.
        assert_eq!(
            read(&package().epoch(0).bytes()).unwrap().evr(),
            "2.4.1-3.el9"
        );
    }

    /// Packages rpmbuild wrote, independent of `test_support::rpm` (see
    /// `testdata/rpm/README`), with the identity `rpm -qp` recorded.
    const RPMBUILD_NOARCH: &[u8] =
        include_bytes!("../testdata/rpm/inspectah-fixture-noarch-1.2.3-4.noarch.rpm");
    const RPMBUILD_EPOCH: &[u8] =
        include_bytes!("../testdata/rpm/inspectah-fixture-1.2.3-4.aarch64.rpm");
    const RPMBUILD_SOURCE: &[u8] =
        include_bytes!("../testdata/rpm/inspectah-fixture-1.2.3-4.src.rpm");

    #[test]
    fn packages_rpmbuild_wrote_read_as_rpm_reads_them() {
        let cases = [
            (
                RPMBUILD_NOARCH,
                ("inspectah-fixture-noarch", 0, "1.2.3", "4", "noarch"),
            ),
            (
                RPMBUILD_EPOCH,
                ("inspectah-fixture", 7, "1.2.3", "4", "aarch64"),
            ),
        ];
        for (bytes, (name, epoch, version, release, arch)) in cases {
            let got = read(bytes).unwrap();
            assert_eq!(
                (
                    got.name(),
                    got.epoch(),
                    got.version(),
                    got.release(),
                    got.arch()
                ),
                (name, epoch, version, release, arch)
            );
        }
        assert_eq!(read(RPMBUILD_SOURCE), Err(RpmHeaderError::SourcePackage));
    }

    #[test]
    fn a_scanned_epoch_reads_as_rpm_counts_it() {
        let cases = [
            ("", Some(0), "1.0-1"),
            ("(none)", Some(0), "1.0-1"),
            ("0", Some(0), "1.0-1"),
            ("2", Some(2), "2:1.0-1"),
            ("x", None, "x:1.0-1"),
        ];
        for (epoch, number, evr) in cases {
            assert_eq!(epoch_number(epoch), number, "{epoch:?}");
            assert_eq!(scanned_evr(epoch, "1.0", "1"), evr, "{epoch:?}");
        }
    }

    #[test]
    fn the_read_stops_at_the_end_of_the_main_header() {
        let bytes = package().payload(b"the payload").bytes();
        let mut cursor = std::io::Cursor::new(&bytes);
        read_identity(&mut cursor).unwrap();
        assert_eq!(&bytes[cursor.position() as usize..], b"the payload");
    }

    #[test]
    fn a_source_rpm_is_refused() {
        assert_eq!(
            read(&package().source().bytes()),
            Err(RpmHeaderError::SourcePackage)
        );
        assert_eq!(
            read(&package().without_source_rpm().bytes()),
            Err(RpmHeaderError::SourcePackage)
        );
        // rpm gives the SOURCEPACKAGE marker precedence over a binary lead
        // and a SOURCERPM.
        assert_eq!(
            read(&package().source_package_marker().bytes()),
            Err(RpmHeaderError::SourcePackage)
        );
    }

    #[test]
    fn a_truncated_file_is_refused_at_every_length() {
        let bytes = package().bytes();
        for len in 0..bytes.len() {
            assert_eq!(
                read(&bytes[..len]),
                Err(RpmHeaderError::Truncated),
                "cut at {len}"
            );
        }
    }

    #[test]
    fn files_that_are_not_rpms_are_refused() {
        assert_eq!(read(b""), Err(RpmHeaderError::Truncated));
        let mut text = b"#!/bin/sh\necho this is not an rpm\n".repeat(8);
        assert_eq!(read(&text), Err(RpmHeaderError::NotRpm));
        text.truncate(LEAD_LEN - 1);
        assert_eq!(read(&text), Err(RpmHeaderError::Truncated));

        let mut bytes = package().bytes();
        bytes[LEAD_TYPE_AT + 1] = 7;
        assert_eq!(read(&bytes), Err(RpmHeaderError::NotRpm));

        let mut bytes = package().bytes();
        bytes[LEAD_SIGTYPE_AT + 1] = 1;
        assert_eq!(read(&bytes), Err(RpmHeaderError::UnsupportedSignature(1)));

        let mut bytes = package().bytes();
        bytes[LEAD_LEN] ^= 0xff;
        assert_eq!(
            read(&bytes),
            Err(RpmHeaderError::BadHeaderMagic(Section::Signature))
        );

        let mut bytes = package().bytes();
        let main = main_header_at(&bytes);
        bytes[main] ^= 0xff;
        assert_eq!(
            read(&bytes),
            Err(RpmHeaderError::BadHeaderMagic(Section::Main))
        );
    }

    #[test]
    fn absurd_counts_and_sizes_are_refused_before_anything_is_read() {
        // Each is refused by its cap, not by running out of bytes: the
        // file is the size it was.
        let cases: [(Section, usize, u32, RpmHeaderError); 5] = [
            (
                Section::Signature,
                8,
                MAX_SIGNATURE_ENTRIES + 1,
                RpmHeaderError::TooManyEntries {
                    section: Section::Signature,
                    count: MAX_SIGNATURE_ENTRIES + 1,
                },
            ),
            (
                Section::Signature,
                8,
                u32::MAX,
                RpmHeaderError::TooManyEntries {
                    section: Section::Signature,
                    count: u32::MAX,
                },
            ),
            (
                Section::Signature,
                12,
                u32::MAX,
                RpmHeaderError::StoreTooLarge {
                    section: Section::Signature,
                    size: u32::MAX,
                },
            ),
            (
                Section::Main,
                8,
                MAX_ENTRIES + 1,
                RpmHeaderError::TooManyEntries {
                    section: Section::Main,
                    count: MAX_ENTRIES + 1,
                },
            ),
            (
                Section::Main,
                12,
                MAX_STORE_BYTES + 1,
                RpmHeaderError::StoreTooLarge {
                    section: Section::Main,
                    size: MAX_STORE_BYTES + 1,
                },
            ),
        ];
        for (section, field_at, value, want) in cases {
            let mut bytes = package().bytes();
            let header = match section {
                Section::Signature => LEAD_LEN,
                Section::Main => main_header_at(&bytes),
            };
            put_u32(&mut bytes, header + field_at, value);
            assert_eq!(read(&bytes), Err(want), "{section} at {field_at}");
        }
    }

    #[test]
    fn entries_pointing_outside_the_store_are_refused() {
        let name_tag = Tag::Name.number();
        let mut past = package().bytes();
        let at = field_of(&past, name_tag, 2);
        put_u32(&mut past, at, 10_000);
        assert_eq!(
            read(&past),
            Err(RpmHeaderError::OutOfBounds { tag: name_tag })
        );

        let mut negative = package().bytes();
        let at = field_of(&negative, name_tag, 2);
        put_u32(&mut negative, at, (-4i32) as u32);
        assert_eq!(
            read(&negative),
            Err(RpmHeaderError::OutOfBounds { tag: name_tag })
        );

        // EPOCH is an INT32: a count no larger than the store whose bytes
        // still run past it, and one larger than the store, which rpm
        // refuses before looking at the data.
        let epoch_tag = Tag::Epoch.number();
        let mut bytes = package().epoch(1).bytes();
        let count = store_len(&bytes);
        let at = field_of(&bytes, epoch_tag, 3);
        put_u32(&mut bytes, at, count);
        assert_eq!(
            read(&bytes),
            Err(RpmHeaderError::OutOfBounds { tag: epoch_tag })
        );
        let mut bytes = package().epoch(1).bytes();
        let at = field_of(&bytes, epoch_tag, 3);
        put_u32(&mut bytes, at, u32::MAX);
        assert_eq!(
            read(&bytes),
            Err(RpmHeaderError::BadCount {
                tag: epoch_tag,
                count: u32::MAX
            })
        );

        // An entry this does not decode is still held to the store.
        let mut unknown = package().bytes();
        let at = field_of(&unknown, name_tag, 0);
        put_u32(&mut unknown, at, UNUSED_TAG as u32);
        let at = field_of(&unknown, UNUSED_TAG, 2);
        put_u32(&mut unknown, at, 10_000);
        assert_eq!(
            read(&unknown),
            Err(RpmHeaderError::OutOfBounds { tag: UNUSED_TAG })
        );

        let mut kind = package().bytes();
        let at = field_of(&kind, name_tag, 1);
        put_u32(&mut kind, at, 42);
        assert_eq!(
            read(&kind),
            Err(RpmHeaderError::UnknownType {
                tag: name_tag,
                kind: 42
            })
        );
    }

    /// Drop the last byte of the main header's store, and the file's last
    /// byte with it: the NUL of the store's last string when the header
    /// has no region.
    fn cut_last_store_byte(mut bytes: Vec<u8>) -> Vec<u8> {
        let size_at = main_header_at(&bytes) + 12;
        let size = get_u32(&bytes, size_at);
        put_u32(&mut bytes, size_at, size - 1);
        bytes.pop();
        bytes
    }

    #[test]
    fn malformed_tags_are_refused() {
        // Without a region the last string in the store is SOURCERPM.
        let bytes = cut_last_store_byte(package().without_region().bytes());
        assert_eq!(
            read(&bytes),
            Err(RpmHeaderError::Unterminated {
                tag: Tag::SourceRpm.number()
            })
        );

        let mut missing = package().bytes();
        let at = field_of(&missing, Tag::Release.number(), 0);
        put_u32(&mut missing, at, UNUSED_TAG as u32);
        assert_eq!(
            read(&missing),
            Err(RpmHeaderError::MissingTag(Tag::Release))
        );

        let mut twice = package().bytes();
        let at = field_of(&twice, Tag::Release.number(), 0);
        put_u32(&mut twice, at, Tag::Version.number() as u32);
        assert_eq!(
            read(&twice),
            Err(RpmHeaderError::DuplicateTag(Tag::Version))
        );

        let mut wrong = package().bytes();
        let at = field_of(&wrong, Tag::Name.number(), 1);
        put_u32(&mut wrong, at, TYPE_BIN);
        assert_eq!(read(&wrong), Err(RpmHeaderError::WrongType(Tag::Name)));
    }

    #[test]
    fn every_entry_is_checked_as_rpm_checks_it() {
        // Entries this does not decode are held to the rules rpm's
        // `hdrblobVerifyInfo` applies to every entry, so a header rpm
        // refuses is not read here.
        let array = || {
            package().entry(
                UNUSED_TAG,
                TestValue::StrArray(vec!["one".into(), "two".into()]),
            )
        };
        let string = || package().entry(UNUSED_TAG, TestValue::Str("tail".into()));
        assert!(read(&array().bytes()).is_ok());
        assert!(read(&string().bytes()).is_ok());
        assert!(read(&string().without_region().bytes()).is_ok());

        let edit = |rpm: TestRpm, field: usize, value: u32| {
            let mut bytes = rpm.bytes();
            let at = field_of(&bytes, UNUSED_TAG, field);
            put_u32(&mut bytes, at, value);
            bytes
        };
        let array_store = store_len(&array().bytes());
        let cases: Vec<(&str, Vec<u8>, RpmHeaderError)> = vec![
            (
                "an array count no store could hold",
                edit(array(), 3, u32::MAX),
                RpmHeaderError::BadCount {
                    tag: UNUSED_TAG,
                    count: u32::MAX,
                },
            ),
            (
                "an array count past the strings the store holds",
                edit(array(), 3, array_store),
                RpmHeaderError::Unterminated { tag: UNUSED_TAG },
            ),
            (
                "an array of no strings",
                edit(array(), 3, 0),
                RpmHeaderError::BadCount {
                    tag: UNUSED_TAG,
                    count: 0,
                },
            ),
            (
                "an unterminated string",
                cut_last_store_byte(string().without_region().bytes()),
                RpmHeaderError::Unterminated { tag: UNUSED_TAG },
            ),
            (
                "a string with a count other than 1",
                edit(string(), 3, 2),
                RpmHeaderError::BadCount {
                    tag: UNUSED_TAG,
                    count: 2,
                },
            ),
            (
                "the NULL type, which rpm does not accept",
                edit(string(), 1, 0),
                RpmHeaderError::UnknownType {
                    tag: UNUSED_TAG,
                    kind: 0,
                },
            ),
        ];
        for (label, bytes, want) in cases {
            assert_eq!(read(&bytes), Err(want), "{label}");
        }
    }

    #[test]
    fn entries_must_not_overlap() {
        // rpm requires each entry's data to start at or after the end of
        // the entry before it, the region entry aside.
        let mut bytes = package().bytes();
        let name_offset = get_u32(&bytes, field_of(&bytes, Tag::Name.number(), 2));
        let at = field_of(&bytes, Tag::Version.number(), 2);
        put_u32(&mut bytes, at, name_offset);
        assert_eq!(
            read(&bytes),
            Err(RpmHeaderError::Overlap {
                tag: Tag::Version.number()
            })
        );

        // An array claiming one string more than it has runs into the
        // next entry's string, and the next entry is refused.
        const NEXT_TAG: i32 = UNUSED_TAG + 1;
        let mut bytes = package()
            .entry(UNUSED_TAG, TestValue::StrArray(vec!["one".into()]))
            .entry(NEXT_TAG, TestValue::Str("two".into()))
            .bytes();
        let at = field_of(&bytes, UNUSED_TAG, 3);
        put_u32(&mut bytes, at, 2);
        assert_eq!(read(&bytes), Err(RpmHeaderError::Overlap { tag: NEXT_TAG }));
    }

    #[test]
    fn strings_cannot_terminate_in_the_region_trailer() {
        for value in [
            TestValue::Str("tail".into()),
            TestValue::StrArray(vec!["tail".into()]),
        ] {
            let mut bytes = package().entry(UNUSED_TAG, value).bytes();
            assert!(read(&bytes).is_ok());

            let main = main_header_at(&bytes);
            let data = main
                + HEADER_INTRO_LEN as usize
                + get_u32(&bytes, main + 8) as usize * INDEX_ENTRY_LEN as usize;
            let trailer = get_u32(&bytes, field_of(&bytes, TAG_HEADERIMMUTABLE, 2)) as usize;
            bytes[data + trailer - 1] = b'x';

            assert!(read(&bytes).is_err());
        }
    }

    #[test]
    fn the_region_entry_places_its_trailer_as_rpm_requires() {
        let region = |field: usize, value: u32| {
            let mut bytes = package().bytes();
            let at = field_of(&bytes, TAG_HEADERIMMUTABLE, field);
            put_u32(&mut bytes, at, value);
            bytes
        };
        let store = store_len(&package().bytes());
        let region_out = RpmHeaderError::OutOfBounds {
            tag: TAG_HEADERIMMUTABLE,
        };
        let cases = [
            (
                "a type other than binary",
                region(1, TYPE_INT32),
                RpmHeaderError::BadRegion,
            ),
            (
                "a count other than 16",
                region(3, 15),
                RpmHeaderError::BadRegion,
            ),
            (
                "a trailer running past the store",
                region(2, store - 15),
                region_out,
            ),
            ("a negative offset", region(2, (-16i32) as u32), region_out),
            // The trailer moved back one byte takes in SOURCERPM's NUL,
            // the last byte before it.
            (
                "a trailer over an entry's data",
                region(2, store - 17),
                RpmHeaderError::RegionTrailer {
                    tag: Tag::SourceRpm.number(),
                },
            ),
        ];
        for (label, bytes, want) in cases {
            assert_eq!(read(&bytes), Err(want), "{label}");
        }
    }

    #[test]
    fn characters_outside_rpms_set_are_refused() {
        let cases = [
            (
                TestRpm::new("frobnicate", "2.4$(id)", "3.el9", "x86_64"),
                Tag::Version,
            ),
            (
                TestRpm::new("frobnicate", "2.4\n# x", "3.el9", "x86_64"),
                Tag::Version,
            ),
            (
                TestRpm::new("frobnicate", "2.4-1", "3.el9", "x86_64"),
                Tag::Version,
            ),
            (
                TestRpm::new("frobnicate", "2.4", "3 el9", "x86_64"),
                Tag::Release,
            ),
            (
                TestRpm::new("frobnicate", "2.4", "3..el9", "x86_64"),
                Tag::Release,
            ),
            (
                TestRpm::new("frob/nicate", "2.4", "3.el9", "x86_64"),
                Tag::Name,
            ),
            (
                TestRpm::new("-frobnicate", "2.4", "3.el9", "x86_64"),
                Tag::Name,
            ),
            (
                TestRpm::new("frobnicate", "2.4", "3.el9", "x86.64"),
                Tag::Arch,
            ),
            (
                TestRpm::new("frobnicate", "2.4", "3.el9", "x86_64\u{e9}"),
                Tag::Arch,
            ),
        ];
        for (rpm, tag) in cases {
            assert_eq!(
                read(&rpm.bytes()),
                Err(RpmHeaderError::ForbiddenCharacter(tag)),
                "{rpm:?}"
            );
        }
        assert_eq!(
            read(&TestRpm::new("frobnicate", "", "3.el9", "x86_64").bytes()),
            Err(RpmHeaderError::Empty(Tag::Version))
        );
        // What rpm allows, each class at least once.
        let allowed = TestRpm::new(
            "libfoo_bar-c++.devel",
            "1.2~rc1^git3+x",
            "0.1_2.el9",
            "x86_64",
        );
        assert_eq!(
            read(&allowed.bytes()).unwrap().to_string(),
            "libfoo_bar-c++.devel-1.2~rc1^git3+x-0.1_2.el9.x86_64"
        );
    }

    #[test]
    fn fields_over_their_limits_are_refused() {
        let name = "n".repeat(MAX_NAME_LEN);
        let version = "1".repeat(MAX_VERSION_LEN);
        let release = "1".repeat(MAX_RELEASE_LEN);
        let arch = "a".repeat(MAX_ARCH_LEN);
        let at_limits = TestRpm::new(&name, &version, &release, &arch).epoch(u32::MAX);
        let got = read(&at_limits.bytes()).expect("every field at its limit");
        assert_eq!(got.to_string().len(), MAX_IDENTITY_DISPLAY_LEN);

        let over = |s: &str| format!("{s}x");
        let cases = [
            (
                TestRpm::new(&over(&name), "1", "1", "x86_64"),
                Tag::Name,
                MAX_NAME_LEN,
            ),
            (
                TestRpm::new("n", &over(&version), "1", "x86_64"),
                Tag::Version,
                MAX_VERSION_LEN,
            ),
            (
                TestRpm::new("n", "1", &over(&release), "x86_64"),
                Tag::Release,
                MAX_RELEASE_LEN,
            ),
            (
                TestRpm::new("n", "1", "1", &over(&arch)),
                Tag::Arch,
                MAX_ARCH_LEN,
            ),
            // Every character allowed, and megabytes of it.
            (
                TestRpm::new("n", &"1".repeat(2 << 20), "1", "x86_64"),
                Tag::Version,
                MAX_VERSION_LEN,
            ),
        ];
        for (rpm, tag, max) in cases {
            assert_eq!(
                read(&rpm.bytes()),
                Err(RpmHeaderError::TooLong { tag, max }),
                "{tag}"
            );
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(2000))]

        /// No input panics: arbitrary bytes, and a valid package with
        /// bytes overwritten, inserted or cut away anywhere.
        #[test]
        fn no_input_panics(
            random in proptest::collection::vec(proptest::num::u8::ANY, 0..1024),
            edits in proptest::collection::vec(
                (proptest::num::usize::ANY, proptest::num::u8::ANY, 0u8..3),
                1..8,
            ),
            cut in proptest::num::usize::ANY,
        ) {
            let _ = read(&random);
            let mut lead_first = LEAD_MAGIC.to_vec();
            lead_first.extend_from_slice(&random);
            let _ = read(&lead_first);

            let mut bytes = package().epoch(7).payload(b"payload").bytes();
            for (at, value, op) in edits {
                let at = at % (bytes.len() + 1);
                match op {
                    0 if at < bytes.len() => bytes[at] = value,
                    1 => bytes.insert(at, value),
                    _ if at < bytes.len() => {
                        bytes.remove(at);
                    }
                    _ => {}
                }
            }
            let _ = read(&bytes);
            let _ = read(&bytes[..cut % (bytes.len() + 1)]);
        }
    }
}
