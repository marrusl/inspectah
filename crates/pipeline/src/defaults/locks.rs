//! `check_locks`: whether a snapshot's locks are the ones the lock rules
//! give (spec § 9.1, "The lock check").
//!
//! Refine runs it when it loads a snapshot, when it resumes a session
//! after replaying the saved ops, and before it writes an export. It
//! refuses a snapshot that contradicts a rule and never repairs one, so
//! refine still decides no default.

use std::collections::{BTreeMap, HashSet};

use inspectah_core::defaults::reasons::LockReason;
use inspectah_core::defaults::rules::{
    AnacondaClass, Candidate, ConfigFacts, RepoFileFacts, UnitFacts, fleet_installer_platform,
    fleet_machine_identity, incompatible_service, inspectah_own_repo_config,
    inspectah_own_repo_file,
};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use serde::Serialize;

use crate::classify::classify_packages;

/// The serialized `kind` of a locked disposition.
const LOCKED_KIND: &str = "locked";

/// A row a lock violation names, as typed data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LockedRow {
    /// An added package, by `name.arch`.
    Package { name: String, arch: String },
    /// A configuration file row.
    Config { path: String },
    /// An `rpm.repo_files` row.
    RepoFile { path: String },
    /// A unit state row.
    Unit { unit: String },
    /// Any other row, by its JSON pointer in the snapshot. No lock rule
    /// covers these rows, so the only violation they can be in is a lock.
    Other { pointer: String },
}

impl std::fmt::Display for LockedRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Package { name, arch } => write!(f, "package {name}.{arch}"),
            Self::Config { path } => write!(f, "config file {path}"),
            Self::RepoFile { path } => write!(f, "repo file {path}"),
            Self::Unit { unit } => write!(f, "unit {unit}"),
            Self::Other { pointer } => write!(f, "row {pointer}"),
        }
    }
}

/// How a snapshot's locks contradict the lock rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LockViolation {
    /// A rule locks this row, and the row offers a decision.
    #[error("{item} must be locked, and the snapshot offers a decision on it")]
    NotLocked { item: LockedRow },
    /// The row is locked, and no rule locks it, or none with its reason.
    #[error("{item} is locked, and no lock rule locks it")]
    LockedWithoutRule { item: LockedRow },
    /// A fleet path where one row is locked and another is not: a lock is
    /// written on every variant of a path, never on some.
    #[error("the rows at {path} are locked at some variants and not at others")]
    MixedLockAtPath { path: String },
    /// A fleet machine-identity path whose variants differ and are not
    /// locked (spec § 6.9).
    #[error("the differing variants at machine-identity path {path} are not locked")]
    IdentityVariantsUnlocked { path: String },
}

/// Check every lock rule keyed on a name or a path against `snapshot`'s
/// dispositions, and refuse the first contradiction.
///
/// For each row a rule covers: a row the rule locks that is not locked,
/// decided or informational, is [`LockViolation::NotLocked`], and a
/// locked row the rule does not lock with the row's reason is
/// [`LockViolation::LockedWithoutRule`]. The rules and the scan read the
/// same facts, so they agree on which rows need a lock: a config row whose
/// content was not captured has nothing to ship, and the own-repo rule
/// does not apply to it. A locked row anywhere else is
/// `LockedWithoutRule`, since no rule locks one there.
///
/// On a fleet snapshot the anaconda platform rule reads the merge's count
/// of hosts that installed the package with the installer
/// (`AggregatePrevalence::anaconda_on`), as the fleet pass does, not the
/// classification of whichever payload won the merge.
///
/// On a fleet snapshot, before any row is judged, each config path and
/// each repo file path is checked whole, each list on its own: a path where some rows offering a decision
/// are locked and others are not is [`LockViolation::MixedLockAtPath`],
/// and a carriable path whose member names the machine, with more than
/// one captured host variant, whose rows are not locked is
/// [`LockViolation::IdentityVariantsUnlocked`]. The identity rule then
/// covers each config row like any other: a `machine_identity` lock where
/// the path has one variant, or names a configuration member, is
/// `LockedWithoutRule`. A host variant is a row the merge wrote: a variant
/// an operator's edit added carries no `aggregate`, and is not evidence
/// that the hosts differ.
///
/// Writes nothing.
pub fn check_locks(snapshot: &InspectionSnapshot) -> Result<(), LockViolation> {
    let mut covered: HashSet<String> = HashSet::new();
    let fleet = snapshot.aggregate_meta.is_some();

    if let Some(rpm) = snapshot.rpm.as_ref() {
        covered.extend((0..rpm.packages_added.len()).map(|i| format!("/rpm/packages_added/{i}")));
        let package_locks: Vec<Option<LockReason>> = if fleet {
            rpm.packages_added
                .iter()
                .map(|pkg| {
                    lock_of(fleet_installer_platform(
                        &pkg.name,
                        pkg.aggregate.as_ref().map_or(0, |a| a.anaconda_on),
                    ))
                })
                .collect()
        } else {
            classify_packages(snapshot)
                .iter()
                .map(|classified| {
                    (classified.tag.primary_reason.anaconda_class()
                        == Some(AnacondaClass::Platform))
                    .then_some(LockReason::InstallerPlatform)
                })
                .collect()
        };
        for (pkg, lock) in rpm.packages_added.iter().zip(package_locks) {
            judge(
                &pkg.disposition,
                lock,
                LockedRow::Package {
                    name: pkg.name.clone(),
                    arch: pkg.arch.clone(),
                },
            )?;
        }
        for (i, file) in rpm.repo_files.iter().enumerate() {
            covered.insert(format!("/rpm/repo_files/{i}"));
            judge(
                &file.disposition,
                lock_of(inspectah_own_repo_file(&RepoFileFacts { path: &file.path })),
                LockedRow::RepoFile {
                    path: file.path.clone(),
                },
            )?;
        }
    }

    let config_files: &[inspectah_core::types::config::ConfigFileEntry] =
        snapshot.config.as_ref().map_or(&[], |c| &c.files);
    // Host variants only: a row the merge did not write (`aggregate` is
    // `None`) is an operator's edit, not a host's identity, so it never
    // makes hosts that share one identity differ.
    let mut variants: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in config_files
        .iter()
        .filter(|e| e.content_captured() && e.aggregate.is_some())
    {
        *variants.entry(entry.path.as_str()).or_default() += 1;
    }
    if fleet {
        check_path_wide(
            config_files
                .iter()
                .map(|e| (e.path.as_str(), &e.disposition)),
        )?;
        check_path_wide(
            snapshot
                .rpm
                .iter()
                .flat_map(|r| &r.repo_files)
                .map(|f| (f.path.as_str(), &f.disposition)),
        )?;
        for (path, &count) in &variants {
            let identity = lock_of(fleet_machine_identity(path, count)).is_some();
            let unlocked = config_files
                .iter()
                .any(|e| e.path == *path && e.disposition.is_decided());
            if identity && unlocked {
                return Err(LockViolation::IdentityVariantsUnlocked {
                    path: (*path).to_owned(),
                });
            }
        }
    }

    for (i, entry) in config_files.iter().enumerate() {
        covered.insert(format!("/config/files/{i}"));
        let facts = ConfigFacts {
            path: &entry.path,
            kind: entry.kind.clone(),
            package: entry.package.as_deref(),
            unresolved_hint: false,
            captured: entry.content_captured(),
        };
        let identity = fleet_machine_identity(
            &entry.path,
            variants.get(entry.path.as_str()).copied().unwrap_or(0),
        );
        judge(
            &entry.disposition,
            lock_of(inspectah_own_repo_config(&facts)).or_else(|| lock_of(identity)),
            LockedRow::Config {
                path: entry.path.clone(),
            },
        )?;
    }

    for (i, change) in snapshot
        .units
        .iter()
        .flat_map(|u| u.state_changes.iter())
        .enumerate()
    {
        covered.insert(format!("/units/state_changes/{i}"));
        judge(
            &change.disposition,
            lock_of(incompatible_service(&UnitFacts::of(change))),
            LockedRow::Unit {
                unit: change.unit().name().as_str().to_owned(),
            },
        )?;
    }

    // Every other locked row, wherever its section keeps it.
    let value =
        serde_json::to_value(snapshot).expect("a snapshot serializes: every map key is a string");
    let mut locked = Vec::new();
    locked_rows(&value, String::new(), &mut locked);
    if let Some(pointer) = locked.into_iter().find(|p| !covered.contains(p)) {
        return Err(LockViolation::LockedWithoutRule {
            item: LockedRow::Other { pointer },
        });
    }
    Ok(())
}

/// [`LockViolation::MixedLockAtPath`] for the first path, in the order
/// given, where one row that is not informational is locked and another is
/// not. An informational row (an unread copy) offers no decision and has
/// nothing to lock.
fn check_path_wide<'a>(
    rows: impl IntoIterator<Item = (&'a str, &'a Disposition)>,
) -> Result<(), LockViolation> {
    let mut seen: BTreeMap<&str, (bool, bool)> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for (path, disposition) in rows {
        if disposition.is_informational() {
            continue;
        }
        let (locked, open) = seen.entry(path).or_insert_with(|| {
            order.push(path);
            (false, false)
        });
        if disposition.is_locked() {
            *locked = true;
        } else {
            *open = true;
        }
    }
    match order.into_iter().find(|p| seen[p] == (true, true)) {
        Some(path) => Err(LockViolation::MixedLockAtPath {
            path: path.to_owned(),
        }),
        None => Ok(()),
    }
}

/// A rule's lock, when it gives one.
fn lock_of(candidate: Option<Candidate>) -> Option<LockReason> {
    match candidate {
        Some(Candidate::Lock(reason)) => Some(reason),
        _ => None,
    }
}

/// One rule-covered row against the lock its rule gives.
fn judge(
    disposition: &Disposition,
    rule: Option<LockReason>,
    item: LockedRow,
) -> Result<(), LockViolation> {
    match (disposition, rule) {
        (Disposition::Locked { reason }, rule) if rule.as_ref() != Some(reason) => {
            Err(LockViolation::LockedWithoutRule { item })
        }
        (Disposition::Locked { .. }, _) | (_, None) => Ok(()),
        (Disposition::Decided { .. } | Disposition::Informational { .. }, Some(_)) => {
            Err(LockViolation::NotLocked { item })
        }
    }
}

/// Push the JSON pointer of every object under `value` that holds a
/// locked disposition (`disposition`, or a named one such as
/// `tuned_disposition`), in document order.
fn locked_rows(value: &serde_json::Value, pointer: String, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            let holds_lock = map.iter().any(|(key, field)| {
                (key == "disposition" || key.ends_with("_disposition"))
                    && field.get("kind").and_then(|k| k.as_str()) == Some(LOCKED_KIND)
            });
            if holds_lock {
                out.push(pointer.clone());
            }
            for (key, field) in map {
                // RFC 6901 escaping, so a map key holding `/` names one step.
                let step = key.replace('~', "~0").replace('/', "~1");
                locked_rows(field, format!("{pointer}/{step}"), out);
            }
        }
        serde_json::Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                locked_rows(item, format!("{pointer}/{i}"), out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::rpm::{PackageEntry, RpmSection};

    fn with_package(disposition: Disposition, fleet: bool) -> InspectionSnapshot {
        InspectionSnapshot {
            rpm: Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "tool".into(),
                    arch: "x86_64".into(),
                    disposition,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            aggregate_meta: fleet.then(|| AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: String::new(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            }),
            ..Default::default()
        }
    }

    /// The package rule is checked on a single host and on a fleet: a
    /// lock on a package no rule locks is refused on both.
    #[test]
    fn a_package_lock_no_rule_gives_is_refused() {
        let lock = Disposition::Locked {
            reason: LockReason::InstallerPlatform,
        };
        let refused = Err(LockViolation::LockedWithoutRule {
            item: LockedRow::Package {
                name: "tool".into(),
                arch: "x86_64".into(),
            },
        });
        assert_eq!(check_locks(&with_package(lock.clone(), false)), refused);
        assert_eq!(check_locks(&with_package(lock, true)), refused);
        assert_eq!(
            check_locks(&with_package(Disposition::included(), false)),
            Ok(())
        );
    }

    /// The walk names a row by an RFC 6901 pointer.
    #[test]
    fn the_walk_escapes_pointer_steps() {
        let value = serde_json::json!({
            "a/b": [{"tuned_disposition": {"kind": "locked"}}],
            "c~d": {"disposition": {"kind": "decided"}},
        });
        let mut out = Vec::new();
        locked_rows(&value, String::new(), &mut out);
        assert_eq!(out, vec!["/a~1b/0".to_string()]);
    }
}
