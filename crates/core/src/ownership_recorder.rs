//! Records the host's owner, group and mode for every path the export can
//! carry, keyed by where the path lands in the image.
//!
//! One [`OwnershipRecorder`] serves a whole scan, shared by every
//! inspector through [`InspectionContext::ownership`] the way the account
//! index is. A collector records each host path whose bytes a record
//! holds, with the call that matches what the image will hold (spec
//! § 4.1):
//!
//! - [`record_content`](OwnershipRecorder::record_content): a file the
//!   stager writes as content (config entries, repository files, GPG keys,
//!   firewall zones, drop-ins). `stat` on the path the bytes were read
//!   from, following links as the read did.
//! - [`record_unmanaged`](OwnershipRecorder::record_unmanaged) and
//!   [`record_unmanaged_directory`](OwnershipRecorder::record_unmanaged_directory):
//!   an unmanaged item and each directory the unmanaged walk enters.
//!   `lstat`, so a symlink is recorded as one and never followed.
//!
//! [`finish`](OwnershipRecorder::finish) then walks every recorded path
//! up to its carried root and reads each directory once: with `stat`
//! above a content write, since the stager writes a real directory there
//! even where the host had a link, and with `lstat` otherwise. Where one
//! directory is above both, the content rule wins, whichever inspector
//! recorded first. It names each owner and group from the account index
//! and applies the scan's one ownership default
//! ([`crate::defaults::ownership_clamp`]).
//!
//! Two recordings of one destination under the same rule are the same
//! host file (a repository file and its config twin); the first stands.
//!
//! [`InspectionContext::ownership`]: crate::traits::inspector::InspectionContext::ownership

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::accounts::HostAccounts;
use crate::defaults::ownership_clamp;
use crate::traits::executor::{Executor, FileMetadata};
use crate::types::destination::Destination;
use crate::types::ownership::{Mode, Ownership, PathRecord};

/// The roots a carried path lands under. The roots themselves are the
/// base image's and are never recorded; the ancestor walk stops below
/// them.
pub const CARRIED_ROOTS: [&str; 3] = ["/etc", "/opt", "/usr/local"];

/// The permission bits of a directory the tarball already writes, and an
/// unrecorded directory therefore has.
const BASE_DIRECTORY_MODE: u32 = 0o755;

/// The owner and group ids of a directory the tarball already writes.
const ROOT_ID: u32 = 0;

/// Which § 4.1 rule a path was recorded under. Ordered by precedence:
/// where both apply to one path, the content rule wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rule {
    /// `stat`: the stager writes the path as content, or as a real
    /// directory above content.
    Content,
    /// `lstat`: the image holds what the host holds at the path, a link
    /// as a link.
    Unmanaged,
}

impl Rule {
    /// The metadata call this rule reads a path with, and its name for a
    /// failure's reason.
    fn read(self, host: &dyn Executor, path: &str) -> Result<FileMetadata, String> {
        let (call, result) = match self {
            Self::Content => ("stat", host.file_metadata(Path::new(path))),
            Self::Unmanaged => ("lstat", host.symlink_metadata(Path::new(path))),
        };
        result.map_err(|err: io::Error| format!("{call} {path}: {err}"))
    }
}

/// What a path is when its metadata call failed: a file a collector
/// recorded, or a directory the walks read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expected {
    File,
    Directory,
}

/// One path's metadata as read, before its owner and group are named.
#[derive(Debug, Clone)]
struct Observation {
    rule: Rule,
    expected: Expected,
    stat: Result<FileMetadata, String>,
}

#[derive(Debug, Default)]
struct State {
    observed: BTreeMap<Destination, Observation>,
    /// Directories the unmanaged walk read and did not record, so the
    /// ancestor walk does not read them again under the same rule.
    read_unmanaged: BTreeSet<Destination>,
}

impl State {
    /// Record `observation` at `path` unless a recording with the same or
    /// a higher-precedence rule is already there.
    fn insert(&mut self, path: Destination, observation: Observation) {
        match self.observed.get(&path) {
            Some(existing) if existing.rule <= observation.rule => {}
            _ => {
                self.observed.insert(path, observation);
            }
        }
    }
}

/// The scan's ownership recordings. See the module docs.
///
/// Recording takes `&self` and is safe across the inspector threads.
#[derive(Debug, Default)]
pub struct OwnershipRecorder {
    state: Mutex<State>,
}

impl OwnershipRecorder {
    /// A recorder with nothing recorded.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a file the stager writes as content at `path`, whose bytes
    /// were read from `read` (the same path, or for a `%ghost` config file
    /// its spelling under a directory link). Reads with `stat`, following
    /// links as the read did. A path that is no valid [`Destination`] is
    /// not recorded: no stager can write it.
    pub fn record_content(&self, host: &dyn Executor, path: &str, read: &str) {
        self.record(path, Rule::Content, Expected::File, || {
            Rule::Content.read(host, read)
        });
    }

    /// Record an unmanaged item at `path`, with `lstat`: a symlink is
    /// recorded as [`PathRecord::Symlink`], never followed.
    pub fn record_unmanaged(&self, host: &dyn Executor, path: &str) {
        self.record(path, Rule::Unmanaged, Expected::File, || {
            Rule::Unmanaged.read(host, path)
        });
    }

    /// Record a directory the unmanaged walk entered, with `lstat`, when
    /// it departs from `0755 root:root` or cannot be read. A carried root
    /// is never recorded.
    pub fn record_unmanaged_directory(&self, host: &dyn Executor, path: &str) {
        let Ok(dest) = Destination::new(path) else {
            return;
        };
        if is_carried_root(&dest) {
            return;
        }
        let stat = Rule::Unmanaged.read(host, path);
        let mut state = lock(&self.state);
        if departs_from_base(&stat) {
            state.insert(
                dest,
                Observation {
                    rule: Rule::Unmanaged,
                    expected: Expected::Directory,
                    stat,
                },
            );
        } else {
            state.read_unmanaged.insert(dest);
        }
    }

    /// Walk the ancestors of everything recorded, name each owner and
    /// group from `accounts`, apply the clamp default, and return the
    /// ownership section's `paths`.
    pub fn finish(
        self,
        host: &dyn Executor,
        accounts: &HostAccounts<'_>,
    ) -> BTreeMap<Destination, PathRecord> {
        let mut state = self
            .state
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        record_ancestors(&mut state, host);
        state
            .observed
            .into_iter()
            .map(|(dest, observation)| {
                let record = path_record(&dest, observation, accounts);
                (dest, record)
            })
            .collect()
    }

    fn record(
        &self,
        path: &str,
        rule: Rule,
        expected: Expected,
        read: impl FnOnce() -> Result<FileMetadata, String>,
    ) {
        let Ok(dest) = Destination::new(path) else {
            return;
        };
        let stat = read();
        lock(&self.state).insert(
            dest,
            Observation {
                rule,
                expected,
                stat,
            },
        );
    }
}

/// Read every directory between a recorded path and its carried root,
/// each once, and record those that depart from `0755 root:root`, cannot
/// be read, or (under `lstat`) are links. The content rule's ancestors go
/// first, and a directory one rule read is not read again by the other,
/// so a directory above both kinds is read the content way. A content
/// read also replaces what the unmanaged rule recorded at that path.
fn record_ancestors(state: &mut State, host: &dyn Executor) {
    let mut read: BTreeSet<Destination> = BTreeSet::new();
    for rule in [Rule::Content, Rule::Unmanaged] {
        if rule == Rule::Unmanaged {
            read.extend(state.read_unmanaged.iter().cloned());
        }
        let recorded: Vec<Destination> = state
            .observed
            .iter()
            .filter(|(_, o)| o.rule == rule)
            .map(|(dest, _)| dest.clone())
            .collect();
        for path in recorded {
            for ancestor in ancestors_below_root(&path) {
                let settled = state
                    .observed
                    .get(&ancestor)
                    .is_some_and(|o| o.rule <= rule);
                if settled || !read.insert(ancestor.clone()) {
                    continue;
                }
                let stat = rule.read(host, ancestor.as_str());
                if departs_from_base(&stat) {
                    state.insert(
                        ancestor,
                        Observation {
                            rule,
                            expected: Expected::Directory,
                            stat,
                        },
                    );
                } else {
                    // The stager writes a plain directory here, whatever
                    // a lower-precedence rule saw at the path.
                    state.observed.remove(&ancestor);
                }
            }
        }
    }
}

/// The directories above `path` and below its carried root, nearest
/// first. Empty for a path under no carried root.
fn ancestors_below_root(path: &Destination) -> Vec<Destination> {
    let Some(root) = carried_root_of(path) else {
        return Vec::new();
    };
    std::iter::successors(path.parent(), Destination::parent)
        .take_while(|dir| dir.as_str() != root)
        .collect()
}

/// The carried root `path` is strictly below.
fn carried_root_of(path: &Destination) -> Option<&'static str> {
    CARRIED_ROOTS.into_iter().find(|root| {
        path.as_str()
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn is_carried_root(path: &Destination) -> bool {
    CARRIED_ROOTS.contains(&path.as_str())
}

/// Whether a directory read must be recorded: anything but a
/// `0755 root:root` directory, a failed read included.
fn departs_from_base(stat: &Result<FileMetadata, String>) -> bool {
    match stat {
        Ok(meta) => {
            !(meta.is_directory()
                && meta.permissions() == BASE_DIRECTORY_MODE
                && meta.uid == ROOT_ID
                && meta.gid == ROOT_ID)
        }
        Err(_) => true,
    }
}

/// The section's record for one observation.
fn path_record(
    dest: &Destination,
    observation: Observation,
    accounts: &HostAccounts<'_>,
) -> PathRecord {
    let meta = match observation.stat {
        Ok(meta) => meta,
        Err(reason) => {
            let host = Ownership::Unknown { reason };
            return match observation.expected {
                Expected::File => PathRecord::File { host, clamp: None },
                Expected::Directory => PathRecord::Directory { host, clamp: None },
            };
        }
    };
    if meta.is_symlink() {
        return PathRecord::Symlink;
    }
    let mode =
        Mode::new(u16::try_from(meta.permissions()).expect("permission bits fit in sixteen bits"))
            .expect("permission bits are at most 0o7777");
    let host = Ownership::Recorded {
        owner: accounts.user_ref(meta.uid),
        group: accounts.group_ref(meta.gid),
        mode,
    };
    let clamp = ownership_clamp(dest, mode);
    if meta.is_directory() {
        PathRecord::Directory { host, clamp }
    } else {
        PathRecord::File { host, clamp }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
