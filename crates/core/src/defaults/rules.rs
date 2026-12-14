//! The default rules, one per row of the single-host table (spec § 5.1),
//! and how their results combine into one disposition.
//!
//! A rule reads a row's facts and answers with a [`Candidate`]: a lock, a
//! reason that excludes the row by default, or nothing. Each `*Facts`
//! struct holds core types only, so pipeline fills it from what it alone
//! computes (the classifier, the install route, the auto-carriage class)
//! and core decides. [`resolve`] turns a row's candidates into its
//! disposition, and the `decide_*` functions run every rule that applies
//! to one kind of row.

use crate::aggregate::{Contribution, HostContribution};
use crate::defaults::reasons::{DefaultReason, LockReason, NeedsReviewCause, OwnerHold};
use crate::defaults::tables::{is_incompatible_service, is_platform_plumbing, is_runtime_updater};
use crate::machine_state::{RuleTarget, classify_path};
use crate::repo_ownership::is_inspectah_own_repo_path;
use crate::types::Disposition;
use crate::types::aggregate::ValueEntry;
use crate::types::config::ConfigFileKind;
use crate::types::hash::value_hash;
use crate::types::kernelboot::{ArgumentSelection, ArgumentTally, is_stock_tuned_profile};
use crate::types::machine_state::OverrideLevel;
use crate::types::units::{UnitState, UnitStateChange};

/// What one rule says about a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Candidate {
    /// The row is locked.
    Lock(LockReason),
    /// The row is excluded by default, for this reason.
    Reason(DefaultReason),
}

/// The one disposition a row's candidates give (spec § 4.5).
///
/// A lock wins; then a reason at `warn`; then the reason first in § 4.5's
/// table order ([`table_rank`]); with two locks, or two reasons of one
/// rank, the first given. With no candidate the row is included with no
/// reason. Every default reason excludes the row.
pub fn resolve(candidates: impl IntoIterator<Item = Candidate>) -> Disposition {
    let mut lock: Option<LockReason> = None;
    let mut reason: Option<DefaultReason> = None;
    for candidate in candidates {
        match candidate {
            Candidate::Lock(r) => {
                lock.get_or_insert(r);
            }
            Candidate::Reason(r) => {
                if reason.as_ref().is_none_or(|best| precedes(&r, best)) {
                    reason = Some(r);
                }
            }
        }
    }
    match (lock, reason) {
        (Some(reason), _) => Disposition::Locked { reason },
        (None, Some(reason)) => Disposition::decided(false, Some(reason)),
        (None, None) => Disposition::included(),
    }
}

/// Whether `a` takes precedence over `b`: a reason at `warn` before one at
/// `plain`, then the earlier in table order. Equal is not before, so the
/// first given keeps its place.
fn precedes(a: &DefaultReason, b: &DefaultReason) -> bool {
    let key = |r: &DefaultReason| (r.level() != OverrideLevel::Warn, table_rank(r));
    key(a) < key(b)
}

/// A reason's place in § 4.5's table of default reasons, which is the
/// order `decide_host` breaks ties in. The fleet-only reasons follow in
/// their declaration order; `decide_fleet` orders its rules by § 4.6, not
/// by this. The two reconciliation reasons come last: no default rule
/// writes them.
pub fn table_rank(reason: &DefaultReason) -> u8 {
    match reason {
        DefaultReason::MachineState { .. } => 0,
        DefaultReason::RuntimeUpdater => 1,
        DefaultReason::RemovedPackageLeftover { .. } => 2,
        DefaultReason::LowConfidence => 3,
        DefaultReason::InstallerDefault => 4,
        DefaultReason::UnknownProvenance => 5,
        DefaultReason::NeedsReview { .. } => 6,
        DefaultReason::InstalledWith { .. } => 7,
        DefaultReason::NotNeeded => 8,
        DefaultReason::UnitOwnerHeld { .. } => 9,
        DefaultReason::ValueDiffersAcrossHosts => 10,
        DefaultReason::MachineStateVaries { .. } => 11,
        DefaultReason::NotOnEveryHost => 12,
        DefaultReason::PerHostContent => 13,
        DefaultReason::NotIncludedOnEveryHost => 14,
        DefaultReason::UnitNotInImage { .. } => 15,
        DefaultReason::StockTunedProfile => 16,
        DefaultReason::EntryKindsDiffer => 17,
        DefaultReason::RepoOwnership { .. } => 18,
        DefaultReason::CronJobExcluded { .. } => 19,
        DefaultReason::UnwritableKernelArgument => 20,
    }
}

// ---------------------------------------------------------------------------
// Packages
// ---------------------------------------------------------------------------

/// How the anaconda classifier classed a package installed at system
/// install time. `None` on [`PackageFacts`] when it did not class it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnacondaClass {
    /// Boot chain plumbing the image provides: locked.
    Platform,
    /// Installed by the installer with no sign of use: excluded.
    InstallerDefault,
    /// Promoted by a service or config signal, or ambiguous: included.
    Kept,
}

/// Where an added package stands in the auto-carriage class (the
/// pipeline's `AutoCarriage`), in core terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoCarriageFact {
    /// The scan cannot judge the class (no leaf or auto data, a tree that
    /// cannot support it, or a fleet).
    Unjudged,
    /// Not an auto package, or one that keeps its existing handling.
    NotAuto,
    /// An auto package a leaf or carried unit owner pulls in.
    PulledIn,
    /// An auto package nothing pulls in that owns a unit enabled on the
    /// host: carried by default.
    UnitOwner,
    /// A [`Self::UnitOwner`] the image cannot install as it stands.
    HeldOwner(OwnerHold),
    /// An auto package nothing pulls in and that owns no enabled unit.
    Unneeded,
}

/// Whether an added package owns a unit enabled on the host, as the scan
/// carries one by default (the pipeline's `default_carried_unit_owners`),
/// whether or not a leaf also pulls it in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitOwnerFact {
    /// Owns no enabled unit, or is outside the auto class.
    NotOwner,
    /// Owns an enabled unit and the image can install it: carried.
    Carried,
    /// Owns an enabled unit and the image cannot install it as it stands.
    Held(OwnerHold),
}

/// The facts the package rules read about one added package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFacts {
    /// Whether it is a leaf: user-installed and pulled in by no other leaf.
    /// `None` when the scan has no leaf data.
    pub explicit: Option<bool>,
    /// The packages that pull it in, by `name.arch`: the leaves whose
    /// recorded dependencies name it and the carried unit owners that may
    /// install it. Empty when no puller is known.
    pub parents: Vec<String>,
    /// Whether the classifier matched it to the base image.
    pub in_base_image: bool,
    /// Whether its install route is repo-less: no repo the export stages
    /// can install it by name.
    pub repo_less: bool,
    /// Why the classifier put it in its investigate bucket, when it did and
    /// the anaconda rules did not class it.
    pub investigate: Option<NeedsReviewCause>,
    /// How the anaconda classifier classed it, when it did.
    pub anaconda: Option<AnacondaClass>,
    /// Its place in the auto-carriage class.
    pub carriage: AutoCarriageFact,
    /// Whether it owns a unit enabled on the host.
    pub unit_owner: UnitOwnerFact,
}

/// An anaconda platform package is locked.
pub fn installer_platform(f: &PackageFacts) -> Option<Candidate> {
    (f.anaconda == Some(AnacondaClass::Platform))
        .then_some(Candidate::Lock(LockReason::InstallerPlatform))
}

/// An anaconda installer-default package is excluded.
pub fn installer_default(f: &PackageFacts) -> Option<Candidate> {
    (f.anaconda == Some(AnacondaClass::InstallerDefault))
        .then_some(Candidate::Reason(DefaultReason::InstallerDefault))
}

/// A package whose install route is repo-less is excluded, at `warn`.
pub fn unknown_provenance(f: &PackageFacts) -> Option<Candidate> {
    f.repo_less
        .then_some(Candidate::Reason(DefaultReason::UnknownProvenance))
}

/// A package the classifier puts in its investigate bucket is excluded
/// with the cause (decision 42).
pub fn needs_review(f: &PackageFacts) -> Option<Candidate> {
    f.investigate
        .map(|cause| Candidate::Reason(DefaultReason::NeedsReview { cause }))
}

/// A package that is not a leaf is excluded with the leaves that pull it
/// in. Not a package the anaconda rules classed or one matched to the base
/// image, which keep their own default; not the owner of an enabled unit,
/// which is carried or held in its own right, whether or not a leaf pulls
/// it in (spec § 5.1); and not an auto package nothing pulls
/// in, which is `not_needed`.
pub fn installed_with(f: &PackageFacts) -> Option<Candidate> {
    let own_case =
        f.unit_owner != UnitOwnerFact::NotOwner || f.carriage == AutoCarriageFact::Unneeded;
    (f.explicit == Some(false) && f.anaconda.is_none() && !f.in_base_image && !own_case).then(
        || {
            Candidate::Reason(DefaultReason::InstalledWith {
                parents: f.parents.clone(),
            })
        },
    )
}

/// An auto package nothing included pulls in is excluded.
pub fn not_needed(f: &PackageFacts) -> Option<Candidate> {
    (f.carriage == AutoCarriageFact::Unneeded)
        .then_some(Candidate::Reason(DefaultReason::NotNeeded))
}

/// A held unit owner is excluded with its hold.
pub fn unit_owner_held(f: &PackageFacts) -> Option<Candidate> {
    match f.unit_owner {
        UnitOwnerFact::Held(hold) => Some(Candidate::Reason(DefaultReason::UnitOwnerHeld { hold })),
        UnitOwnerFact::NotOwner | UnitOwnerFact::Carried => None,
    }
}

/// An added package's default.
pub fn decide_package(f: &PackageFacts) -> Disposition {
    resolve(
        [
            installer_platform,
            installer_default,
            unknown_provenance,
            needs_review,
            installed_with,
            not_needed,
            unit_owner_held,
        ]
        .iter()
        .filter_map(|rule| rule(f)),
    )
}

// ---------------------------------------------------------------------------
// Configuration files and repo files
// ---------------------------------------------------------------------------

/// The facts the config rules read about one configuration file row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFacts<'a> {
    /// The path the row is recorded under.
    pub path: &'a str,
    /// How the collector found it.
    pub kind: ConfigFileKind,
    /// The package the collector names for it; for an Orphaned file, the
    /// removed package its name contains.
    pub package: Option<&'a str>,
    /// Whether the classifier puts it in its investigate bucket for an
    /// unresolved redaction hint. Such a file stays included by default
    /// (spec § 5.1), so the orphan default does not apply to it.
    pub unresolved_hint: bool,
    /// Whether the collector captured the file's content
    /// (`ConfigFileEntry::content_captured`). A row whose read failed has
    /// nothing to ship, and an item with nothing to ship is not locked
    /// (spec § 3.2 rule 3), so no lock rule applies to it.
    pub captured: bool,
}

/// A carriable machine-state path is excluded with its member, by path.
pub fn machine_state(f: &ConfigFacts<'_>) -> Option<Candidate> {
    match classify_path(f.path) {
        Some(RuleTarget::Carriable(member)) => {
            Some(Candidate::Reason(DefaultReason::MachineState { member }))
        }
        _ => None,
    }
}

/// inspectah's own COPR repo file is locked, as a config row, when its
/// content was captured: an uncaptured row has nothing to ship.
pub fn inspectah_own_repo_config(f: &ConfigFacts<'_>) -> Option<Candidate> {
    (f.captured && is_inspectah_own_repo_path(f.path))
        .then_some(Candidate::Lock(LockReason::InspectahOwnRepo))
}

/// An Orphaned config is excluded with the removed package its name
/// matched (decision 6), unless it holds an unresolved redaction hint,
/// which keeps it included (§ 5.1).
pub fn removed_package_leftover(f: &ConfigFacts<'_>) -> Option<Candidate> {
    (f.kind == ConfigFileKind::Orphaned && !f.unresolved_hint).then(|| {
        Candidate::Reason(DefaultReason::RemovedPackageLeftover {
            package: f.package.unwrap_or_default().to_string(),
        })
    })
}

/// A configuration file row's default.
pub fn decide_config(f: &ConfigFacts<'_>) -> Disposition {
    resolve(
        [
            machine_state,
            inspectah_own_repo_config,
            removed_package_leftover,
        ]
        .iter()
        .filter_map(|rule| rule(f)),
    )
}

/// The facts the repo file rule reads about one `rpm.repo_files` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepoFileFacts<'a> {
    /// The repo file's path.
    pub path: &'a str,
}

/// inspectah's own COPR repo file is locked, as a repo file.
pub fn inspectah_own_repo_file(f: &RepoFileFacts<'_>) -> Option<Candidate> {
    is_inspectah_own_repo_path(f.path).then_some(Candidate::Lock(LockReason::InspectahOwnRepo))
}

/// A repo file row's default.
pub fn decide_repo_file(f: &RepoFileFacts<'_>) -> Disposition {
    resolve(inspectah_own_repo_file(f))
}

// ---------------------------------------------------------------------------
// Units and language environments
// ---------------------------------------------------------------------------

/// The facts the unit rules read about one unit state row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitFacts<'a> {
    /// The unit's name.
    pub name: &'a str,
    /// The state the host has it in.
    pub state: UnitState,
}

impl<'a> UnitFacts<'a> {
    /// The facts of a recorded state change.
    pub fn of(change: &'a UnitStateChange) -> Self {
        Self {
            name: change.unit().name().as_str(),
            state: change.current_state(),
        }
    }
}

/// A state row that enables an incompatible service is locked; one that
/// disables or masks it is an ordinary row (§ 6.5, decision 13).
pub fn incompatible_service(f: &UnitFacts<'_>) -> Option<Candidate> {
    (f.state == UnitState::Enabled && is_incompatible_service(f.name))
        .then_some(Candidate::Lock(LockReason::IncompatibleService))
}

/// A runtime package updater is excluded, whatever its state.
pub fn runtime_updater(f: &UnitFacts<'_>) -> Option<Candidate> {
    is_runtime_updater(f.name).then_some(Candidate::Reason(DefaultReason::RuntimeUpdater))
}

/// A unit state row's default.
pub fn decide_unit(f: &UnitFacts<'_>) -> Disposition {
    resolve(
        [incompatible_service, runtime_updater]
            .iter()
            .filter_map(|rule| rule(f)),
    )
}

/// Where a fleet unit's file in the image would come from, as § 4.6
/// step 8 reads it (spec § 6.4, decision 28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitFileSource<'a> {
    /// The unit needs no file: a mask on a name with no unit file, which
    /// the image carries as a mask.
    NoneNeeded,
    /// The unit's own file under `/etc` (a local or shadowed unit), and
    /// the package file under it, if any.
    Own {
        /// Whether the export carries the `/etc` file.
        carried: bool,
        /// The package file the unit loads when the `/etc` file is not
        /// carried; `None` for a local unit, which no package provides.
        package: Option<PackageFile<'a>>,
    },
    /// A package's file only (a vendor unit or a package-owned storage
    /// unit).
    Package(PackageFile<'a>),
    /// No host recorded the file the row's state needs
    /// ([`UnitFragment::Unrecorded`](crate::types::units::UnitFragment::Unrecorded)):
    /// neither a carried file nor a known package puts it in the image.
    Unrecorded,
}

/// A unit file a package provides, and whether the image will have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageFile<'a> {
    /// The image has it: the package will be installed, is the base
    /// image's, or is not known.
    InImage,
    /// The package, named here, will not be in the image.
    Missing(&'a str),
}

/// § 4.6 step 8: a fleet unit state row no earlier step decided is
/// excluded with `unit_not_in_image` when its unit will not exist in the
/// image, naming the package its file would come from, or no package when
/// none provides it.
pub fn unit_not_in_image(source: UnitFileSource<'_>) -> Option<Candidate> {
    let package = match source {
        UnitFileSource::NoneNeeded
        | UnitFileSource::Own { carried: true, .. }
        | UnitFileSource::Own {
            package: Some(PackageFile::InImage),
            ..
        }
        | UnitFileSource::Package(PackageFile::InImage) => return None,
        UnitFileSource::Own { package: None, .. } | UnitFileSource::Unrecorded => None,
        UnitFileSource::Own {
            package: Some(PackageFile::Missing(name)),
            ..
        }
        | UnitFileSource::Package(PackageFile::Missing(name)) => Some(name.to_string()),
    };
    Some(Candidate::Reason(DefaultReason::UnitNotInImage { package }))
}

/// A fleet unit state row's default in § 4.6 step 8.
pub fn decide_fleet_unit_state(source: UnitFileSource<'_>) -> Disposition {
    resolve(unit_not_in_image(source))
}

/// The facts the language environment rule reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageEnvFacts {
    /// Whether the collector's confidence in it is high.
    pub high_confidence: bool,
}

/// A language environment below high confidence is excluded.
pub fn low_confidence(f: &LanguageEnvFacts) -> Option<Candidate> {
    (!f.high_confidence).then_some(Candidate::Reason(DefaultReason::LowConfidence))
}

/// A language environment row's default.
pub fn decide_language_env(f: &LanguageEnvFacts) -> Disposition {
    resolve(low_confidence(f))
}

// ---------------------------------------------------------------------------
// Fleet-only rules (spec § 4.6), read on the merged data
// ---------------------------------------------------------------------------

/// A fleet package is locked `installer_platform` when any host installed
/// it with the anaconda installer (`anaconda_on`, the merge's count of
/// those hosts) and its name is boot-chain plumbing, whichever host's
/// payload won the merge (§ 4.6 step 3).
pub fn fleet_installer_platform(name: &str, anaconda_on: u32) -> Option<Candidate> {
    (anaconda_on > 0 && is_platform_plumbing(name))
        .then_some(Candidate::Lock(LockReason::InstallerPlatform))
}

/// A fleet config path whose carriable member names the machine
/// ([`CarriableMember::names_machine`](crate::types::machine_state::CarriableMember::names_machine))
/// and whose hosts hold more than one content (`variants`, the captured
/// variants at the path) is locked `machine_identity` on every variant
/// (§ 6.9, § 4.6 step 3): no one host's identity can stand for the
/// others. Judged by path, never read from a host's own row.
pub fn fleet_machine_identity(path: &str, variants: usize) -> Option<Candidate> {
    match classify_path(path) {
        Some(RuleTarget::Carriable(member)) if member.names_machine() && variants > 1 => {
            Some(Candidate::Lock(LockReason::MachineIdentity { member }))
        }
        _ => None,
    }
}

/// A fleet config path's machine-state reason (§ 6.9, § 4.6 step 4), by
/// path: `machine_state` when its hosts hold one content, and
/// `machine_state_varies` when they hold more than one. Step 3 has
/// already locked a member that names the machine whose content differs,
/// so the second is reached by configuration members only. `None` for a
/// path no carriable rule names.
pub fn fleet_machine_state(path: &str, variants: usize) -> Option<DefaultReason> {
    match classify_path(path) {
        Some(RuleTarget::Carriable(member)) if variants > 1 => {
            Some(DefaultReason::MachineStateVaries { member })
        }
        Some(RuleTarget::Carriable(member)) => Some(DefaultReason::MachineState { member }),
        _ => None,
    }
}

/// The fewest hosts at which § 6.2's per-host content rule applies: with
/// two, a path held one way on each host is a tie, not per-host content.
pub const PER_HOST_MIN_HOSTS: u32 = 3;

/// The facts § 4.6 step 5 reads about one fleet item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentFacts {
    /// A file-context rule whose hosts hold more than one value (§ 6.8).
    pub values_differ: bool,
    /// How many hosts have the item (§ 6.1).
    pub present: u32,
    /// How many hosts the fleet has.
    pub total: u32,
    /// An unmanaged path where some entries are offered and others not
    /// (§ 6.2).
    pub entry_kinds_differ: bool,
    /// Whether § 6.2's per-host rule applies to the item's kind.
    pub per_host_rule: bool,
    /// How many hosts hold the winning variant or payload.
    pub winner_hosts: u32,
}

/// § 4.6 step 5, the first that applies: differing file-context values,
/// then presence, then mixed unmanaged entry kinds, then per-host content.
/// Final: no later step includes a row this excludes.
pub fn content_and_presence(f: &ContentFacts) -> Option<DefaultReason> {
    if f.values_differ {
        return Some(DefaultReason::ValueDiffersAcrossHosts);
    }
    if f.present < f.total {
        return Some(DefaultReason::NotOnEveryHost);
    }
    if f.entry_kinds_differ {
        return Some(DefaultReason::EntryKindsDiffer);
    }
    if f.per_host_rule && f.total >= PER_HOST_MIN_HOSTS && f.winner_hosts == 1 {
        return Some(DefaultReason::PerHostContent);
    }
    None
}

/// § 4.6 step 6, host agreement (§ 4.4): included when every host with a
/// decision included it. Otherwise excluded, with the reason every
/// excluding host gave when they all gave the same one, and
/// `not_included_on_every_host` when they did not (an edited exclusion
/// gives no reason). A host with no decision, or whose row was final on
/// the host, neither includes nor vetoes.
pub fn host_agreement(contributions: &[HostContribution]) -> Disposition {
    let mut reasons: Vec<Option<&DefaultReason>> = Vec::new();
    for c in contributions {
        match &c.contribution {
            Contribution::Excluded { reason } => reasons.push(Some(reason)),
            Contribution::Edited { include: false } => reasons.push(None),
            Contribution::Included
            | Contribution::Edited { include: true }
            | Contribution::NoDecision
            | Contribution::Final { .. } => {}
        }
    }
    let Some(first) = reasons.first() else {
        return Disposition::included();
    };
    let reason = match first {
        Some(reason) if reasons.iter().all(|r| r == first) => (*reason).clone(),
        _ => DefaultReason::NotIncludedOnEveryHost,
    };
    Disposition::decided(false, Some(reason))
}

/// § 4.6 step 7's package rules (§ 6.3) on one fleet package row that host
/// agreement decided and no host edited: the new disposition, or `None`
/// to keep `decided`.
///
/// Only a row host agreement included, or excluded with `installed_with`
/// (not explicit on some host), is judged again; a host-fact exclusion
/// stands. On it, as on a single host:
///
/// - the owner of a unit enabled on the source hosts is carried (included
///   with no reason) when the image can install it, whatever pulls it in;
/// - one the image cannot install as it stands is `unit_owner_held`;
/// - an auto package nothing included pulls in is `not_needed`, on a row
///   host agreement included only: step 7 may exclude an included row,
///   and a row excluded with `installed_with` keeps that reason and its
///   parents, even when no included package pulls it in (§ 6.3).
///
/// Anything else keeps what host agreement gave it.
pub fn fleet_package_rules(f: &PackageFacts, decided: &Disposition) -> Option<Disposition> {
    let included = match decided {
        Disposition::Decided { include: true, .. } => true,
        Disposition::Decided {
            include: false,
            reason: Some(DefaultReason::InstalledWith { .. }),
            ..
        } => false,
        Disposition::Decided { .. }
        | Disposition::Locked { .. }
        | Disposition::Informational { .. } => return None,
    };
    let candidate = match f.unit_owner {
        UnitOwnerFact::Carried => return Some(Disposition::included()),
        UnitOwnerFact::Held(_) => unit_owner_held(f),
        UnitOwnerFact::NotOwner if included => not_needed(f),
        UnitOwnerFact::NotOwner => None,
    };
    match candidate {
        Some(Candidate::Reason(reason)) => Some(Disposition::decided(false, Some(reason))),
        Some(Candidate::Lock(_)) | None => None,
    }
}

/// The fleet-only default of § 6.13: a fleet's winning tuned profile that
/// is a stock one is excluded. A single host keeps including its active
/// profile.
pub fn stock_tuned_profile(profile: &str) -> Option<Candidate> {
    is_stock_tuned_profile(profile).then_some(Candidate::Reason(DefaultReason::StockTunedProfile))
}

pub use crate::types::kernelboot::ArgumentValue;

/// § 6.6: one kernel argument across a fleet of `total` hosts, from each
/// host's value for it, `(hostname, value)` in the merge's host order.
///
/// Equal values group, each with its hosts in host order, and rank as
/// § 6.8 ranks a payload: the most hosts first, a tie broken by the lower
/// [`value_hash`]. The argument is carried unless § 4.6 step 5 excludes
/// it: `not_on_every_host`, or `per_host_content` when every host has it,
/// the fleet has at least three, and its winning value is held by one.
/// Every observed value is tallied and ranked as given. Only then, an
/// argument step 5 would carry whose winner `writable` refuses (the
/// winning host's spelling cannot stand beside other arguments) is not
/// carried, with `unwritable_kernel_argument`.
pub fn fleet_kernel_argument(
    name: String,
    observed: Vec<(String, ArgumentValue)>,
    total: u32,
    writable: impl FnOnce(&ValueEntry<ArgumentValue>) -> bool,
) -> ArgumentTally {
    let mut values: Vec<ValueEntry<ArgumentValue>> = Vec::new();
    for (host, value) in observed {
        match values.iter_mut().find(|v| v.value == value) {
            Some(entry) => entry.hosts.push(host),
            None => values.push(ValueEntry {
                value,
                hosts: vec![host],
            }),
        }
    }
    values.sort_by_cached_key(|v| {
        let hash =
            value_hash(&v.value).expect("a list of optional strings always serializes to JSON");
        (std::cmp::Reverse(v.hosts.len()), hash)
    });
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let reason = content_and_presence(&ContentFacts {
        values_differ: false,
        present: count(values.iter().map(|v| v.hosts.len()).sum()),
        total,
        entry_kinds_differ: false,
        per_host_rule: true,
        winner_hosts: count(values.first().map_or(0, |v| v.hosts.len())),
    })
    .or_else(|| {
        values
            .first()
            .filter(|winner| !writable(winner))
            .map(|_| DefaultReason::UnwritableKernelArgument)
    });
    let selected = ArgumentSelection::Observed(
        values
            .first()
            .map(|winner| winner.value.clone())
            .unwrap_or_default(),
    );
    ArgumentTally {
        name,
        disposition: Disposition::decided(reason.is_none(), reason),
        selected,
        values,
        aggregate: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::machine_state::CarriableMember;

    fn reason(r: DefaultReason) -> Candidate {
        Candidate::Reason(r)
    }

    fn excluded(r: DefaultReason) -> Disposition {
        Disposition::decided(false, Some(r))
    }

    /// A fleet package is locked when any host installed it with anaconda
    /// and its name is platform plumbing, and only then.
    #[test]
    fn fleet_installer_platform_reads_the_hosts_count() {
        let lock = Some(Candidate::Lock(LockReason::InstallerPlatform));
        for (name, anaconda_on, expected) in [
            ("grub2-tools", 1, lock.clone()),
            ("grub2-tools", 3, lock),
            ("grub2-tools", 0, None),
            ("httpd", 2, None),
        ] {
            assert_eq!(
                fleet_installer_platform(name, anaconda_on),
                expected,
                "{name} on {anaconda_on}"
            );
        }
    }

    /// A lock beats a `warn` reason, which beats table order; with none
    /// the row is included.
    #[test]
    fn one_reason_precedence() {
        let needs_review = DefaultReason::NeedsReview {
            cause: NeedsReviewCause::LocalInstall,
        };
        let cases: Vec<(Vec<Candidate>, Disposition)> = vec![
            (vec![], Disposition::included()),
            (
                vec![
                    reason(DefaultReason::UnknownProvenance),
                    Candidate::Lock(LockReason::InstallerPlatform),
                ],
                Disposition::Locked {
                    reason: LockReason::InstallerPlatform,
                },
            ),
            (
                vec![
                    reason(DefaultReason::InstallerDefault),
                    reason(needs_review.clone()),
                    reason(DefaultReason::UnknownProvenance),
                ],
                excluded(DefaultReason::UnknownProvenance),
            ),
            (
                vec![
                    reason(DefaultReason::NotNeeded),
                    reason(needs_review.clone()),
                    reason(DefaultReason::InstallerDefault),
                ],
                excluded(DefaultReason::InstallerDefault),
            ),
            (
                vec![
                    reason(DefaultReason::InstalledWith { parents: vec![] }),
                    reason(needs_review.clone()),
                ],
                excluded(needs_review),
            ),
            (
                vec![
                    Candidate::Lock(LockReason::IncompatibleService),
                    Candidate::Lock(LockReason::InspectahOwnRepo),
                ],
                Disposition::Locked {
                    reason: LockReason::IncompatibleService,
                },
            ),
        ];
        for (candidates, want) in cases {
            assert_eq!(resolve(candidates.clone()), want, "{candidates:?}");
        }
    }

    /// Machine state is first in table order, so it beats every other
    /// `plain` reason, whichever is given first.
    #[test]
    fn machine_state_ranks_first() {
        let member = CarriableMember::Hostname;
        let got = resolve([
            reason(DefaultReason::RemovedPackageLeftover {
                package: "x".into(),
            }),
            reason(DefaultReason::MachineState { member }),
        ]);
        assert_eq!(got, excluded(DefaultReason::MachineState { member }));
    }

    fn package() -> PackageFacts {
        PackageFacts {
            explicit: Some(true),
            parents: vec![],
            in_base_image: false,
            repo_less: false,
            investigate: None,
            anaconda: None,
            carriage: AutoCarriageFact::NotAuto,
            unit_owner: UnitOwnerFact::NotOwner,
        }
    }

    /// One case per package row of § 5.1.
    #[test]
    fn package_rows_follow_section_5_1() {
        let cases: Vec<(&str, PackageFacts, Disposition)> = vec![
            ("leaf", package(), Disposition::included()),
            (
                "not a leaf",
                PackageFacts {
                    explicit: Some(false),
                    parents: vec!["httpd.x86_64".into()],
                    carriage: AutoCarriageFact::PulledIn,
                    ..package()
                },
                excluded(DefaultReason::InstalledWith {
                    parents: vec!["httpd.x86_64".into()],
                }),
            ),
            (
                "no leaf data",
                PackageFacts {
                    explicit: None,
                    carriage: AutoCarriageFact::Unjudged,
                    ..package()
                },
                Disposition::included(),
            ),
            (
                "repo-less",
                PackageFacts {
                    repo_less: true,
                    ..package()
                },
                excluded(DefaultReason::UnknownProvenance),
            ),
            (
                "investigate",
                PackageFacts {
                    investigate: Some(NeedsReviewCause::VersionDowngrade),
                    ..package()
                },
                excluded(DefaultReason::NeedsReview {
                    cause: NeedsReviewCause::VersionDowngrade,
                }),
            ),
            (
                "investigate, repo-less",
                PackageFacts {
                    investigate: Some(NeedsReviewCause::LocalInstall),
                    repo_less: true,
                    ..package()
                },
                excluded(DefaultReason::UnknownProvenance),
            ),
            (
                "anaconda platform",
                PackageFacts {
                    anaconda: Some(AnacondaClass::Platform),
                    repo_less: true,
                    ..package()
                },
                Disposition::Locked {
                    reason: LockReason::InstallerPlatform,
                },
            ),
            (
                "anaconda installer default",
                PackageFacts {
                    anaconda: Some(AnacondaClass::InstallerDefault),
                    explicit: Some(false),
                    ..package()
                },
                excluded(DefaultReason::InstallerDefault),
            ),
            (
                "anaconda installer default, repo-less",
                PackageFacts {
                    anaconda: Some(AnacondaClass::InstallerDefault),
                    repo_less: true,
                    ..package()
                },
                excluded(DefaultReason::UnknownProvenance),
            ),
            (
                "anaconda kept, not a leaf",
                PackageFacts {
                    anaconda: Some(AnacondaClass::Kept),
                    explicit: Some(false),
                    ..package()
                },
                Disposition::included(),
            ),
            (
                "base image match, not a leaf",
                PackageFacts {
                    in_base_image: true,
                    explicit: Some(false),
                    ..package()
                },
                Disposition::included(),
            ),
            (
                "unit owner, not a leaf",
                PackageFacts {
                    explicit: Some(false),
                    carriage: AutoCarriageFact::UnitOwner,
                    unit_owner: UnitOwnerFact::Carried,
                    ..package()
                },
                Disposition::included(),
            ),
            (
                "unit owner a leaf pulls in",
                PackageFacts {
                    explicit: Some(false),
                    parents: vec!["httpd.x86_64".into()],
                    carriage: AutoCarriageFact::PulledIn,
                    unit_owner: UnitOwnerFact::Carried,
                    ..package()
                },
                Disposition::included(),
            ),
            (
                "held unit owner",
                PackageFacts {
                    explicit: Some(false),
                    carriage: AutoCarriageFact::HeldOwner(OwnerHold::DisabledRepo),
                    unit_owner: UnitOwnerFact::Held(OwnerHold::DisabledRepo),
                    ..package()
                },
                excluded(DefaultReason::UnitOwnerHeld {
                    hold: OwnerHold::DisabledRepo,
                }),
            ),
            (
                "unneeded",
                PackageFacts {
                    explicit: Some(false),
                    carriage: AutoCarriageFact::Unneeded,
                    ..package()
                },
                excluded(DefaultReason::NotNeeded),
            ),
        ];
        for (name, facts, want) in cases {
            assert_eq!(decide_package(&facts), want, "{name}");
        }
    }

    #[test]
    fn config_rows_follow_section_5_1() {
        let own = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:x:inspectah.repo";
        let cases: Vec<(ConfigFacts<'_>, Disposition)> = vec![
            (
                ConfigFacts {
                    path: "/etc/httpd/conf/httpd.conf",
                    kind: ConfigFileKind::RpmOwnedModified,
                    package: Some("httpd"),
                    unresolved_hint: false,
                    captured: true,
                },
                Disposition::included(),
            ),
            (
                ConfigFacts {
                    path: "/etc/oldapp.conf",
                    kind: ConfigFileKind::Orphaned,
                    package: Some("oldapp"),
                    unresolved_hint: false,
                    captured: true,
                },
                excluded(DefaultReason::RemovedPackageLeftover {
                    package: "oldapp".into(),
                }),
            ),
            (
                ConfigFacts {
                    path: own,
                    kind: ConfigFileKind::Unowned,
                    package: None,
                    unresolved_hint: false,
                    captured: true,
                },
                Disposition::Locked {
                    reason: LockReason::InspectahOwnRepo,
                },
            ),
            (
                ConfigFacts {
                    path: "/etc/hostname",
                    kind: ConfigFileKind::Unowned,
                    package: None,
                    unresolved_hint: false,
                    captured: true,
                },
                excluded(DefaultReason::MachineState {
                    member: CarriableMember::Hostname,
                }),
            ),
            (
                ConfigFacts {
                    path: "/etc/oldapp.conf",
                    kind: ConfigFileKind::Orphaned,
                    package: Some("oldapp"),
                    unresolved_hint: true,
                    captured: true,
                },
                Disposition::included(),
            ),
            (
                ConfigFacts {
                    path: "/etc/hostname",
                    kind: ConfigFileKind::Orphaned,
                    package: Some("hostname"),
                    unresolved_hint: true,
                    captured: true,
                },
                excluded(DefaultReason::MachineState {
                    member: CarriableMember::Hostname,
                }),
            ),
            (
                ConfigFacts {
                    path: own,
                    kind: ConfigFileKind::Orphaned,
                    package: Some("inspectah"),
                    unresolved_hint: true,
                    captured: true,
                },
                Disposition::Locked {
                    reason: LockReason::InspectahOwnRepo,
                },
            ),
        ];
        for (facts, want) in cases {
            assert_eq!(decide_config(&facts), want, "{}", facts.path);
        }
        // An uncaptured row at inspectah's own repo path has nothing to
        // ship: the lock rule does not apply to it.
        let uncaptured = ConfigFacts {
            path: own,
            kind: ConfigFileKind::Unowned,
            package: None,
            unresolved_hint: false,
            captured: false,
        };
        assert_eq!(inspectah_own_repo_config(&uncaptured), None);
        assert_eq!(
            decide_repo_file(&RepoFileFacts { path: own }),
            Disposition::Locked {
                reason: LockReason::InspectahOwnRepo
            }
        );
        assert_eq!(
            decide_repo_file(&RepoFileFacts {
                path: "/etc/yum.repos.d/epel.repo"
            }),
            Disposition::included()
        );
    }

    /// § 6.5: only an enabling row is locked.
    #[test]
    fn unit_rows_follow_section_6_5() {
        let cases = [
            ("dnf-makecache.timer", UnitState::Enabled, true),
            ("dnf-makecache.timer", UnitState::Disabled, false),
            ("dnf-makecache.timer", UnitState::Masked, false),
            ("packagekit.service", UnitState::Enabled, true),
            ("httpd.service", UnitState::Enabled, false),
        ];
        for (name, state, locked) in cases {
            let want = if locked {
                Disposition::Locked {
                    reason: LockReason::IncompatibleService,
                }
            } else {
                Disposition::included()
            };
            assert_eq!(
                decide_unit(&UnitFacts { name, state }),
                want,
                "{name} {state}"
            );
        }
        for state in [UnitState::Enabled, UnitState::Disabled, UnitState::Masked] {
            assert_eq!(
                decide_unit(&UnitFacts {
                    name: "dnf-automatic.timer",
                    state
                }),
                excluded(DefaultReason::RuntimeUpdater),
                "{state}"
            );
        }
    }

    #[test]
    fn language_env_rows_follow_section_5_1() {
        assert_eq!(
            decide_language_env(&LanguageEnvFacts {
                high_confidence: true
            }),
            Disposition::included()
        );
        assert_eq!(
            decide_language_env(&LanguageEnvFacts {
                high_confidence: false
            }),
            excluded(DefaultReason::LowConfidence)
        );
    }

    /// § 4.6 step 8: a unit is in the image when it needs no file, when
    /// its own file is carried, or when the package file it loads is in
    /// the image; otherwise the row names the missing package, or none.
    #[test]
    fn unit_not_in_image_table() {
        use PackageFile::{InImage, Missing};
        let missing = |package: Option<&str>| {
            excluded(DefaultReason::UnitNotInImage {
                package: package.map(Into::into),
            })
        };
        let cases = [
            (UnitFileSource::NoneNeeded, Disposition::included()),
            (
                UnitFileSource::Own {
                    carried: true,
                    package: None,
                },
                Disposition::included(),
            ),
            (
                UnitFileSource::Own {
                    carried: false,
                    package: None,
                },
                missing(None),
            ),
            (
                UnitFileSource::Own {
                    carried: true,
                    package: Some(Missing("rhc")),
                },
                Disposition::included(),
            ),
            (
                UnitFileSource::Own {
                    carried: false,
                    package: Some(InImage),
                },
                Disposition::included(),
            ),
            (
                UnitFileSource::Own {
                    carried: false,
                    package: Some(Missing("rhc")),
                },
                missing(Some("rhc")),
            ),
            (UnitFileSource::Package(InImage), Disposition::included()),
            (UnitFileSource::Unrecorded, missing(None)),
            (
                UnitFileSource::Package(Missing("rhc")),
                missing(Some("rhc")),
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(decide_fleet_unit_state(source), expected, "{source:?}");
        }
    }
}
