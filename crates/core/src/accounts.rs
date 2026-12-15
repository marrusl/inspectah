//! The host's account index, built once per scan and shared by every
//! inspector through [`InspectionContext::accounts`].
//!
//! It answers two questions: which name a host id has, as an
//! [`AccountRef`] a carried path records, and what the host holds for a
//! name, as the ownership section's [`UserLookup`] and [`GroupLookup`].
//! Names come from NSS, so an account SSSD or LDAP serves is found; the
//! host's own account files say only whether a name is local. The
//! collector fills the index (`inspectah_collect::accounts`); this module
//! holds it and answers the lookups enumeration did not, through `getent`,
//! each at most once.
//!
//! [`InspectionContext::accounts`]: crate::traits::inspector::InspectionContext::accounts

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::traits::executor::Executor;
use crate::types::account_name::AccountName;
use crate::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, UserLookup,
};

/// The command every NSS lookup runs.
const GETENT: &str = "getent";
/// `getent`'s user database.
const PASSWD_DB: &str = "passwd";
/// `getent`'s group database.
const GROUP_DB: &str = "group";
/// `getent`'s exit status for a key the database does not hold: an
/// answer, not a failure.
const GETENT_NOT_FOUND: i32 = 2;

/// A `getent` run that gave no answer at all: the command is missing,
/// timed out, exited with a status other than "not found", or printed a
/// line that is not the entry asked for. The index keeps these apart
/// from a genuine miss so the scan can say why an id has no name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NssFailure {
    /// The command as run, `getent passwd 1000`.
    pub command: String,
    pub reason: String,
}

impl std::fmt::Display for NssFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` failed: {}; owners it would have named are recorded by number",
            self.command, self.reason
        )
    }
}

/// Run `getent` with `args` as an argument vector. `Ok(Some(stdout))`
/// for an answer, `Ok(None)` when the database does not hold the key,
/// `Err` for anything else.
pub fn run_getent(exec: &dyn Executor, args: &[&str]) -> Result<Option<String>, NssFailure> {
    let result = exec.run(GETENT, args);
    match result.exit_code {
        0 => Ok(Some(result.stdout)),
        GETENT_NOT_FOUND => Ok(None),
        code => {
            let stderr = result.stderr.trim();
            let reason = if stderr.is_empty() {
                format!("exit status {code}")
            } else {
                format!("exit status {code}: {stderr}")
            };
            Err(NssFailure {
                command: getent_command(args),
                reason,
            })
        }
    }
}

fn getent_command(args: &[&str]) -> String {
    std::iter::once(GETENT)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One `passwd` entry, as NSS gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswdEntry {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: String,
}

/// One `group` entry, as NSS gives it. Members are not needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEntry {
    pub name: String,
    pub gid: u32,
}

/// An entry of one NSS database.
pub trait NssEntry: Clone {
    /// The `getent` database it comes from.
    const DATABASE: &'static str;

    /// The entry on one `getent` output line, or `None` for a line that
    /// is not one.
    fn parse_line(line: &str) -> Option<Self>;
    fn name(&self) -> &str;
    fn id(&self) -> u32;

    /// Every entry `getent <database>` printed, skipping malformed lines.
    fn parse_all(text: &str) -> Vec<Self> {
        text.lines().filter_map(Self::parse_line).collect()
    }
}

impl NssEntry for PasswdEntry {
    const DATABASE: &'static str = PASSWD_DB;

    /// `name:password:uid:gid:gecos:home:shell`.
    fn parse_line(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, uid, gid, _, home, _] = fields.as_slice() else {
            return None;
        };
        if name.is_empty() {
            return None;
        }
        Some(Self {
            name: (*name).to_owned(),
            uid: uid.parse().ok()?,
            gid: gid.parse().ok()?,
            home: (*home).to_owned(),
        })
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> u32 {
        self.uid
    }
}

impl NssEntry for GroupEntry {
    const DATABASE: &'static str = GROUP_DB;

    /// `name:password:gid:members`.
    fn parse_line(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, gid, _] = fields.as_slice() else {
            return None;
        };
        if name.is_empty() {
            return None;
        }
        Some(Self {
            name: (*name).to_owned(),
            gid: gid.parse().ok()?,
        })
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> u32 {
        self.gid
    }
}

/// What the collector read for the index: the NSS enumerations, the
/// names in the host's account files, and the sysusers.d declarations.
#[derive(Debug, Clone, Default)]
pub struct AccountFacts {
    /// `getent passwd`, in its order.
    pub users: Vec<PasswdEntry>,
    /// `getent group`, in its order.
    pub groups: Vec<GroupEntry>,
    /// User names in `/etc/passwd` or `/usr/lib/passwd`.
    pub local_users: BTreeSet<String>,
    /// Group names in `/etc/group` or `/usr/lib/group`.
    pub local_groups: BTreeSet<String>,
    /// The name of the `/usr/lib/sysusers.d` file whose line first
    /// declares each user.
    pub user_declarations: BTreeMap<String, String>,
    /// The name of the `/usr/lib/sysusers.d` file whose line first
    /// declares each group, a `u` line's implied group included.
    pub group_declarations: BTreeMap<String, String>,
    /// The `getent` runs that failed while the collector read the host.
    pub failures: Vec<NssFailure>,
}

/// One database's answers so far. `None` is a key NSS had no answer for,
/// kept so it is not asked again; a key whose lookup failed is kept as
/// `None` too, with the failure in [`HostAccounts::failures`], so a
/// missing or hanging `getent` is not run again for every file.
#[derive(Debug)]
struct Table<E> {
    by_name: HashMap<String, Option<E>>,
    /// The name each id resolves to. An id enumeration listed under more
    /// than one name is left out until `getent <id>` settles it.
    by_id: HashMap<u32, Option<String>>,
}

impl<E: NssEntry> Table<E> {
    fn from_enumeration(entries: Vec<E>) -> Self {
        let mut names_by_id: HashMap<u32, BTreeSet<String>> = HashMap::new();
        let mut by_name = HashMap::new();
        for entry in entries {
            names_by_id
                .entry(entry.id())
                .or_default()
                .insert(entry.name().to_owned());
            by_name
                .entry(entry.name().to_owned())
                .or_insert(Some(entry));
        }
        let by_id = names_by_id
            .into_iter()
            .filter(|(_, names)| names.len() == 1)
            .map(|(id, names)| (id, names.into_iter().next()))
            .collect();
        Self { by_name, by_id }
    }
}

/// The per-scan account index. See the module docs.
///
/// Lookups take `&self` and are safe across the inspector threads: each
/// database's cache sits behind its own `Mutex`, held across the `getent`
/// it runs, so concurrent lookups of one key ask NSS once.
pub struct HostAccounts<'a> {
    /// `None` for [`HostAccounts::empty`], which asks NSS nothing.
    executor: Option<&'a dyn Executor>,
    users: Mutex<Table<PasswdEntry>>,
    groups: Mutex<Table<GroupEntry>>,
    local_users: BTreeSet<String>,
    local_groups: BTreeSet<String>,
    user_declarations: BTreeMap<String, String>,
    group_declarations: BTreeMap<String, String>,
    failures: Mutex<Vec<NssFailure>>,
}

impl<'a> HostAccounts<'a> {
    /// The index over `facts`, asking `executor` what enumeration left out.
    pub fn new(executor: &'a dyn Executor, facts: AccountFacts) -> Self {
        Self::build(Some(executor), facts)
    }

    /// An index that knows no account and asks no one: every id is
    /// `Unnamed { host_name: None }` and every name `NotFound`. For
    /// contexts that record no ownership, tests among them.
    pub fn empty() -> Self {
        Self::build(None, AccountFacts::default())
    }

    fn build(executor: Option<&'a dyn Executor>, facts: AccountFacts) -> Self {
        Self {
            executor,
            users: Mutex::new(Table::from_enumeration(facts.users)),
            groups: Mutex::new(Table::from_enumeration(facts.groups)),
            local_users: facts.local_users,
            local_groups: facts.local_groups,
            user_declarations: facts.user_declarations,
            group_declarations: facts.group_declarations,
            failures: Mutex::new(facts.failures),
        }
    }

    /// The owner a file with `st_uid == uid` names.
    pub fn user_ref(&self, uid: u32) -> AccountRef {
        account_ref(uid, self.name_for_id(&self.users, uid))
    }

    /// The group a file with `st_gid == gid` names.
    pub fn group_ref(&self, gid: u32) -> AccountRef {
        account_ref(gid, self.name_for_id(&self.groups, gid))
    }

    /// Every `getent` run that failed so far, in order: the collector's
    /// enumerations and each lookup since. A lookup made after a caller
    /// reads this is not in what it got.
    pub fn failures(&self) -> Vec<NssFailure> {
        lock(&self.failures).clone()
    }

    /// What the host holds for user `name`.
    pub fn user(&self, name: &AccountName) -> UserLookup {
        let Some(entry) = self.entry_for_name(&self.users, name) else {
            return UserLookup::NotFound;
        };
        let source = source_of(&self.local_users, name);
        UserLookup::Found(HostUser {
            uid: entry.uid,
            primary_group: self.group_ref(entry.gid),
            home: entry.home,
            source,
            declared_by: declaration(&self.user_declarations, source, name),
        })
    }

    /// The `/usr/lib/sysusers.d` file that declares user `name`, for an
    /// account the host's own account files hold. Asks NSS nothing.
    pub fn local_user_declaration(&self, name: &AccountName) -> Option<String> {
        declaration(
            &self.user_declarations,
            source_of(&self.local_users, name),
            name,
        )
    }

    /// What the host holds for group `name`.
    pub fn group(&self, name: &AccountName) -> GroupLookup {
        let Some(entry) = self.entry_for_name(&self.groups, name) else {
            return GroupLookup::NotFound;
        };
        let source = source_of(&self.local_groups, name);
        GroupLookup::Found(HostGroup {
            gid: entry.gid,
            source,
            declared_by: declaration(&self.group_declarations, source, name),
        })
    }

    /// The name NSS gives `id`: the enumerated name when only one has
    /// it, otherwise `getent <database> <id>`'s answer, asked once.
    fn name_for_id<E: NssEntry>(&self, table: &Mutex<Table<E>>, id: u32) -> Option<String> {
        let mut table = lock(table);
        if let Some(known) = table.by_id.get(&id) {
            return known.clone();
        }
        let answer = self.ask(E::DATABASE, &id.to_string(), |entry: &E| entry.id() == id);
        let name = answer.as_ref().map(|entry| entry.name().to_owned());
        if let Some(entry) = answer {
            table
                .by_name
                .entry(entry.name().to_owned())
                .or_insert(Some(entry));
        }
        table.by_id.insert(id, name.clone());
        name
    }

    /// The entry NSS gives `name`, from enumeration or from
    /// `getent <database> <name>`, asked once.
    fn entry_for_name<E: NssEntry>(
        &self,
        table: &Mutex<Table<E>>,
        name: &AccountName,
    ) -> Option<E> {
        let mut table = lock(table);
        if let Some(known) = table.by_name.get(name.as_str()) {
            return known.clone();
        }
        // `AccountName` is never all digits, so `getent` reads it as a
        // name, not an id.
        let answer = self.ask(E::DATABASE, name.as_str(), |entry: &E| {
            entry.name() == name.as_str()
        });
        table
            .by_name
            .insert(name.as_str().to_owned(), answer.clone());
        answer
    }

    /// The entry `getent <database> <key>` prints, when it is the one
    /// asked for (`matches`). `None` when NSS holds no such key, and when
    /// the run failed, which is recorded in [`Self::failures`].
    fn ask<E: NssEntry>(
        &self,
        database: &str,
        key: &str,
        matches: impl Fn(&E) -> bool,
    ) -> Option<E> {
        let args = [database, key];
        let outcome = run_getent(self.executor?, &args).and_then(|answer| match answer {
            None => Ok(None),
            Some(stdout) => stdout
                .lines()
                .next()
                .and_then(E::parse_line)
                .filter(|entry| matches(entry))
                .map(Some)
                .ok_or_else(|| NssFailure {
                    command: getent_command(&args),
                    reason: "its answer is not the entry asked for".into(),
                }),
        });
        outcome.unwrap_or_else(|failure| {
            lock(&self.failures).push(failure);
            None
        })
    }
}

/// The cache, whatever a panicking lookup on another thread left: every
/// write to it is a single insert, so it is never half-updated.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `Named` for a name the export may write, `Unnamed` otherwise, keeping
/// a refused name for the notice. `name` is `None` when the host has no
/// name for `id`.
pub fn account_ref(id: u32, name: Option<String>) -> AccountRef {
    match name {
        None => AccountRef::Unnamed {
            id,
            host_name: None,
        },
        Some(host_name) => match AccountName::parse(&host_name) {
            Ok(name) => AccountRef::Named { name, id },
            Err(_) => AccountRef::Unnamed {
                id,
                host_name: Some(host_name),
            },
        },
    }
}

fn source_of(local: &BTreeSet<String>, name: &AccountName) -> AccountSource {
    if local.contains(name.as_str()) {
        AccountSource::LocalFiles
    } else {
        AccountSource::Directory
    }
}

/// A package declares only a local account: a sysusers.d line cannot
/// create one a directory serves.
fn declaration(
    declarations: &BTreeMap<String, String>,
    source: AccountSource,
    name: &AccountName,
) -> Option<String> {
    match source {
        AccountSource::LocalFiles => declarations.get(name.as_str()).cloned(),
        AccountSource::Directory => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parsed `passwd` line's name, uid and gid.
    type Parsed<'a> = Option<(&'a str, u32, u32)>;

    #[test]
    fn nss_lines_parse() {
        let users: &[(&str, Parsed)] = &[
            (
                "alice:x:1000:1001:Alice:/home/alice:/bin/bash",
                Some(("alice", 1000, 1001)),
            ),
            (
                "jdoe@ad.example.com:*:1500000:1500000::/home/j:/bin/sh",
                Some(("jdoe@ad.example.com", 1_500_000, 1_500_000)),
            ),
            ("short:x:1", None),
            (":x:1:1::/:/bin/sh", None),
            ("bad:x:uid:1::/:/bin/sh", None),
            ("", None),
        ];
        for (line, expected) in users {
            let got = PasswdEntry::parse_line(line).map(|e| (e.name.clone(), e.uid, e.gid));
            let expected = expected.map(|(n, u, g)| (n.to_owned(), u, g));
            assert_eq!(got, expected, "{line:?}");
        }
        assert_eq!(
            GroupEntry::parse_line("domain users@ad.example.com:*:1500000:"),
            Some(GroupEntry {
                name: "domain users@ad.example.com".into(),
                gid: 1_500_000,
            })
        );
        assert_eq!(GroupEntry::parse_line("g:x:1"), None);
    }
}
