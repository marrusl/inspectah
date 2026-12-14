//! What a fleet item's rows say about its winner, and the carry
//! advisories that follow from it (spec § 6.1, § 6.2, § 6.8, § 6.13).
//!
//! A carry advisory is computed, never stored (§ 3.4 rule 2): the merge
//! records each variant's hosts and the fleet's host count, and
//! [`item_advisories`] derives `tied_winner`, `minority_winner`,
//! `payload_differs` and `content_not_read` from them. [`ItemTally`] is
//! the reading of one item's rows that both this module and the fleet
//! pass (`decide_fleet`, which reads the winner's hosts and the hosts
//! present) use, so the two cannot disagree on what the rows hold.

use crate::snapshot::InspectionSnapshot;
use crate::types::advisory::CarryAdvisory;
use crate::types::aggregate::{AggregatePrevalence, ValueEntry, VariantSelection};
use crate::types::selinux::FcontextRule;

use super::facts::{ItemKey, RowKind, RowVisitor, visit_rows};
use super::merge::AggregateMergeable;

/// One fleet item's rows, read for its winner (spec § 6.2, § 6.8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemTally {
    /// The index, among the item's rows, of the row that carries the
    /// item's one disposition: its `Selected` or `Only` row. `None` when
    /// no row has a payload to carry (every copy unread, a placeholder).
    pub winner: Option<usize>,
    /// The hosts that hold the winning variant or payload, sorted.
    pub winner_hosts: Vec<String>,
    /// How many hosts hold each other variant or value the item competes
    /// with, where the merge kept its count, in rank order.
    pub others: Vec<u32>,
    /// How many hosts hold a variant or payload other than the winner,
    /// whether or not the merge kept each one's count.
    pub rest: u32,
    /// How many hosts have the item but could not read their copy.
    pub unread: u32,
    /// How many hosts have the item at all (spec § 6.1).
    pub present: u32,
    /// How many hosts the fleet has.
    pub total: u32,
    /// Whether the item's winner is a payload with no content picker
    /// (§ 6.8), which shows `payload_differs`: a kind with no variants,
    /// a value list, or an unmanaged path where no entry is offered.
    pub payload: bool,
}

impl ItemTally {
    /// The tally of one item's merged rows, in the merge's rank order.
    ///
    /// A variant kind's winner is its `Selected` or `Only` row. The rows
    /// it competes with are the other rows with a content key whose copy
    /// was read, or, where the winner has no key (an unmanaged path where
    /// no entry is offered), the other entries compared by value. A host
    /// whose copy could not be read holds no variant and is counted in
    /// `unread`, as is a host its row lists in `unread_hosts`; a
    /// placeholder holds none and is only present.
    pub fn of_rows<T: AggregateMergeable>(rows: &[T]) -> Self {
        let read: Vec<(Option<AggregatePrevalence>, Option<VariantSelection>)> = rows
            .iter()
            .map(|row| (prevalence(row), selection(row)))
            .collect();
        let Some((first, _)) = read.first() else {
            return Self::default();
        };
        let first = first.clone().unwrap_or_default();
        let present = u32_of(first.aggregate_count.unwrap_or(first.count));
        let total = u32_of(first.total);

        let picker = read.iter().any(|(_, s)| s.is_some());
        if !picker {
            // No picker. A kind with one payload per item has one row, its
            // payload's hosts in `payload_hosts` when hosts differ, and
            // each other payload's host count in `other_payload_counts`.
            // A kind with content variants and no picker (a language
            // environment) has a row per variant, in rank order.
            let winner_hosts = first.payload_hosts.clone().unwrap_or(first.hosts.clone());
            let rest = present.saturating_sub(u32_of(winner_hosts.len()));
            let others = if read.len() > 1 {
                read[1..]
                    .iter()
                    .map(|(p, _)| p.as_ref().map_or(0, |p| u32_of(p.count)))
                    .collect()
            } else {
                first.other_payload_counts.clone()
            };
            return Self {
                winner: Some(0),
                winner_hosts,
                others,
                rest,
                unread: 0,
                present,
                total,
                payload: true,
            };
        }

        let has_payload = |row: &T| row.content_variant_key().is_some() && row.content_captured();
        // An unread copy keeps its own row, except at a carriable path
        // the machine-state carve-out merges, where it is only listed.
        let unread = rows
            .iter()
            .zip(&read)
            .filter(|(row, _)| row.content_variant_key().is_some() && !row.content_captured())
            .map(|(_, (p, _))| p.as_ref().map_or(0, |p| u32_of(p.count)))
            .sum::<u32>()
            + u32_of(first.unread_hosts.len());
        let winner = read.iter().position(|(_, s)| {
            matches!(s, Some(VariantSelection::Selected | VariantSelection::Only))
        });
        let winner =
            winner.filter(|&i| has_payload(&rows[i]) || rows[i].observation_key().is_some());
        let Some(w) = winner else {
            return Self {
                unread,
                present,
                total,
                ..Self::default()
            };
        };
        let keyed = rows[w].content_variant_key().is_some();
        let competes = |row: &T| {
            if keyed {
                has_payload(row)
            } else {
                row.observation_key().is_some()
            }
        };
        let others: Vec<u32> = rows
            .iter()
            .zip(&read)
            .enumerate()
            .filter(|(i, (row, _))| *i != w && competes(row))
            .map(|(_, (_, (p, _)))| p.as_ref().map_or(0, |p| u32_of(p.count)))
            .collect();
        let winner_hosts = read[w]
            .0
            .as_ref()
            .map(|p| p.hosts.clone())
            .unwrap_or_default();
        Self {
            winner,
            rest: others.iter().sum(),
            others,
            winner_hosts,
            unread,
            present,
            total,
            payload: !keyed,
        }
    }

    /// The tally of a value list (the default target, the active tuned
    /// profile, a file-context rule), whose first entry is the winner.
    pub fn of_values<V>(values: &[ValueEntry<V>], total: u32) -> Self {
        Self::of_values_at(values, 0, total)
    }

    /// The tally of a value row whose carried value is `selected` (spec
    /// § 6.8): the entry holding it stands as the winner, so the advisories
    /// describe the value that ships, whether the merge ranked it first or
    /// an operator selected it. The first entry when none holds it.
    pub fn of_selected_value<V: PartialEq>(
        values: &[ValueEntry<V>],
        selected: &V,
        total: u32,
    ) -> Self {
        let at = values
            .iter()
            .position(|v| v.value == *selected)
            .unwrap_or(0);
        Self::of_values_at(values, at, total)
    }

    /// The tally of a value list whose entry `at` is the winner.
    fn of_values_at<V>(values: &[ValueEntry<V>], at: usize, total: u32) -> Self {
        let Some(chosen) = values.get(at) else {
            return Self {
                total,
                ..Self::default()
            };
        };
        let mut winner_hosts = chosen.hosts.clone();
        winner_hosts.sort();
        let others: Vec<u32> = values
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != at)
            .map(|(_, v)| u32_of(v.hosts.len()))
            .collect();
        Self {
            winner: Some(at),
            winner_hosts,
            rest: others.iter().sum(),
            present: u32_of(values.iter().map(|v| v.hosts.len()).sum::<usize>()),
            others,
            unread: 0,
            total,
            payload: true,
        }
    }

    /// The tally of a kind that shows no winner advisory
    /// ([`RowKind::shows_winner_advisories`]): no other payload competes
    /// with the winner.
    pub fn without_competition(self) -> Self {
        Self {
            others: Vec::new(),
            rest: 0,
            ..self
        }
    }

    /// How many hosts hold the winner.
    pub fn winner_count(&self) -> u32 {
        u32_of(self.winner_hosts.len())
    }

    /// The carry advisories this tally gives, in this order:
    /// `tied_winner`, `minority_winner`, `payload_differs`,
    /// `content_not_read`.
    ///
    /// - `tied_winner`: another variant or value is held by as many hosts
    ///   as the winner (§ 6.2), counted where the merge kept the count.
    /// - `minority_winner`: another variant competes, and the winner is
    ///   held by fewer than half the fleet's hosts.
    /// - `payload_differs`: a payload with no picker (§ 6.8) that some
    ///   host holds differently.
    /// - `content_not_read`: hosts whose copy could not be read (§ 6.1).
    pub fn advisories(&self) -> Vec<CarryAdvisory> {
        let mut advisories = Vec::new();
        let winner = self.winner_count();
        if self.winner.is_some() {
            let tied_count = u32_of(self.others.iter().filter(|&&c| c == winner).count());
            if tied_count > 0 {
                advisories.push(CarryAdvisory::TiedWinner {
                    winner_hosts_list: self.winner_hosts.clone(),
                    winner_hosts: winner,
                    total: self.total,
                    tied_count,
                });
            }
            if self.rest > 0 && winner * 2 < self.total {
                advisories.push(CarryAdvisory::MinorityWinner {
                    winner_hosts: winner,
                    total: self.total,
                });
            }
            if self.payload && self.rest > 0 {
                advisories.push(CarryAdvisory::PayloadDiffers {
                    winner_hosts: winner,
                    total: self.total,
                });
            }
        }
        if self.unread > 0 {
            advisories.push(CarryAdvisory::ContentNotRead { hosts: self.unread });
        }
        advisories
    }
}

/// The carry advisories of `item` in a decided fleet snapshot
/// ([`ItemTally::advisories`]). Empty when the snapshot has no such item,
/// and for a single host, whose rows carry no prevalence.
pub fn item_advisories(snapshot: &InspectionSnapshot, item: &ItemKey) -> Vec<CarryAdvisory> {
    item_tally(snapshot, item).map_or_else(Vec::new, |t| t.advisories())
}

/// The tally of `item` in a fleet snapshot, or `None` when the snapshot
/// has no row of it with a prevalence.
pub fn item_tally(snapshot: &InspectionSnapshot, item: &ItemKey) -> Option<ItemTally> {
    let total = snapshot
        .aggregate_meta
        .as_ref()
        .map(|m| u32_of(m.host_count))?;
    match item.kind {
        RowKind::DefaultTarget => {
            let target = snapshot.units.as_ref()?.default_target.as_ref()?;
            Some(ItemTally::of_selected_value(
                target.values.as_deref()?,
                &target.target,
                total,
            ))
        }
        RowKind::TunedProfile => {
            let kernel = snapshot.kernel_boot.as_ref()?;
            Some(ItemTally::of_selected_value(
                kernel.tuned_values.as_deref()?,
                &kernel.tuned_active,
                total,
            ))
        }
        RowKind::KernelArgument => snapshot
            .kernel_boot
            .as_ref()?
            .argument_tallies
            .iter()
            .find(|row| ItemKey::kernel_argument(&row.name) == *item)
            .map(|row| row.selection_tally(total)),
        RowKind::FcontextRule => snapshot
            .selinux
            .iter()
            .flat_map(|s| &s.fcontext_rules)
            .find(|rule| ItemKey::fcontext(rule) == *item)
            .and_then(|rule| match rule {
                FcontextRule::Label { values, .. }
                | FcontextRule::Unlabel { values, .. }
                | FcontextRule::Equivalence { values, .. } => values.as_deref(),
                FcontextRule::Unparsed { .. } => None,
            })
            .map(|values| ItemTally::of_values(values, total)),
        kind => {
            let mut finder = Finder { item, tally: None };
            visit_rows(snapshot, &mut finder);
            finder.tally.map(|t| {
                if kind.shows_winner_advisories() {
                    t
                } else {
                    t.without_competition()
                }
            })
        }
    }
}

/// One fleet item's carry advisory, with what it is about: the reports'
/// "Advisories" list (spec § 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemAdvisory {
    /// The item's path, or its name where it stages no file: a package's
    /// `name.arch`, a unit's name, the selected default target or tuned
    /// profile, a file-context rule's file spec, a kernel argument's name.
    pub subject: String,
    pub advisory: CarryAdvisory,
}

/// Every carry advisory of every item in a decided fleet snapshot, each
/// computed from the stored facts as [`item_advisories`] computes one
/// item's (§ 3.4 rule 2): the lists [`visit_rows`] walks, by kind and then
/// by identity key, then the default target, the tuned profile, the
/// file-context rules and the kernel arguments. Empty for a single host.
pub fn fleet_item_advisories(snapshot: &InspectionSnapshot) -> Vec<ItemAdvisory> {
    let Some(host_count) = snapshot.aggregate_meta.as_ref().map(|m| m.host_count) else {
        return Vec::new();
    };
    let mut every = EveryItem::default();
    visit_rows(snapshot, &mut every);
    let mut out = every.out;
    let mut push = |subject: String, tally: Option<ItemTally>| {
        out.extend(
            tally
                .into_iter()
                .flat_map(|t| t.advisories())
                .map(|advisory| ItemAdvisory {
                    subject: subject.clone(),
                    advisory,
                }),
        );
    };
    if let Some(target) = snapshot
        .units
        .as_ref()
        .and_then(|u| u.default_target.as_ref())
    {
        push(
            target.target.name().as_unit_name().as_str().to_string(),
            item_tally(snapshot, &ItemKey::default_target()),
        );
    }
    if let Some(kernel) = snapshot.kernel_boot.as_ref() {
        push(
            kernel.tuned_active.clone(),
            item_tally(snapshot, &ItemKey::tuned_profile()),
        );
    }
    for rule in snapshot.selinux.iter().flat_map(|s| &s.fcontext_rules) {
        let subject = match rule {
            FcontextRule::Label { spec, .. } | FcontextRule::Unlabel { spec, .. } => spec,
            FcontextRule::Equivalence { subject, .. } => subject,
            FcontextRule::Unparsed { .. } => continue,
        };
        push(
            subject.clone(),
            item_tally(snapshot, &ItemKey::fcontext(rule)),
        );
    }
    for argument in snapshot
        .kernel_boot
        .iter()
        .flat_map(|k| &k.argument_tallies)
    {
        out.extend(
            argument
                .advisories(host_count)
                .into_iter()
                .map(|advisory| ItemAdvisory {
                    subject: argument.name.clone(),
                    advisory,
                }),
        );
    }
    out
}

/// Tallies every item of the lists [`visit_rows`] walks, as [`Finder`]
/// tallies one.
#[derive(Default)]
struct EveryItem {
    out: Vec<ItemAdvisory>,
}

impl RowVisitor for EveryItem {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &[T]) {
        tally_each_item(kind, rows, |key, rows, tally| {
            let subject = rows[0].destination().map_or(key, str::to_string);
            self.out
                .extend(tally.advisories().into_iter().map(|advisory| ItemAdvisory {
                    subject: subject.clone(),
                    advisory,
                }));
        });
    }
}

/// The carry advisories of every item of the lists [`visit_rows`] walks
/// in a fleet snapshot, by item, each as [`item_advisories`] computes it,
/// in one walk. An item with no advisory has no entry. Empty for a single
/// host, whose rows carry no prevalence.
pub fn advisories_by_item(
    snapshot: &InspectionSnapshot,
) -> std::collections::BTreeMap<ItemKey, Vec<CarryAdvisory>> {
    let mut by_item = ByItem::default();
    if snapshot.aggregate_meta.is_some() {
        visit_rows(snapshot, &mut by_item);
    }
    by_item.out
}

/// Tallies every item of the lists [`visit_rows`] walks, keyed by item.
#[derive(Default)]
struct ByItem {
    out: std::collections::BTreeMap<ItemKey, Vec<CarryAdvisory>>,
}

impl RowVisitor for ByItem {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &[T]) {
        tally_each_item(kind, rows, |key, _, tally| {
            let advisories = tally.advisories();
            if !advisories.is_empty() {
                self.out.insert(ItemKey { kind, key }, advisories);
            }
        });
    }
}

/// Groups `rows` by identity key and calls `each` with every item that
/// has a prevalence: its key, its rows, and its tally, without
/// competition where the kind shows no winner advisory.
fn tally_each_item<T: AggregateMergeable>(
    kind: RowKind,
    rows: &[T],
    mut each: impl FnMut(String, &[T], ItemTally),
) {
    let mut items: std::collections::BTreeMap<String, Vec<T>> = std::collections::BTreeMap::new();
    for row in rows {
        items
            .entry(row.identity_key().into_owned())
            .or_default()
            .push(row.clone());
    }
    for (key, rows) in items {
        if !rows.iter().any(|row| prevalence(row).is_some()) {
            continue;
        }
        let tally = ItemTally::of_rows(&rows);
        let tally = if kind.shows_winner_advisories() {
            tally
        } else {
            tally.without_competition()
        };
        each(key, &rows, tally);
    }
}

/// Finds one item's rows in the lists [`visit_rows`] walks.
struct Finder<'a> {
    item: &'a ItemKey,
    tally: Option<ItemTally>,
}

impl RowVisitor for Finder<'_> {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &[T]) {
        if kind != self.item.kind || self.tally.is_some() {
            return;
        }
        let rows: Vec<T> = rows
            .iter()
            .filter(|row| row.identity_key() == self.item.key.as_str())
            .cloned()
            .collect();
        if rows.iter().any(|row| prevalence(row).is_some()) {
            self.tally = Some(ItemTally::of_rows(&rows));
        }
    }
}

/// A row's prevalence. The trait reads it through `aggregate_mut` only,
/// so a copy is read.
fn prevalence<T: AggregateMergeable>(row: &T) -> Option<AggregatePrevalence> {
    row.clone().aggregate_mut().take()
}

/// A row's variant selection, or `None` for a kind with no picker.
fn selection<T: AggregateMergeable>(row: &T) -> Option<VariantSelection> {
    row.clone().variant_selection_mut().map(|s| *s)
}

/// A host count as the advisories carry it. Counts are bounded by the
/// fleet's host count, far below `u32::MAX`.
fn u32_of<N: TryInto<u32>>(n: N) -> u32 {
    n.try_into().unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tally(winner: &[&str], others: &[u32], payload: bool, unread: u32, total: u32) -> ItemTally {
        let rest = others.iter().sum();
        ItemTally {
            winner: Some(0),
            winner_hosts: winner.iter().map(|h| (*h).to_string()).collect(),
            others: others.to_vec(),
            rest,
            unread,
            present: u32_of(winner.len()) + rest + unread,
            total,
            payload,
        }
    }

    /// Each advisory from the counts that give it, and none from a winner
    /// no other variant competes with.
    #[test]
    fn advisories_from_the_counts() {
        let tied = |hosts: &[&str], tied_count, total| CarryAdvisory::TiedWinner {
            winner_hosts_list: hosts.iter().map(|h| (*h).to_string()).collect(),
            winner_hosts: u32_of(hosts.len()),
            total,
            tied_count,
        };
        let cases: Vec<(&str, ItemTally, Vec<CarryAdvisory>)> = vec![
            ("alone", tally(&["a", "b"], &[], false, 0, 2), vec![]),
            (
                "1/1 of two",
                tally(&["a"], &[1], false, 0, 2),
                vec![tied(&["a"], 1, 2)],
            ),
            (
                "three of one each",
                tally(&["a"], &[1, 1], false, 0, 3),
                vec![
                    tied(&["a"], 2, 3),
                    CarryAdvisory::MinorityWinner {
                        winner_hosts: 1,
                        total: 3,
                    },
                ],
            ),
            ("2 against 1", tally(&["a", "b"], &[1], false, 0, 3), vec![]),
            (
                "a payload 2 against 1",
                tally(&["a", "b"], &[1], true, 0, 3),
                vec![CarryAdvisory::PayloadDiffers {
                    winner_hosts: 2,
                    total: 3,
                }],
            ),
            (
                "an unread copy",
                tally(&["a", "b"], &[], false, 1, 3),
                vec![CarryAdvisory::ContentNotRead { hosts: 1 }],
            ),
            (
                "a lone variant on a third of the fleet is no minority winner",
                tally(&["a"], &[], false, 0, 3),
                vec![],
            ),
        ];
        for (name, tally, expected) in cases {
            assert_eq!(tally.advisories(), expected, "{name}");
        }
    }

    /// Nothing to carry: no winner advisory, only the unread hosts.
    #[test]
    fn no_winner_gives_only_content_not_read() {
        let t = ItemTally {
            unread: 2,
            present: 2,
            total: 2,
            ..ItemTally::default()
        };
        assert_eq!(
            t.advisories(),
            vec![CarryAdvisory::ContentNotRead { hosts: 2 }]
        );
    }

    /// A value list's first entry wins; the others are counted.
    #[test]
    fn value_list_tally() {
        let values = vec![
            ValueEntry {
                value: "x",
                hosts: vec!["b".to_string(), "a".to_string()],
            },
            ValueEntry {
                value: "y",
                hosts: vec!["c".to_string()],
            },
        ];
        let t = ItemTally::of_values(&values, 4);
        assert_eq!(t.winner_hosts, vec!["a".to_string(), "b".to_string()]);
        assert_eq!((t.present, t.rest, t.total), (3, 1, 4));
        assert_eq!(
            t.advisories(),
            vec![CarryAdvisory::PayloadDiffers {
                winner_hosts: 2,
                total: 4,
            }]
        );
    }
}
