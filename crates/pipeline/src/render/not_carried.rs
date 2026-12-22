//! The not-carried class: auto packages that nothing the image installs
//! needs.
//!
//! An added package is in the class when it is in `auto_packages` (not
//! user-installed on the source host) and no leaf or carried unit owner
//! the export installs pulls it in, as `pulled_in_by_default_roots`
//! answers from the recorded dependency closures. An included package the
//! export renders only as a manual step pulls nothing in, since the image
//! never installs it. Identity is
//! `name.arch` throughout. [`classify_auto_carriage`] is the one decider:
//! no function outside this module decides membership, and every other
//! function here reaches the class through it.
//!
//! Some packages keep their existing handling and are never in the class:
//! a locked package, one with `source_repo == "anaconda"` (the anaconda
//! rules decide those on a host; in a fleet such a package that owns an
//! enabled unit is a unit owner like any other, [`unit_owner_holds`]),
//! one whose name the base ships (`snapshot.baseline.packages`), one
//! with an upload the export proved, and one that routes as
//! [`PackageRoute::Repoless`]. The `uploaded` flag alone is not an
//! upload: a package with it set and no proved upload is classified by
//! its route, as one without it is.
//!
//! **Fallback.** [`classify_auto_carriage`] returns `None`, and so no
//! package is excluded as unneeded, when the snapshot cannot support the
//! judgement: `leaf_packages` or `auto_packages` is `None` (the
//! collector's unavailable or degraded state), `leaf_dep_tree` is not a
//! JSON object, the tree is an empty object while `auto_packages` is not
//! empty (reading that as "no leaf needs anything" would put every auto
//! package in the class). A fleet whose hosts share no explicit package
//! has that empty tree. The unit owners do not depend on the tree
//! ([`unit_owner_holds`]), so a held owner is still excluded under the
//! fallback, and [`not_carried_packages`] still lists the owners.
//!
//! **Unit owners are carried by default.** An auto package that owns a
//! unit enabled on the source host is in [`default_carried_unit_owners`],
//! whether or not something pulls it in and whether or not the tree can
//! support the class: the scan and refine both keep it included, and the
//! Containerfile names it on the plain install line although it is not a
//! leaf. Its own recorded closure (`dep_closures`) then counts as pulled
//! in, as a leaf's does. In the class it is [`AutoCarriage::UnitOwner`].
//!
//! **Except one that needs a repo the image does not enable.** The plain
//! install line enables no disabled repo, and nothing routes an auto
//! package's dependencies into the transaction that does
//! (`unit_plan::leaf_tree_pulled_in`). So an owner that comes from a repo
//! the host has disabled, or that may pull in a package only such a repo
//! or no repo at all serves, is not carried by default ([`owner_hold`]):
//! it is [`AutoCarriage::HeldOwner`], excluded by default like an
//! [`AutoCarriage::Unneeded`] package, and listed with its reason. So is
//! one whose closure may need a package the host did not have, and one
//! that may pull in a package from a repo this export does not carry,
//! which follows refine's repo selection ([`hold_owners_losing_a_repo`]).
//! The operator can include it in refine; it then installs as any auto
//! package the operator includes does. "May pull in" is its whole recorded
//! closure, every provider and branch included, and a requirement the
//! collector could not read counts as pulling in every added package.
//! Each of the four kinds, once excluded (by the default or by an
//! operator), is listed as not carried.
//!
//! **A fleet is classed the same way.** The aggregate merge keeps every
//! package's row and records the fleet's own leaves and auto packages: a
//! package is a fleet leaf when it is explicit on every host with leaf
//! data that has it, and auto otherwise. A unit counts as enabled when any
//! host had it enabled (`units.enabled_on_any_host`). The fleet export
//! and refine's view of a fleet list and notice what a single host's do.
//! Refine clears an aggregate's `leaf_packages` when it opens one, until
//! its fleet default passes go, so an aggregate's class is read from
//! `auto_packages` alone, which the merge writes as the complement of the
//! leaves.
//!
//! **Defaults and presence count different roots.** The class, and so
//! the scan's default exclusion, counts the closures of the installed
//! leaves and carried unit owners only: the scan decides it while every
//! auto package is still included. What is listed as not carried counts
//! everything a package the export installs may pull in
//! ([`possibly_pulled_in_by_included`]), an auto package an operator
//! includes by hand among them, so a dependency dnf may install with it is
//! not listed. An auto package that only another not-carried package
//! needs is in the class too, which is correct: nothing the export
//! installs pulls either of them in.
//!
//! **Only certain absence is listed.** A package is listed only when the
//! export certainly leaves it out: excluded, and outside both maps of
//! every package the export installs or may install (`dep_closures` and
//! `dep_alternatives`). One dnf may install, such as an excluded provider
//! of a capability another package provides too, is not listed, and its
//! unit commands run only if the unit file is in the image
//! (`unit_plan::export_installs`). The class counts every provider a
//! default root may pull in as well, so the scan keeps such a package
//! included as the source host had it. A fleet's drops count them too: a
//! package dnf may install is never called dropped.

use std::collections::{BTreeSet, HashMap, HashSet};

use inspectah_core::defaults::reasons::{DefaultReason, OwnerHold};
use inspectah_core::defaults::tables::INCOMPATIBLE_SERVICES;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind};
use inspectah_core::types::group_render::OperatorIncludes;
use inspectah_core::types::repo::RepoParses;
use inspectah_core::types::rpm::{PackageEntry, RpmSection};
use inspectah_core::types::units::{UnitName, UnitState, UnitStateChange};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::{AdvisoryType, Disposition};

use super::repo_enabling::{RepoEnablingExport, repo_enabling_export};
use super::repoless::{InstallRepos, PackageRoute, route_for};
use super::unit_plan::{
    every_installed_package_has_a_closure, is_package_installable, possible_closure,
    possibly_pulled_in_by_included, pulled_in_by_default_roots,
};
use crate::export_warning::{ExportWarning, sanitize_bounded};

/// `source_repo` recorded for a package installed at system install time,
/// which refine's anaconda classifier decides.
const ANACONDA_SOURCE_REPO: &str = "anaconda";

/// Why a not-carried package is left out of the image, as every surface
/// states it: the Containerfile block, the audit table and the service
/// omission reason.
pub const NOT_CARRIED_REASON: &str =
    "not user-installed on the source host, and nothing this image installs needs it";

/// How an added package reaches the target image, for the auto class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoCarriage {
    /// Not this class: a leaf, not in `auto_packages`, or an auto package
    /// that keeps its existing handling (locked, anaconda-sourced, named in
    /// the baseline, with a proved upload, or routed repo-less).
    NotAuto,
    /// An auto package a leaf or carried unit owner the export installs
    /// pulls in (`pulled_in_by_default_roots`).
    PulledIn,
    /// An auto package nothing included pulls in that owns a unit enabled
    /// on the source host. Carried by default: a firewall or cron daemon
    /// missing from the image surfaces long after the migration.
    UnitOwner,
    /// A [`Self::UnitOwner`] that needs a repo the image does not enable
    /// ([`owner_hold`]). Excluded by default: naming it on the plain
    /// install line would fail the build.
    HeldOwner(OwnerHold),
    /// An auto package nothing included pulls in and that owns no enabled
    /// unit. Excluded by default.
    Unneeded,
}

/// Classify every `packages_added` entry, keyed by `name.arch`.
///
/// `None` when the snapshot cannot support the judgement (see the module
/// documentation's fallback).
///
/// An upload counts only when `uploads`, the uploads this export proved,
/// holds it ([`PackageRoute::Upload`]); the scan and the fleet merge pass
/// an empty map. The package's `uploaded` flag is not read: refine sets it
/// when it stages a file, and the export renders a FIXME, not an install,
/// for one it cannot prove.
pub fn classify_auto_carriage(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Option<HashMap<String, AutoCarriage>> {
    classify_auto_carriage_with_parses(snap, uploads, &RepoParses::new())
}

/// [`classify_auto_carriage`], reading repo files from `parses`.
fn classify_auto_carriage_with_parses(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    parses: &RepoParses,
) -> Option<HashMap<String, AutoCarriage>> {
    let rpm = snap.rpm.as_ref()?;
    let leaves: HashSet<&str> = rpm
        .leaf_packages
        .as_ref()?
        .iter()
        .map(String::as_str)
        .collect();
    let auto: HashSet<&str> = rpm
        .auto_packages
        .as_ref()?
        .iter()
        .map(String::as_str)
        .collect();
    let tree = rpm.leaf_dep_tree.as_object()?;
    if tree.is_empty() && !auto.is_empty() {
        return None;
    }

    let repos = InstallRepos::with_parses(snap, uploads, parses);
    let pulled_in = pulled_in_by_default_roots(snap, &repos);
    let existing = ExistingHandling::of(snap, rpm, &repos);
    let unit_owners = unit_owner_holds(snap, uploads, parses);

    let classes = rpm
        .packages_added
        .iter()
        .map(|pkg| {
            let id = format!("{}.{}", pkg.name, pkg.arch);
            let class = if leaves.contains(id.as_str()) || !auto.contains(id.as_str()) {
                AutoCarriage::NotAuto
            } else if pulled_in.contains(&id) {
                AutoCarriage::PulledIn
            } else if let Some(hold) = unit_owners.get(&id) {
                // Never a package `existing` keeps, except a fleet's
                // anaconda-sourced owner (`unit_owner_holds`).
                hold.map_or(AutoCarriage::UnitOwner, AutoCarriage::HeldOwner)
            } else if existing.keeps(pkg) {
                AutoCarriage::NotAuto
            } else {
                AutoCarriage::Unneeded
            };
            (id, class)
        })
        .collect();
    Some(classes)
}

/// The packages that keep their existing handling and are never in the
/// class (see the module documentation), whatever their dependencies.
struct ExistingHandling<'a> {
    rpm: &'a RpmSection,
    repos: &'a InstallRepos,
    baseline: HashSet<&'a str>,
}

impl<'a> ExistingHandling<'a> {
    fn of(snap: &'a InspectionSnapshot, rpm: &'a RpmSection, repos: &'a InstallRepos) -> Self {
        Self {
            rpm,
            repos,
            baseline: snap.baseline.package_names().into_iter().collect(),
        }
    }

    /// Locked, anaconda-sourced, named in the baseline, with a proved
    /// upload, or routed repo-less.
    fn keeps(&self, pkg: &PackageEntry) -> bool {
        pkg.source_repo == ANACONDA_SOURCE_REPO || self.keeps_owner(pkg)
    }

    /// [`Self::keeps`] without the anaconda exemption, for a fleet's unit
    /// owners. On a host the anaconda rules decide an
    /// anaconda-sourced package. A fleet decides one the installer rules
    /// kept by host agreement (§ 4.4), so the owner exception (§ 6.3)
    /// must reach it as it reaches any package.
    fn keeps_owner(&self, pkg: &PackageEntry) -> bool {
        pkg.disposition.is_locked()
            || self.baseline.contains(pkg.name.as_str())
            || matches!(
                route_for(self.rpm, self.repos, pkg),
                PackageRoute::Upload(_) | PackageRoute::Repoless
            )
    }
}

/// An excluded [`AutoCarriage::Unneeded`], [`AutoCarriage::UnitOwner`] or
/// [`AutoCarriage::HeldOwner`] package, as every surface shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotCarriedPackage {
    /// Package name.
    pub name: String,
    /// Package architecture.
    pub arch: String,
    /// Repository the package was installed from.
    pub source_repo: String,
    /// Enabled units this package owns (`enabled_units_by_owner`).
    pub enabled_units: Vec<String>,
    /// Why this unit owner is not carried by default
    /// ([`AutoCarriage::HeldOwner`]); `None` for every other entry.
    pub hold: Option<OwnerHold>,
    /// The scan recorded a changed file of this package on the source
    /// host ([`names_with_changed_files`]).
    pub changed_files: bool,
    /// Another arch of this name is in the same list.
    arch_qualified: bool,
}

impl NotCarriedPackage {
    /// The name both surfaces print: `name`, or `name.arch` when the list
    /// holds more than one arch of this name.
    pub fn display_name(&self) -> String {
        if self.arch_qualified {
            format!("{}.{}", self.name, self.arch)
        } else {
            self.name.clone()
        }
    }

    /// Whether this package owns an enabled unit: the one test every
    /// surface uses to put a package first and to name it in
    /// [`not_carried_notice`].
    pub fn owns_enabled_unit(&self) -> bool {
        !self.enabled_units.is_empty()
    }

    /// Whether the Containerfile block and refine name this package
    /// rather than count it (Mark Russell, 2026-12-15): it owns an enabled
    /// unit or has changed files. The rest is mostly what `dnf autoremove`
    /// would remove, and naming it buried the rows that matter.
    pub fn notable(&self) -> bool {
        self.owns_enabled_unit() || self.changed_files
    }

    /// The reason every surface gives for this entry: [`NOT_CARRIED_REASON`],
    /// followed by the [`OwnerHold`] reason for a held unit owner.
    pub fn reason(&self) -> String {
        match self.hold {
            Some(hold) => format!("{NOT_CARRIED_REASON}; {}", hold_reason(hold)),
            None => NOT_CARRIED_REASON.to_string(),
        }
    }
}

/// The short reason every surface gives for a held unit owner
/// ([`owner_hold`]).
pub fn hold_reason(hold: OwnerHold) -> &'static str {
    match hold {
        OwnerHold::DisabledRepo => "needs a repo disabled on the host",
        OwnerHold::NoRepo => "needs a package no enabled repo serves",
        OwnerHold::Unresolved => "may need a package the host did not have",
        OwnerHold::RepoExcluded => "needs a package from a repo excluded in this export",
        OwnerHold::SourceRepoUnknown => {
            "needs a package whose repository the scan could not look up, so fix the lookup and re-scan"
        }
    }
}

/// Directory holding the vendor unit files packages ship.
pub(crate) const VENDOR_UNIT_DIR: &str = "/usr/lib/systemd/system";

/// The not-carried list, for a single host and a fleet alike: the excluded [`AutoCarriage::Unneeded`] and
/// [`AutoCarriage::UnitOwner`] packages that nothing the export installs
/// may pull in ([`possibly_pulled_in_by_included`]), in display order: a
/// package is listed only when it is certainly not carried. An auto
/// package an operator included by hand brings its dependencies, so they
/// are not listed although the class still holds them. Refine's view
/// rows, the unit plan and the export's block, table and notice all read
/// this list.
///
/// Packages owning an enabled unit come first, then the other
/// [`NotCarriedPackage::notable`] ones, then the rest; each part is sorted
/// by name, then arch. Under the [`classify_auto_carriage`]
/// fallback, only the excluded unit owners ([`unit_owner_holds`]).
///
/// Which enabled units are a package's is `enabled_units_by_owner`'s
/// answer. Ownership is recorded by name, not `name.arch`, so every arch
/// of a name is credited with the same units. The units are for display
/// and ordering only: whether a unit is emitted is the presence rules'
/// decision.
pub fn not_carried_packages(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Vec<NotCarriedPackage> {
    not_carried_packages_with_parses(snap, uploads, &RepoParses::new())
}

/// [`not_carried_packages`], reading repo files from `parses`.
pub fn not_carried_packages_with_parses(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    parses: &RepoParses,
) -> Vec<NotCarriedPackage> {
    // Under the class's fallback only the unit owners are known, and a
    // held one is excluded whatever the tree holds, so they are still
    // listed.
    let classes = classify_auto_carriage_with_parses(snap, uploads, parses).unwrap_or_else(|| {
        unit_owner_holds(snap, uploads, parses)
            .into_iter()
            .map(|(id, hold)| {
                let class = hold.map_or(AutoCarriage::UnitOwner, AutoCarriage::HeldOwner);
                (id, class)
            })
            .collect()
    });
    let Some(rpm) = snap.rpm.as_ref() else {
        return Vec::new();
    };
    let units_by_owner = enabled_units_by_owner(snap);
    let changed = names_with_changed_files(snap);
    let may_pull =
        possibly_pulled_in_by_included(snap, &InstallRepos::with_parses(snap, uploads, parses));

    let mut list: Vec<NotCarriedPackage> = rpm
        .packages_added
        .iter()
        .filter(|pkg| {
            let id = format!("{}.{}", pkg.name, pkg.arch);
            // Excluded by a rule or an edit; a locked or informational row
            // is never listed.
            matches!(pkg.disposition, Disposition::Decided { include: false, .. })
                && matches!(
                    classes.get(&id),
                    Some(
                        AutoCarriage::Unneeded
                            | AutoCarriage::UnitOwner
                            | AutoCarriage::HeldOwner(_)
                    )
                )
                && !may_pull.contains(&id)
        })
        .map(|pkg| NotCarriedPackage {
            name: pkg.name.clone(),
            arch: pkg.arch.clone(),
            source_repo: pkg.source_repo.clone(),
            enabled_units: units_by_owner
                .get(pkg.name.as_str())
                .map(|units| units.iter().map(|u| (*u).to_string()).collect())
                .unwrap_or_default(),
            hold: match classes.get(&format!("{}.{}", pkg.name, pkg.arch)) {
                Some(AutoCarriage::HeldOwner(hold)) => Some(*hold),
                _ => None,
            },
            changed_files: changed.contains(pkg.name.as_str()),
            arch_qualified: false,
        })
        .collect();

    let mut arches_per_name: HashMap<String, usize> = HashMap::new();
    for pkg in &list {
        *arches_per_name.entry(pkg.name.clone()).or_default() += 1;
    }
    for pkg in &mut list {
        pkg.arch_qualified = arches_per_name[&pkg.name] > 1;
    }

    sort_for_display(&mut list);
    list
}

/// Unit owners first, then the other notable packages, then the rest;
/// each part by name, then arch.
fn sort_for_display(list: &mut [NotCarriedPackage]) {
    list.sort_by(|a, b| {
        // `false < true`, so unit owners sort first, then notable ones.
        (!a.owns_enabled_unit())
            .cmp(&!b.owns_enabled_unit())
            .then_with(|| (!a.notable()).cmp(&!b.notable()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.arch.cmp(&b.arch))
    });
}

/// The names of the packages the scan recorded a changed file for on the
/// source host, or on any host of a fleet. Two records hold the changed
/// paths:
///
/// - `rpm.rpm_va`: a row whose content changed
///   ([`content_changed`](inspectah_core::types::rpm::RpmVaEntry::content_changed)).
///   The scan writes the row's `package` as `None`; a row that names one
///   credits it too.
/// - `config.files`: a config file an administrator wrote
///   ([`is_written_config`]). This adds a `%ghost` config, which
///   `rpm -Va` does not report. A [`ConfigFileKind::RpmOwnedModified`]
///   row's own `package` is credited too. `config.withheld` is not read:
///   it holds machine identity files (host keys, machine-id), which every
///   host changes.
///
/// Every changed path credits each package `rpm.file_ownership` says owns
/// it, so a path several packages own credits each, although a config
/// row records only one of them. In a fleet both records keep every
/// host's changed paths, and the merged ownership holds every path any
/// host's copy of a package owns, so a change on one host is found
/// whichever host recorded the owner. A merged config row keeps one
/// host's `kind` and `package` for equal content, which may be a host
/// without the package, where the path is unowned; the ownership join
/// still finds the owner.
///
/// Names, not `name.arch`, as the ownership records are, so every arch of
/// a name is credited. Nothing is collected for this: both records are
/// already in the snapshot.
fn names_with_changed_files(snap: &InspectionSnapshot) -> HashSet<&str> {
    let mut names: HashSet<&str> = HashSet::new();
    let mut paths: HashSet<&str> = HashSet::new();
    for va in snap
        .rpm
        .iter()
        .flat_map(|rpm| &rpm.rpm_va)
        .filter(|va| va.content_changed())
    {
        names.extend(va.package.as_deref());
        paths.insert(va.path.as_str());
    }
    for file in snap
        .config
        .iter()
        .flat_map(|config| &config.files)
        .filter(|f| is_written_config(f))
    {
        if file.kind == ConfigFileKind::RpmOwnedModified {
            names.extend(file.package.as_deref());
        }
        paths.insert(file.path.as_str());
    }
    if !paths.is_empty() {
        names.extend(
            snap.rpm
                .iter()
                .flat_map(|rpm| &rpm.file_ownership)
                .filter(|entry| entry.paths.iter().any(|p| paths.contains(p.as_str())))
                .map(|entry| entry.package_name.as_str()),
        );
    }
    names
}

/// Whether a collected config row holds content an administrator wrote: a
/// changed package file, or a file the scan found no installed package
/// owns on the host that recorded it. One host's unowned path has no
/// owner in its own ownership data, so only a fleet, where another host's
/// copy of a package owns the path, credits an owner through one.
///
/// An `Unowned` modernization advisory row with no content is not one.
/// The collector adds it for a path its `/etc` walk did not collect,
/// without asking the package database, so an owned, unchanged file such
/// as an `/etc/xinetd.d` entry gets one. It only ever adds `Unowned`
/// rows, so a changed package file or an orphan with the same advisory
/// and no content, such as an empty captured `%ghost` config, still
/// counts, and so does a walked file the same pattern matches.
fn is_written_config(file: &ConfigFileEntry) -> bool {
    match file.kind {
        ConfigFileKind::RpmOwnedModified | ConfigFileKind::Orphaned => true,
        ConfigFileKind::Unowned => {
            !file.content.is_empty()
                || !file
                    .disposition
                    .advisory()
                    .is_some_and(|a| a.advisory_type == AdvisoryType::Modernization)
        }
        ConfigFileKind::RpmOwnedDefault | ConfigFileKind::BaselineMatch => false,
    }
}

/// The `name.arch` ids of the auto packages carried by default because
/// they own a unit enabled on the source host: the [`unit_owner_holds`]
/// entries with no [`OwnerHold`].
///
/// Membership is fixed by the snapshot alone. It does not depend on
/// whether something the export installs pulls the package in, so
/// excluding the leaf that does never takes the owner out with it, and it
/// does not depend on the tree fallback, which decides only whether other
/// auto packages can safely be left out. Empty when the snapshot has no
/// leaf list: the collector had no leaf data, or refine opened an
/// aggregate and cleared it.
///
/// Refine includes one by default and shows it in its package list; the
/// Containerfile names an included one that no installed leaf pulls in on
/// the plain install line, and its recorded closure counts as pulled in
/// (`unit_plan::export_installs`, `pulled_in_by_default_roots`).
pub fn default_carried_unit_owners(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> HashSet<String> {
    carried_by_default(unit_owner_holds(snap, uploads, &RepoParses::new()))
}

/// [`default_carried_unit_owners`] against `repos`, the [`InstallRepos`]
/// the caller built for `snap` and the uploads it proved, so it parses
/// nothing.
pub(crate) fn default_carried_unit_owners_in(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
) -> HashSet<String> {
    carried_by_default(unit_owner_holds_in(snap, repos))
}

/// The owners `holds` carries by default: those with no [`OwnerHold`].
fn carried_by_default(holds: HashMap<String, Option<OwnerHold>>) -> HashSet<String> {
    holds
        .into_iter()
        .filter(|(_, hold)| hold.is_none())
        .map(|(id, _)| id)
        .collect()
}

/// The unit owners the install line names when they are included: those
/// carried by default ([`default_carried_unit_owners`]), and those held
/// only because a repo is lost in this export ([`OwnerHold::RepoExcluded`])
/// that the operator included, through the package, its repo or a group.
///
/// An owner of the second kind is named on `operator`'s word alone, never
/// on its disposition. The scan keeps an owner included when a leaf may
/// pull it in ([`AutoCarriage::PulledIn`]), a recommendation among them,
/// whatever its hold: naming that one would make dnf install it and fail
/// on the package the lost repo serves, where left unnamed it is a weak
/// dependency dnf may skip when it cannot satisfy it. Refine's projection excludes every
/// owner the operator did not include ([`hold_owners_losing_a_repo`]). An
/// operator's include matches the default refine set when the repo was
/// still carried, so the include-changed test does not name it; this does,
/// as an included owner of any other hold is.
pub fn named_unit_owners(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    operator: &OperatorIncludes,
) -> HashSet<String> {
    named_unit_owners_with_parses(snap, uploads, operator, &RepoParses::new())
}

/// [`named_unit_owners`], reading repo files from `parses`.
pub fn named_unit_owners_with_parses(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    operator: &OperatorIncludes,
    parses: &RepoParses,
) -> HashSet<String> {
    unit_owner_holds(snap, uploads, parses)
        .into_iter()
        .filter(|(id, hold)| match hold {
            None => true,
            Some(OwnerHold::RepoExcluded) => operator.contains(id),
            Some(
                OwnerHold::DisabledRepo
                | OwnerHold::NoRepo
                | OwnerHold::Unresolved
                | OwnerHold::SourceRepoUnknown,
            ) => false,
        })
        .map(|(id, _)| id)
        .collect()
}

/// Every auto package that owns a unit enabled on the source host, by
/// `name.arch` id, with the [`owner_hold`] that keeps it from being
/// carried by default, if any: an auto package, not a leaf, outside the
/// existing handling, that owns an enabled unit: on any host, for an
/// aggregate. In an aggregate the anaconda exemption does not apply
/// ([`ExistingHandling::keeps_owner`]). Empty when the snapshot has no
/// leaf list ([`default_carried_unit_owners`]). The leaf tree is not
/// read, so the answer stands under the class's fallback. Repo files are
/// read from `parses`.
pub(crate) fn unit_owner_holds(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    parses: &RepoParses,
) -> HashMap<String, Option<OwnerHold>> {
    // Built only with a leaf list to read: it parses the repo files.
    let has_leaf_data = snap
        .rpm
        .as_ref()
        .is_some_and(|rpm| rpm.leaf_packages.is_some() && rpm.auto_packages.is_some());
    if !has_leaf_data {
        return HashMap::new();
    }
    unit_owner_holds_in(snap, &InstallRepos::with_parses(snap, uploads, parses))
}

/// [`unit_owner_holds`] against `repos`, the snapshot's [`InstallRepos`]
/// built by the caller.
fn unit_owner_holds_in(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
) -> HashMap<String, Option<OwnerHold>> {
    let Some(rpm) = snap.rpm.as_ref() else {
        return HashMap::new();
    };
    let (Some(leaves), Some(auto)) = (rpm.leaf_packages.as_ref(), rpm.auto_packages.as_ref())
    else {
        return HashMap::new();
    };
    let leaves: HashSet<&str> = leaves.iter().map(String::as_str).collect();
    let auto: HashSet<&str> = auto.iter().map(String::as_str).collect();
    let existing = ExistingHandling::of(snap, rpm, repos);
    let owners = enabled_units_by_owner(snap);
    let fleet = snap.aggregate_meta.is_some();
    let kept = |pkg: &PackageEntry| {
        if fleet {
            existing.keeps_owner(pkg)
        } else {
            existing.keeps(pkg)
        }
    };
    let added: HashMap<String, &PackageEntry> = rpm
        .packages_added
        .iter()
        .map(|pkg| (format!("{}.{}", pkg.name, pkg.arch), pkg))
        .collect();
    rpm.packages_added
        .iter()
        .filter(|pkg| owners.contains_key(pkg.name.as_str()) && !kept(pkg))
        .map(|pkg| (format!("{}.{}", pkg.name, pkg.arch), pkg))
        .filter(|(id, _)| auto.contains(id.as_str()) && !leaves.contains(id.as_str()))
        .map(|(id, pkg)| {
            let hold = owner_hold(rpm, repos, &added, pkg, &id);
            (id, hold)
        })
        .collect()
}

/// Why the unit owner `pkg` (`id`) cannot be named on the plain install
/// line, or `None` when it can (Mark Russell, 2026-11-21).
///
/// That line enables no disabled repo, so the owner must install by name
/// from a repo the image enables, and so must every package installing it
/// may pull in ([`possible_closure`]): every provider dnf may pick and
/// every branch the image may take, since dnf fails the transaction when a
/// requirement it settles on cannot be fetched. Every entry of
/// `packages_added` counts, whatever its name: the collector subtracts the
/// base image by `name.arch`, so an entry whose name the base image also
/// has is another architecture, which the base image does not provide.
///
/// The closure names installed packages only. When the owner, or a
/// package in its closure, has a requirement that may need a package the
/// host did not have (`unresolved_requirements`: one no installed package
/// satisfies in some branch, or one the collector could not read), the
/// owner is [`OwnerHold::Unresolved`] (Mark Russell, 2026-11-21).
///
/// When the owner, or a package in its closure, was installed from a repo
/// the build cannot install from ([`loses_its_repo`]), the
/// owner is [`OwnerHold::RepoExcluded`] (Mark Russell, 2026-11-21). The
/// export decides it, so it follows refine's current selection: excluding
/// a custom repo holds every owner that may pull in one of its packages,
/// as one operand of an `or` among them, and including the repo again
/// carries them. It wins over the
/// others: until the repo is back, including the owner cannot make it
/// installable. [`OwnerHold::DisabledRepo`] comes next: it is the one the
/// operator can act on by including the owner in refine.
///
/// A snapshot with no recorded closure for the owner, a hand-built one,
/// is checked on the owner alone.
fn owner_hold(
    rpm: &RpmSection,
    repos: &InstallRepos,
    added: &HashMap<String, &PackageEntry>,
    pkg: &PackageEntry,
    id: &str,
) -> Option<OwnerHold> {
    let closure = possible_closure(rpm, id);
    let loses_its_repo = |entry: &PackageEntry| loses_its_repo(rpm, repos, entry);
    if loses_its_repo(pkg)
        || closure
            .iter()
            .filter_map(|dep| added.get(dep))
            .any(|entry| loses_its_repo(entry))
    {
        return Some(OwnerHold::RepoExcluded);
    }
    if matches!(route_for(rpm, repos, pkg), PackageRoute::DisabledRepo(_)) {
        return Some(OwnerHold::DisabledRepo);
    }
    let unresolved: HashSet<&str> = rpm
        .unresolved_requirements
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let mut hold = (unresolved.contains(id)
        || closure.iter().any(|dep| unresolved.contains(dep.as_str())))
    .then_some(OwnerHold::Unresolved);
    for dep in &closure {
        let Some(entry) = added.get(dep) else {
            continue;
        };
        match route_for(rpm, repos, entry) {
            PackageRoute::DisabledRepo(_) => return Some(OwnerHold::DisabledRepo),
            PackageRoute::ByName if is_package_installable(entry) => {}
            // Unknown, not absent: a package no repo serves still wins.
            _ if entry.repo_attribution.lookup_failed() => {
                if hold != Some(OwnerHold::NoRepo) {
                    hold = Some(OwnerHold::SourceRepoUnknown);
                }
            }
            _ => hold = Some(OwnerHold::NoRepo),
        }
    }
    hold
}

/// Whether the build cannot install `entry` by name from the repo it
/// installed from on the source host, as package routing decides it: the
/// route-loss decision ([`InstallRepos::lost_route`]), or, for a
/// repo-enabling package, its proof ([`repo_enabling_export`]). One
/// answer for the owner's hold, its route and the Containerfile's FIXME.
///
/// A repo the base image supplies is never lost, and a distro-named
/// section in a captured custom file is not exempt by its name: an owner
/// that may pull in a package from `company.repo`'s `[baseos]` mirror is
/// held while that file is dropped, like any custom repo's.
fn loses_its_repo(rpm: &RpmSection, repos: &InstallRepos, entry: &PackageEntry) -> bool {
    repos.lost_route(entry).is_some()
        || matches!(
            repo_enabling_export(rpm, repos, entry),
            RepoEnablingExport::Lost
        )
}

/// Exclude every included unit owner this export holds because it may
/// pull in a package whose repo the export does not carry, with the
/// reason `unit_owner_held { hold: repo_excluded }` and the row's `edited`
/// kept, as the scan's defaults write a held owner's (spec § 4.2), except
/// those in `operator`, which the
/// operator included: by the package's own toggle, or by its repo's or a
/// group's, whichever reached it last.
///
/// The scan's defaults exclude such an owner with the other held ones
/// (`decide_host`). Refine sets its defaults when it
/// opens a snapshot, before the operator excludes any repo, so it runs
/// this over every projection: the owner is held while the repo is
/// excluded and carried again once it is back. An owner the operator
/// included installs as any held owner they include does.
///
/// Nor is an owner excluded that has the `uploaded` flag set and a route
/// an unproved upload displaces ([`PackageRoute::LostRepo`] or
/// [`PackageRoute::Repoless`]): the projection runs before the export
/// proves any upload, and the upload is the operator's decision. The
/// export installs it from the upload once it is proved, and otherwise
/// renders a FIXME to upload it again and installs nothing, so either way
/// it is not named on the plain install line. On any other route the flag
/// changes nothing the export renders, so a stale one spares nothing: the
/// owner is held like one without it, or it would be neither held nor
/// installed while its dependencies read as carried.
///
/// `repos` is [`InstallRepos::of`] this snapshot with no proved upload,
/// as the hold is decided before any proof. A refine projection builds it
/// once and shares it with
/// [`demote_lost_routes`](super::repo_enabling::demote_lost_routes), which
/// may run first: that pass writes only `repoless_annotation`, which the
/// set never reads. Every read of `repos` here comes before this changes
/// a disposition, the one input of the set it writes.
pub fn hold_owners_losing_a_repo(
    snap: &mut InspectionSnapshot,
    repos: &InstallRepos,
    operator: &OperatorIncludes,
) {
    debug_assert!(
        repos.uploads().is_empty(),
        "the hold is decided before any upload is proved"
    );
    let mut upload_pending: HashSet<String> = HashSet::new();
    if let Some(rpm) = snap.rpm.as_ref()
        && rpm.packages_added.iter().any(|pkg| pkg.uploaded)
    {
        upload_pending.extend(
            rpm.packages_added
                .iter()
                .filter(|pkg| pkg.uploaded)
                .filter(|pkg| {
                    matches!(
                        route_for(rpm, repos, pkg),
                        PackageRoute::LostRepo(_) | PackageRoute::Repoless
                    )
                })
                .map(|pkg| format!("{}.{}", pkg.name, pkg.arch)),
        );
    }
    let held: HashSet<String> = unit_owner_holds_in(snap, repos)
        .into_iter()
        .filter(|(id, hold)| {
            *hold == Some(OwnerHold::RepoExcluded)
                && !operator.contains(id)
                && !upload_pending.contains(id)
        })
        .map(|(id, _)| id)
        .collect();
    let Some(rpm) = snap.rpm.as_mut() else {
        return;
    };
    for pkg in &mut rpm.packages_added {
        if let Disposition::Decided {
            include: true,
            edited,
            ..
        } = pkg.disposition
            && held.contains(&format!("{}.{}", pkg.name, pkg.arch))
        {
            pkg.disposition = Disposition::Decided {
                include: false,
                reason: Some(DefaultReason::UnitOwnerHeld {
                    hold: OwnerHold::RepoExcluded,
                }),
                edited,
            };
        }
    }
}

/// Which packages no fleet host added and the baseline does not name, by
/// name, and that nothing the fleet export installs may pull in.
///
/// The aggregate merge keeps a row for every package any host added, so
/// a package is absent when the base does not ship it, no host added it
/// (`packages_added`), by name, and nothing the fleet export installs may
/// pull it in, as the packages' closures and alternatives joined across
/// every host with leaf data say ([`possibly_pulled_in_by_included`]): a
/// provider dnf may pick among several is not called absent. With a
/// package the export installs that has no recorded closure what it
/// pulls in is unknown, so it proves nothing.
pub(crate) struct FleetDrops<'a> {
    kept: HashSet<&'a str>,
    pulled_in: HashSet<String>,
}

impl<'a> FleetDrops<'a> {
    /// `None` for a single host, and for an aggregate that cannot prove a
    /// package absent.
    ///
    /// `repos` is `snap`'s [`InstallRepos`], with the uploads this export
    /// proved: an aggregate opened in refine takes uploads as a single host
    /// does, and a proved one installs its package and so its recorded
    /// closure. The fleet merge itself stages none and passes an empty map.
    pub(crate) fn of(snap: &'a InspectionSnapshot, repos: &InstallRepos) -> Option<Self> {
        snap.aggregate_meta.as_ref()?;
        let rpm = snap.rpm.as_ref()?;
        if !every_installed_package_has_a_closure(rpm, repos) {
            return None;
        }
        let kept = snap
            .baseline
            .package_names()
            .into_iter()
            .chain(rpm.packages_added.iter().map(|pkg| pkg.name.as_str()))
            .collect();
        let pulled_in = possibly_pulled_in_by_included(snap, repos)
            .into_iter()
            .filter_map(|id| id.rsplit_once('.').map(|(name, _)| name.to_string()))
            .collect();
        Some(Self { kept, pulled_in })
    }

    /// Whether the package named `name` is absent from the fleet image.
    pub(crate) fn dropped(&self, name: &str) -> bool {
        !self.kept.contains(name) && !self.pulled_in.contains(name)
    }
}

/// Map each owning package name to the enabled units it owns, sorted.
///
/// A unit is enabled when the inventory says so, or, for an aggregate,
/// when any host had it enabled (`units.enabled_on_any_host`). A unit in
/// `INCOMPATIBLE_SERVICES` is never counted (spec § 6.5): the inventory
/// keeps their enabled entries so a host casts its preset vote in a fleet
/// (decision 57), and this filter is what keeps them from carrying their
/// owner.
///
/// An enabled unit is credited to:
/// - the `owning_package` of its `state_changes` row, when it has one;
/// - each package that owns a vendor unit file of its own name in
///   `rpm.file_ownership`;
/// - for a template instance (`worker@blue.service`) with neither, each
///   package that owns its template's vendor file (`worker@.service`),
///   which is the file systemd loads for it. The collector records no row
///   for an instance enabled as its preset says, so the inventory is all
///   there is. A recorded row decides on its own: its fragment names the
///   file that loads, which may be a local replacement no package owns.
fn enabled_units_by_owner(snap: &InspectionSnapshot) -> HashMap<&str, BTreeSet<&str>> {
    let mut owners: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let Some(units) = snap.units.as_ref() else {
        return owners;
    };
    let enabled: BTreeSet<&UnitName> = units
        .inventory
        .iter()
        .filter(|e| e.state == UnitState::Enabled)
        .map(|e| &e.unit)
        .chain(&units.enabled_on_any_host)
        .filter(|unit| {
            !INCOMPATIBLE_SERVICES
                .iter()
                .any(|s| s.unit == unit.as_str())
        })
        .collect();
    let recorded: HashMap<&str, &UnitStateChange> = units
        .state_changes
        .iter()
        .map(|change| (change.unit().name().as_str(), change))
        .collect();
    let mut vendor_owners: HashMap<&str, Vec<&str>> = HashMap::new();
    for entry in snap.rpm.iter().flat_map(|rpm| &rpm.file_ownership) {
        for path in &entry.paths {
            if let Some(file) = path
                .strip_prefix(VENDOR_UNIT_DIR)
                .and_then(|rest| rest.strip_prefix('/'))
            {
                vendor_owners
                    .entry(file)
                    .or_default()
                    .push(entry.package_name.as_str());
            }
        }
    }

    for unit in enabled {
        let name = unit.as_str();
        let row = recorded.get(name);
        let own_file = vendor_owners.get(name);
        let template = unit.instance().map(|parts| parts.template());
        let template_file = template
            .as_ref()
            .filter(|_| row.is_none() && own_file.is_none())
            .and_then(|template| vendor_owners.get(template.as_str()));
        let credited = row
            .and_then(|change| change.unit().owning_package())
            .into_iter()
            .chain(own_file.into_iter().flatten().copied())
            .chain(template_file.into_iter().flatten().copied());
        for owner in credited {
            owners.entry(owner).or_default().insert(name);
        }
    }
    owners
}

/// How many package names the not-carried notice spells out before it
/// counts the rest. Three keeps the notice to one line in the Export
/// dialog and names every unit owner measured on the RHEL 10.2
/// validation host (`cronie`, `firewalld`, `rsyslog`) and all but one of
/// the four on RHEL 9.8.
const NOT_CARRIED_NOTICE_NAMES: usize = 3;

/// The most bytes one name in the not-carried notice may take, after
/// sanitizing. The snapshot names these packages, so without a bound
/// their length is the snapshot's choice, and the notice travels in a
/// response header.
const NOT_CARRIED_NOTICE_NAME_MAX: usize = 64;

/// The not-carried notice for these unit owners, or `None` when there
/// are none: [`not_carried_notice`] with the owners already chosen.
///
/// `owners` are those packages' display names, each with its
/// [`OwnerHold`] if it has one, in the `# Not carried` block's order,
/// which puts unit owners first. The first [`NOT_CARRIED_NOTICE_NAMES`]
/// are named, a held one with its reason in parentheses, and the rest
/// counted. Each name is sanitized like a package id in any other export
/// warning, then bounded, so the whole entry is printable ASCII of
/// bounded size.
fn not_carried_notice_for_owners(owners: &[(String, Option<OwnerHold>)]) -> Option<ExportWarning> {
    if owners.is_empty() {
        return None;
    }
    let shown: Vec<String> = owners
        .iter()
        .take(NOT_CARRIED_NOTICE_NAMES)
        .map(|(name, hold)| {
            let name = sanitize_bounded(name, NOT_CARRIED_NOTICE_NAME_MAX);
            match hold {
                Some(hold) => format!("{name} ({})", hold_reason(*hold)),
                None => name,
            }
        })
        .collect();
    let rest = owners.len() - shown.len();
    let names = if rest > 0 {
        format!("{} and {rest} more", shown.join(", "))
    } else {
        shown.join(", ")
    };
    let lead = match owners.len() {
        1 => "1 package that owns a unit enabled on the source host is not carried".to_string(),
        n => format!("{n} packages that own a unit enabled on the source host are not carried"),
    };
    Some(ExportWarning::notice(format!(
        "{lead}: {names}. See the Not carried table in audit-report.md \
         and the # Not carried block in the Containerfile."
    )))
}

/// The one notice an export carries when it leaves out not-carried
/// packages that own a unit enabled on the source host, or `None` when
/// it leaves out none.
///
/// The owners are the [`not_carried_packages`] entries with enabled
/// units, so the notice names the same packages, in the same
/// order, as the `# Not carried` block and the audit table rendered from
/// `snap`, for a single host and a fleet alike.
pub fn not_carried_notice(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Option<ExportWarning> {
    not_carried_notice_for(&not_carried_packages(snap, uploads))
}

/// [`not_carried_notice`] for a list [`not_carried_packages`] already
/// built, so a caller that shows the list and the notice derives both
/// from one list and they cannot name different packages.
pub fn not_carried_notice_for(list: &[NotCarriedPackage]) -> Option<ExportWarning> {
    let owners: Vec<(String, Option<OwnerHold>)> = list
        .iter()
        .filter(|p| p.owns_enabled_unit())
        .map(|p| (p.display_name(), p.hold))
        .collect();
    not_carried_notice_for_owners(&owners)
}

/// For listing tests: the auto-class half of `decide_host`'s package
/// defaults, alone. A listing test's fixture has an empty base, so the
/// whole pass would put every package in the investigate bucket; this
/// excludes only what the class excludes, with the reasons `decide_host`
/// gives it.
#[cfg(test)]
pub(crate) fn exclude_the_auto_class(snap: &mut InspectionSnapshot) {
    use inspectah_core::defaults::reasons::DefaultReason;
    let Some(classes) = classify_auto_carriage(snap, &VerifiedUploads::new()) else {
        return;
    };
    let Some(rpm) = snap.rpm.as_mut() else {
        return;
    };
    for pkg in &mut rpm.packages_added {
        let reason = match classes.get(&format!("{}.{}", pkg.name, pkg.arch)) {
            Some(AutoCarriage::Unneeded) => DefaultReason::NotNeeded,
            Some(AutoCarriage::HeldOwner(hold)) => DefaultReason::UnitOwnerHeld { hold: *hold },
            _ => continue,
        };
        pkg.disposition = Disposition::decided(false, Some(reason));
    }
}

#[cfg(test)]
mod tests {
    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::rpm::{FileOwnershipEntry, PackageEntry, RpmSection};
    use inspectah_core::types::units::{
        PresetDefault, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
    };

    fn pkg(name: &str, arch: &str, include: bool) -> PackageEntry {
        PackageEntry {
            name: name.into(),
            arch: arch.into(),
            source_repo: "appstream".into(),
            disposition: if include {
                Disposition::included()
            } else {
                Disposition::excluded()
            },
            ..Default::default()
        }
    }

    /// A small classified host: two leaves (one excluded), auto packages
    /// in every relation to them, the exceptions, and one name at two
    /// arches.
    fn snapshot() -> InspectionSnapshot {
        let mut locked = pkg("rhc", "x86_64", true);
        locked.disposition = Disposition::Locked {
            reason: inspectah_core::defaults::reasons::LockReason::InstallerPlatform,
        };
        let mut anaconda = pkg("grubby", "x86_64", true);
        anaconda.source_repo = ANACONDA_SOURCE_REPO.into();
        let mut repoless = pkg("vendor-agent", "x86_64", true);
        repoless.repoless_annotation = "no enabled repo serves this package".into();
        let mut uploaded = pkg("vendor-tools", "x86_64", true);
        uploaded.uploaded = true;
        let packages = vec![
            pkg("httpd", "x86_64", true),
            pkg("cups", "x86_64", false),
            pkg("apr", "x86_64", true),
            pkg("cups-libs", "x86_64", true),
            pkg("firewalld", "noarch", true),
            pkg("python3-firewall", "noarch", true),
            pkg("glibc", "x86_64", true),
            pkg("glibc", "i686", true),
            locked,
            anaconda,
            pkg("bash", "x86_64", true),
            repoless,
            uploaded,
        ];
        let auto = [
            "httpd.x86_64",
            "apr.x86_64",
            "cups-libs.x86_64",
            "firewalld.noarch",
            "python3-firewall.noarch",
            "glibc.x86_64",
            "glibc.i686",
            "rhc.x86_64",
            "grubby.x86_64",
            "bash.x86_64",
            "vendor-agent.x86_64",
            "vendor-tools.x86_64",
        ];
        InspectionSnapshot {
            baseline: inspectah_core::baseline::BaselineData {
                packages: inspectah_core::test_support::base_packages(["bash"]),
                ..inspectah_core::test_support::test_base()
            },
            rpm: Some(RpmSection {
                packages_added: packages,
                leaf_packages: Some(vec!["httpd.x86_64".into(), "cups.x86_64".into()]),
                auto_packages: Some(auto.iter().map(|s| (*s).to_string()).collect()),
                leaf_dep_tree: serde_json::json!({
                    "httpd.x86_64": ["apr.x86_64", "glibc.x86_64"],
                    "cups.x86_64": ["cups-libs.x86_64"],
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn classifies_each_added_package_by_name_arch() {
        use AutoCarriage::*;
        let cases: &[(&str, AutoCarriage, &str)] = &[
            (
                "httpd.x86_64",
                NotAuto,
                "an included leaf, also listed as auto",
            ),
            ("cups.x86_64", NotAuto, "an excluded leaf"),
            ("apr.x86_64", PulledIn, "listed under an included leaf"),
            (
                "cups-libs.x86_64",
                Unneeded,
                "listed only under an excluded leaf",
            ),
            ("firewalld.noarch", Unneeded, "listed under no leaf"),
            (
                "python3-firewall.noarch",
                Unneeded,
                "needed only by another Unneeded package",
            ),
            (
                "glibc.x86_64",
                PulledIn,
                "this arch is under an included leaf",
            ),
            ("glibc.i686", Unneeded, "this arch is under no leaf"),
            ("rhc.x86_64", NotAuto, "locked"),
            ("grubby.x86_64", NotAuto, "anaconda-sourced"),
            ("bash.x86_64", NotAuto, "named in the baseline"),
            ("vendor-agent.x86_64", NotAuto, "routed Repoless"),
            (
                "vendor-tools.x86_64",
                Unneeded,
                "the uploaded flag alone, with no proved upload, is not an upload",
            ),
        ];
        let classes = classify_auto_carriage(&snapshot(), &Default::default())
            .expect("leaf data is available");
        assert_eq!(classes.len(), cases.len(), "one class per added package");
        for (id, expected, why) in cases {
            assert_eq!(classes.get(*id), Some(expected), "{id}: {why}");
        }
    }

    type Degrade = fn(&mut InspectionSnapshot);

    /// Each fallback condition from the module documentation, applied to
    /// the classified host.
    fn fallback_cases() -> Vec<(&'static str, Degrade)> {
        vec![
            ("the collector's unavailable state", |snap| {
                let rpm = snap.rpm.as_mut().expect("rpm section");
                rpm.leaf_packages = None;
                rpm.auto_packages = None;
                rpm.leaf_dep_tree = serde_json::json!({});
            }),
            ("leaf_dep_tree is null", |snap| {
                snap.rpm.as_mut().expect("rpm section").leaf_dep_tree = serde_json::Value::Null;
            }),
            ("leaf_dep_tree is empty with auto packages", |snap| {
                snap.rpm.as_mut().expect("rpm section").leaf_dep_tree = serde_json::json!({});
            }),
        ]
    }

    #[test]
    fn returns_none_when_the_snapshot_cannot_support_the_judgement() {
        for (why, degrade) in fallback_cases() {
            let mut snap = snapshot();
            degrade(&mut snap);
            assert_eq!(
                classify_auto_carriage(&snap, &Default::default()),
                None,
                "{why}"
            );
        }
    }

    /// The scan writes `repoless_annotation` late (the dnf-cache pass), and
    /// `decide_host` reads it through the install route, so the defaults
    /// must run after it. The same unneeded auto package is `not_needed`
    /// without the annotation and `unknown_provenance` with it.
    #[test]
    fn scan_defaults_read_the_repoless_annotation() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
        use inspectah_core::defaults::reasons::DefaultReason;
        const ID: &str = "firewalld.noarch";
        let disposition_after_defaults = |annotation: &str| {
            let mut snap = snapshot();
            // A baseline, so the classifier sorts the packages into its
            // Site bucket rather than investigate.
            snap.baseline = BaselineData {
                image_digest: "sha256:0".into(),
                packages: [(
                    "bash.x86_64".to_string(),
                    BaselinePackageEntry {
                        name: "bash".into(),
                        epoch: None,
                        version: "5".into(),
                        release: "1".into(),
                        arch: "x86_64".into(),
                    },
                )]
                .into_iter()
                .collect(),
                extracted_at: "2026-11-30T00:00:00Z".into(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            };
            let rpm = snap.rpm.as_mut().expect("rpm section");
            let pkg = rpm
                .packages_added
                .iter_mut()
                .find(|p| format!("{}.{}", p.name, p.arch) == ID)
                .expect("fixture lists the package");
            pkg.repoless_annotation = annotation.into();
            crate::defaults::decide_host(&mut snap);
            snap.rpm
                .expect("rpm section")
                .packages_added
                .into_iter()
                .find(|p| format!("{}.{}", p.name, p.arch) == ID)
                .expect("fixture lists the package")
                .disposition
        };
        assert_eq!(
            disposition_after_defaults(""),
            Disposition::decided(false, Some(DefaultReason::NotNeeded)),
            "{ID} with no annotation is Unneeded"
        );
        assert_eq!(
            disposition_after_defaults("No repo source: manual resolution needed"),
            Disposition::decided(false, Some(DefaultReason::UnknownProvenance)),
            "{ID} annotated repo-less is of unknown provenance"
        );
    }

    fn vendor_unit(unit: &str) -> String {
        format!("/usr/lib/systemd/system/{unit}")
    }

    fn enabled_change(unit: &str, owner: &str) -> UnitStateChange {
        UnitStateChange::new(
            test_carried_unit(unit.to_owned().try_into().unwrap(), Some(owner.into())),
            UnitState::Enabled,
            None,
        )
        .unwrap()
    }

    /// The classified host with its services: `firewalld.service` is
    /// preset-matched and found only through file ownership,
    /// `firewall-helper.service` through a state change, and every other
    /// unit is one the not-carried packages must not be credited with.
    fn host() -> InspectionSnapshot {
        let mut snap = snapshot();
        snap.units = Some(UnitSection {
            state_changes: vec![
                enabled_change("firewall-helper.service", "python3-firewall"),
                enabled_change("httpd.service", "httpd"),
            ],
            inventory: vec![
                UnitInventoryEntry {
                    unit: "cups.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "firewall-helper.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "firewalld.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: Some(PresetDefault::Enable),
                },
                UnitInventoryEntry {
                    unit: "httpd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "libs-local.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
            ],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        let rpm = snap.rpm.as_mut().expect("rpm section");
        rpm.file_ownership = vec![
            FileOwnershipEntry {
                package_name: "firewalld".into(),
                paths: vec![
                    vendor_unit("firewalld.service"),
                    "/usr/sbin/firewalld".into(),
                ],
            },
            FileOwnershipEntry {
                package_name: "cups".into(),
                paths: vec![vendor_unit("cups.service")],
            },
            FileOwnershipEntry {
                package_name: "cups-libs".into(),
                // Not enabled, and enabled but not a vendor unit file.
                paths: vec![
                    vendor_unit("cups-lpd.socket"),
                    "/etc/systemd/system/libs-local.service".into(),
                ],
            },
        ];
        snap
    }

    /// The host as the scan writes it. `firewalld` and `python3-firewall`
    /// own an enabled unit, so the scan keeps both.
    fn scanned_host() -> InspectionSnapshot {
        let mut snap = host();
        exclude_the_auto_class(&mut snap);
        snap
    }

    /// The unit owners of [`host`], which the scan carries by default.
    const HOST_UNIT_OWNERS: [&str; 2] = ["firewalld.noarch", "python3-firewall.noarch"];

    /// The scanned host after an operator excluded both unit owners, so
    /// every not-carried kind is listed.
    fn owners_excluded() -> InspectionSnapshot {
        let mut snap = scanned_host();
        for id in HOST_UNIT_OWNERS {
            set_disposition(&mut snap, id, Disposition::excluded());
        }
        snap
    }

    fn ids(list: &[NotCarriedPackage]) -> Vec<String> {
        list.iter()
            .map(|p| format!("{}.{}", p.name, p.arch))
            .collect()
    }

    fn set_disposition(snap: &mut InspectionSnapshot, id: &str, disposition: Disposition) {
        snap.rpm
            .as_mut()
            .expect("rpm section")
            .packages_added
            .iter_mut()
            .find(|p| format!("{}.{}", p.name, p.arch) == id)
            .expect("fixture lists the package")
            .disposition = disposition;
    }

    /// Owners of an enabled unit are `UnitOwner`, found through either
    /// owner record, and the scan keeps them; an operator's exclusion
    /// lists them again and the notice names them.
    #[test]
    fn unit_owners_are_carried_by_default_and_listed_once_excluded() {
        let classes =
            classify_auto_carriage(&host(), &Default::default()).expect("leaf data is available");
        for id in HOST_UNIT_OWNERS {
            assert_eq!(classes[id], AutoCarriage::UnitOwner, "{id}");
        }
        let mut owners: Vec<String> = default_carried_unit_owners(&host(), &VerifiedUploads::new())
            .into_iter()
            .collect();
        owners.sort();
        assert_eq!(owners, HOST_UNIT_OWNERS);

        let scanned = scanned_host();
        for pkg in &scanned.rpm.as_ref().expect("rpm section").packages_added {
            let id = format!("{}.{}", pkg.name, pkg.arch);
            if HOST_UNIT_OWNERS.contains(&id.as_str()) {
                assert!(pkg.disposition.is_included(), "{id} is carried");
            }
        }
        assert_eq!(
            not_carried_notice(&scanned, &Default::default()),
            None,
            "every unit owner is carried, so there is no notice"
        );

        let excluded = owners_excluded();
        let listed = ids(&not_carried_packages(&excluded, &Default::default()));
        for id in HOST_UNIT_OWNERS {
            assert!(listed.contains(&id.to_string()), "{id} excluded is listed");
        }
        let notice = not_carried_notice(&excluded, &Default::default())
            .expect("an excluded owner gives a notice");
        assert!(
            notice.text().expect("a text entry").starts_with(
                "2 packages that own a unit enabled on the source host are not carried: \
                 firewalld, python3-firewall."
            ),
            "{}",
            notice
        );
    }

    /// Refine drops the incompatible services from the inventory when it
    /// loads a snapshot, so an enabled one makes no package a unit owner
    /// on the scan path either, and the two paths keep the same default.
    #[test]
    fn an_incompatible_service_makes_no_unit_owner() {
        let mut snap = host();
        let units = snap.units.as_mut().expect("units section");
        units.inventory.push(UnitInventoryEntry {
            unit: "packagekit.service"
                .to_owned()
                .try_into()
                .expect("valid unit name"),
            state: UnitState::Enabled,
            preset: None,
        });
        snap.rpm
            .as_mut()
            .expect("rpm section")
            .file_ownership
            .push(FileOwnershipEntry {
                package_name: "glibc".into(),
                paths: vec![vendor_unit("packagekit.service")],
            });
        let classes =
            classify_auto_carriage(&snap, &Default::default()).expect("leaf data is available");
        assert_eq!(classes["glibc.i686"], AutoCarriage::Unneeded);
    }

    #[test]
    fn lists_exactly_the_excluded_unneeded_packages() {
        let classes =
            classify_auto_carriage(&host(), &Default::default()).expect("leaf data is available");
        let mut unneeded: Vec<String> = classes
            .iter()
            .filter(|(_, class)| **class == AutoCarriage::Unneeded)
            .map(|(id, _)| id.clone())
            .collect();
        unneeded.sort();

        let mut listed = ids(&not_carried_packages(&scanned_host(), &Default::default()));
        listed.sort();
        assert_eq!(listed, unneeded, "the scan excludes every Unneeded package");

        assert!(
            not_carried_packages(&host(), &Default::default()).is_empty(),
            "an Unneeded package that is still included is not listed"
        );

        let mut reincluded = scanned_host();
        set_disposition(&mut reincluded, "glibc.i686", Disposition::included());
        assert!(
            !ids(&not_carried_packages(&reincluded, &Default::default()))
                .contains(&"glibc.i686".to_string()),
            "an operator's include takes a package off the list"
        );

        assert!(
            !listed.contains(&"cups.x86_64".to_string()),
            "an excluded package that is not Unneeded is not listed"
        );
    }

    #[test]
    fn lists_nothing_under_each_fallback() {
        for (why, degrade) in fallback_cases() {
            let mut snap = scanned_host();
            degrade(&mut snap);
            assert!(
                not_carried_packages(&snap, &Default::default()).is_empty(),
                "{why}"
            );
        }
    }

    #[test]
    fn orders_unit_owners_first_then_by_name_and_arch() {
        let list = not_carried_packages(&owners_excluded(), &Default::default());
        assert_eq!(
            ids(&list),
            [
                "firewalld.noarch",
                "python3-firewall.noarch",
                "cups-libs.x86_64",
                "glibc.i686",
                "vendor-tools.x86_64",
            ],
        );
    }

    #[test]
    fn attributes_only_the_enabled_units_a_package_owns() {
        let list = not_carried_packages(&owners_excluded(), &Default::default());
        let units = |name: &str| {
            list.iter()
                .find(|p| p.name == name)
                .unwrap_or_else(|| panic!("{name} is listed"))
                .enabled_units
                .clone()
        };
        assert_eq!(
            units("firewalld"),
            ["firewalld.service"],
            "a preset-matched unit is found through the vendor unit file"
        );
        assert_eq!(
            units("python3-firewall"),
            ["firewall-helper.service"],
            "a state change's owning_package"
        );
        assert!(
            units("cups-libs").is_empty(),
            "a unit it owns that is not enabled, or outside the vendor directory, is not attributed"
        );
        let attributed: Vec<String> = list.iter().flat_map(|p| p.enabled_units.clone()).collect();
        for other in ["cups.service", "httpd.service"] {
            assert!(
                !attributed.contains(&other.to_string()),
                "{other} is owned by a package not on the list"
            );
        }
    }

    /// The inventory holds every unit kind, so an enabled vendor socket
    /// makes its owner a unit owner like a service does, carried by the
    /// scan and credited once excluded; the same socket disabled credits
    /// nothing and the scan excludes the package.
    #[test]
    fn an_enabled_socket_names_its_not_carried_owner() {
        for (state, named) in [(UnitState::Enabled, true), (UnitState::Disabled, false)] {
            let mut snap = host();
            snap.units
                .as_mut()
                .expect("units section")
                .inventory
                .push(UnitInventoryEntry {
                    unit: "cups-lpd.socket"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state,
                    preset: Some(PresetDefault::Disable),
                });
            exclude_the_auto_class(&mut snap);
            let carried = snap
                .rpm
                .as_ref()
                .expect("rpm section")
                .packages_added
                .iter()
                .find(|p| p.name == "cups-libs")
                .expect("fixture lists cups-libs")
                .disposition
                .is_included();
            assert_eq!(carried, named, "{state:?}: an owner is carried");
            for id in HOST_UNIT_OWNERS.iter().chain(&["cups-libs.x86_64"]) {
                set_disposition(&mut snap, id, Disposition::excluded());
            }
            let list = not_carried_packages(&snap, &Default::default());
            let cups_libs = list
                .iter()
                .find(|p| p.name == "cups-libs")
                .expect("cups-libs is not carried");
            let notice =
                not_carried_notice(&snap, &Default::default()).expect("other owners give a notice");
            if named {
                assert_eq!(cups_libs.enabled_units, ["cups-lpd.socket"], "{state:?}");
                assert!(
                    notice.text().expect("a text entry").contains("cups-libs"),
                    "{}",
                    notice.text().expect("a text entry")
                );
            } else {
                assert!(cups_libs.enabled_units.is_empty(), "{state:?}");
                assert!(
                    !notice.text().expect("a text entry").contains("cups-libs"),
                    "{}",
                    notice.text().expect("a text entry")
                );
            }
        }
    }

    #[test]
    fn display_name_adds_the_arch_only_when_the_name_is_listed_twice() {
        let single = not_carried_packages(&owners_excluded(), &Default::default());
        let names: Vec<String> = single.iter().map(NotCarriedPackage::display_name).collect();
        assert_eq!(
            names,
            [
                "firewalld",
                "python3-firewall",
                "cups-libs",
                "glibc",
                "vendor-tools"
            ],
            "one arch of each name"
        );

        // With httpd no longer pulling glibc.x86_64 in, both arches are listed.
        let mut both = host();
        both.rpm.as_mut().expect("rpm section").leaf_dep_tree = serde_json::json!({
            "httpd.x86_64": ["apr.x86_64"],
            "cups.x86_64": ["cups-libs.x86_64"],
        });
        exclude_the_auto_class(&mut both);
        for id in HOST_UNIT_OWNERS {
            set_disposition(&mut both, id, Disposition::excluded());
        }
        let names: Vec<String> = not_carried_packages(&both, &Default::default())
            .iter()
            .map(NotCarriedPackage::display_name)
            .collect();
        assert_eq!(
            names,
            [
                "firewalld",
                "python3-firewall",
                "cups-libs",
                "glibc.i686",
                "glibc.x86_64",
                "vendor-tools"
            ],
        );
    }

    /// The pipeline-side half of the parity check: dispositions as refine's
    /// leaf default sets them for the same host (leaves kept as decided,
    /// every auto package excluded but the unit owners) give the scan
    /// path's list. The cross-crate test against refine itself lives in
    /// the CLI crate.
    #[test]
    fn leaf_default_dispositions_give_the_scan_list() {
        let mut leaf_default = host();
        let owners = default_carried_unit_owners(&leaf_default, &VerifiedUploads::new());
        let rpm = leaf_default.rpm.as_mut().expect("rpm section");
        let leaves: HashSet<String> = rpm
            .leaf_packages
            .clone()
            .expect("leaf data is available")
            .into_iter()
            .collect();
        for pkg in &mut rpm.packages_added {
            let id = format!("{}.{}", pkg.name, pkg.arch);
            // A lock is final: refine's leaf default never changes one.
            if !leaves.contains(&id) && !owners.contains(&id) && !pkg.disposition.is_locked() {
                pkg.disposition = Disposition::excluded();
            }
        }
        let scan = not_carried_packages(&scanned_host(), &Default::default());
        assert!(
            !scan.is_empty(),
            "the comparison is not between two empty lists"
        );
        assert_eq!(
            not_carried_packages(&leaf_default, &Default::default()),
            scan
        );
    }

    /// A merged fleet: every package any host added keeps its row. `httpd`
    /// is a leaf on every host and pulls in `apr`; `app`, a leaf on the
    /// hosts that have it, needs `firewalld` and is excluded as not on
    /// every host. `apr`, `firewalld` and `cronie` are auto packages the
    /// fleet excludes. Enabled units are owned by a base-image package
    /// (`openssh-server`), the leaf `httpd`, the pulled-in `apr`, and the
    /// two excluded owners (`firewalld`, `cronie`).
    fn fleet() -> InspectionSnapshot {
        let enabled = |unit: &str| UnitInventoryEntry {
            unit: unit.to_owned().try_into().expect("valid unit name"),
            state: UnitState::Enabled,
            preset: None,
        };
        let owns = |package: &str, unit: &str| FileOwnershipEntry {
            package_name: package.into(),
            paths: vec![vendor_unit(unit)],
        };
        let ids = |names: &[&str]| names.iter().map(|n| format!("{n}.x86_64")).collect();
        InspectionSnapshot {
            aggregate_meta: Some(AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: "2026-11-21T00:00:00Z".into(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            }),
            baseline: inspectah_core::baseline::BaselineData {
                packages: inspectah_core::test_support::base_packages(["openssh-server"]),
                ..inspectah_core::test_support::test_base()
            },
            rpm: Some(RpmSection {
                packages_added: vec![
                    pkg("httpd", "x86_64", true),
                    pkg("app", "x86_64", false),
                    pkg("apr", "x86_64", false),
                    pkg("firewalld", "x86_64", false),
                    pkg("cronie", "x86_64", false),
                ],
                leaf_packages: Some(ids(&["app", "httpd"])),
                auto_packages: Some(ids(&["apr", "cronie", "firewalld"])),
                leaf_dep_tree: serde_json::json!({
                    "httpd.x86_64": ["apr.x86_64"],
                    "app.x86_64": ["firewalld.x86_64"],
                }),
                dep_closures: Some(
                    [
                        ("httpd.x86_64", vec!["apr.x86_64".to_string()]),
                        ("app.x86_64", vec!["firewalld.x86_64".to_string()]),
                        ("apr.x86_64", vec![]),
                        ("firewalld.x86_64", vec![]),
                        ("cronie.x86_64", vec![]),
                    ]
                    .into_iter()
                    .map(|(id, deps)| (id.to_string(), deps))
                    .collect(),
                ),
                leaf_authority_hosts: Some(2),
                leaf_total_hosts: Some(2),
                file_ownership: vec![
                    owns("openssh-server", "sshd.service"),
                    owns("httpd", "httpd.service"),
                    owns("apr", "apr-cache.service"),
                    owns("firewalld", "firewalld.service"),
                    owns("cronie", "crond.service"),
                ],
                ..Default::default()
            }),
            units: Some(UnitSection {
                state_changes: vec![],
                inventory: [
                    "sshd.service",
                    "httpd.service",
                    "apr-cache.service",
                    "firewalld.service",
                    "crond.service",
                ]
                .into_iter()
                .map(enabled)
                .collect(),
                drop_ins: vec![],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        }
    }

    /// A fleet lists the excluded unit owners nothing it installs may pull
    /// in, as a single host does, in the list and in the notice. `apr` is
    /// excluded too, but the included `httpd` installs it.
    #[test]
    fn a_fleet_lists_its_excluded_unit_owners() {
        let names = |snap: &InspectionSnapshot| -> Vec<String> {
            not_carried_packages(snap, &Default::default())
                .iter()
                .map(NotCarriedPackage::display_name)
                .collect()
        };
        let snap = fleet();
        assert_eq!(names(&snap), ["cronie", "firewalld"]);
        assert_eq!(
            not_carried_notice(&snap, &Default::default())
                .expect("a fleet notice")
                .text()
                .expect("a text entry"),
            "2 packages that own a unit enabled on the source host are not carried: \
             cronie, firewalld. See the Not carried table in audit-report.md \
             and the # Not carried block in the Containerfile."
        );

        let mut single = fleet();
        single.aggregate_meta = None;
        single.rpm.as_mut().expect("rpm section").leaf_packages = None;
        assert!(
            names(&single).is_empty(),
            "a single host with no leaf list cannot be classed"
        );
    }

    /// `app`, a package only some hosts have, is excluded, so what it needs
    /// is not installed. Included, it installs `firewalld`, which then is
    /// not listed, nor when it is only one provider `app` may install.
    #[test]
    fn a_fleet_counts_every_package_its_export_installs() {
        let names = |snap: &InspectionSnapshot| -> Vec<String> {
            not_carried_packages(snap, &Default::default())
                .iter()
                .map(NotCarriedPackage::display_name)
                .collect()
        };
        let include_app = |snap: &mut InspectionSnapshot| {
            let rpm = snap.rpm.as_mut().expect("rpm section");
            let app = rpm
                .packages_added
                .iter_mut()
                .find(|p| p.name == "app")
                .expect("app has a row");
            app.disposition = Disposition::included();
        };

        let mut included = fleet();
        include_app(&mut included);
        assert_eq!(names(&included), ["cronie"]);

        // `firewalld` as one of several providers `app` may install: dnf
        // may pick it, so it is not listed either.
        let mut alternative = fleet();
        include_app(&mut alternative);
        let rpm = alternative.rpm.as_mut().expect("rpm section");
        let firewalld = rpm
            .dep_closures
            .as_mut()
            .and_then(|closures| closures.get_mut("app.x86_64"))
            .map(std::mem::take)
            .expect("app's closure");
        rpm.dep_alternatives = Some([("app.x86_64".to_string(), firewalld)].into());
        assert_eq!(names(&alternative), ["cronie"]);
    }

    /// `rpm -Va` flags with the size and digest changed.
    const CONTENT_CHANGED: &str = "S.5....T.";

    /// `name` with `notable` and `changed_files` as listed, for each entry
    /// of `list`.
    fn notability(list: &[NotCarriedPackage]) -> Vec<(String, bool, bool)> {
        list.iter()
            .map(|p| (p.display_name(), p.notable(), p.changed_files))
            .collect()
    }

    /// A package is notable when it owns an enabled unit or the scan
    /// recorded a changed file for it, through either record; a plain
    /// dependency, and a file with only metadata changes, are not.
    #[test]
    fn marks_unit_owners_and_packages_with_changed_files_notable() {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::rpm::RpmVaEntry;
        type Change = fn(&mut InspectionSnapshot);
        let cases: Vec<(&str, Change, &str, bool, bool)> = vec![
            ("a unit owner", |_| {}, "firewalld", true, false),
            ("a plain dependency", |_| {}, "vendor-tools", false, false),
            (
                "a changed package config file",
                |snap| {
                    snap.config = Some(ConfigSection {
                        files: vec![ConfigFileEntry {
                            path: "/etc/cups/client.conf".into(),
                            kind: ConfigFileKind::RpmOwnedModified,
                            package: Some("cups-libs".into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                },
                "cups-libs",
                true,
                true,
            ),
            (
                "a changed config file whose row names its carried co-owner",
                |snap| {
                    const SHARED: &str = "/etc/shared/client.conf";
                    snap.config = Some(ConfigSection {
                        files: vec![ConfigFileEntry {
                            path: SHARED.into(),
                            kind: ConfigFileKind::RpmOwnedModified,
                            package: Some("httpd".into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                    let rpm = snap.rpm.as_mut().expect("rpm section");
                    for owner in ["httpd", "cups-libs"] {
                        rpm.file_ownership.push(FileOwnershipEntry {
                            package_name: owner.into(),
                            paths: vec![SHARED.into()],
                        });
                    }
                },
                "cups-libs",
                true,
                true,
            ),
            (
                "an unowned config file names no package",
                |snap| {
                    snap.config = Some(ConfigSection {
                        files: vec![ConfigFileEntry {
                            path: "/etc/cups/client.conf".into(),
                            kind: ConfigFileKind::Orphaned,
                            package: Some("cups-libs".into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                },
                "cups-libs",
                false,
                false,
            ),
            (
                "an owned, unchanged file a modernization advisory names",
                |snap| {
                    use inspectah_core::types::{AdvisoryType, ReportAdvisory};
                    const XINETD: &str = "/etc/xinetd.d/vendor";
                    // The row the config collector adds for a path its
                    // walk skipped as owned and unmodified.
                    snap.config = Some(ConfigSection {
                        files: vec![ConfigFileEntry {
                            path: XINETD.into(),
                            kind: ConfigFileKind::Unowned,
                            disposition: Disposition::Informational {
                                advisory: Some(ReportAdvisory::new(
                                    AdvisoryType::Modernization,
                                    "xinetd is deprecated",
                                )),
                            },
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                    snap.rpm.as_mut().expect("rpm section").file_ownership.push(
                        FileOwnershipEntry {
                            package_name: "vendor-tools".into(),
                            paths: vec![XINETD.into()],
                        },
                    );
                },
                "vendor-tools",
                false,
                false,
            ),
            (
                "an empty captured %ghost config a modernization advisory names",
                |snap| {
                    use inspectah_core::types::{AdvisoryType, ReportAdvisory};
                    snap.config = Some(ConfigSection {
                        files: vec![ConfigFileEntry {
                            path: "/etc/xinetd.d/vendor".into(),
                            kind: ConfigFileKind::RpmOwnedModified,
                            package: Some("vendor-tools".into()),
                            disposition: Disposition::Informational {
                                advisory: Some(ReportAdvisory::new(
                                    AdvisoryType::Modernization,
                                    "xinetd is deprecated",
                                )),
                            },
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                },
                "vendor-tools",
                true,
                true,
            ),
            (
                "a changed file, found through file ownership",
                |snap| {
                    snap.rpm.as_mut().expect("rpm section").file_ownership.push(
                        FileOwnershipEntry {
                            package_name: "glibc".into(),
                            paths: vec!["/usr/lib/libc-extra.so".into()],
                        },
                    );
                    snap.rpm
                        .as_mut()
                        .expect("rpm section")
                        .rpm_va
                        .push(RpmVaEntry {
                            path: "/usr/lib/libc-extra.so".into(),
                            flags: CONTENT_CHANGED.into(),
                            package: None,
                        });
                },
                "glibc",
                true,
                true,
            ),
            (
                "a changed file whose row names its package",
                |snap| {
                    snap.rpm
                        .as_mut()
                        .expect("rpm section")
                        .rpm_va
                        .push(RpmVaEntry {
                            path: "/opt/vendor/tools.conf".into(),
                            flags: CONTENT_CHANGED.into(),
                            package: Some("vendor-tools".into()),
                        });
                },
                "vendor-tools",
                true,
                true,
            ),
            (
                "a file with only its mtime changed",
                |snap| {
                    snap.rpm.as_mut().expect("rpm section").file_ownership.push(
                        FileOwnershipEntry {
                            package_name: "vendor-tools".into(),
                            paths: vec!["/opt/vendor/tools.conf".into()],
                        },
                    );
                    snap.rpm
                        .as_mut()
                        .expect("rpm section")
                        .rpm_va
                        .push(RpmVaEntry {
                            path: "/opt/vendor/tools.conf".into(),
                            flags: ".......T.".into(),
                            package: None,
                        });
                },
                "vendor-tools",
                false,
                false,
            ),
        ];
        for (why, change, name, notable, changed) in cases {
            let mut snap = owners_excluded();
            change(&mut snap);
            let list = notability(&not_carried_packages(&snap, &Default::default()));
            let row = list
                .iter()
                .find(|(n, _, _)| n == name)
                .unwrap_or_else(|| panic!("{why}: {name} is listed in {list:?}"));
            assert_eq!(
                (row.1, row.2),
                (notable, changed),
                "{why}: {name} notable, changed files"
            );
        }
    }

    /// Notable packages come right after the unit owners, so a surface
    /// that names only notable ones names a prefix of the list.
    #[test]
    fn orders_notable_packages_before_the_rest() {
        let mut snap = owners_excluded();
        snap.rpm.as_mut().expect("rpm section").rpm_va.push(
            inspectah_core::types::rpm::RpmVaEntry {
                path: "/opt/vendor/tools.conf".into(),
                flags: CONTENT_CHANGED.into(),
                package: Some("vendor-tools".into()),
            },
        );
        let list = not_carried_packages(&snap, &Default::default());
        assert_eq!(
            ids(&list),
            [
                "firewalld.noarch",
                "python3-firewall.noarch",
                "vendor-tools.x86_64",
                "cups-libs.x86_64",
                "glibc.i686",
            ],
        );
    }

    /// A fleet's merge keeps every host's `rpm -Va` rows, so a package
    /// changed on one host only is notable for the fleet; with no changed
    /// files and no enabled unit it is counted.
    #[test]
    fn a_fleet_package_changed_on_one_host_is_notable() {
        let mut snap = fleet();
        let rpm = snap.rpm.as_mut().expect("rpm section");
        rpm.packages_added.push(pkg("libfoo", "x86_64", false));
        rpm.auto_packages
            .as_mut()
            .expect("auto packages")
            .push("libfoo.x86_64".into());
        rpm.dep_closures
            .as_mut()
            .expect("closures")
            .insert("libfoo.x86_64".into(), vec![]);
        let listed = |snap: &InspectionSnapshot| {
            notability(&not_carried_packages(snap, &Default::default()))
        };
        assert_eq!(
            listed(&snap),
            [
                ("cronie".to_string(), true, false),
                ("firewalld".to_string(), true, false),
                ("libfoo".to_string(), false, false),
            ]
        );

        // One host of the two recorded the change; the merge keeps its row.
        let rpm = snap.rpm.as_mut().expect("rpm section");
        rpm.file_ownership.push(FileOwnershipEntry {
            package_name: "libfoo".into(),
            paths: vec!["/etc/libfoo.conf".into()],
        });
        rpm.rpm_va.push(inspectah_core::types::rpm::RpmVaEntry {
            path: "/etc/libfoo.conf".into(),
            flags: CONTENT_CHANGED.into(),
            package: None,
        });
        assert_eq!(
            listed(&snap),
            [
                ("cronie".to_string(), true, false),
                ("firewalld".to_string(), true, false),
                ("libfoo".to_string(), true, true),
            ]
        );
    }

    /// The not-carried notice: absent with no unit owners, singular for
    /// one, three names and a count past three, and a hostile name
    /// sanitized and bounded so the entry stays a valid header value.
    #[test]
    fn not_carried_notice_names_owners_and_bounds_its_text() {
        use crate::export_warning::ExportWarningKind;
        const TAIL: &str = ". See the Not carried table in audit-report.md \
                            and the # Not carried block in the Containerfile.";
        let names = |v: &[&str]| v.iter().map(|s| (s.to_string(), None)).collect::<Vec<_>>();

        assert_eq!(not_carried_notice_for_owners(&[]), None);

        let cases: &[(&[&str], &str)] = &[
            (
                &["firewalld"],
                "1 package that owns a unit enabled on the source host is not carried: firewalld",
            ),
            (
                &["cronie", "firewalld", "rsyslog"],
                "3 packages that own a unit enabled on the source host are not carried: \
                 cronie, firewalld, rsyslog",
            ),
            (
                &["cronie", "firewalld", "insights-client", "rsyslog", "rhc"],
                "5 packages that own a unit enabled on the source host are not carried: \
                 cronie, firewalld, insights-client and 2 more",
            ),
        ];
        for (owners, lead) in cases {
            let notice =
                not_carried_notice_for_owners(&names(owners)).expect("owners give a notice");
            assert_eq!(notice.kind(), ExportWarningKind::Notice);
            assert_eq!(
                notice.text().expect("a text entry"),
                format!("{lead}{TAIL}"),
                "{owners:?}"
            );
        }

        // A held owner carries its reason after its name.
        let notice = not_carried_notice_for_owners(&[
            ("agent".to_string(), Some(OwnerHold::DisabledRepo)),
            ("cronie".to_string(), None),
            ("tool".to_string(), Some(OwnerHold::NoRepo)),
        ])
        .expect("owners give a notice");
        assert_eq!(
            notice.text().expect("a text entry"),
            format!(
                "3 packages that own a unit enabled on the source host are not carried: \
                 agent (needs a repo disabled on the host), cronie, \
                 tool (needs a package no enabled repo serves){TAIL}"
            )
        );

        let hostile = format!("evil\r\nX-Evil: 1\u{7f}\u{20ac}{}", "a".repeat(10_000));
        let held = |name: String| (name, Some(OwnerHold::DisabledRepo));
        let notice = not_carried_notice_for_owners(&[
            held(hostile.clone()),
            held(hostile.clone()),
            held(hostile),
        ])
        .unwrap();
        let text = notice.text().expect("a text entry");
        assert!(text.contains("evil__X-Evil__1__aaa"), "{text}");
        assert!(text.len() < 512, "{} bytes", text.len());
        assert!(text.is_ascii() && !text.chars().any(|c| c.is_ascii_control()));
    }
}
