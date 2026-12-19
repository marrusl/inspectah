//! The fleet notices (spec § 10): accounts whose ids differ across a
//! fleet's hosts, local users whose other fields differ, and the hosts'
//! own changes the image does not carry.
//!
//! Each is a typed value the catalog words (§ 3.5), so the audit report,
//! the Containerfile and the warning lines render one sentence from one
//! value. Computed from a decided fleet snapshot, never stored: the
//! account tallies come from the ownership merge (§ 6.10), the user
//! fields from the users merge, and the dropped host changes from each item's dispositions and variant hosts.
//! A single host has neither.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::defaults::reasons::DefaultReason;
use crate::snapshot::InspectionSnapshot;
use crate::types::account_name::AccountName;
use crate::types::advisory::IdHosts;
use crate::types::finding::Disposition;
use crate::types::ownership::{
    AccountRef, AccountSource, AccountTally, GroupLookup, Ownership, OwnershipSection, PathRecord,
    UserLookup,
};
use crate::types::users::UserField;

use super::advisories::ItemTally;
use super::facts::{RowKind, RowVisitor, visit_rows};
use super::merge::AggregateMergeable;

/// Most paths the host changes notice names; the audit report lists all.
pub const HOST_CHANGES_PATHS_SHOWN: usize = 3;

/// A fleet notice, tagged `kind` with its wire name, its fields typed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// No `deny_unknown_fields`: serde refuses it beside a flattened field.
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FleetNotice {
    /// A local account the hosts hold at more than one id, or that no id
    /// was left to pin (§ 6.10 rule 4), with the directories recorded as
    /// its (decision 19). No repair is generated.
    AccountIdsDiffer {
        namespace: AccountNamespace,
        name: AccountName,
        /// The id the image creates the account with; absent when it is
        /// created without a fixed id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_id: Option<u32>,
        /// Every id other than the pinned one, with the hosts that hold
        /// it: every id when the account is not pinned.
        other_ids: Vec<IdHosts>,
        /// The directories recorded as the account's, sorted; absent when
        /// none is.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        directories: Vec<String>,
    },
    /// [`Self::AccountIdsDiffer`] for a directory account (decision 16):
    /// the image never creates it, and owns its files by the pinned id,
    /// or by root when it is not pinned (§ 6.10 rule 4). A kind of its
    /// own, since its sentence differs throughout.
    DirectoryAccountIdsDiffer {
        namespace: AccountNamespace,
        name: AccountName,
        /// The id the image owns the account's files by; absent when
        /// they fall back to root.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_id: Option<u32>,
        /// Every id other than the pinned one, with the hosts that hold
        /// it: every id when the account is not pinned.
        other_ids: Vec<IdHosts>,
        /// The directories recorded as the account's, sorted; absent when
        /// none is.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        directories: Vec<String>,
    },
    /// A local user whose hosts disagree on one [`UserField`]: the export
    /// gives the user that field's conservative value, not any one host's.
    /// One notice per field, so each says what the export did; the
    /// catalog's lists name at most three items.
    UserFieldDiffers { name: AccountName, field: UserField },
    /// Rows where at least one host's own content is not in the image, by
    /// reason, with the first few paths (§ 10, "Host changes not
    /// carried").
    ///
    /// The counts are one field per reason on the wire, not a list: the
    /// catalog's list rendering names at most three items, and there are
    /// four reasons.
    HostChangesNotCarried {
        #[serde(flatten)]
        counts_by_reason: ReasonCounts,
        first_paths: Vec<String>,
    },
}

/// Whether an account is a user or a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountNamespace {
    User,
    Group,
}

/// Why a host's own content is not in the image. Each is a count field
/// of [`ReasonCounts`] on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HostChangeReason {
    /// Excluded: the hosts hold different content (§ 6.2).
    PerHostContent,
    /// Excluded: not every host has it (§ 6.1).
    NotOnEveryHost,
    /// Excluded: not every host included it (§ 4.4).
    NotIncludedOnEveryHost,
    /// Included with one variant, which leaves out the others.
    OtherVariantSelected,
}

/// How many rows each [`HostChangeReason`] leaves out, zero included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasonCounts {
    pub per_host_content: u32,
    pub not_on_every_host: u32,
    pub not_included_on_every_host: u32,
    pub other_variant_selected: u32,
}

impl ReasonCounts {
    fn add(&mut self, reason: HostChangeReason) {
        let count = match reason {
            HostChangeReason::PerHostContent => &mut self.per_host_content,
            HostChangeReason::NotOnEveryHost => &mut self.not_on_every_host,
            HostChangeReason::NotIncludedOnEveryHost => &mut self.not_included_on_every_host,
            HostChangeReason::OtherVariantSelected => &mut self.other_variant_selected,
        };
        *count += 1;
    }
}

/// One row whose hosts' own content the image does not carry, and the
/// hosts whose content that is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChange {
    pub path: String,
    pub reason: HostChangeReason,
    pub hosts: Vec<String>,
}

/// Every account a fleet's hosts hold at more than one id, or that was
/// left unpinned: users, then groups, each by name. A directory account
/// (the merged section's `source`, the one the ownership resolver reads)
/// is a [`FleetNotice::DirectoryAccountIdsDiffer`]. Empty for a single
/// host, whose ownership has no fleet tallies.
pub fn account_ids_differ(snap: &InspectionSnapshot) -> Vec<FleetNotice> {
    let Some(ownership) = snap.ownership.as_ref() else {
        return Vec::new();
    };
    let namespaces = [
        (AccountNamespace::User, &ownership.fleet.users),
        (AccountNamespace::Group, &ownership.fleet.groups),
    ];
    namespaces
        .into_iter()
        .flat_map(|(namespace, tallies)| {
            tallies
                .iter()
                .filter(|(_, tally)| tally.ids.len() > 1 || tally.unpinned())
                .map(move |(name, tally)| {
                    let name = name.clone();
                    let pinned_id = tally.pinned;
                    let other_ids = other_ids(tally);
                    let directories = account_directories(snap, namespace, &name);
                    if is_directory(ownership, namespace, &name) {
                        FleetNotice::DirectoryAccountIdsDiffer {
                            namespace,
                            name,
                            pinned_id,
                            other_ids,
                            directories,
                        }
                    } else {
                        FleetNotice::AccountIdsDiffer {
                            namespace,
                            name,
                            pinned_id,
                            other_ids,
                            directories,
                        }
                    }
                })
        })
        .collect()
}

/// One [`FleetNotice::UserFieldDiffers`] per local user and field the
/// hosts disagree on, users by name, then fields in [`UserField`] order.
/// Empty for a single host. A name `AccountName` refuses has no notice:
/// the export refuses that user whole.
pub fn user_fields_differ(snap: &InspectionSnapshot) -> Vec<FleetNotice> {
    let Some(users) = snap.users_groups.as_ref() else {
        return Vec::new();
    };
    users
        .fleet_fields_differ
        .iter()
        .filter_map(|(name, fields)| Some((AccountName::parse(name).ok()?, fields)))
        .flat_map(|(name, fields)| {
            fields
                .iter()
                .map(move |&field| FleetNotice::UserFieldDiffers {
                    name: name.clone(),
                    field,
                })
        })
        .collect()
}

/// Whether the merged section records `name` as a directory account.
fn is_directory(
    ownership: &OwnershipSection,
    namespace: AccountNamespace,
    name: &AccountName,
) -> bool {
    match namespace {
        AccountNamespace::User => matches!(
            ownership.users.get(name),
            Some(UserLookup::Found(u)) if u.source == AccountSource::Directory
        ),
        AccountNamespace::Group => matches!(
            ownership.groups.get(name),
            Some(GroupLookup::Found(g)) if g.source == AccountSource::Directory
        ),
    }
}

/// The tally's ids other than the pinned one.
fn other_ids(tally: &AccountTally) -> Vec<IdHosts> {
    tally
        .ids
        .iter()
        .filter(|ids| Some(ids.id) != tally.pinned)
        .cloned()
        .collect()
}

/// The directories the merged snapshot records as the account's: carried
/// directories in `ownership.paths` whose recorded owner (a user) or
/// group (a group) names it.
fn account_directories(
    snap: &InspectionSnapshot,
    namespace: AccountNamespace,
    name: &AccountName,
) -> Vec<String> {
    let names_it = |ownership: &Ownership| match ownership {
        Ownership::Recorded { owner, group, .. } => {
            let account = match namespace {
                AccountNamespace::User => owner,
                AccountNamespace::Group => group,
            };
            matches!(account, AccountRef::Named { name: n, .. } if n == name)
        }
        Ownership::Unknown { .. } => false,
    };
    let mut out: BTreeSet<String> = BTreeSet::new();
    if let Some(ownership) = snap.ownership.as_ref() {
        for (path, record) in &ownership.paths {
            if let PathRecord::Directory { host, .. } = record
                && names_it(host)
            {
                out.insert(path.as_str().to_string());
            }
        }
    }
    out.into_iter().collect()
}

/// Every row of a decided fleet snapshot where at least one host's own
/// content is not in the image, by path. Rows that stage a file only:
/// a package or a unit state is not a host's content.
///
/// - An excluded row whose reason is `per_host_content`,
///   `not_on_every_host` or `not_included_on_every_host`, whatever its
///   edit: every host that has it.
/// - An included row of a kind that shows its winner's competition, whose
///   winner leaves out another variant: the hosts of the variants left
///   out.
///
/// A locked row, a machine-state row and an informational row are not
/// counted: they have notices of their own, or decide nothing.
pub fn host_changes(snap: &InspectionSnapshot) -> Vec<HostChange> {
    if snap.aggregate_meta.is_none() {
        return Vec::new();
    }
    let mut finder = ChangeFinder::default();
    visit_rows(snap, &mut finder);
    let mut out = finder.changes;
    out.sort_by(|a, b| a.path.cmp(&b.path).then(a.reason.cmp(&b.reason)));
    out
}

/// The notice that sums [`host_changes`]: the count per reason and the
/// first [`HOST_CHANGES_PATHS_SHOWN`] paths. `None` when
/// nothing is left out.
pub fn host_changes_not_carried(changes: &[HostChange]) -> Option<FleetNotice> {
    if changes.is_empty() {
        return None;
    }
    let mut counts = ReasonCounts::default();
    for change in changes {
        counts.add(change.reason);
    }
    let mut paths: Vec<String> = Vec::new();
    for change in changes {
        if paths.len() == HOST_CHANGES_PATHS_SHOWN {
            break;
        }
        if !paths.contains(&change.path) {
            paths.push(change.path.clone());
        }
    }
    Some(FleetNotice::HostChangesNotCarried {
        counts_by_reason: counts,
        first_paths: paths,
    })
}

#[derive(Default)]
struct ChangeFinder {
    changes: Vec<HostChange>,
}

impl RowVisitor for ChangeFinder {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &[T]) {
        let mut items: BTreeMap<String, Vec<T>> = BTreeMap::new();
        for row in rows.iter().filter(|row| row.destination().is_some()) {
            items
                .entry(row.identity_key().into_owned())
                .or_default()
                .push(row.clone());
        }
        for item in items.values() {
            if let Some(change) = item_change(kind, item) {
                self.changes.push(change);
            }
        }
    }
}

/// The host change one item's rows hold, if any.
fn item_change<T: AggregateMergeable>(kind: RowKind, rows: &[T]) -> Option<HostChange> {
    let tally = ItemTally::of_rows(rows);
    let winner = &rows[tally.winner?];
    let path = winner.destination()?.to_string();
    let Some(Disposition::Decided {
        include, reason, ..
    }) = winner.disposition()
    else {
        return None;
    };
    let excluded_by = match reason {
        Some(DefaultReason::PerHostContent) => Some(HostChangeReason::PerHostContent),
        Some(DefaultReason::NotOnEveryHost) => Some(HostChangeReason::NotOnEveryHost),
        Some(DefaultReason::NotIncludedOnEveryHost) => {
            Some(HostChangeReason::NotIncludedOnEveryHost)
        }
        _ => None,
    };
    let prevalences: Vec<_> = rows.iter().map(prevalence).collect();
    let present = || -> Vec<String> {
        let mut hosts: BTreeSet<String> = BTreeSet::new();
        for p in prevalences.iter().flatten() {
            hosts.extend(p.aggregate_hosts.clone().unwrap_or_else(|| p.hosts.clone()));
        }
        hosts.into_iter().collect()
    };
    match (include, excluded_by) {
        (false, Some(reason)) => Some(HostChange {
            path,
            reason,
            hosts: present(),
        }),
        (true, _) if kind.shows_winner_advisories() && tally.rest > 0 => {
            let winners: BTreeSet<&String> = tally.winner_hosts.iter().collect();
            let hosts: Vec<String> = if rows.len() > 1 {
                let mut left_out: BTreeSet<String> = BTreeSet::new();
                for (row, p) in rows.iter().zip(&prevalences) {
                    if row.content_captured()
                        && let Some(p) = p
                    {
                        left_out.extend(p.hosts.iter().filter(|h| !winners.contains(h)).cloned());
                    }
                }
                left_out.into_iter().collect()
            } else {
                present()
                    .into_iter()
                    .filter(|h| !winners.contains(h))
                    .collect()
            };
            Some(HostChange {
                path,
                reason: HostChangeReason::OtherVariantSelected,
                hosts,
            })
        }
        _ => None,
    }
}

/// A row's prevalence, read through a copy as [`ItemTally`] reads it.
fn prevalence<T: AggregateMergeable>(
    row: &T,
) -> Option<crate::types::aggregate::AggregatePrevalence> {
    row.clone().aggregate_mut().take()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, reason: HostChangeReason) -> HostChange {
        HostChange {
            path: path.into(),
            reason,
            hosts: vec!["web-1".into()],
        }
    }

    /// The notice counts each reason and names the first paths once each.
    #[test]
    fn host_changes_notice_counts_by_reason() {
        assert_eq!(host_changes_not_carried(&[]), None);
        let changes = [
            change("/etc/a.conf", HostChangeReason::NotOnEveryHost),
            change("/etc/b.conf", HostChangeReason::PerHostContent),
            change("/etc/c.conf", HostChangeReason::NotOnEveryHost),
            change("/etc/d.conf", HostChangeReason::OtherVariantSelected),
        ];
        assert_eq!(
            host_changes_not_carried(&changes),
            Some(FleetNotice::HostChangesNotCarried {
                counts_by_reason: ReasonCounts {
                    per_host_content: 1,
                    not_on_every_host: 2,
                    not_included_on_every_host: 0,
                    other_variant_selected: 1,
                },
                first_paths: vec![
                    "/etc/a.conf".into(),
                    "/etc/b.conf".into(),
                    "/etc/c.conf".into()
                ],
            })
        );
    }

    /// One notice per user and field the merge recorded, users by name
    /// and fields in order; a name `AccountName` refuses has none, and a
    /// snapshot with no record has none.
    #[test]
    fn user_field_notices_follow_the_merge_record() {
        use crate::types::users::{UserField, UserGroupSection};
        let mut snap = InspectionSnapshot::new();
        assert!(user_fields_differ(&snap).is_empty());
        snap.users_groups = Some(UserGroupSection {
            fleet_fields_differ: BTreeMap::from([
                (
                    "bob".to_string(),
                    BTreeSet::from([UserField::SshKeys, UserField::Password]),
                ),
                ("alice".to_string(), BTreeSet::from([UserField::Shell])),
                ("-bad".to_string(), BTreeSet::from([UserField::Home])),
            ]),
            ..Default::default()
        });
        let name = |n: &str| AccountName::parse(n).expect("an account name");
        assert_eq!(
            user_fields_differ(&snap),
            vec![
                FleetNotice::UserFieldDiffers {
                    name: name("alice"),
                    field: UserField::Shell,
                },
                FleetNotice::UserFieldDiffers {
                    name: name("bob"),
                    field: UserField::Password,
                },
                FleetNotice::UserFieldDiffers {
                    name: name("bob"),
                    field: UserField::SshKeys,
                },
            ]
        );
    }
}
