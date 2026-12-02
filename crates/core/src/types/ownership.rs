//! Owner, group and mode of the host paths the export can carry, and the
//! accounts those paths name: the snapshot's `ownership` section.
//!
//! The scan records host facts here once per image path; the renderer's
//! resolver decides what reaches the image. Every value a build
//! instruction may hold (an account name, a mode, a sysusers.d file name)
//! is parsed at load, so a snapshot cannot carry one the renderer would
//! refuse.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::account_name::{AccountName, ExportToken, TokenError};
use super::advisory::{CarryAdvisory, IdHosts, ModeHosts, OwnerHosts, SourceHosts};
use super::destination::Destination;
use super::storage::{TmpfilesEntry, VarDirectory};

/// Owner, group and permission bits of a path, as the host had them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Ownership {
    /// `stat` answered.
    Recorded {
        owner: AccountRef,
        group: AccountRef,
        mode: Mode,
    },
    /// `stat` failed. The export falls back; nothing reads this as
    /// root-owned.
    Unknown { reason: String },
}

/// A user or group a host file names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountRef {
    /// The host resolved the id to a name that `chown`, `useradd` and
    /// `groupadd` accept.
    Named { name: AccountName, id: u32 },
    /// The host has no name for the id (an orphan), or its name is not
    /// one the export may write into a build instruction. `host_name`
    /// keeps the second kind for the notice.
    Unnamed {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_name: Option<String>,
    },
}

/// The name `stat` prints for `%U` or `%G` when the host has no name
/// for the id.
pub const STAT_NO_NAME: &str = "UNKNOWN";

impl AccountRef {
    /// The host's numeric id for the account.
    pub fn id(&self) -> u32 {
        match self {
            Self::Named { id, .. } | Self::Unnamed { id, .. } => *id,
        }
    }

    /// The name the host gave the id, whether or not the export may
    /// write it; `None` when the host has none.
    pub fn host_name(&self) -> Option<&str> {
        match self {
            Self::Named { name, .. } => Some(name.as_str()),
            Self::Unnamed { host_name, .. } => host_name.as_deref(),
        }
    }

    /// The name as `stat` prints it: the host's name, or [`STAT_NO_NAME`]
    /// when the host has none. For text that shows what the host had,
    /// never for a name the export writes as an account.
    pub fn stat_name(&self) -> &str {
        self.host_name().unwrap_or(STAT_NO_NAME)
    }
}

/// The highest permission and special bits value, `0o7777`.
const MAX_MODE_BITS: u16 = 0o7777;

/// Digits in a mode's wire form.
const MODE_DIGITS: usize = 4;

/// Permission and special bits, `0o0000..=0o7777`.
///
/// On the wire it is exactly four octal digits, zero-padded (`"0640"`,
/// `"4755"`); loading accepts nothing else. The collector builds it from
/// the numeric `st_mode & 0o7777`, never from text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Mode(u16);

/// Why a value is not a [`Mode`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModeError {
    #[error("mode {0:#o} is above 0o7777")]
    OutOfRange(u16),
    #[error("mode {0:?} is not exactly four octal digits")]
    NotFourOctalDigits(String),
}

impl Mode {
    /// The mode for `bits`, or an error above `0o7777`.
    pub fn new(bits: u16) -> Result<Self, ModeError> {
        if bits > MAX_MODE_BITS {
            return Err(ModeError::OutOfRange(bits));
        }
        Ok(Self(bits))
    }

    /// The permission and special bits.
    pub fn bits(self) -> u16 {
        self.0
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04o}", self.0)
    }
}

impl TryFrom<String> for Mode {
    type Error = ModeError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let four_octal =
            text.len() == MODE_DIGITS && text.bytes().all(|b| matches!(b, b'0'..=b'7'));
        if !four_octal {
            return Err(ModeError::NotFourOctalDigits(text));
        }
        let bits = u16::from_str_radix(&text, 8)
            .expect("four octal digits fit in u16 and are at most 0o7777");
        Ok(Self(bits))
    }
}

impl From<Mode> for String {
    fn from(mode: Mode) -> Self {
        mode.to_string()
    }
}

/// Host ownership for every path the export can carry, and the accounts
/// those paths and carried tmpfiles.d lines name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OwnershipSection {
    /// Every host file a section records for staging, every directory
    /// above one that departs from `0755 root:root` or could not be
    /// read, and every unmanaged symlink, keyed by image path.
    #[serde(default)]
    pub paths: BTreeMap<Destination, PathRecord>,
    /// Users a recorded path or a carried tmpfiles.d line names.
    #[serde(default)]
    pub users: BTreeMap<AccountName, UserLookup>,
    /// Groups a recorded path or a carried tmpfiles.d line names, and
    /// the primary group of every recorded user.
    #[serde(default)]
    pub groups: BTreeMap<AccountName, GroupLookup>,
    /// The lines of each carried tmpfiles.d fragment that name an
    /// account, keyed by the fragment's image path, whatever its
    /// disposition. The renderer reads them only for a carried fragment
    /// whose content the snapshot lacks: an unmanaged one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tmpfiles_accounts: BTreeMap<Destination, Vec<TmpfilesLine>>,
    /// Paths with a POSIX ACL beyond the mode bits.
    pub acl: Detection,
    /// Paths with a file capability.
    pub capabilities: Detection,
    /// How a fleet merge settled what its hosts disagreed on (spec
    /// § 6.10). Empty on a single host.
    #[serde(default, skip_serializing_if = "FleetOwnership::is_empty")]
    pub fleet: FleetOwnership,
}

impl OwnershipSection {
    /// The host's ownership of the file or directory recorded at `path`;
    /// `None` for a symlink, a path with no record, and a path that is
    /// not a [`Destination`].
    pub fn host_ownership(&self, path: &str) -> Option<&Ownership> {
        match self.paths.get(&Destination::new(path).ok()?)? {
            PathRecord::File { host, .. } | PathRecord::Directory { host, .. } => Some(host),
            PathRecord::Symlink => None,
        }
    }

    /// The ownership advisories of the file or directory recorded at
    /// `path` (spec § 6.13): computed from the fleet tally, never stored.
    /// Empty on a single host.
    pub fn path_advisories(&self, path: &Destination) -> Vec<CarryAdvisory> {
        self.fleet
            .paths
            .get(path)
            .map(OwnershipTally::advisories)
            .unwrap_or_default()
    }

    /// The ownership advisories of a merged `/var` directory, as
    /// [`path_advisories`](Self::path_advisories) gives a path's.
    pub fn var_directory_advisories(&self, dir: &VarDirectory) -> Vec<CarryAdvisory> {
        self.fleet
            .var_directories
            .get(&dir.path)
            .map(OwnershipTally::advisories)
            .unwrap_or_default()
    }

    /// Make the variant `key`'s record the one `path` ships (spec § 6.10,
    /// "Which record ships"): `paths` and `fleet.paths` take its record
    /// and tally. A variant whose holders recorded nothing leaves the
    /// path unrecorded, so the export takes the unknown-owner fallback.
    /// A path with no per-variant records keeps its one record. A
    /// tmpfiles.d fragment's account lines follow the same selection.
    pub fn ship_variant(&mut self, path: &Destination, key: &str) {
        if let Some(lines) = self.fleet.tmpfiles_variants.get(path) {
            match lines.get(key).cloned() {
                Some(lines) => self.tmpfiles_accounts.insert(path.clone(), lines),
                None => self.tmpfiles_accounts.remove(path),
            };
        }
        let Some(variants) = self.fleet.variants.get(path) else {
            return;
        };
        match variants.get(key).cloned() {
            Some(VariantOwnership { record, tally }) => {
                self.paths.insert(path.clone(), record);
                match tally {
                    Some(tally) => self.fleet.paths.insert(path.clone(), tally),
                    None => self.fleet.paths.remove(path),
                };
            }
            None => {
                self.paths.remove(path);
                self.fleet.paths.remove(path);
            }
        }
    }

    /// Give the variant `to`, which an operator's edit made from the
    /// variant `from`, `from`'s record and tally (decision 59). Nothing
    /// changes when `path` has no per-variant records, when `from` has no
    /// record, or when `to` already has one.
    pub fn inherit_variant(&mut self, path: &Destination, from: &str, to: &str) {
        if let Some(lines) = self.fleet.tmpfiles_variants.get_mut(path)
            && !lines.contains_key(to)
            && let Some(source) = lines.get(from).cloned()
        {
            lines.insert(to.to_string(), source);
        }
        let Some(variants) = self.fleet.variants.get_mut(path) else {
            return;
        };
        if variants.contains_key(to) {
            return;
        }
        if let Some(source) = variants.get(from).cloned() {
            variants.insert(to.to_string(), source);
        }
    }

    /// The account advisories of the user `name` (spec § 6.13).
    pub fn user_advisories(&self, name: &AccountName) -> Vec<CarryAdvisory> {
        self.fleet
            .users
            .get(name)
            .map(|tally| tally.advisories(name))
            .unwrap_or_default()
    }

    /// The account advisories of the group `name` (spec § 6.13).
    pub fn group_advisories(&self, name: &AccountName) -> Vec<CarryAdvisory> {
        self.fleet
            .groups
            .get(name)
            .map(|tally| tally.advisories(name))
            .unwrap_or_default()
    }

    /// Whether a fleet left the user `name` with no id to pin it to
    /// (spec § 6.10 rule 4): the image creates it without a fixed id.
    pub fn user_unpinned(&self, name: &AccountName) -> bool {
        self.fleet
            .users
            .get(name)
            .is_some_and(AccountTally::unpinned)
    }

    /// Whether a fleet left the group `name` with no id to pin it to.
    pub fn group_unpinned(&self, name: &AccountName) -> bool {
        self.fleet
            .groups
            .get(name)
            .is_some_and(AccountTally::unpinned)
    }

    /// The users the section resolves as directory accounts (spec
    /// § 6.10, decision 16): no path that creates an account creates one.
    pub fn directory_users(&self) -> impl Iterator<Item = &AccountName> {
        self.users.iter().filter_map(|(name, lookup)| match lookup {
            UserLookup::Found(user) if user.source == AccountSource::Directory => Some(name),
            _ => None,
        })
    }

    /// The groups the section resolves as directory accounts, as
    /// [`directory_users`](Self::directory_users).
    pub fn directory_groups(&self) -> impl Iterator<Item = &AccountName> {
        self.groups
            .iter()
            .filter_map(|(name, lookup)| match lookup {
                GroupLookup::Found(group) if group.source == AccountSource::Directory => Some(name),
                _ => None,
            })
    }
}

/// The facts a fleet merge keeps about the paths and accounts its hosts
/// did not all agree on (spec § 6.10, § 6.13): the carry advisories are
/// computed from them. A path or account every deciding host agrees on
/// has no entry, so a single host's section and a unanimous fleet's are
/// empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetOwnership {
    /// Keyed as `OwnershipSection::paths`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paths: BTreeMap<Destination, OwnershipTally>,
    /// Keyed by `VarDirectory::path`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub var_directories: BTreeMap<String, OwnershipTally>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub users: BTreeMap<AccountName, AccountTally>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<AccountName, AccountTally>,
    /// Every path staged with more than one content variant: each
    /// variant's own record, settled across the hosts that hold it,
    /// keyed by the path, then by the variant's content key (spec § 6.10,
    /// decision 59). `OwnershipSection::paths` and [`Self::paths`] hold
    /// the selected variant's ([`OwnershipSection::ship_variant`]). A path
    /// with one variant has no entry: its one record is in `paths`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variants: BTreeMap<Destination, BTreeMap<String, VariantOwnership>>,
    /// Every tmpfiles.d fragment staged with more than one content
    /// variant: each variant's account lines, read from a host that holds
    /// it, keyed by the fragment, then by the variant's content key.
    /// `OwnershipSection::tmpfiles_accounts` holds the selected variant's
    /// ([`OwnershipSection::ship_variant`]), as ownership and mode follow
    /// the selected variant (decision 59).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tmpfiles_variants: BTreeMap<Destination, BTreeMap<String, Vec<TmpfilesLine>>>,
}

/// One content variant's ownership: the record its holders settle on and,
/// when they disagreed, their tally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantOwnership {
    pub record: PathRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tally: Option<OwnershipTally>,
}

impl FleetOwnership {
    /// Whether the merge recorded no disagreement and no per-variant
    /// record at all.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
            && self.variants.is_empty()
            && self.tmpfiles_variants.is_empty()
            && self.var_directories.is_empty()
            && self.users.is_empty()
            && self.groups.is_empty()
    }
}

/// One path's ownership across the hosts that decided it: those holding
/// one of its variants, or every host that has it when it has no
/// variants.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipTally {
    /// Every owner and group the deciding hosts recorded, the winning
    /// pair first, then by host count and byte order as the merge ranks
    /// them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<OwnerHosts>,
    /// The image modes of the deciding hosts outside the winning pair
    /// that lack a bit the winning pair's own mode (the AND of its hosts'
    /// image modes) has, in mode order. The image mode already includes
    /// them, since it is the AND of every deciding host's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_modes: Vec<ModeHosts>,
    /// The deciding hosts that recorded no ownership for the path:
    /// `stat` failed there, or the scan has no record of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_hosts: Vec<String>,
}

impl OwnershipTally {
    /// `ownership_differs`, `narrower_mode_elsewhere` and
    /// `ownership_unknown_on_hosts`, in that order.
    ///
    /// The narrower modes are those the merge kept in `other_modes`. The
    /// unknown hosts are named only when some host recorded ownership:
    /// unknown on every host takes the fallback, which says so itself.
    pub fn advisories(&self) -> Vec<CarryAdvisory> {
        let mut out = Vec::new();
        if self.owners.len() > 1 {
            out.push(CarryAdvisory::OwnershipDiffers {
                values: self.owners.clone(),
            });
        }
        if !self.other_modes.is_empty() {
            out.push(CarryAdvisory::NarrowerModeElsewhere {
                values: self.other_modes.clone(),
            });
        }
        if !self.owners.is_empty() && !self.unknown_hosts.is_empty() {
            out.push(CarryAdvisory::OwnershipUnknownOnHosts {
                hosts: self.unknown_hosts.clone(),
            });
        }
        out
    }
}

/// One account across a fleet's hosts (spec § 6.10, decisions 18 and
/// 38).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountTally {
    /// Every id a host holds the account at, with those hosts: the most
    /// hosts first, a tie to the lower id.
    pub ids: Vec<IdHosts>,
    /// The id the image creates the account with. `None` when every id
    /// the account has was already pinned to another name, or is 0 for a
    /// name other than `root`: the image creates it without a fixed id.
    /// The entry's own `uid` or `gid` then holds its first id, which the
    /// export never writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<u32>,
    /// Every source the hosts resolved the account from, with those
    /// hosts, in source order; one entry when they agree.
    pub sources: Vec<SourceHosts>,
}

impl AccountTally {
    /// Whether no id was left to pin the account to.
    pub fn unpinned(&self) -> bool {
        self.pinned.is_none()
    }

    /// Whether some host resolved the account from its local files.
    pub fn local_on_some_host(&self) -> bool {
        self.sources
            .iter()
            .any(|s| s.source == AccountSource::LocalFiles)
    }

    /// `account_id_varies` or `account_not_pinned`, then
    /// `account_source_differs`, for the account `name`.
    pub fn advisories(&self, name: &AccountName) -> Vec<CarryAdvisory> {
        let mut out = Vec::new();
        match self.pinned {
            Some(pinned) if self.ids.len() > 1 => out.push(CarryAdvisory::AccountIdVaries {
                name: name.clone(),
                pinned,
                ids: self.ids.clone(),
            }),
            Some(_) => {}
            None => out.push(CarryAdvisory::AccountNotPinned {
                name: name.clone(),
                ids: self.ids.clone(),
            }),
        }
        if self.sources.len() > 1 {
            out.push(CarryAdvisory::AccountSourceDiffers {
                name: name.clone(),
                sources: self.sources.clone(),
            });
        }
        out
    }
}

/// One tmpfiles.d line that names an account: the path it acts on and
/// the account names in its user and group fields. A field that names
/// no account (`-`, a number, a `%` specifier) is `None` everywhere: a
/// number needs no account. A field that names an account
/// `AccountName` refuses is kept as host text in `refused_user` or
/// `refused_group`, so the notice can name it whether or not the
/// snapshot holds the fragment's content. A line with none of the four
/// is not recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmpfilesLine {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<AccountName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<AccountName>,
    /// The user field, when it names an account `AccountName` refuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_user: Option<String>,
    /// The group field, when it names an account `AccountName` refuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_group: Option<String>,
}

/// A tmpfiles.d user or group field, read for its account: a valid name,
/// a name `AccountName` refuses, or no account at all.
fn tmpfiles_field(field: Option<String>) -> (Option<AccountName>, Option<String>) {
    let Some(field) = field else {
        return (None, None);
    };
    let names_no_account =
        field == "-" || field.bytes().all(|b| b.is_ascii_digit()) || field.contains('%');
    if names_no_account {
        return (None, None);
    }
    match AccountName::parse(&field) {
        Ok(name) => (Some(name), None),
        Err(_) => (None, Some(field)),
    }
}

impl TmpfilesLine {
    /// Every line of a fragment's `content` that names an account, valid
    /// or refused, in file order, read through the one tmpfiles.d line
    /// parser. The scan records these, and the renderer reads staged
    /// content the same way, so a line's place in the list is its
    /// identity on both paths.
    pub fn from_content(content: &str) -> Vec<Self> {
        content
            .lines()
            .filter_map(TmpfilesEntry::parse)
            .filter_map(|entry| {
                let (user, refused_user) = tmpfiles_field(entry.user);
                let (group, refused_group) = tmpfiles_field(entry.group);
                let line = Self {
                    path: entry.path,
                    user,
                    group,
                    refused_user,
                    refused_group,
                };
                (line.user.is_some()
                    || line.group.is_some()
                    || line.refused_user.is_some()
                    || line.refused_group.is_some())
                .then_some(line)
            })
            .collect()
    }
}

/// What the host had at one image path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PathRecord {
    File {
        host: Ownership,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clamp: Option<ModeClamp>,
    },
    Directory {
        host: Ownership,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clamp: Option<ModeClamp>,
    },
    /// A symbolic link on the host that the image also holds as a link:
    /// an unmanaged symlink, or a directory link the unmanaged walk did
    /// not enter. Its own owner is never applied, so none is recorded. A
    /// directory link the stager writes through is a `Directory`.
    Symlink,
}

/// A mode the scan narrows by default. `host.mode` stays as recorded;
/// the image gets `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeClamp {
    pub mode: Mode,
    pub reason: ClampReason,
}

/// Why the scan narrowed a mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClampReason {
    /// `o+w` under `/etc`, file or directory.
    WorldWritableUnderEtc,
}

/// The host's answer for a user name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UserLookup {
    Found(HostUser),
    /// A carried tmpfiles.d line names it and NSS has no answer.
    NotFound,
}

/// The host's answer for a group name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GroupLookup {
    Found(HostGroup),
    NotFound,
}

/// The host's entry for a user: what the export needs to create it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostUser {
    pub uid: u32,
    /// `Unnamed` when the host has no valid name for the primary gid:
    /// the account cannot be created, and the fact is kept.
    pub primary_group: AccountRef,
    pub home: String,
    pub shell: String,
    pub source: AccountSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_by: Option<SysusersDeclaration>,
}

/// The host's entry for a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostGroup {
    pub gid: u32,
    pub source: AccountSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_by: Option<SysusersDeclaration>,
}

/// Where the host's answer came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSource {
    /// `/etc/passwd` or `/etc/group`, or `/usr/lib/passwd` or
    /// `/usr/lib/group` where the host has them.
    LocalFiles,
    /// NSS answered and no local file holds it: SSSD, LDAP and the like.
    Directory,
}

/// A host `/usr/lib/sysusers.d` line that declares the account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysusersDeclaration {
    pub file: SysusersFile,
    pub id: SysusersId,
}

/// The declaring file's name, which the override writes into a `RUN`
/// line as an operand and a redirect target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SysusersFile {
    /// A name the override may write.
    Named { name: SysusersFileName },
    /// A name that fails `SysusersFileName`'s parse, kept for the notice.
    /// No override is written for it.
    Refused { host_name: String },
}

/// The suffix every sysusers.d file name the override writes ends in.
const SYSUSERS_SUFFIX: &str = ".conf";

/// An `ExportToken` that ends in `.conf` and starts with neither `.`
/// nor `-`: `named.conf`. The token set has no `/`, so it is never a
/// path. Parsed at scan and again at load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SysusersFileName(ExportToken);

/// Why a name is not a [`SysusersFileName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SysusersFileNameError {
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error("sysusers.d file name starts with `.` or `-`")]
    BadStart,
    #[error("sysusers.d file name does not end in `.conf`")]
    NoConfSuffix,
}

impl SysusersFileName {
    /// Validate `value` as a sysusers.d file name the override may write.
    pub fn parse(value: &str) -> Result<Self, SysusersFileNameError> {
        let token = ExportToken::parse(value)?;
        if value.starts_with(['.', '-']) {
            return Err(SysusersFileNameError::BadStart);
        }
        if !value.ends_with(SYSUSERS_SUFFIX) {
            return Err(SysusersFileNameError::NoConfSuffix);
        }
        Ok(Self(token))
    }

    /// The validated file name.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl TryFrom<String> for SysusersFileName {
    type Error = SysusersFileNameError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<SysusersFileName> for String {
    fn from(name: SysusersFileName) -> Self {
        name.as_str().to_owned()
    }
}

/// How a sysusers.d line sets the account's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SysusersId {
    /// The line fixes the id: a plain number in a `g` line, or a plain
    /// number before any `:` in a `u` line.
    Pinned { id: u32 },
    /// `-`, a path, `-:<group>`, or any other form: `systemd-sysusers`
    /// picks the id. Always the value for a group a `u` line implies.
    Unpinned,
}

/// What a detection found, and where it could not run. A partial result
/// keeps both: the paths found on the roots and hosts where it ran, and
/// a gap for each root and host where it did not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detection {
    /// Image paths found, sorted and deduplicated. Carries no host: the
    /// notice tells the operator which paths to check, wherever found.
    #[serde(default)]
    pub paths: BTreeSet<String>,
    /// Empty when the check ran on every carried root of every host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<DetectionGap>,
}

/// One root on one host where a detection could not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectionGap {
    /// The carried root the command ran on: `/etc`, `/opt` or `/usr/local`.
    pub root: String,
    /// The tool is absent, or its error.
    pub reason: String,
    /// The host the gap came from, as `aggregate_meta` names it. Set by
    /// the aggregate merge; a single-host scan leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// The tool the ACL detection runs.
pub const ACL_TOOL: &str = "getfacl";

/// The tool the file capability detection runs.
pub const CAPABILITY_TOOL: &str = "getcap";

impl DetectionGap {
    /// The reason the scan records when `tool` is not installed on the
    /// host, the one spelling [`is_not_installed`](Self::is_not_installed)
    /// reads back.
    pub fn not_installed_reason(tool: &str) -> String {
        format!("{tool} is not installed")
    }

    /// Whether this gap is `tool` not being installed, so the check did
    /// not run at all on this host.
    pub fn is_not_installed(&self, tool: &str) -> bool {
        self.reason == Self::not_installed_reason(tool)
    }
}
