//! A fleet's unmanaged payload store (convergence spec § 6.2, "Where a
//! fleet's bytes come from").
//!
//! The aggregate command reads each input tarball's unmanaged payload
//! entries beside its snapshot. A host holds a keyed row's bytes when its
//! tarball's regular-file entry at `<dir>/<path>` hashes, by SHA-256, to
//! the row's key, where `<dir>` is the directory the bundler staged the row
//! in ([`payload_dir`]: `unmanaged/`, or `base-links/` under a directory
//! the base holds as a link); an entry that hashes to anything else is a
//! warning naming the host and the path, and is not held. Each held key's
//! bytes are kept once, named by their digest, from the first input that
//! holds them: the command reads its inputs in hostname order. The
//! aggregate tarball carries the keys its snapshot offers under
//! [`FLEET_PAYLOAD_STORE_DIR`], and
//! [`crate::render::unmanaged::stage_fleet_unmanaged`] stages the fleet's
//! payloads from there, in the same directories.
//!
//! The command reads each input's cached repo-less RPMs in the same pass:
//! the regular file at `repoless-packages/<name>` for each name the
//! input's snapshot carries ([`carried_cached_rpms`]). The scan records no
//! digest for one, so a name is held from the first input that holds it,
//! its bytes kept under their digest like a keyed payload's; a later input
//! whose copy differs is a warning, and its copy is not kept. A package
//! whose RPM no input held is recorded as not cached before the merge
//! ([`PayloadStore::record_held`]), so the fleet's Containerfile names no
//! file the aggregate does not carry, and
//! [`PayloadStore::write_fleet_rpms`] writes the fleet's
//! `repoless-packages/`.
//!
//! The input is untrusted. Nothing here writes at a path taken from it: a
//! store file is named by the digest computed over its bytes. The input
//! is read through the shared reader ([`read_archive`]), so every member
//! passes its rules and limits: a member the reader refuses refuses the
//! whole input, and a read past a limit is an error the aggregate command
//! fails on, not a warning.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use inspectah_core::snapshot::InspectionSnapshot;
use sha2::{Digest, Sha256};

use crate::archive::{
    ArchiveError, ArchiveLimits, Member, confined_rel, create_confined_dir, error_text,
    read_archive,
};
use crate::render::configtree::unmanaged_file_withheld;
use crate::render::repoless::{REPOLESS_DIR, cached_rpm_name, carried_cached_rpms};
use crate::render::unmanaged::payload_dir;
use inspectah_core::types::verified_upload::VerifiedUploads;

/// Where a fleet's held payloads are kept, under an export root, one file
/// per key named by the key.
pub const FLEET_PAYLOAD_STORE_DIR: &str = "aggregate/unmanaged";

/// The mode store files are written with, by the aggregate command and
/// by refine's export of a fleet, which carries the store.
pub const STORE_FILE_MODE: u32 = 0o644;

/// The prefix of a store file still being written.
const INCOMING_PREFIX: &str = ".incoming-";

/// Why an input's payload was not held. Each names the input (the
/// aggregate command passes the host and the tarball's path, since host
/// labels need not be unique); the command prints it as a warning, and
/// `--strict` refuses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadWarning {
    /// The regular-file entry at a keyed row's path hashes to something
    /// other than the row's key.
    DigestMismatch { host: String, path: String },
    /// The entry at a keyed row's path is a directory or a link, not a
    /// regular file. The reader refuses any other kind of member.
    NotRegular {
        host: String,
        path: String,
        kind: &'static str,
    },
    /// The input's payloads were not read at all: the reader refused it,
    /// short of a limit, or the store could not be written. Nothing from
    /// it is held.
    InputRefused { host: String, reason: String },
    /// The input's snapshot names a cached repo-less RPM its tarball does
    /// not hold under `repoless-packages/`.
    RpmNotInInput { host: String, name: String },
    /// The entry at a cached RPM's name is not a regular file.
    RpmNotRegular {
        host: String,
        name: String,
        kind: &'static str,
    },
    /// The input's cached RPM differs from the copy an earlier input holds
    /// under the same name, which is the one carried.
    RpmDiffers { host: String, name: String },
}

impl std::fmt::Display for PayloadWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DigestMismatch { host, path } => write!(
                f,
                "the unmanaged payload {path} in the tarball of {host} does not match the digest \
                 its snapshot records; it is not carried"
            ),
            Self::NotRegular { host, path, kind } => write!(
                f,
                "the unmanaged payload {path} in the tarball of {host} is a {kind}, not a regular \
                 file; it is not carried"
            ),
            Self::InputRefused { host, reason } => write!(
                f,
                "the unmanaged payloads and cached RPMs in the tarball of {host} were not read \
                 ({reason}); none of them is carried"
            ),
            Self::RpmNotInInput { host, name } => write!(
                f,
                "the cached RPM {name} that the snapshot of {host} names is not in its tarball; \
                 it is not carried from that input"
            ),
            Self::RpmNotRegular { host, name, kind } => write!(
                f,
                "the cached RPM {name} in the tarball of {host} is a {kind}, not a regular file; \
                 it is not carried from that input"
            ),
            Self::RpmDiffers { host, name } => write!(
                f,
                "the cached RPM {name} in the tarball of {host} differs from the copy an earlier \
                 input holds under that name; the earlier copy is carried"
            ),
        }
    }
}

/// `s` with each control character replaced, for a message naming a path
/// an input supplied.
pub(crate) fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// What a member that is not a regular file is called in a warning.
fn kind_name(member: &Member<'_>) -> &'static str {
    match member {
        Member::Symlink { .. } => "symbolic link",
        Member::Directory { .. } => "directory",
        Member::Regular { .. } => "regular file",
    }
}

/// Why one input's payload read stopped.
enum ReadFailure {
    /// The reader's error: a limit fails the run, the rest refuse the input.
    Archive(ArchiveError),
    /// The payload store could not be written.
    Store(String),
}

impl From<ArchiveError> for ReadFailure {
    fn from(e: ArchiveError) -> Self {
        Self::Archive(e)
    }
}

/// A store write failure, as a read failure.
fn store_error(e: io::Error) -> ReadFailure {
    ReadFailure::Store(format!("the payload store cannot be written: {e}"))
}

/// SHA-256 of everything `from` yields, in lowercase hex, written to `to`
/// as it is read.
fn copy_hashing(from: &mut (impl Read + ?Sized), to: &mut impl Write) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        to.write_all(&buf[..n])?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// One keyed row of an input's snapshot: its key and its path as recorded.
struct KeyedRow<'a> {
    key: &'a str,
    path: &'a str,
}

/// A payload one input held, kept once that input's read completes.
struct Held {
    key: String,
    /// The file it was written to, or `None` when the key was already in
    /// the store or held earlier in this input.
    incoming: Option<PathBuf>,
}

/// A cached RPM one input held, kept once that input's read completes.
struct HeldRpm {
    name: String,
    digest: String,
    incoming: PathBuf,
}

/// The bytes of every key an input held, named by the key, and of every
/// cached RPM, named by its digest.
pub struct PayloadStore {
    dir: PathBuf,
    held: BTreeSet<String>,
    /// Each cached RPM an input held, by its name under
    /// `repoless-packages/`, with the digest of the copy kept.
    rpms: BTreeMap<String, String>,
    written: u64,
}

impl PayloadStore {
    /// A store in `dir`, an empty directory this process alone writes (a
    /// fresh temporary directory).
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            held: BTreeSet::new(),
            rpms: BTreeMap::new(),
            written: 0,
        }
    }

    /// Whether an input held bytes whose SHA-256 is `key`.
    pub fn holds(&self, key: &str) -> bool {
        self.held.contains(key)
    }

    /// Read `tarball`'s payload entries at the staged paths
    /// ([`payload_dir`]) of `snap`'s keyed rows, holding each whose bytes
    /// hash to its row's key, and its `repoless-packages/` entries at the
    /// names of the cached RPMs `snap` carries, holding each name not
    /// already held. `host` names the input in the warnings returned; it
    /// should find the tarball, not only the host. The tarball is held to
    /// [`ArchiveLimits::SCAN`].
    pub fn read_input(
        &mut self,
        tarball: &Path,
        snap: &InspectionSnapshot,
        host: &str,
    ) -> Result<Vec<PayloadWarning>, ArchiveError> {
        self.read_input_with_limits(tarball, snap, host, &ArchiveLimits::SCAN)
    }

    /// [`Self::read_input`] with the tarball held to `limits`. A read past
    /// a limit is `Err`, with nothing from the input held; any other
    /// refusal is a [`PayloadWarning::InputRefused`].
    pub fn read_input_with_limits(
        &mut self,
        tarball: &Path,
        snap: &InspectionSnapshot,
        host: &str,
        limits: &ArchiveLimits,
    ) -> Result<Vec<PayloadWarning>, ArchiveError> {
        let mut held = Vec::new();
        let mut held_rpms = Vec::new();
        let outcome = self
            .read_entries(tarball, snap, host, limits, &mut held, &mut held_rpms)
            .and_then(|warnings| {
                self.commit(held, held_rpms)
                    .map(|()| warnings)
                    .map_err(ReadFailure::Store)
            });
        match outcome {
            Ok(warnings) => Ok(warnings),
            Err(failure) => {
                self.discard_incoming();
                let reason = match failure {
                    ReadFailure::Archive(e @ ArchiveError::Limit { .. }) => return Err(e),
                    ReadFailure::Archive(e) => error_text(&e),
                    ReadFailure::Store(reason) => reason,
                };
                Ok(vec![PayloadWarning::InputRefused {
                    host: printable(host),
                    reason: printable(&reason),
                }])
            }
        }
    }

    /// Every member of `tarball`, held into `held` or warned about. An
    /// `Err` refuses the input.
    fn read_entries(
        &mut self,
        tarball: &Path,
        snap: &InspectionSnapshot,
        host: &str,
        limits: &ArchiveLimits,
        held: &mut Vec<Held>,
        held_rpms: &mut Vec<HeldRpm>,
    ) -> Result<Vec<PayloadWarning>, ReadFailure> {
        // Keyed rows by their entry path below the tarball's top-level
        // directory, compared by component: the row's path under the
        // directory the bundler staged it in ([`payload_dir`]). A row whose
        // path is not all ordinary components can match no entry.
        let keyed: BTreeMap<PathBuf, KeyedRow<'_>> = snap
            .unmanaged_files
            .iter()
            .flat_map(|s| &s.items)
            .filter(|f| !f.content_hash.is_empty())
            .filter_map(|f| {
                let rel = confined_rel(f.path.trim_start_matches('/')).ok()?;
                Some((
                    Path::new(payload_dir(snap, f))
                        .join(rel.as_path())
                        .components()
                        .collect(),
                    KeyedRow {
                        key: &f.content_hash,
                        path: &f.path,
                    },
                ))
            })
            .collect();
        // The cached RPMs the input's tarball holds: the ones the scan
        // stages, and refine's export carries, for this snapshot.
        let wanted_rpms = carried_cached_rpms(snap, &VerifiedUploads::new());
        let mut seen_rpms: BTreeSet<String> = BTreeSet::new();

        // The reader refuses a repeated member, so each path below is
        // visited once.
        let mut warnings = Vec::new();
        read_archive(tarball, limits, |member| -> Result<(), ReadFailure> {
            let below = member.rel().as_path();
            if let Ok(rpm) = below.strip_prefix(REPOLESS_DIR) {
                let name = rpm.to_string_lossy();
                if !wanted_rpms.contains(name.as_ref()) {
                    return Ok(());
                }
                let name = name.into_owned();
                seen_rpms.insert(name.clone());
                let Member::Regular { data, .. } = member else {
                    warnings.push(PayloadWarning::RpmNotRegular {
                        host: printable(host),
                        name,
                        kind: kind_name(&member),
                    });
                    return Ok(());
                };
                // A read failure here is the reader's to report.
                if let Some(kept) = self.rpms.get(&name) {
                    let digest = copy_hashing(data, &mut io::sink()).map_err(store_error)?;
                    if digest != *kept {
                        warnings.push(PayloadWarning::RpmDiffers {
                            host: printable(host),
                            name,
                        });
                    }
                    return Ok(());
                }
                let incoming = self.dir.join(format!("{INCOMING_PREFIX}{}", self.written));
                self.written += 1;
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(STORE_FILE_MODE)
                    .open(&incoming)
                    .map_err(store_error)?;
                let digest = copy_hashing(data, &mut out).map_err(store_error)?;
                held_rpms.push(HeldRpm {
                    name,
                    digest,
                    incoming,
                });
                return Ok(());
            }
            let Some(row) = keyed.get(below) else {
                return Ok(());
            };
            let Member::Regular { data, .. } = member else {
                warnings.push(PayloadWarning::NotRegular {
                    host: printable(host),
                    path: printable(row.path),
                    kind: kind_name(&member),
                });
                return Ok(());
            };

            let known =
                self.held.contains(row.key) || held.iter().any(|h| h.key.as_str() == row.key);
            let (digest, incoming) = if known {
                let digest = copy_hashing(data, &mut io::sink()).map_err(store_error)?;
                (digest, None)
            } else {
                let incoming = self.dir.join(format!("{INCOMING_PREFIX}{}", self.written));
                self.written += 1;
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(STORE_FILE_MODE)
                    .open(&incoming)
                    .map_err(store_error)?;
                let digest = copy_hashing(data, &mut out).map_err(store_error)?;
                (digest, Some(incoming))
            };
            if digest == row.key {
                held.push(Held {
                    key: digest,
                    incoming,
                });
            } else {
                if let Some(incoming) = incoming {
                    std::fs::remove_file(incoming).map_err(|e| {
                        ReadFailure::Store(format!("the payload store cannot be cleaned: {e}"))
                    })?;
                }
                warnings.push(PayloadWarning::DigestMismatch {
                    host: printable(host),
                    path: printable(row.path),
                });
            }
            Ok(())
        })?;
        for name in wanted_rpms.difference(&seen_rpms) {
            warnings.push(PayloadWarning::RpmNotInInput {
                host: printable(host),
                name: name.clone(),
            });
        }
        Ok(warnings)
    }

    /// Keep what one input held: each new key's file under its digest, and
    /// each new cached RPM's under its digest, once per digest.
    fn commit(&mut self, held: Vec<Held>, held_rpms: Vec<HeldRpm>) -> Result<(), String> {
        for Held { key, incoming } in held {
            if let Some(incoming) = incoming {
                // `key` is the digest computed over the bytes: one
                // component of lowercase hex.
                std::fs::rename(&incoming, self.dir.join(&key))
                    .map_err(|e| format!("the payload store cannot be written: {e}"))?;
            }
            self.held.insert(key);
        }
        for HeldRpm {
            name,
            digest,
            incoming,
        } in held_rpms
        {
            // `digest` is computed over the bytes, like a key; a file
            // already under it holds the same bytes.
            let kept = self.dir.join(&digest);
            let stored = if kept.exists() {
                std::fs::remove_file(&incoming)
            } else {
                std::fs::rename(&incoming, &kept)
            };
            stored.map_err(|e| format!("the payload store cannot be written: {e}"))?;
            self.rpms.insert(name, digest);
        }
        Ok(())
    }

    /// Remove every file an unfinished read left in the store.
    fn discard_incoming(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(INCOMING_PREFIX)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Record on every unmanaged row of `snap` whether an input held its
    /// key's bytes (spec § 7): `Some` on a keyed row, `None` on any other,
    /// whatever the snapshot came in holding. Run on each input before the
    /// merge, so the merge and the fleet defaults see which entries are
    /// offered.
    pub fn record_held(&self, snap: &mut InspectionSnapshot) {
        for row in snap.unmanaged_files.iter_mut().flat_map(|s| &mut s.items) {
            row.bytes_held = (!row.content_hash.is_empty()).then(|| self.holds(&row.content_hash));
        }
        // A cached RPM no input held is not cached in the fleet: its
        // package renders the repo-less advice, not a `COPY` of a file the
        // aggregate does not carry.
        for pkg in snap.rpm.iter_mut().flat_map(|r| &mut r.packages_added) {
            if pkg.repoless_cached
                && !pkg.uploaded
                && !cached_rpm_name(pkg).is_some_and(|n| self.rpms.contains_key(n.as_str()))
            {
                pkg.repoless_cached = false;
            }
        }
    }

    /// Write the fleet's `repoless-packages/` into `out`: the bytes held
    /// for each cached RPM `merged` carries ([`carried_cached_rpms`]), the
    /// set refine's export of the aggregate extracts. Writes nothing when
    /// it carries none.
    ///
    /// Every name it carries was held: [`Self::record_held`] cleared
    /// `repoless_cached` on every input row whose RPM no input held, before
    /// the merge. One that was not is refused, since its `COPY` would name
    /// a file the tarball does not hold.
    pub fn write_fleet_rpms(&self, merged: &InspectionSnapshot, out: &Path) -> io::Result<()> {
        let names = carried_cached_rpms(merged, &VerifiedUploads::new());
        if names.is_empty() {
            return Ok(());
        }
        let rel = confined_rel(REPOLESS_DIR)
            .map_err(|v| io::Error::new(io::ErrorKind::InvalidInput, v.to_string()))?;
        let dir = create_confined_dir(out, rel)?;
        for name in names {
            let digest = self.rpms.get(&name).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "the merged snapshot carries the cached RPM {name}, which no input held"
                    ),
                )
            })?;
            // `name` passed the staged-name allowlist: one component.
            let mut from = std::fs::File::open(self.dir.join(digest))?;
            let mut to = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(STORE_FILE_MODE)
                .open(dir.join(&name))?;
            io::copy(&mut from, &mut to)?;
        }
        Ok(())
    }

    /// Write the store into `out` under [`FLEET_PAYLOAD_STORE_DIR`]: the
    /// bytes of every key `merged` offers at a path the export does not
    /// withhold, each once. A key no row offers is left out, so the
    /// aggregate tarball holds no payload its snapshot does not name.
    /// Writes nothing when no key is offered.
    pub fn write_fleet_store(&self, merged: &InspectionSnapshot, out: &Path) -> io::Result<()> {
        let keys: BTreeSet<&str> = merged
            .unmanaged_files
            .iter()
            .flat_map(|s| &s.items)
            .filter(|f| f.is_offered() && unmanaged_file_withheld(f).is_none())
            .map(|f| f.content_hash.as_str())
            .filter(|key| self.holds(key))
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        let store = confined_rel(FLEET_PAYLOAD_STORE_DIR)
            .map_err(|v| io::Error::new(io::ErrorKind::InvalidInput, v.to_string()))?;
        let dir = create_confined_dir(out, store)?;
        for key in keys {
            // A held key is a digest this store computed: one component.
            let mut from = std::fs::File::open(self.dir.join(key))?;
            let mut to = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(STORE_FILE_MODE)
                .open(dir.join(key))?;
            io::copy(&mut from, &mut to)?;
        }
        Ok(())
    }
}
