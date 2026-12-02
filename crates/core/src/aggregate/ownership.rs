//! Ownership across a fleet (spec § 6.10): which hosts decide each path,
//! the owner, group and mode they settle on, each account's pinned id
//! under the collision rule, and the tallies the ownership and account
//! advisories are computed from (§ 6.13).
//!
//! [`merge_ownership_sections`](super::merge::merge_ownership_sections)
//! and the `/var` directory pass call into this module, and refine calls
//! [`ship_selected_variants`] after an operator's selection; nothing here
//! decides a disposition.

use std::collections::{BTreeMap, BTreeSet};

use crate::snapshot::InspectionSnapshot;
use crate::types::account_name::AccountName;
use crate::types::advisory::{IdHosts, ModeHosts, OwnerHosts, SourceHosts};
use crate::types::destination::Destination;
use crate::types::ownership::{
    AccountRef, AccountSource, AccountTally, GroupLookup, HostGroup, HostUser, Mode, ModeClamp,
    Ownership, OwnershipSection, OwnershipTally, PathRecord, SysusersDeclaration, SysusersFile,
    SysusersId, TmpfilesLine, UserLookup, VariantOwnership,
};
use crate::types::storage::StorageSection;

use super::advisories::ItemTally;
use super::facts::{RowKind, RowVisitor, visit_rows};
use super::merge::AggregateMergeable;

/// The only name id 0 may be pinned to (§ 6.10 rule 3).
const ROOT: &str = "root";

/// The hosts that hold one staged path's variants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathHosts {
    /// The hosts that hold the winning variant or payload.
    pub winner: Vec<String>,
    /// Every content variant's hosts, keyed by the variant's content key
    /// ([`AggregateMergeable::content_variant_key`]), the winner's among
    /// them. Empty unless the path has more than one variant.
    pub variants: BTreeMap<String, Vec<String>>,
}

/// The hosts of each staged path's variants, keyed by the path the row
/// stages at. A path no merged row stages, or whose rows have no winner,
/// is absent: every host that recorded it decides.
pub type VariantHosts = BTreeMap<String, PathHosts>;

/// The variant hosts of every merged row that stages a file, read the
/// way the fleet pass reads a row's winner ([`ItemTally::of_rows`]).
/// A config row whose carriage another section owns takes no part
/// ([`staged_items`]); where two carrying kinds stage one path, the first
/// kind [`visit_rows`] walks names it.
pub fn variant_hosts(merged: &InspectionSnapshot) -> VariantHosts {
    let mut finder = VariantFinder::default();
    visit_rows(merged, &mut finder);
    finder.paths
}

#[derive(Default)]
struct VariantFinder {
    paths: VariantHosts,
}

impl RowVisitor for VariantFinder {
    fn rows<T: AggregateMergeable>(&mut self, _kind: RowKind, rows: &[T]) {
        for item in staged_items(rows).values() {
            let Some(path) = item[0].destination() else {
                continue;
            };
            let tally = ItemTally::of_rows(item);
            if tally.winner.is_none() || tally.winner_hosts.is_empty() {
                continue;
            }
            let mut variants: BTreeMap<String, Vec<String>> = BTreeMap::new();
            if !tally.payload {
                for row in item.iter().filter(|row| row.content_captured()) {
                    let Some(key) = row.content_variant_key() else {
                        continue;
                    };
                    let hosts = row
                        .clone()
                        .aggregate_mut()
                        .take()
                        .map(|p| p.hosts)
                        .unwrap_or_default();
                    variants.insert(key.into_owned(), hosts);
                }
            }
            if variants.len() < 2 {
                variants.clear();
            }
            self.paths.entry(path.to_string()).or_insert(PathHosts {
                winner: tally.winner_hosts,
                variants,
            });
        }
    }
}

/// The rows that stage a file, grouped by item, in row order. A row
/// whose carriage another section owns ([`AggregateMergeable::carriage_shadowed`])
/// is left out, so the carrying row's kind names the path even when the
/// shadowed row's kind is walked first.
fn staged_items<T: AggregateMergeable>(rows: &[T]) -> BTreeMap<String, Vec<T>> {
    let mut items: BTreeMap<String, Vec<T>> = BTreeMap::new();
    for row in rows
        .iter()
        .filter(|row| row.destination().is_some() && !row.carriage_shadowed())
    {
        items
            .entry(row.identity_key().into_owned())
            .or_default()
            .push(row.clone());
    }
    items
}

/// Make the selected variant's record the one each staged path ships
/// (spec § 6.10, "Which record ships"; decision 59): `ownership.paths`
/// and its tally take the record of the variant now `Selected` at the
/// path. Refine calls it after an operator's selection; a path with one
/// variant, and a snapshot with no ownership, are left as they are.
pub fn ship_selected_variants(snap: &mut InspectionSnapshot) {
    let Some(ownership) = snap.ownership.as_ref() else {
        return;
    };
    if ownership.fleet.variants.is_empty() && ownership.fleet.tmpfiles_variants.is_empty() {
        return;
    }
    let mut finder = SelectedFinder::default();
    visit_rows(snap, &mut finder);
    let ownership = snap.ownership.as_mut().expect("checked above");
    for (path, key) in finder.selected {
        if let Ok(dest) = Destination::new(&path) {
            ownership.ship_variant(&dest, &key);
        }
    }
}

/// The content key of each staged path's selected variant, the first
/// kind [`visit_rows`] walks naming the path, as [`VariantFinder`] reads
/// it.
#[derive(Default)]
struct SelectedFinder {
    selected: BTreeMap<String, String>,
}

impl RowVisitor for SelectedFinder {
    fn rows<T: AggregateMergeable>(&mut self, _kind: RowKind, rows: &[T]) {
        for item in staged_items(rows).values() {
            let Some(path) = item[0].destination() else {
                continue;
            };
            let Some(winner) = ItemTally::of_rows(item).winner else {
                continue;
            };
            if self.selected.contains_key(path) {
                continue;
            }
            if let Some(key) = item[winner].content_variant_key() {
                self.selected.insert(path.to_string(), key.into_owned());
            }
        }
    }
}

/// `paths`, `users`, `groups` and `tmpfiles_accounts` of a fleet's
/// ownership section, with the tallies of everything its hosts did not
/// agree on. `sections[i]` is host `hostnames[i]`'s, in host order.
pub(super) fn merge_recorded(
    sections: &[Option<&OwnershipSection>],
    hostnames: &[String],
    staged: &VariantHosts,
    merged: &mut OwnershipSection,
) {
    let hosts: Vec<(&str, Option<&OwnershipSection>)> = hostnames
        .iter()
        .map(String::as_str)
        .zip(sections.iter().copied())
        .collect();

    let (users, user_tallies) = merge_accounts(
        hosts
            .iter()
            .filter_map(|(host, s)| s.map(|s| (*host, &s.users))),
    );
    let (groups, group_tallies) = merge_accounts(
        hosts
            .iter()
            .filter_map(|(host, s)| s.map(|s| (*host, &s.groups))),
    );
    merged.users = users;
    merged.groups = groups;
    merged.fleet.users = user_tallies;
    merged.fleet.groups = group_tallies;

    let paths: BTreeSet<&Destination> = sections
        .iter()
        .flatten()
        .flat_map(|s| s.paths.keys())
        .collect();
    for path in paths {
        let path_hosts = staged.get(path.as_str());
        // Each variant settled over its own holders (decision 59); the
        // winner's is also the record the path ships by default.
        let mut variants: BTreeMap<String, VariantOwnership> = BTreeMap::new();
        for (key, holders) in path_hosts.map(|p| &p.variants).into_iter().flatten() {
            if let Some((record, tally)) = settle_path(&observed(&hosts, path, Some(holders))) {
                variants.insert(key.clone(), VariantOwnership { record, tally });
            }
        }
        if !variants.is_empty() {
            merged.fleet.variants.insert(path.clone(), variants);
        }
        let winners = path_hosts.map(|p| &p.winner);
        let Some((record, tally)) = settle_path(&observed(&hosts, path, winners)) else {
            continue;
        };
        merged.paths.insert(path.clone(), record);
        if let Some(tally) = tally {
            merged.fleet.paths.insert(path.clone(), tally);
        }
    }

    let fragments: BTreeSet<&Destination> = sections
        .iter()
        .flatten()
        .flat_map(|s| s.tmpfiles_accounts.keys())
        .collect();
    // A fragment's account lines come from a host holding the variant
    // that ships, as its ownership does (decision 59): the winner's by
    // default, and each variant's are kept for a selection to ship.
    let lines_of = |holders: Option<&Vec<String>>, fragment: &Destination| {
        deciding_hosts(&hosts, holders)
            .iter()
            .find_map(|(_, s)| s.and_then(|s| s.tmpfiles_accounts.get(fragment)))
            .cloned()
    };
    for fragment in fragments {
        let path_hosts = staged.get(fragment.as_str());
        let mut variants: BTreeMap<String, Vec<TmpfilesLine>> = BTreeMap::new();
        for (key, holders) in path_hosts.map(|p| &p.variants).into_iter().flatten() {
            if let Some(lines) = lines_of(Some(holders), fragment) {
                variants.insert(key.clone(), lines);
            }
        }
        if !variants.is_empty() {
            merged
                .fleet
                .tmpfiles_variants
                .insert(fragment.clone(), variants);
        }
        if let Some(lines) = lines_of(path_hosts.map(|p| &p.winner), fragment) {
            merged.tmpfiles_accounts.insert(fragment.clone(), lines);
        }
    }

    settle_section_ids(merged);
}

/// What each of `deciding`'s hosts ([`deciding_hosts`]) recorded at
/// `path`, in host order.
fn observed<'a>(
    hosts: &[(&'a str, Option<&'a OwnershipSection>)],
    path: &Destination,
    deciding: Option<&Vec<String>>,
) -> Vec<(&'a str, Option<&'a PathRecord>)> {
    deciding_hosts(hosts, deciding)
        .iter()
        .map(|(host, s)| (*host, s.and_then(|s| s.paths.get(path))))
        .collect()
}

/// The hosts that decide a path: those holding the variant `winners`
/// names when a merged row stages it, every host otherwise, in host
/// order.
fn deciding_hosts<'a>(
    hosts: &[(&'a str, Option<&'a OwnershipSection>)],
    winners: Option<&Vec<String>>,
) -> Vec<(&'a str, Option<&'a OwnershipSection>)> {
    hosts
        .iter()
        .filter(|(host, _)| winners.is_none_or(|w| w.iter().any(|h| h == host)))
        .copied()
        .collect()
}

/// The `/var` directories' ownership (§ 6.10's last ownership row): the
/// rule of `ownership.paths` across the hosts that have each directory,
/// in place of the first host's. Returns the tallies of the directories
/// whose hosts did not agree. `inputs[i]` is host `hostnames[i]`'s
/// storage section; `ownership` is the merged section whose pinned ids
/// the owners take.
pub(super) fn settle_var_directories(
    storage: &mut StorageSection,
    inputs: &[Option<&StorageSection>],
    hostnames: &[String],
    ownership: Option<&OwnershipSection>,
) -> BTreeMap<String, OwnershipTally> {
    let mut tallies = BTreeMap::new();
    for dir in &mut storage.var_directories {
        let observed: Vec<HostOwnership<'_>> = hostnames
            .iter()
            .zip(inputs)
            .filter_map(|(host, section)| {
                let found = (*section)?
                    .var_directories
                    .iter()
                    .find(|d| d.path == dir.path)?;
                Some((host.as_str(), Some((&found.ownership, None))))
            })
            .collect();
        let Some((mut settled, _clamp, mut tally)) = settle_ownership(&observed) else {
            continue;
        };
        if let Some(section) = ownership {
            settle_ownership_ids(&mut settled, section);
            settle_tally_ids(&mut tally, section);
        }
        dir.ownership = settled;
        if tally_has_news(&tally) {
            tallies.insert(dir.path.clone(), tally);
        }
    }
    tallies
}

/// One deciding host and what it recorded for a path: its ownership and
/// clamp, or `None` for no record.
type HostOwnership<'a> = (&'a str, Option<(&'a Ownership, Option<ModeClamp>)>);

/// The kind of record a host holds at a path, ranked for a tie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RecordKind {
    File,
    Directory,
    Symlink,
}

fn kind_of(record: &PathRecord) -> RecordKind {
    match record {
        PathRecord::File { .. } => RecordKind::File,
        PathRecord::Directory { .. } => RecordKind::Directory,
        PathRecord::Symlink => RecordKind::Symlink,
    }
}

/// One path's merged record and, when its deciding hosts disagreed, its
/// tally. The kind is the one the most deciding hosts recorded, a tie to
/// file, then directory, then link; a host that recorded another kind
/// takes no part. `None` when no deciding host recorded the path.
fn settle_path(
    observed: &[(&str, Option<&PathRecord>)],
) -> Option<(PathRecord, Option<OwnershipTally>)> {
    let mut counts: BTreeMap<RecordKind, usize> = BTreeMap::new();
    for record in observed.iter().filter_map(|(_, r)| *r) {
        *counts.entry(kind_of(record)).or_default() += 1;
    }
    let kind = counts
        .iter()
        .max_by(|(ka, a), (kb, b)| a.cmp(b).then_with(|| kb.cmp(ka)))
        .map(|(kind, _)| *kind)?;
    if kind == RecordKind::Symlink {
        return Some((PathRecord::Symlink, None));
    }
    let entries: Vec<HostOwnership<'_>> = observed
        .iter()
        .filter_map(|(host, record)| match record {
            None => Some((*host, None)),
            Some(r) if kind_of(r) != kind => None,
            Some(
                PathRecord::File { host: o, clamp } | PathRecord::Directory { host: o, clamp },
            ) => Some((*host, Some((o, *clamp)))),
            Some(PathRecord::Symlink) => None,
        })
        .collect();
    let (host, clamp, tally) = settle_ownership(&entries)?;
    let record = match kind {
        RecordKind::File => PathRecord::File { host, clamp },
        RecordKind::Directory => PathRecord::Directory { host, clamp },
        RecordKind::Symlink => unreachable!("a link returned above"),
    };
    Some((record, tally_has_news(&tally).then_some(tally)))
}

/// Whether a tally records any disagreement: more than one pair, a mode
/// outside the winning pair, or a host with no ownership beside one that
/// recorded it. Unknown on every host is the fallback, not news.
fn tally_has_news(tally: &OwnershipTally) -> bool {
    tally.owners.len() > 1
        || !tally.other_modes.is_empty()
        || (!tally.owners.is_empty() && !tally.unknown_hosts.is_empty())
}

/// How an owner or group sorts and groups: a named account by its name,
/// whatever its id on each host; an unnamed one by its id and the host's
/// name for it. The first element is the byte-order text: the name, or
/// the id as the catalog prints an unnamed account.
type AccountKey = (String, Option<String>);

fn account_key(account: &AccountRef) -> AccountKey {
    match account {
        AccountRef::Named { name, .. } => (name.as_str().to_string(), None),
        AccountRef::Unnamed { id, host_name } => (id.to_string(), host_name.clone()),
    }
}

/// One recorded host's view of a path.
struct Recorded<'a> {
    host: &'a str,
    owner: &'a AccountRef,
    group: &'a AccountRef,
    raw: Mode,
    image: Mode,
    clamp: Option<ModeClamp>,
}

/// The ownership a set of deciding hosts settles on (§ 6.10, decision
/// 15), its clamp, and the tally. The hosts that recorded ownership
/// decide: owner and group are the most prevalent pair, a tie to the
/// first in byte order of owner, then group; the mode is the AND of
/// every recorded host's image mode, each clamp applied first, so it is
/// never wider than any host holding the content. With no
/// recorded host, `Unknown` when one host's `stat` failed, `None` when
/// none recorded anything.
fn settle_ownership(
    observed: &[HostOwnership<'_>],
) -> Option<(Ownership, Option<ModeClamp>, OwnershipTally)> {
    let mut recorded: Vec<Recorded<'_>> = Vec::new();
    let mut unknown_hosts = Vec::new();
    let mut unknown_reason = None;
    for (host, seen) in observed {
        match seen {
            Some((Ownership::Recorded { owner, group, mode }, clamp)) => recorded.push(Recorded {
                host,
                owner,
                group,
                raw: *mode,
                image: clamp.map_or(*mode, |c| c.mode),
                clamp: *clamp,
            }),
            Some((Ownership::Unknown { reason }, _)) => {
                unknown_reason.get_or_insert(reason);
                unknown_hosts.push(host.to_string());
            }
            None => unknown_hosts.push(host.to_string()),
        }
    }

    if recorded.is_empty() {
        let reason = unknown_reason?;
        return Some((
            Ownership::Unknown {
                reason: reason.clone(),
            },
            None,
            OwnershipTally {
                unknown_hosts,
                ..Default::default()
            },
        ));
    }

    // Pairs by owner, then group, each with its hosts in host order.
    let mut pairs: BTreeMap<(AccountKey, AccountKey), Vec<&Recorded<'_>>> = BTreeMap::new();
    for seen in &recorded {
        pairs
            .entry((account_key(seen.owner), account_key(seen.group)))
            .or_default()
            .push(seen);
    }
    let mut ranked: Vec<Vec<&Recorded<'_>>> = pairs.into_values().collect();
    // Stable over the map's byte order, so a tie keeps the first pair.
    ranked.sort_by_key(|hosts| std::cmp::Reverse(hosts.len()));

    let winner = &ranked[0];
    let raw = and_modes(recorded.iter().map(|r| r.raw));
    let image = and_modes(recorded.iter().map(|r| r.image));
    // The record keeps the AND of the raw modes; the image mode, when
    // narrower, is the clamp's.
    let clamp = if image == raw {
        None
    } else {
        recorded.iter().find_map(|r| r.clamp).map(|c| ModeClamp {
            mode: image,
            reason: c.reason,
        })
    };
    let owner = settled_ref(winner.iter().map(|r| r.owner));
    let group = settled_ref(winner.iter().map(|r| r.group));

    let owners: Vec<OwnerHosts> = ranked
        .iter()
        .map(|hosts| OwnerHosts {
            owner: settled_ref(hosts.iter().map(|r| r.owner)),
            group: settled_ref(hosts.iter().map(|r| r.group)),
            hosts: hosts.iter().map(|r| r.host.to_string()).collect(),
        })
        .collect();
    // The hosts outside the winning pair whose image mode lacks a bit
    // the pair's own AND has: the facts `narrower_mode_elsewhere` names.
    let pair_image = and_modes(winner.iter().map(|r| r.image));
    let mut by_mode: BTreeMap<u16, Vec<String>> = BTreeMap::new();
    for seen in ranked[1..]
        .iter()
        .flatten()
        .filter(|r| pair_image.bits() & !r.image.bits() != 0)
    {
        by_mode
            .entry(seen.image.bits())
            .or_default()
            .push(seen.host.to_string());
    }
    let mut other_modes: Vec<ModeHosts> = by_mode
        .into_iter()
        .map(|(bits, hosts)| ModeHosts {
            mode: Mode::new(bits).expect("a recorded mode's bits are a mode"),
            hosts,
        })
        .collect();
    for entry in &mut other_modes {
        entry.hosts.sort_by_key(|h| host_index(observed, h));
    }

    Some((
        Ownership::Recorded {
            owner,
            group,
            mode: raw,
        },
        clamp,
        OwnershipTally {
            owners,
            other_modes,
            unknown_hosts,
        },
    ))
}

/// The host's place in `observed`, the merge's host order.
fn host_index(observed: &[HostOwnership<'_>], host: &str) -> usize {
    observed
        .iter()
        .position(|(h, _)| *h == host)
        .unwrap_or(usize::MAX)
}

/// The bitwise AND of `modes`.
fn and_modes(modes: impl Iterator<Item = Mode>) -> Mode {
    let bits = modes.fold(u16::MAX, |acc, m| acc & m.bits());
    Mode::new(bits).expect("the AND of modes is a mode")
}

/// One account reference for references that share a key: the first
/// one, holding the most prevalent id among them, a tie to the lowest.
/// The account pass later moves a named account to its pinned id.
fn settled_ref<'a>(refs: impl Iterator<Item = &'a AccountRef>) -> AccountRef {
    let refs: Vec<&AccountRef> = refs.collect();
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for r in &refs {
        *counts.entry(r.id()).or_default() += 1;
    }
    let id = counts
        .iter()
        .max_by(|(ia, a), (ib, b)| a.cmp(b).then_with(|| ib.cmp(ia)))
        .map(|(id, _)| *id)
        .expect("a pair has at least one host");
    match refs[0].clone() {
        AccountRef::Named { name, .. } => AccountRef::Named { name, id },
        unnamed @ AccountRef::Unnamed { .. } => unnamed,
    }
}

/// A host's answer for one account name, user or group.
trait Lookup {
    type Account: Account;
    fn found(&self) -> Option<&Self::Account>;
    fn from_found(account: Self::Account) -> Self;
    fn not_found() -> Self;
}

/// A host's entry for one account, user or group.
trait Account: Clone {
    fn id(&self) -> u32;
    fn set_id(&mut self, id: u32);
    fn source(&self) -> AccountSource;
    fn set_source(&mut self, source: AccountSource);
    fn declared_by(&self) -> Option<&SysusersDeclaration>;
    fn set_declared_by(&mut self, declared_by: Option<SysusersDeclaration>);
}

impl Lookup for UserLookup {
    type Account = HostUser;
    fn found(&self) -> Option<&HostUser> {
        match self {
            Self::Found(user) => Some(user),
            Self::NotFound => None,
        }
    }
    fn from_found(account: HostUser) -> Self {
        Self::Found(account)
    }
    fn not_found() -> Self {
        Self::NotFound
    }
}

impl Lookup for GroupLookup {
    type Account = HostGroup;
    fn found(&self) -> Option<&HostGroup> {
        match self {
            Self::Found(group) => Some(group),
            Self::NotFound => None,
        }
    }
    fn from_found(account: HostGroup) -> Self {
        Self::Found(account)
    }
    fn not_found() -> Self {
        Self::NotFound
    }
}

impl Account for HostUser {
    fn id(&self) -> u32 {
        self.uid
    }
    fn set_id(&mut self, id: u32) {
        self.uid = id;
    }
    fn source(&self) -> AccountSource {
        self.source
    }
    fn set_source(&mut self, source: AccountSource) {
        self.source = source;
    }
    fn declared_by(&self) -> Option<&SysusersDeclaration> {
        self.declared_by.as_ref()
    }
    fn set_declared_by(&mut self, declared_by: Option<SysusersDeclaration>) {
        self.declared_by = declared_by;
    }
}

impl Account for HostGroup {
    fn id(&self) -> u32 {
        self.gid
    }
    fn set_id(&mut self, id: u32) {
        self.gid = id;
    }
    fn source(&self) -> AccountSource {
        self.source
    }
    fn set_source(&mut self, source: AccountSource) {
        self.source = source;
    }
    fn declared_by(&self) -> Option<&SysusersDeclaration> {
        self.declared_by.as_ref()
    }
    fn set_declared_by(&mut self, declared_by: Option<SysusersDeclaration>) {
        self.declared_by = declared_by;
    }
}

/// One namespace's accounts across the hosts, `(host, map)` in host
/// order: one entry per name and the tallies of the accounts the hosts
/// did not agree on (§ 6.10, decisions 16, 18, 38, 51).
///
/// A name some host found is `Found`, whatever the others answered; a
/// name no host found is `NotFound`. The found accounts are pinned in
/// the collision rule's order: the one whose most prevalent id the most
/// hosts hold first, a tie in byte order of name. Each takes its most
/// prevalent id that no earlier account took and that is not 0 unless
/// the name is `root`, a tie to the lowest; an account with none left is
/// not pinned. Its other fields come from the first host holding the
/// pinned id (or, unpinned, its most prevalent id): primary group, home
/// and shell; `source` is a directory if any host's is; `declared_by` is
/// decision 51's.
fn merge_accounts<'a, L: Lookup + 'a>(
    hosts: impl Iterator<Item = (&'a str, &'a BTreeMap<AccountName, L>)>,
) -> (
    BTreeMap<AccountName, L>,
    BTreeMap<AccountName, AccountTally>,
) {
    let mut found: BTreeMap<&AccountName, Vec<(&str, &L::Account)>> = BTreeMap::new();
    let mut names: BTreeSet<&AccountName> = BTreeSet::new();
    for (host, map) in hosts {
        for (name, lookup) in map {
            names.insert(name);
            if let Some(account) = lookup.found() {
                found.entry(name).or_default().push((host, account));
            }
        }
    }

    let ranked: BTreeMap<&AccountName, Vec<IdHosts>> = found
        .iter()
        .map(|(name, seen)| (*name, rank_ids(seen)))
        .collect();
    let mut order: Vec<&AccountName> = ranked.keys().copied().collect();
    order.sort_by_key(|name| std::cmp::Reverse(ranked[name][0].hosts.len()));

    let mut taken: BTreeSet<u32> = BTreeSet::new();
    let mut accounts = BTreeMap::new();
    let mut tallies = BTreeMap::new();
    for name in order {
        let ids = &ranked[name];
        let pinned = ids
            .iter()
            .map(|entry| entry.id)
            .find(|&id| !taken.contains(&id) && (id != 0 || name.as_str() == ROOT));
        if let Some(id) = pinned {
            taken.insert(id);
        }
        let held = pinned.unwrap_or(ids[0].id);
        let seen = &found[name];
        let deciding: Vec<&L::Account> = seen
            .iter()
            .filter(|(_, account)| account.id() == held)
            .map(|(_, account)| *account)
            .collect();
        let mut account = deciding[0].clone();
        account.set_id(held);
        let sources = rank_sources(seen);
        if sources.iter().any(|s| s.source == AccountSource::Directory) {
            account.set_source(AccountSource::Directory);
        }
        account.set_declared_by(declared_by(&deciding));
        accounts.insert(name.clone(), L::from_found(account));

        if ids.len() > 1 || sources.len() > 1 || pinned.is_none() {
            tallies.insert(
                name.clone(),
                AccountTally {
                    ids: ids.clone(),
                    pinned,
                    sources,
                },
            );
        }
    }
    for name in names {
        accounts
            .entry(name.clone())
            .or_insert_with(|| L::not_found());
    }
    (accounts, tallies)
}

/// Each id with the hosts that hold it: the most hosts first, a tie to
/// the lower id; hosts in host order.
fn rank_ids<A: Account>(seen: &[(&str, &A)]) -> Vec<IdHosts> {
    let mut by_id: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for (host, account) in seen {
        by_id
            .entry(account.id())
            .or_default()
            .push(host.to_string());
    }
    let mut ids: Vec<IdHosts> = by_id
        .into_iter()
        .map(|(id, hosts)| IdHosts { id, hosts })
        .collect();
    // Stable over id order, so a tie keeps the lower id.
    ids.sort_by_key(|entry| std::cmp::Reverse(entry.hosts.len()));
    ids
}

/// Each source with the hosts that resolved the account from it, local
/// files first.
fn rank_sources<A: Account>(seen: &[(&str, &A)]) -> Vec<SourceHosts> {
    [AccountSource::LocalFiles, AccountSource::Directory]
        .into_iter()
        .filter_map(|source| {
            let hosts: Vec<String> = seen
                .iter()
                .filter(|(_, account)| account.source() == source)
                .map(|(host, _)| host.to_string())
                .collect();
            (!hosts.is_empty()).then_some(SourceHosts { source, hosts })
        })
        .collect()
}

/// Decision 51: the most prevalent declaration among the hosts that hold
/// the pinned id; a tie to the first by declaring file name, then by
/// declared id (a pinned id in number order before an unpinned one), and
/// no declaration loses every tie.
fn declared_by<A: Account>(deciding: &[&A]) -> Option<SysusersDeclaration> {
    let mut counts: Vec<(Option<&SysusersDeclaration>, usize)> = Vec::new();
    for account in deciding {
        let declared = account.declared_by();
        match counts.iter_mut().find(|(d, _)| *d == declared) {
            Some((_, n)) => *n += 1,
            None => counts.push((declared, 1)),
        }
    }
    counts.sort_by(|(da, na), (db, nb)| {
        nb.cmp(na)
            .then_with(|| declaration_key(*da).cmp(&declaration_key(*db)))
    });
    counts.first().and_then(|(d, _)| d.cloned())
}

/// How declarations sort in a tie: any declaration before none, then by
/// file name, then by declared id.
fn declaration_key(declared: Option<&SysusersDeclaration>) -> (bool, String, (bool, u32)) {
    match declared {
        None => (true, String::new(), (true, 0)),
        Some(declaration) => {
            let file = match &declaration.file {
                SysusersFile::Named { name } => name.as_str().to_string(),
                SysusersFile::Refused { host_name } => host_name.clone(),
            };
            let id = match declaration.id {
                SysusersId::Pinned { id } => (false, id),
                SysusersId::Unpinned => (true, 0),
            };
            (false, file, id)
        }
    }
}

/// Move every named owner and group in the merged section, and every
/// user's primary group, to its account's pinned id, so a path and its
/// account never name two ids for one name.
fn settle_section_ids(section: &mut OwnershipSection) {
    let pins = Pins::of(section);
    for record in section.paths.values_mut() {
        if let PathRecord::File { host, .. } | PathRecord::Directory { host, .. } = record {
            pins.settle_ownership(host);
        }
    }
    for tally in section.fleet.paths.values_mut() {
        pins.settle_tally(tally);
    }
    for variant in section
        .fleet
        .variants
        .values_mut()
        .flat_map(|v| v.values_mut())
    {
        if let PathRecord::File { host, .. } | PathRecord::Directory { host, .. } =
            &mut variant.record
        {
            pins.settle_ownership(host);
        }
        if let Some(tally) = variant.tally.as_mut() {
            pins.settle_tally(tally);
        }
    }
    for lookup in section.users.values_mut() {
        if let UserLookup::Found(user) = lookup {
            pins.settle(&mut user.primary_group, &pins.groups);
        }
    }
}

fn settle_ownership_ids(ownership: &mut Ownership, section: &OwnershipSection) {
    Pins::of(section).settle_ownership(ownership);
}

fn settle_tally_ids(tally: &mut OwnershipTally, section: &OwnershipSection) {
    Pins::of(section).settle_tally(tally);
}

/// The pinned id of every account a fleet's hosts gave more than one id.
struct Pins {
    users: BTreeMap<AccountName, u32>,
    groups: BTreeMap<AccountName, u32>,
}

impl Pins {
    fn of(section: &OwnershipSection) -> Self {
        let pinned = |tallies: &BTreeMap<AccountName, AccountTally>| {
            tallies
                .iter()
                .filter_map(|(name, tally)| tally.pinned.map(|id| (name.clone(), id)))
                .collect()
        };
        Self {
            users: pinned(&section.fleet.users),
            groups: pinned(&section.fleet.groups),
        }
    }

    fn settle(&self, account: &mut AccountRef, pins: &BTreeMap<AccountName, u32>) {
        if let AccountRef::Named { name, id } = account
            && let Some(pinned) = pins.get(name)
        {
            *id = *pinned;
        }
    }

    fn settle_ownership(&self, ownership: &mut Ownership) {
        if let Ownership::Recorded { owner, group, .. } = ownership {
            self.settle(owner, &self.users);
            self.settle(group, &self.groups);
        }
    }

    fn settle_tally(&self, tally: &mut OwnershipTally) {
        for pair in &mut tally.owners {
            self.settle(&mut pair.owner, &self.users);
            self.settle(&mut pair.group, &self.groups);
        }
    }
}
