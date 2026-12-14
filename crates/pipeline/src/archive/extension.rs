//! The tar extension records [`super::read_archive`] applies itself: GNU
//! long-name and long-link records and PAX headers, each a member of the
//! tar that describes the member after it.
//!
//! The reader walks `tar`'s raw entries and applies these here, instead
//! of using its processed iterator. That works around upstream behaviour
//! in the `tar` crate (0.4.45): the processed iterator
//! (`EntriesFields::next_entry`) reads every extension record into memory
//! with an unbounded `read_to_end` before the caller sees the member it
//! describes, so no member count, size or name check can run on the
//! record, and the crate skips any PAX record it cannot parse. Walking
//! the raw entries, the reader counts each record as a member, checks its
//! size before reading it, checks its own header name, and refuses a PAX
//! body it cannot parse.

use std::path::{Component, Path};

use super::confine::{ArchiveViolation, member_name};

/// The extension records the reader applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtensionKind {
    /// GNU `L`: the next member's name.
    LongName,
    /// GNU `K`: the next member's link target.
    LongLink,
    /// PAX `x`: records for the next member.
    Pax,
}

impl ExtensionKind {
    /// The kind of extension record `entry_type` is, if it is one. A PAX
    /// global header (`g`) is not one: it is refused as an unknown member.
    pub(super) fn of(entry_type: tar::EntryType) -> Option<Self> {
        match entry_type {
            tar::EntryType::GNULongName => Some(Self::LongName),
            tar::EntryType::GNULongLink => Some(Self::LongLink),
            tar::EntryType::XHeader => Some(Self::Pax),
            _ => None,
        }
    }
}

/// An extension record's own header name: no root and no `..`. Its
/// records never land on disk, so it need not be below the top directory,
/// and `.` components pass: GNU tar names its records `././@LongLink`.
pub(super) fn check_record_name(name: &[u8]) -> Result<(), ArchiveViolation> {
    use std::os::unix::ffi::OsStrExt;
    let path = Path::new(std::ffi::OsStr::from_bytes(name));
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => {
                return Err(ArchiveViolation::AbsolutePath(member_name(path)));
            }
            Component::ParentDir => {
                return Err(ArchiveViolation::PathTraversal(member_name(path)));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

/// What the PAX records the reader acts on said.
#[derive(Debug, Default)]
struct Pax {
    path: Option<Vec<u8>>,
    linkpath: Option<Vec<u8>>,
    size: Option<u64>,
    /// A `GNU.sparse.*` record: the member is a PAX sparse file.
    sparse: bool,
}

/// Parse a PAX header's body, every record of it: `<length> <key>=<value>\n`,
/// where `<length>` counts the whole record. A record that does not parse,
/// an empty key, a `size` that is not a decimal number, or a repeated
/// `path`, `linkpath` or `size` is refused.
fn parse_pax(body: &[u8]) -> Result<Pax, String> {
    let mut pax = Pax::default();
    let mut rest = body;
    while !rest.is_empty() {
        let space = rest
            .iter()
            .position(|b| *b == b' ')
            .ok_or("a PAX record has no length")?;
        let digits = &rest[..space];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return Err("a PAX record's length is not a number".into());
        }
        let len: usize = std::str::from_utf8(digits)
            .ok()
            .and_then(|d| d.parse().ok())
            .ok_or("a PAX record's length is out of range")?;
        if len <= space + 1 || len > rest.len() {
            return Err("a PAX record's length does not fit its header".into());
        }
        let (record, after) = rest.split_at(len);
        let Some((b'\n', key_value)) = record[space + 1..].split_last() else {
            return Err("a PAX record does not end at its length".into());
        };
        let eq = key_value
            .iter()
            .position(|b| *b == b'=')
            .ok_or("a PAX record has no '='")?;
        let (key, value) = (&key_value[..eq], &key_value[eq + 1..]);
        if key.is_empty() {
            return Err("a PAX record has an empty key".into());
        }
        let once = |slot_set: bool| {
            if slot_set {
                Err(format!(
                    "a PAX header repeats its {} record",
                    String::from_utf8_lossy(key)
                ))
            } else {
                Ok(())
            }
        };
        match key {
            b"path" => {
                once(pax.path.is_some())?;
                pax.path = Some(value.to_vec());
            }
            b"linkpath" => {
                once(pax.linkpath.is_some())?;
                pax.linkpath = Some(value.to_vec());
            }
            b"size" => {
                once(pax.size.is_some())?;
                let size = (!value.is_empty() && value.iter().all(u8::is_ascii_digit))
                    .then(|| std::str::from_utf8(value).ok()?.parse().ok())
                    .flatten()
                    .ok_or("a PAX size record is not a decimal number")?;
                pax.size = Some(size);
            }
            k if k.starts_with(b"GNU.sparse.") => pax.sparse = true,
            _ => {}
        }
        rest = after;
    }
    Ok(pax)
}

/// The extension records read ahead of the member they describe.
#[derive(Debug, Default)]
pub(super) struct Pending {
    long_name: Option<Vec<u8>>,
    long_link: Option<Vec<u8>>,
    pax: Option<Pax>,
}

/// What the extension records before one member say of it.
#[derive(Debug)]
pub(super) struct Described {
    /// Its name, from a long-name record or a PAX `path`.
    pub(super) name: Option<Vec<u8>>,
    /// Its link target, from a long-link record or a PAX `linkpath`.
    pub(super) link: Option<Vec<u8>>,
    /// A PAX `size`.
    pub(super) size: Option<u64>,
    /// Whether a PAX record marks it a sparse file.
    pub(super) sparse: bool,
}

impl Pending {
    /// Keep one record's body for the next member. A second record of one
    /// kind for one member is refused, as `tar` refuses it.
    pub(super) fn add(&mut self, kind: ExtensionKind, body: Vec<u8>) -> Result<(), String> {
        let twice = |what: &str| Err(format!("two {what} records describe one member"));
        match kind {
            ExtensionKind::LongName if self.long_name.is_some() => twice("long-name"),
            ExtensionKind::LongLink if self.long_link.is_some() => twice("long-link"),
            ExtensionKind::Pax if self.pax.is_some() => twice("PAX"),
            ExtensionKind::LongName => {
                self.long_name = Some(gnu_string(body));
                Ok(())
            }
            ExtensionKind::LongLink => {
                self.long_link = Some(gnu_string(body));
                Ok(())
            }
            ExtensionKind::Pax => {
                self.pax = Some(parse_pax(&body)?);
                Ok(())
            }
        }
    }

    /// Whether no record is waiting for a member.
    pub(super) fn is_empty(&self) -> bool {
        self.long_name.is_none() && self.long_link.is_none() && self.pax.is_none()
    }

    /// What the records say of the member that follows them. A long name
    /// and a PAX `path`, or a long link name and a PAX `linkpath`, are two
    /// answers to one question, which readers settle differently, so both
    /// together are refused.
    pub(super) fn finish(self) -> Result<Described, String> {
        let pax = self.pax.unwrap_or_default();
        let one = |gnu: Option<Vec<u8>>, pax: Option<Vec<u8>>, what: &str| match (gnu, pax) {
            (Some(_), Some(_)) => Err(format!(
                "a GNU record and a PAX record both give one member's {what}"
            )),
            (gnu, pax) => Ok(gnu.or(pax)),
        };
        Ok(Described {
            name: one(self.long_name, pax.path, "name")?,
            link: one(self.long_link, pax.linkpath, "link target")?,
            size: pax.size,
            sparse: pax.sparse,
        })
    }
}

/// A GNU long-name or long-link body without the one NUL that terminates
/// it, as `tar` reads it. Any other NUL stays, for the caller to refuse.
fn gnu_string(mut body: Vec<u8>) -> Vec<u8> {
    if body.last() == Some(&0) {
        body.pop();
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pax_reads_the_records_it_acts_on() {
        let body = b"16 path=T/a/b/c\n19 linkpath=/usr/x\n11 size=42\n13 mtime=1.5\n";
        let pax = parse_pax(body).unwrap();
        assert_eq!(pax.path.as_deref(), Some(&b"T/a/b/c"[..]));
        assert_eq!(pax.linkpath.as_deref(), Some(&b"/usr/x"[..]));
        assert_eq!(pax.size, Some(42));
        assert!(!pax.sparse);
        assert!(parse_pax(b"").unwrap().path.is_none());
    }
}
