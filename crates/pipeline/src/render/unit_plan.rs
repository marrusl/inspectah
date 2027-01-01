//! The unit plan (§ 10.1 and § 10.2 of the units spec): which unit-state
//! `systemctl` commands the export carries, checked against the files the
//! stager writes, and the lines that write them. The package presence tiers
//! it uses, and the package installability helpers the package sections
//! share, live here too.

use inspectah_core::baseline::{TARGET_NEEDS_UNIT, TMP_MOUNT, target_needs_unit};
use inspectah_core::catalog;
use inspectah_core::defaults::tables::is_runtime_updater;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::redaction::{RedactionKind, RedactionState};
use inspectah_core::types::repo::{LookupFailure, RepoAttribution, RepoParses};
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_core::types::scheduled::TimerTrigger;
use inspectah_core::types::unit_finding::FindingReason;
use inspectah_core::types::units::{
    AlsoMember, CarriedUnit, InstallUnknown, InstanceNeedsUnknown, LinkRelation, ManualLink,
    ManualLinkCause, MemberLinks, MountUnitFinding, OrdinaryKind, StorageKind, SystemdDropIn,
    TargetUnitName, UndeterminedInstall, UnitAction, UnitFragment, UnitKind, UnitName, UnitState,
    UnitStateChange, holds_install_section, install_also_names, systemd_reads_drop_in,
};

use inspectah_core::types::verified_upload::VerifiedUploads;
use std::collections::{BTreeMap, BTreeSet};

use super::comment::escape_comment_text;
pub use super::configtree::Reservation;
use super::configtree::{
    Destination, ETC_UNIT_DIR, FLATPAK_SERVICE, PathError, StagedWrites, WithheldWhy, is_staged,
};
use super::mount_rename::{KeptWhy, MountDecision, MountRename};
use super::not_carried::{
    FleetDrops, NOT_CARRIED_REASON, default_carried_unit_owners_in,
    not_carried_packages_with_parses,
};
use super::repo_enabling::{RepoEnablingExport, repo_enabling_export};
use super::repoless::{InstallRepos, PackageRoute, route_for};
use super::safety::shell_word;
use super::selinux::{
    BASE_IMAGE_DIRECTORIES, BASE_VAR_SYMLINKS, BOOTC_OWNED_MOUNT_POINTS, IMAGE_USR,
};
use super::unit_finding::{mount_note, unit_file_left_out};

// ---------------------------------------------------------------------------
// Package installability helpers (unchanged from prior tasks)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManualFollowUpReason {
    LocalInstall,
    NoRepo,
    MissingSourceRepo,
    /// The scan's source-repo lookup failed: not repo-less, unknown.
    SourceRepoUnknown(LookupFailure),
}

fn package_display_name(pkg: &PackageEntry) -> String {
    if pkg.arch.is_empty() {
        pkg.name.clone()
    } else {
        format!("{}.{}", pkg.name, pkg.arch)
    }
}

fn package_state_label(pkg: &PackageEntry) -> String {
    serde_json::to_string(&pkg.state)
        .unwrap_or_default()
        .trim_matches('"')
        .to_string()
}

/// The recorded source repo of a package installed by local RPM path.
const COMMANDLINE_REPO: &str = "@commandline";

fn manual_follow_up_reason(pkg: &PackageEntry) -> Option<ManualFollowUpReason> {
    match pkg.state {
        PackageState::LocalInstall => Some(ManualFollowUpReason::LocalInstall),
        PackageState::NoRepo => Some(ManualFollowUpReason::NoRepo),
        _ if let RepoAttribution::LookupFailed { cause } = pkg.repo_attribution => {
            Some(ManualFollowUpReason::SourceRepoUnknown(cause))
        }
        _ if pkg.source_repo.is_empty() => Some(ManualFollowUpReason::MissingSourceRepo),
        // `@commandline` is not a repo: the package arrived by local RPM
        // path, so `dnf install <name>` has nothing to resolve against.
        // Carrying a non-empty `source_repo` used to be enough on its own,
        // which rendered a `*-release` package as an active install *and*
        // as a repo-less MANUAL block for the same package. The one thing
        // that lifts the refusal is proof that a repo serves it by name,
        // and `repo_enabling_from` is that proof.
        _ if pkg.source_repo.eq_ignore_ascii_case(COMMANDLINE_REPO)
            && pkg.repo_enabling_from.is_empty() =>
        {
            Some(ManualFollowUpReason::NoRepo)
        }
        _ => None,
    }
}

/// Generate the TODO comment line for a package that cannot be installed via
/// `dnf install`. Returns `None` for packages that are directly installable.
///
/// Output matches the original containerfile renderer exactly: changing
/// wording here changes the Containerfile output.
pub(crate) fn manual_follow_up_line(pkg: &PackageEntry) -> Option<String> {
    match manual_follow_up_reason(pkg) {
        Some(ManualFollowUpReason::LocalInstall) => Some(format!(
            "# TODO: '{}' was installed locally (state: {}). Provide a .rpm or custom repo.",
            package_display_name(pkg),
            package_state_label(pkg)
        )),
        Some(ManualFollowUpReason::NoRepo) => Some(format!(
            "# TODO: '{}' has no repository source (state: {}). Provide a .rpm or custom repo.",
            package_display_name(pkg),
            package_state_label(pkg)
        )),
        Some(ManualFollowUpReason::MissingSourceRepo) => Some(format!(
            "# TODO: '{}' has no recorded repository source. Verify how to reinstall it in the image.",
            package_display_name(pkg)
        )),
        Some(ManualFollowUpReason::SourceRepoUnknown(LookupFailure::QueryFailed)) => Some(format!(
            "# TODO: '{}': source repo unknown, the scan could not look up its repository. \
             Re-scan with repository access.",
            package_display_name(pkg)
        )),
        Some(ManualFollowUpReason::SourceRepoUnknown(LookupFailure::DnfUnavailable)) => {
            Some(format!(
                "# TODO: '{}': source repo unknown, dnf could not be run on the host. \
                 Make the dnf command usable on the host, then re-scan.",
                package_display_name(pkg)
            ))
        }
        None => None,
    }
}

/// Returns `true` when a package can be installed via `dnf install`: i.e.,
/// it has a known repository source and is not a local-install or no-repo
/// package.
pub fn is_package_installable(pkg: &PackageEntry) -> bool {
    manual_follow_up_reason(pkg).is_none()
}

/// Whether the export installs `pkg` itself, on the route the
/// Containerfile renders it by.
///
/// It must be included, and then: a package installed by name must be
/// installable ([`is_package_installable`]), one from a host-disabled repo
/// always is, one with an upload the export proved always is, and any
/// other repo-less one only when the scan cached its RPM. A repo-enabling
/// package whose serving repo the export dropped is demoted to a FIXME
/// and not installed, unless its upload is proved: the Containerfile then
/// installs it from the upload in the repo-less block, as it does any
/// uploaded repo-less package.
///
/// The `uploaded` flag proves nothing (`repos` carries what does,
/// [`InstallRepos::of`]). With the flag set and no proved upload, the
/// repo-less block renders a FIXME to upload the RPM again and installs
/// nothing, whether or not `repoless_cached` is also set, which refine
/// sets with every upload. An included package that fails this renders as
/// a manual step only: a `# TODO`, `# MANUAL` or `# FIXME` comment.
pub(crate) fn installs_on_its_own_route(
    rpm: &RpmSection,
    repos: &InstallRepos,
    pkg: &PackageEntry,
) -> bool {
    let route = route_for(rpm, repos, pkg);
    pkg.disposition.is_included()
        && match route {
            PackageRoute::ByName => is_package_installable(pkg),
            PackageRoute::DisabledRepo(_) | PackageRoute::Upload(_) => true,
            // `plan_repoless`: the cached RPM, unless an unproved upload
            // displaced it.
            PackageRoute::Repoless => pkg.repoless_cached && !pkg.uploaded,
            // Demoted to a FIXME, and installed only from an upload.
            PackageRoute::LostRepo(_) => false,
        }
        && (matches!(route, PackageRoute::Upload(_))
            || !matches!(
                repo_enabling_export(rpm, repos, pkg),
                RepoEnablingExport::Lost
            ))
}

/// How far a package's recorded dependencies reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// What installing it certainly installs: its `dep_closures` entry.
    /// The `/var` evidence's presence claim rests on this, since it is
    /// installed whatever else the export leaves out.
    Certain,
    /// Everything installing it may install: its `dep_closures` and
    /// `dep_alternatives` entries. An absence claim rests on this, since
    /// a package outside it is never installed by it.
    Possible,
}

/// The canonical `name.arch` ids of `packages_added` entries that a
/// package the export installs certainly pulls in as a dependency,
/// whatever their own disposition.
///
/// A package something installed requires is in the image: dnf installs
/// it with the package that needs it. That holds for refine's default
/// exclusion of a non-leaf package and for an operator's explicit
/// exclusion alike, so "excluded" never means "absent" for such a package.
/// It does not hold for one of several providers of a capability: with
/// the base image or another installed package providing it too, dnf
/// installs none of them, and with only added ones it picks one. The
/// recorded `dep_closures` hold real requirements only, and this answer
/// reads nothing else (`Reach::Certain`). The `/var` evidence asks it.
/// The unit plan asks [`export_installs`], which counts only the roots the
/// Containerfile names; the disabled-repo install asks
/// [`leaf_tree_pulled_in`]; the not-carried list and a fleet's drops ask
/// [`possibly_pulled_in_by_included`].
///
/// The roots are every entry [`installs_on_its_own_route`] holds for: a
/// leaf, an auto package carried because it owns an enabled unit, and an
/// auto package an operator included by hand alike. An included root the
/// export renders as a manual step (no repo serves it and no RPM is
/// carried, or a repo-enabling package demoted for a dropped repo with no
/// proved upload) is never installed by the image, so dnf never resolves its
/// dependencies either. A root's closure is its `dep_closures` entry, or,
/// in a snapshot without closures, its `leaf_dep_tree` entry
/// (`closure_of`).
///
/// The scan's defaults do not ask this: they run while every auto package
/// is still included, so they ask [`pulled_in_by_default_roots`].
///
/// With no dependency data (`leaf_packages` unavailable, the closures
/// absent) the set is empty, so an excluded dependency reads as absent and
/// its unit is omitted even when dnf installs it. A fleet asks
/// [`every_installed_package_has_a_closure`] before it calls anything
/// absent on this answer.
pub fn pulled_in_by_included(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
) -> std::collections::HashSet<String> {
    pulled_in_by_included_reaching(snap, repos, Reach::Certain)
}

/// What a package the export installs may pull in: [`pulled_in_by_included`]
/// plus every provider dnf may pick among several and what it brings
/// (`Reach::Possible`). A package outside it is not in the image unless
/// the export installs it itself, so every absence claim asks this: a
/// fleet's drops and the not-carried list. Nothing is installed for being
/// here: naming a provider dnf may skip makes it mandatory, and fails the
/// build when it cannot be installed.
pub(crate) fn possibly_pulled_in_by_included(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
) -> std::collections::HashSet<String> {
    pulled_in_by_included_reaching(snap, repos, Reach::Possible)
}

fn pulled_in_by_included_reaching(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
    reach: Reach,
) -> std::collections::HashSet<String> {
    let Some(rpm) = snap.rpm.as_ref() else {
        return std::collections::HashSet::new();
    };
    rpm.packages_added
        .iter()
        .filter(|pkg| installs_on_its_own_route(rpm, repos, pkg))
        .flat_map(|pkg| closure_of(rpm, &format!("{}.{}", pkg.name, pkg.arch), reach))
        .collect()
}

/// What the scan's defaults may count as pulled in: what the installed
/// leaves and the installed auto packages carried because they own an
/// enabled unit (`not_carried::default_carried_unit_owners`) may pull in
/// (`Reach::Possible`).
///
/// The not-carried class is settled on this. It cannot count every
/// included package: the scan decides the class while every auto package
/// is still included, so counting them would pull in the dependencies of
/// the packages it is about to exclude. It counts a provider dnf may pick
/// among several, as it always has, so such a package stays included by
/// default and the image installs it as the source host had it; leaving
/// it out is the operator's call.
pub(crate) fn pulled_in_by_default_roots(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
) -> std::collections::HashSet<String> {
    let Some(rpm) = snap.rpm.as_ref() else {
        return std::collections::HashSet::new();
    };
    let mut pulled_in = pulled_in_by_installed_leaves_reaching(rpm, repos, Reach::Possible);
    pulled_in.extend(pulled_in_by_carried_owners(snap, repos).into_keys());
    pulled_in
}

/// The owners part of [`pulled_in_by_default_roots`], per package: each
/// package a carried unit owner the export installs may pull in, by
/// `name.arch`, with those owners, sorted. `decide_host` names them as the
/// package's parents, so a row the class keeps because an owner pulls it
/// in says which owner.
pub(crate) fn pulled_in_by_carried_owners(
    snap: &InspectionSnapshot,
    repos: &InstallRepos,
) -> std::collections::HashMap<String, std::collections::BTreeSet<String>> {
    let mut pullers: std::collections::HashMap<String, std::collections::BTreeSet<String>> =
        std::collections::HashMap::new();
    let Some(rpm) = snap.rpm.as_ref() else {
        return pullers;
    };
    let owners = default_carried_unit_owners_in(snap, repos);
    for pkg in &rpm.packages_added {
        let id = format!("{}.{}", pkg.name, pkg.arch);
        if owners.contains(&id) && installs_on_its_own_route(rpm, repos, pkg) {
            for dep in closure_of(rpm, &id, Reach::Possible) {
                pullers.entry(dep).or_default().insert(id.clone());
            }
        }
    }
    pullers
}

/// The part of [`pulled_in_by_included`] the installed leaves certainly
/// pull in. A leaf is a key of `leaf_dep_tree`, which an aggregate keeps
/// after refine clears its `leaf_packages`.
///
/// The Containerfile names a carried unit owner on its install line only
/// when this does not hold for it: an installed leaf already brings it.
pub(crate) fn pulled_in_by_installed_leaves(
    rpm: &RpmSection,
    repos: &InstallRepos,
) -> std::collections::HashSet<String> {
    pulled_in_by_installed_leaves_reaching(rpm, repos, Reach::Certain)
}

fn pulled_in_by_installed_leaves_reaching(
    rpm: &RpmSection,
    repos: &InstallRepos,
    reach: Reach,
) -> std::collections::HashSet<String> {
    let Some(tree) = rpm.leaf_dep_tree.as_object() else {
        return std::collections::HashSet::new();
    };
    rpm.packages_added
        .iter()
        .filter(|pkg| installs_on_its_own_route(rpm, repos, pkg))
        .map(|pkg| format!("{}.{}", pkg.name, pkg.arch))
        .filter(|id| tree.contains_key(id))
        .flat_map(|id| closure_of(rpm, &id, reach))
        .collect()
}

/// The canonical `name.arch` ids of `packages_added` entries that a leaf
/// the export installs pulled in on the source host: the `leaf_dep_tree`
/// entries of every leaf [`installs_on_its_own_route`] holds for.
///
/// This is the released routing input, and the only one: the
/// Containerfile names a package from a host-disabled repo in the
/// transaction that enables that repo when this holds it, whatever its
/// own disposition, since a plain or group transaction cannot fetch it.
/// The tree records what held on the host, every installed provider of a
/// capability and each `or` by its first operand present, so a provider
/// only the image might pick is never named.
///
/// Two limits follow from what the tree records. With no dependency data
/// the set is empty. And it lists only the auto dependencies of leaves: a
/// dependency of an auto package carried on its own, a unit owner or one
/// an operator included, is not in it, so nothing routes it. A unit owner
/// that may need such a package is not carried by default for that
/// reason (`not_carried::owner_hold`).
pub(crate) fn leaf_tree_pulled_in(
    rpm: &RpmSection,
    repos: &InstallRepos,
) -> std::collections::HashSet<String> {
    let Some(tree) = rpm.leaf_dep_tree.as_object() else {
        return std::collections::HashSet::new();
    };
    let installed: std::collections::HashSet<String> = rpm
        .packages_added
        .iter()
        .filter(|pkg| installs_on_its_own_route(rpm, repos, pkg))
        .map(|pkg| format!("{}.{}", pkg.name, pkg.arch))
        .collect();
    tree.iter()
        .filter(|(leaf, _)| installed.contains(leaf.as_str()))
        .filter_map(|(_, deps)| deps.as_array())
        .flatten()
        .filter_map(|dep| dep.as_str())
        .map(str::to_string)
        .collect()
}

/// What installing the added package `id` may install, as recorded: its
/// `dep_closures` and `dep_alternatives` entries (`Reach::Possible`).
///
/// An auto package that owns an enabled unit is carried by default only
/// when everything in this is served by a repo the image enables
/// (`not_carried::owner_hold`).
pub(crate) fn possible_closure(rpm: &RpmSection, id: &str) -> Vec<String> {
    closure_of(rpm, id, Reach::Possible)
}

/// What installing the added package `id` installs, as recorded, as far
/// as `reach`: its `dep_closures` entry, joined with its
/// `dep_alternatives` entry for [`Reach::Possible`]. A snapshot without
/// closures, an older or hand-built one, has only its `leaf_dep_tree`
/// entry, read for either reach.
fn closure_of(rpm: &RpmSection, id: &str, reach: Reach) -> Vec<String> {
    let Some(closures) = rpm.dep_closures.as_ref() else {
        return rpm
            .leaf_dep_tree
            .get(id)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect();
    };
    let alternatives = match reach {
        Reach::Certain => None,
        Reach::Possible => rpm.dep_alternatives.as_ref().and_then(|alts| alts.get(id)),
    };
    closures
        .get(id)
        .into_iter()
        .chain(alternatives)
        .flatten()
        .cloned()
        .collect()
}

/// Whether every added package the export installs has a recorded
/// `dep_closures` entry, so [`pulled_in_by_included`] is the whole of
/// what the export installs and a package outside it can be called
/// absent. A `leaf_dep_tree` entry does not count: it leaves out a
/// dependency the host also user-installed.
pub(crate) fn every_installed_package_has_a_closure(
    rpm: &RpmSection,
    repos: &InstallRepos,
) -> bool {
    let Some(closures) = rpm.dep_closures.as_ref() else {
        return false;
    };
    rpm.packages_added
        .iter()
        .filter(|pkg| installs_on_its_own_route(rpm, repos, pkg))
        .all(|pkg| closures.contains_key(&format!("{}.{}", pkg.name, pkg.arch)))
}

/// What the export puts in the image from `packages_added`, by
/// `name.arch` id, as far as the recorded dependencies show.
///
/// The unit plan omits a package's unit commands only when it is outside
/// `possible`, and writes them plain otherwise (decision 9 of the
/// Containerfile simplification spec, Mark Russell, 2026-12-05).
#[derive(Debug, Default)]
pub(crate) struct ExportInstalls {
    /// Possibly installed: every package the Containerfile names on an
    /// install line ([`named_on_install_line`], and the disabled-repo
    /// transaction), every included package, and everything one of them
    /// may pull in ([`possibly_pulled_in_by_included`]). A package outside
    /// it is certainly absent.
    pub(crate) possible: std::collections::HashSet<String>,
}

/// [`ExportInstalls`] for `snap`. Without a package section both sets are
/// empty.
pub(crate) fn export_installs(snap: &InspectionSnapshot, repos: &InstallRepos) -> ExportInstalls {
    let Some(rpm) = snap.rpm.as_ref() else {
        return ExportInstalls::default();
    };
    let id_of = |pkg: &PackageEntry| format!("{}.{}", pkg.name, pkg.arch);
    let mut possible = possibly_pulled_in_by_included(snap, repos);
    // What the disabled-repo transaction names beyond the selection:
    // `packages_section_lines` reads the same tree.
    let leaf_pulled = leaf_tree_pulled_in(rpm, repos);
    let from_disabled_repo: std::collections::HashSet<String> = rpm
        .packages_added
        .iter()
        .filter(|pkg| {
            leaf_pulled.contains(&id_of(pkg))
                && is_package_installable(pkg)
                && matches!(route_for(rpm, repos, pkg), PackageRoute::DisabledRepo(_))
        })
        .map(id_of)
        .collect();
    let selection = InstallLineSelection::of(snap, rpm, repos);
    for pkg in &rpm.packages_added {
        let id = id_of(pkg);
        let named = from_disabled_repo.contains(&id)
            || (installs_on_its_own_route(rpm, repos, pkg)
                && named_on_install_line(rpm, repos, pkg, &id, &selection));
        if named || pkg.disposition.is_included() {
            possible.insert(id);
        }
    }
    ExportInstalls { possible }
}

/// What the Containerfile's package selection reads beyond the package
/// itself ([`named_on_install_line`]).
struct InstallLineSelection {
    /// `leaf_packages`; `None` when the host has no leaf data, and then
    /// every included package is named.
    leaves: Option<std::collections::HashSet<String>>,
    /// The auto packages carried because they own an enabled unit.
    owners: std::collections::HashSet<String>,
    /// What the installed leaves certainly pull in: an owner among them is
    /// not named, since a leaf already brings it.
    leaf_pulled_in: std::collections::HashSet<String>,
}

impl InstallLineSelection {
    fn of(snap: &InspectionSnapshot, rpm: &RpmSection, repos: &InstallRepos) -> Self {
        Self {
            leaves: rpm
                .leaf_packages
                .as_ref()
                .map(|leaves| leaves.iter().cloned().collect()),
            owners: default_carried_unit_owners_in(snap, repos),
            leaf_pulled_in: pulled_in_by_installed_leaves(rpm, repos),
        }
    }
}

/// Whether the Containerfile names `pkg`, an included package it installs
/// on its own route ([`installs_on_its_own_route`]), on an install line:
/// a package installed from its carried RPM always; one installed by name
/// or from its disabled repo when it is locked, anaconda-sourced, a
/// carried unit owner no installed leaf brings, or a leaf (every package,
/// with no leaf data). That is `packages_section_lines`' selection less
/// refine's `original_includes`, which the plan does not see; an auto
/// package an operator includes by hand is possible all the same, as
/// every included package is. The disabled-repo transaction's
/// dependencies are counted by [`export_installs`].
fn named_on_install_line(
    rpm: &RpmSection,
    repos: &InstallRepos,
    pkg: &PackageEntry,
    id: &str,
    selection: &InstallLineSelection,
) -> bool {
    match route_for(rpm, repos, pkg) {
        PackageRoute::Upload(_) | PackageRoute::Repoless | PackageRoute::LostRepo(_) => true,
        PackageRoute::ByName | PackageRoute::DisabledRepo(_) => {
            pkg.disposition.is_locked()
                || pkg.source_repo == "anaconda"
                || (selection.owners.contains(id) && !selection.leaf_pulled_in.contains(id))
                || selection
                    .leaves
                    .as_ref()
                    .is_none_or(|leaves| leaves.contains(id))
        }
    }
}

// ---------------------------------------------------------------------------
// The unit plan: every `systemctl` line for a collected unit
// ---------------------------------------------------------------------------

/// Why the plan writes no command for a unit it was asked to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OmissionReason {
    /// Every `packages_added` entry for the owning package is excluded,
    /// and no included package pulls it in as a dependency.
    PackageExcluded { package: String },
    /// A baseline is available and the owning package is in neither the
    /// baseline nor `packages_added`.
    NotInTargetImage { package: String },
    /// The owning package is absent, as for [`Self::PackageExcluded`], and
    /// every `packages_added` entry of its name is in the not-carried list
    /// (`not_carried::not_carried_packages`). Nothing included needs it,
    /// which is why it is absent, so this wins over `PackageExcluded` even
    /// when an operator's exclusion led there.
    NotCarried { package: String },
    /// A local or generated unit's own file, at image path `path`, is not
    /// in the export (§ 10.2 rule 5). `None` for a fleet row whose file no
    /// host recorded.
    UnitFileNotStaged { path: Option<String> },
    /// The file that supplies `[Install]` in the image is not the one the
    /// row recorded (§ 10.2 rule 5). `path` is that file's image path, and
    /// `how` what the export does there.
    InstallEvidenceChanged { path: String, how: EvidenceChange },
    /// A `Shadowed` default target's replacement file under `/etc` is not
    /// in the export, so `set-default` in the image cannot link the
    /// recorded file (§ 10.5, rule 5). The text claims no other file: the
    /// package half is never checked for a `Shadowed` target, and with the
    /// package absent too, `set-default` fails. Its own reason because
    /// [`Self::InstallEvidenceChanged`]'s text is about `[Install]`, which
    /// `set-default` never reads. `path` is the
    /// replacement's image path.
    DefaultTargetFileNotStaged { path: String },
    /// The export stages a unit file at `path` under `/etc` that is not the
    /// file the default target was recorded with and loads in its place,
    /// so `set-default` in the image cannot link the recorded file (§ 10.5,
    /// rule 5): a `Vendor` target with a file at its name, or an instance
    /// target with one at its own name. Its own reason for the same cause
    /// as [`Self::DefaultTargetFileNotStaged`].
    DefaultTargetFileStaged { path: String },
    /// On a fleet aggregate, the default target's `Local` or `Shadowed`
    /// file at `path` holds more than one content variant and the export
    /// carries one, so `set-default` in the image cannot link each host's
    /// recorded file (§ 10.5, rule 5). Its own reason for the same cause as
    /// [`Self::DefaultTargetFileNotStaged`].
    DefaultTargetFileVariants { path: String },
    /// A runtime drop-in the row recorded because its reset, replacement or
    /// hiding of a drop-in of its name changed the paths an instance reads
    /// is not in the export as the source host had it, so the image's
    /// instance may read a path rule 6 never checked (§ 10.2 rule 5,
    /// § 10.8). `path` is the drop-in's recorded path. Its own reason
    /// because [`Self::InstallEvidenceChanged`]'s text is about `[Install]`
    /// ([`install_drop_in_role`]). `how` is never
    /// [`EvidenceChange::Extra`].
    InstanceNeedsEvidenceChanged { path: String, how: EvidenceChange },
    /// The export carries an administrator's unit file at a package-owned
    /// storage unit's name, which the image would load in place of the
    /// package's file (§ 10.2 rule 2). `path` is that file's image path.
    StorageFileStaged { path: String },
    /// The target needs the unit, or needs it unmasked (§ 10.2 rule 3,
    /// § 10.3). Rendered as a FIXME, not an `# Omitted:` line.
    TargetNeedsUnit,
    /// A drop-in that sets a timer's `Unit=` is not in the export, so the
    /// unit it would start is not the recorded trigger (§ 10.2 rule 5).
    /// `path` is that drop-in's recorded path.
    TimerTriggerEvidenceChanged { path: String },
    /// A timer's `Unit=` could not be resolved to a unit name (§ 10.2
    /// rule 5).
    TimerTriggerUnresolved,
    /// A timer's trigger is a local unit whose file is not in the export,
    /// and nothing else provides it (§ 10.2 rule 5).
    TimerTriggerNotStaged { trigger: UnitName },
    /// A mask and a staged unit file claim one path: `systemctl mask`
    /// exits 1 on a regular file there (§ 10.2 rule 4).
    MaskPathOccupied { path: String },
    /// A unit inspectah generates has a collected unit's name, so the
    /// stager withholds its files (§ 10.2, "What the plan takes" item 3).
    /// `name` is the collected unit's, and `reserved_by` where that
    /// reservation came from, which decides the advice. Rendered as a
    /// FIXME, not an `# Omitted:` line.
    GeneratedNameCollision {
        name: UnitName,
        reserved_by: Reservation,
    },
    /// A template instance's configuration is not in the export as the
    /// source host had it (§ 10.2 rule 6, § 10.8). `path` is the
    /// configuration path, or the file under it that falls short.
    InstanceConfigNotStaged { path: String, gap: ConfigGap },
    /// What a template instance reads could not be read on the source
    /// host, so rule 6 cannot check its enable (§ 7.5, § 10.2 rule 6).
    /// `cause` names the setting and its file, or the file that could not
    /// be read, never the setting's value.
    InstanceNeedsUnknown { cause: InstanceNeedsUnknown },
    /// The command would also act on `member` (§ 10.2 rule 7). An
    /// advisory ([`also_advisory_lines`]). `member` is the first member in
    /// `also` order that fails the first failing condition, or for
    /// [`AlsoWhy::InstallFile`] on the unit's own file and for
    /// [`AlsoWhy::FleetAggregate`], its first member. The other fields are
    /// what the advisory's text needs: the command's `verb`; `named`, the
    /// units the first line names first (the members that fail as `member`
    /// does, the unit whose install file it is, or every member in a fleet
    /// aggregate); `further`, the members failing the same condition the
    /// other way it can fail (each condition fails at most two ways: under
    /// `enable`, `Unlinked` or `Other`; under `disable`, `Installed` or
    /// `Other`; `RowNotCarried` or `NeedsOwnRow`), with that reason;
    /// `add`, the members given a line of the opposite verb; and `undo`,
    /// what the snapshot shows those lines would do.
    AlsoMember {
        member: UnitName,
        why: AlsoWhy,
        verb: UnitAction,
        named: Vec<UnitName>,
        further: Option<Box<(AlsoWhy, Vec<UnitName>)>>,
        add: Vec<UnitName>,
        undo: Box<AlsoUndo>,
    },
}

/// What the lines of the opposite verb would do, from what the snapshot
/// shows of each member's own `Also=`, which such a line follows too
/// ([`also_undo`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlsoUndo {
    /// Each line switches only units that should switch that way, or there
    /// is no such line.
    Settles,
    /// The snapshot has no full record of what these members' own `Also=`
    /// reaches.
    NotRecorded(Vec<UnitName>),
    /// A line also switches a unit the host has as the unit's own command
    /// leaves it.
    Disturbs,
    /// These members lead back to the unit, so a line for one undoes the
    /// unit's own command, in either order.
    LeadsBack(Vec<UnitName>),
}

/// How the export's file at a path differs from what a row recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceChange {
    /// The row recorded the file and the export does not carry it.
    Missing,
    /// The export carries a file the row did not record.
    Extra,
    /// A fleet aggregate's hosts hold more than one version of the file
    /// and the export carries one.
    Variants,
}

/// What falls short about an instance's configuration (§ 10.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigGap {
    /// The entry is excluded, or the stager leaves it out or withholds it.
    Excluded,
    /// The entry's content was not captured.
    NotCaptured,
    /// The redaction pass replaced or removed a value in it.
    Redacted,
    /// The snapshot holds nothing at the path.
    NotInSnapshot,
    /// A fleet aggregate's config entries at the path hold more than one
    /// content variant, so the staged copy may not be the one an instance
    /// reads ([`holds_variants`]).
    FleetVariants,
    /// The path holds a `..` component, so which file it reads cannot be
    /// told from the export (`Destination` refuses it). Declined whatever
    /// the export holds.
    Unverifiable,
}

/// Why rule 7 of § 10.2 makes a command an advisory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlsoWhy {
    /// The member's links on the source are not what the verb produces.
    LinksDiffer(MemberLinks),
    /// The member has a row the plan does not carry with this verb.
    RowNotCarried,
    /// The member has no row and is an instance or a protected unit.
    NeedsOwnRow,
    /// The unit or the member has an install file in the snapshot.
    InstallFile { path: String },
    /// The export is a fleet aggregate.
    FleetAggregate,
}

impl OmissionReason {
    /// The text after the unit name in the `# Omitted:` line: the one place
    /// it is written. The refine row's sentence is the catalog's, for the
    /// same reason ([`declined`](super::declined)). Package names
    /// come from the snapshot unchecked, so the Containerfile escapes the
    /// finished line, not this text.
    pub fn describe(&self) -> String {
        match self {
            Self::PackageExcluded { package } => format!("package '{package}' was excluded"),
            Self::NotInTargetImage { package } => {
                format!("package '{package}' not in target image")
            }
            Self::NotCarried { package } => {
                format!("package '{package}' is not carried: {NOT_CARRIED_REASON}")
            }
            Self::UnitFileNotStaged { .. } => "its unit file is not in the export".to_owned(),
            Self::InstallEvidenceChanged { path, .. } => format!(
                "the [Install] section in the image would not be the one recorded on the \
                 source host ({path})"
            ),
            Self::DefaultTargetFileNotStaged { path } => format!(
                "the replacement file recorded for it, {path}, is not in the export, so the \
                 image cannot set that file as the default target"
            ),
            Self::DefaultTargetFileStaged { path } => format!(
                "the export carries a unit file at {path}, which is not the file recorded for \
                 it, so the image cannot set the recorded file as the default target"
            ),
            Self::DefaultTargetFileVariants { path } => format!(
                "the source hosts' files for it at {path} differ and the export carries only \
                 one of them, so the image cannot set each host's file as the default target"
            ),
            Self::InstanceNeedsEvidenceChanged { path, .. } => format!(
                "the drop-in {path} clears or replaces a path the instance reads and is not in \
                 the export as the source host had it, so the instance in the image may read a \
                 path inspectah did not check"
            ),
            Self::StorageFileStaged { path } => {
                format!("the export carries an administrator's unit file for it ({path})")
            }
            Self::TargetNeedsUnit => TARGET_NEEDS_UNIT.to_owned(),
            Self::TimerTriggerEvidenceChanged { path } => format!(
                "the drop-in {path} that sets its Unit= is not in the export, so the unit it \
                 would start is not the one recorded"
            ),
            Self::TimerTriggerUnresolved => "its Unit= could not be resolved to a unit name, so \
                 inspectah cannot tell whether that unit is in the image"
                .to_owned(),
            Self::TimerTriggerNotStaged { trigger } => format!(
                "its unit {} is not in the export, and a timer whose unit is missing does not \
                 start",
                trigger.as_str()
            ),
            Self::MaskPathOccupied { path } => {
                format!("the export also carries a unit file at {path}; exclude one of the two")
            }
            Self::GeneratedNameCollision {
                name,
                reserved_by: Reservation::Row,
            } => format!(
                "inspectah generates this unit, and a unit collected from the host, {name}, has \
                 the name of one of its files, so the generated files are not written and the \
                 unit is not enabled here; to carry the generated unit, exclude the collected \
                 unit and its file",
                name = name.as_str()
            ),
            Self::InstanceConfigNotStaged { path, gap } => match gap {
                ConfigGap::Excluded => {
                    format!("its configuration {path} is excluded from the export")
                }
                ConfigGap::NotCaptured => format!("its configuration {path} was not captured"),
                ConfigGap::Redacted => format!(
                    "its configuration {path} holds a redacted value; provision the secret on the \
                     deployed host and enable the unit there"
                ),
                ConfigGap::NotInSnapshot => {
                    format!("its configuration {path} is not in the export")
                }
                ConfigGap::FleetVariants => format!(
                    "its configuration {path} differs between hosts in the fleet, so the staged \
                     copy may not be the one this instance reads"
                ),
                ConfigGap::Unverifiable => format!(
                    "its configuration path {path} holds a .. component, so inspectah cannot \
                     tell which file it reads"
                ),
            },
            Self::InstanceNeedsUnknown {
                cause: InstanceNeedsUnknown::Uninterpretable { key, path, line },
            } => format!(
                "its {key}= setting in {path} (line {line}) names a path for the instance that \
                 inspectah cannot read as systemd does, so what the instance reads is unknown \
                 and its enable is not carried"
            ),
            Self::InstanceNeedsUnknown {
                cause: InstanceNeedsUnknown::Unreadable { path },
            } => format!(
                "{path}, a drop-in directory or drop-in systemd reads for the instance, could not \
                 be read on the source host, so what the instance reads is unknown and its enable \
                 is not carried"
            ),
            Self::GeneratedNameCollision {
                name,
                reserved_by: Reservation::Inventory,
            } => format!(
                "inspectah generates this unit, and {name}, a unit the host already has, has the \
                 name of one of its files, so the generated files are not written and the unit \
                 is not enabled here; {name} has no row to exclude, so to carry the generated \
                 unit, write it by hand under another name",
                name = name.as_str()
            ),
            Self::AlsoMember {
                why,
                verb,
                named,
                further,
                ..
            } => also_reason_text(why, *verb, named, further.as_deref()),
        }
    }

    /// The owning package a presence reason names, `None` for a reason
    /// about the export's files.
    pub fn owning_package(&self) -> Option<&str> {
        match self {
            Self::PackageExcluded { package }
            | Self::NotInTargetImage { package }
            | Self::NotCarried { package } => Some(package),
            Self::UnitFileNotStaged { .. }
            | Self::InstallEvidenceChanged { .. }
            | Self::DefaultTargetFileNotStaged { .. }
            | Self::DefaultTargetFileStaged { .. }
            | Self::DefaultTargetFileVariants { .. }
            | Self::InstanceNeedsEvidenceChanged { .. }
            | Self::StorageFileStaged { .. }
            | Self::TargetNeedsUnit
            | Self::TimerTriggerEvidenceChanged { .. }
            | Self::TimerTriggerUnresolved
            | Self::TimerTriggerNotStaged { .. }
            | Self::MaskPathOccupied { .. }
            | Self::GeneratedNameCollision { .. }
            | Self::InstanceConfigNotStaged { .. }
            | Self::InstanceNeedsUnknown { .. }
            | Self::AlsoMember { .. } => None,
        }
    }
}

/// A unit that IS acted on but carries supplemental context about why
/// the plan could not fully validate its package's presence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAdvisory {
    pub unit: UnitName,
    pub owning_package: String,
    pub reasons: Vec<AdvisoryReason>,
}

/// Why a unit received an advisory annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvisoryReason {
    /// The owning package is in `packages_added` with `include: true` but
    /// is not installable (LocalInstall / NoRepo / missing source_repo).
    PackageUnreachable,
}

/// A unit and the one command the plan writes for it.
///
/// The fields are private and there is no constructor outside this module:
/// [`plan_units`] is the only way to get one, so [`systemctl_lines`], which
/// takes nothing else, cannot name a unit the plan did not pass.
///
/// The two `compile_fail` blocks below pass on any compile error, since
/// rustdoc on stable does not check the error code, and a struct literal
/// cannot see a public constructor added later; the source check
/// `planned_unit_has_no_public_field_or_constructor` in
/// `tests/unit_plan_test.rs` pins both.
///
/// ```compile_fail,E0451
/// use inspectah_core::types::units::{UnitAction, UnitName};
/// use inspectah_pipeline::render::unit_plan::PlannedUnit;
///
/// let name = UnitName::try_from("sshd.service".to_string()).unwrap();
/// let _ = PlannedUnit { name, action: UnitAction::Enable };
/// ```
///
/// ```compile_fail,E0308
/// use inspectah_core::types::units::UnitName;
/// use inspectah_pipeline::render::unit_plan::systemctl_lines;
///
/// let name = UnitName::try_from("sshd.service".to_string()).unwrap();
/// let _ = systemctl_lines(None, &[name]);
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct PlannedUnit {
    name: UnitName,
    action: UnitAction,
}

impl PlannedUnit {
    /// The unit the command acts on.
    pub fn name(&self) -> &UnitName {
        &self.name
    }

    /// The command.
    pub fn action(&self) -> UnitAction {
        self.action
    }
}

/// The default target the plan sets (§ 10.5). Built only by
/// [`plan_units`], after rule 5, so [`systemctl_lines`] writes
/// `set-default` only for a target that passed it.
#[derive(Debug, PartialEq, Eq)]
pub struct PlannedTarget {
    name: TargetUnitName,
}

impl PlannedTarget {
    /// The target `set-default` names.
    pub fn name(&self) -> &TargetUnitName {
        &self.name
    }
}

/// What [`plan_units`] decided for every included state change.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UnitPlan {
    /// The commands the Containerfile writes.
    pub planned: Vec<PlannedUnit>,
    /// The included default target, when it passed rule 5 (§ 10.5).
    pub default_target: Option<PlannedTarget>,
    /// The included default target, when rule 5 declined it, and why.
    /// Written as an `# Omitted:` line ([`default_target_line`]).
    pub default_target_declined: Option<(TargetUnitName, OmissionReason)>,
    /// Every command the plan did not write, and why.
    pub declined: Vec<(UnitName, UnitAction, OmissionReason)>,
    /// Planned units whose package's presence could not be proved.
    pub advisories: Vec<ServiceAdvisory>,
    /// The carry advisories of carried instance enables (§ 10.8), which
    /// depend on the plan, in this order for each: one
    /// [`CarryAdvisory::InstanceConfigUnchecked`] per configuration path
    /// staged from a scan with no redaction or holding a value the
    /// redaction pass flagged and did not change;
    /// [`CarryAdvisory::InstanceReadsUnknown`] for a row whose
    /// `reads_unknown` fact is set; and § 10.8's "Data under `/var`",
    /// [`CarryAdvisory::InstanceDataUnderVar`], for one whose `data_paths`
    /// is not empty. Refine shows each on its row
    /// ([`unit_row_advisories`]); the data one is also an `# Advisory:`
    /// line before the `RUN` lines ([`unit_state_lines`]).
    pub instance_advisories: Vec<(UnitName, CarryAdvisory)>,
    /// The enable of `flatpak-provision.service`, which the container
    /// workloads section copies and enables.
    pub workloads: Vec<PlannedUnit>,
    /// Every generated unit's request the plan did not write, and why. Each
    /// section writes its own as a FIXME or an `# Omitted:` line.
    pub generated_declined: Vec<GeneratedDecline>,
    /// Excluded rows of runtime package updaters (§ 10.4). Not planned, as
    /// no excluded row is, and not declined: the row's exclusion decided
    /// it. The section names each in [`excluded_updater_line`].
    pub excluded_updaters: Vec<UnitName>,
    /// § 10.6's comment lines, one block per mount finding
    /// ([`mount_advisory_lines`]), unescaped. Not commands: the section
    /// writes them after its `systemctl` lines (§ 10.1).
    pub mount_advisories: Vec<Vec<String>>,
    /// § 10.9's comment lines, one per hand-made link
    /// ([`manual_link_lines`]), in the section's order.
    pub link_advisories: Vec<FindingAdvisory>,
    /// § 10.9's unit-level block, one per undetermined install record
    /// ([`undetermined_install_lines`]), in the section's order.
    pub undetermined_advisories: Vec<FindingAdvisory>,
    /// The packages the presence tiers read; `None` without a package
    /// section. Read it through [`UnitPlan::package_is_absent`].
    pub image_packages: Option<ImagePackages>,
}

/// The packages the image may have, by name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImagePackages {
    /// The base image's, and every one [`ExportInstalls::possible`] holds.
    possible: std::collections::HashSet<String>,
    /// [`every_installed_package_has_a_closure`]: a package outside
    /// `possible` is certainly absent.
    complete: bool,
}

impl UnitPlan {
    /// Whether the package `name` is certainly not in the image: neither
    /// the base image nor the export's installs can bring it, and the
    /// dependency data behind that is complete.
    pub fn package_is_absent(&self, name: &str) -> bool {
        self.image_packages
            .as_ref()
            .is_some_and(|packages| packages.complete && !packages.possible.contains(name))
    }
}

/// What § 10.9 says for one hand-made link or undetermined install record,
/// unescaped.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FindingAdvisory {
    /// The record's block, or, while `not_applied` holds a path, its
    /// unit's `# Omitted:` line ([`install_omitted_line`]) in its place.
    pub lines: Vec<String>,
    /// The install files of the record's unit the export does not stage
    /// (§ 7.4). Empty while the advisory applies.
    pub not_applied: Vec<String>,
}

/// What asked for a generated unit's enable: the row it shows on (§ 11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeneratedSource {
    /// The flatpak provisioning service, for the included flatpak apps.
    FlatpakProvisioning,
}

/// A generated unit's request the plan did not write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedDecline {
    pub source: GeneratedSource,
    pub unit: UnitName,
    pub reason: OmissionReason,
}

/// Whether the generated `unit` may be enabled: its file is staged.
/// [`OmissionReason::GeneratedNameCollision`], naming the collected unit
/// the stager gave, when it withheld the file for a collision, and
/// [`OmissionReason::UnitFileNotStaged`] when it is not staged for any
/// other reason. The collision is read first: the collected unit's own
/// file may be staged at the same path.
fn generated_request(unit: &UnitName, staged: &StagedWrites<'_>) -> Result<(), OmissionReason> {
    let path = etc_unit_path(unit);
    let collision = staged.withheld.iter().find_map(|(at, _, why)| match why {
        WithheldWhy::GeneratedNameCollision { unit, reserved_by } if at.as_str() == path => {
            Some(OmissionReason::GeneratedNameCollision {
                name: unit.clone(),
                reserved_by: *reserved_by,
            })
        }
        _ => None,
    });
    if let Some(reason) = collision {
        return Err(reason);
    }
    if !is_staged(staged, &path) {
        return Err(OmissionReason::UnitFileNotStaged { path: Some(path) });
    }
    Ok(())
}

/// [`FLATPAK_SERVICE`] as a [`UnitName`]. The constant is a literal that
/// parses, which `the_flatpak_service_constant_is_a_unit_name` checks, so
/// the parse cannot fail at run time.
pub(crate) fn flatpak_service_unit() -> UnitName {
    UnitName::try_from(FLATPAK_SERVICE.to_owned()).expect("FLATPAK_SERVICE is a unit name literal")
}

/// § 10.2 "What the plan takes" item 3: the enable of the flatpak
/// provisioning service, the one unit inspectah generates.
fn plan_generated(snap: &InspectionSnapshot, staged: &StagedWrites<'_>, plan: &mut UnitPlan) {
    let flatpak_included = snap.containers.as_ref().is_some_and(|c| {
        c.flatpak_apps
            .iter()
            .any(|app| app.disposition.is_included())
    });
    if flatpak_included {
        let unit = flatpak_service_unit();
        match generated_request(&unit, staged) {
            Ok(()) => plan.workloads.push(PlannedUnit {
                name: unit,
                action: UnitAction::Enable,
            }),
            Err(reason) => plan.generated_declined.push(GeneratedDecline {
                source: GeneratedSource::FlatpakProvisioning,
                unit,
                reason,
            }),
        }
    }
}

/// Internal classification of whether a unit's package is in the image.
enum PresenceDecision {
    /// Decline: the owning package is certainly absent from the image.
    Omit(OmissionReason),
    /// Keep the unit's command, plain; optionally attach advisory reasons.
    Emit(Option<(String, Vec<AdvisoryReason>)>),
}

/// The unit state section's commands in one `RUN`, joined by `&&`, in
/// § 10.1's order: `set-default --` for `default_target`, then one
/// `systemctl <verb> --` per verb, enable then disable then mask, its
/// units ordered by kind and then by name. A verb with one unit names it
/// on the command's line; a verb with more lists each on its own
/// continuation line. Takes only a [`PlannedTarget`] and [`PlannedUnit`]s,
/// which only [`plan_units`] builds.
///
/// Every command is plain (decision 9 of the Containerfile
/// simplification spec): a package the host had is assumed to reach the
/// image, and if dnf does not bring it, the build fails at `systemctl`.
///
/// Each name goes through [`shell_word`], which leaves it bare unless it
/// holds a byte the shell would read, in practice the `\` of an escaped
/// name such as `\x2d`, and is total on a [`UnitName`]: its character set
/// holds no quote and no line break. `--` ends the options, so a name that
/// starts with `-` (`-.slice`) is an operand.
pub fn systemctl_lines(
    default_target: Option<&PlannedTarget>,
    units: &[PlannedUnit],
) -> Vec<String> {
    // Each command is its lines, the first without its `RUN` or `&&`
    // lead, none ending in its continuation.
    let mut commands: Vec<Vec<String>> = default_target
        .map(|target| {
            vec![format!(
                "systemctl set-default -- {}",
                shell_word(target.name.as_unit_name().as_str())
            )]
        })
        .into_iter()
        .collect();
    for action in [UnitAction::Enable, UnitAction::Disable, UnitAction::Mask] {
        let mut names: Vec<&UnitName> = units
            .iter()
            .filter(|u| u.action == action)
            .map(|u| &u.name)
            .collect();
        names.sort_by(|a, b| (a.kind(), *a).cmp(&(b.kind(), *b)));
        match names.as_slice() {
            [] => {}
            [name] => commands.push(vec![format!(
                "systemctl {action} -- {}",
                shell_word(name.as_str())
            )]),
            _ => commands.push(
                std::iter::once(format!("systemctl {action} --"))
                    .chain(
                        names
                            .iter()
                            .map(|name| format!("        {}", shell_word(name.as_str()))),
                    )
                    .collect(),
            ),
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for (i, command) in commands.into_iter().enumerate() {
        let lead = if i == 0 { "RUN" } else { " &&" };
        for (j, line) in command.into_iter().enumerate() {
            lines.push(if j == 0 {
                format!("{lead} {line}")
            } else {
                line
            });
        }
    }
    let last = lines.len().saturating_sub(1);
    for line in &mut lines[..last] {
        line.push_str(" \\");
    }
    lines
}

/// How the Containerfile marks a declined command's line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclinedMarker {
    /// `# Omitted:`, for a command the export cannot carry as it stands.
    Omitted,
    /// `# FIXME:`, for a command the target refuses (§ 10.3).
    Fixme,
    /// `# Advisory:`, the first line of rule 7's block (§ 10.2), for a
    /// command whose `Also=` members the evidence does not match.
    Advisory,
}

impl DeclinedMarker {
    /// The comment prefix, with its trailing space.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Omitted => "# Omitted: ",
            Self::Fixme => "# FIXME: ",
            Self::Advisory => "# Advisory: ",
        }
    }
}

/// A declined command's line: its marker and the text after the marker.
/// The text is not escaped: package names in it come from the snapshot, so
/// each surface escapes the finished line for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclinedLine {
    pub marker: DeclinedMarker,
    pub text: String,
}

impl DeclinedLine {
    /// The Containerfile comment, before escaping.
    pub fn comment(&self) -> String {
        format!("{}{}", self.marker.prefix(), self.text)
    }
}

/// § 10.3's FIXME text for a masked [`TMP_MOUNT`], after its name.
const TMP_MOUNT_MASKED: &str = "is masked on the source host, where /tmp is then a directory on \
     the root filesystem. Not carried: the bootc base image mounts /tmp from this unit, and \
     without it /tmp is read-only.";

/// The text of § 10.3's FIXME for `action` on `unit`, without the
/// `# FIXME: ` prefix. Meaningful where [`target_needs_unit`] holds.
fn target_needs_unit_text(unit: &str, action: UnitAction) -> String {
    let state = match action {
        UnitAction::Enable => UnitState::Enabled,
        UnitAction::Disable => UnitState::Disabled,
        UnitAction::Mask => UnitState::Masked,
    };
    if action == UnitAction::Mask && unit == TMP_MOUNT {
        format!("{unit} {TMP_MOUNT_MASKED}")
    } else {
        format!("{unit} is {state} on the source host. Not carried: {TARGET_NEEDS_UNIT}.")
    }
}

/// The line for one entry of [`UnitPlan::declined`]: the one place the
/// marker and the text are chosen. Refine shows the same reason in the
/// catalog's words ([`super::declined`]).
/// [`OmissionReason::TargetNeedsUnit`] is a FIXME with § 10.3's sentence
/// ([`target_needs_unit_text`]); [`OmissionReason::GeneratedNameCollision`]
/// is a FIXME naming the unit, then its text in parentheses;
/// [`OmissionReason::AlsoMember`] is the first line of rule 7's block
/// ([`also_advisory_lines`]); every other reason is an `# Omitted:` line in
/// that form.
pub fn declined_line(name: &UnitName, action: UnitAction, reason: &OmissionReason) -> DeclinedLine {
    match reason {
        OmissionReason::AlsoMember { why, .. } => DeclinedLine {
            marker: DeclinedMarker::Advisory,
            text: format!(
                "{} is {} {} {}",
                name.as_str(),
                state_word(action),
                match why {
                    AlsoWhy::FleetAggregate => ALSO_NOT_CARRIED_FLEET,
                    _ => ALSO_NOT_CARRIED,
                },
                reason.describe()
            ),
        },
        OmissionReason::TargetNeedsUnit => DeclinedLine {
            marker: DeclinedMarker::Fixme,
            text: target_needs_unit_text(name.as_str(), action),
        },
        OmissionReason::GeneratedNameCollision { .. } => DeclinedLine {
            marker: DeclinedMarker::Fixme,
            text: format!("{} ({})", name.as_str(), reason.describe()),
        },
        _ => omitted_line(name, reason),
    }
}

/// An `# Omitted:` line: the unit, then the reason's text in parentheses.
fn omitted_line(name: &UnitName, reason: &OmissionReason) -> DeclinedLine {
    DeclinedLine {
        marker: DeclinedMarker::Omitted,
        text: format!("{} ({})", name.as_str(), reason.describe()),
    }
}

/// The line for [`UnitPlan::default_target_declined`]. Rule 5 is the only
/// rule a default target meets, and each of its reasons is an
/// `# Omitted:` line.
pub fn default_target_line(target: &TargetUnitName, reason: &OmissionReason) -> DeclinedLine {
    omitted_line(target.as_unit_name(), reason)
}

/// § 10.4's reason for an excluded runtime package updater, after its name
/// in the `# Omitted:` line.
const RUNTIME_UPDATER_OMITTED: &str =
    "updates packages in place, which an image-based host does not support; excluded by default";

/// The `# Omitted:` line for an excluded runtime package updater (§ 10.4),
/// one entry of [`UnitPlan::excluded_updaters`].
pub fn excluded_updater_line(name: &UnitName) -> DeclinedLine {
    DeclinedLine {
        marker: DeclinedMarker::Omitted,
        text: format!("{} ({RUNTIME_UPDATER_OMITTED})", name.as_str()),
    }
}

/// The unit state section's lines for `plan`, in § 10.1's order: a line per
/// declined command ([`declined_line`]) other than rule 7's, a line per
/// excluded runtime updater ([`excluded_updater_line`]), a data advisory
/// per carried instance with data under `/var` ([`data_advisory`]), then
/// [`systemctl_lines`], then the comment-only blocks one after another:
/// rule 7's ([`also_advisory_lines`]), the mount advisories
/// ([`UnitPlan::mount_advisories`]), the hand-made link advisories
/// ([`UnitPlan::link_advisories`]) and the undetermined install blocks
/// ([`UnitPlan::undetermined_advisories`]). Each block starts with its `# Advisory:` line, so
/// no line separates them. A unit's `# Omitted:` line, which stands in for
/// every block of the unit whose install files are not all staged, is
/// written once, where its first block would be (§ 10.9).
pub fn unit_state_lines(plan: &UnitPlan) -> Vec<String> {
    // The reason may name a package from the snapshot, so the finished
    // line is escaped here rather than inside `declined_line`, which refine
    // also calls and escapes for its own surface.
    let mut lines: Vec<String> = plan
        .declined
        .iter()
        .filter(|(_, _, reason)| !matches!(reason, OmissionReason::AlsoMember { .. }))
        .map(|(name, action, reason)| {
            escape_comment_text(&declined_line(name, *action, reason).comment())
        })
        .collect();
    lines.extend(plan.default_target_declined.iter().map(|(target, reason)| {
        escape_comment_text(&default_target_line(target, reason).comment())
    }));
    lines.extend(
        plan.excluded_updaters
            .iter()
            .map(|name| escape_comment_text(&excluded_updater_line(name).comment())),
    );
    // § 10.8: a carried instance's data advisory precedes the `RUN` lines.
    // It names the unit, which the refine row's sentence leaves to the row.
    // Its paths come from the snapshot, so each line is escaped.
    lines.extend(
        plan.instance_advisories
            .iter()
            .filter_map(|(name, advisory)| match advisory {
                CarryAdvisory::InstanceDataUnderVar { paths } => {
                    Some(escape_comment_text(&data_under_var_line(name, paths)))
                }
                _ => None,
            }),
    );
    lines.extend(systemctl_lines(plan.default_target.as_ref(), &plan.planned));
    // Rule 7's blocks (§ 10.1's order). An install file's path comes from
    // the snapshot, so each line is escaped.
    lines.extend(
        plan.declined
            .iter()
            .flat_map(|(name, action, reason)| also_advisory_lines(name, *action, reason))
            .map(|line| escape_comment_text(&line)),
    );
    // A mount point comes from a host file, and an install file's path
    // from a directory listing: escaped here, as above.
    lines.extend(
        plan.mount_advisories
            .iter()
            .flatten()
            .map(|line| escape_comment_text(line)),
    );
    let mut omitted = std::collections::HashSet::new();
    for advisory in plan
        .link_advisories
        .iter()
        .chain(&plan.undetermined_advisories)
    {
        if !advisory.not_applied.is_empty() && !omitted.insert(&advisory.lines) {
            continue;
        }
        lines.extend(advisory.lines.iter().map(|line| escape_comment_text(line)));
    }
    lines
}

// ---------------------------------------------------------------------------
// § 10.2 rule 7, the `Also=` advisory
// ---------------------------------------------------------------------------

/// Rule 7's first line, between the unit's state and the reason.
const ALSO_NOT_CARRIED: &str = "on the source host. Not carried:";

/// [`ALSO_NOT_CARRIED`] for a fleet aggregate, whose rows come from
/// several hosts.
const ALSO_NOT_CARRIED_FLEET: &str = "on the source hosts. Not carried:";

/// After the members a rule 7 first line names.
const ALSO_NAMED_BY: &str = "(named by Also=)";

/// The clause for members not enabled under an `enable`: one, then more.
const ALSO_NOT_ENABLED: [&str; 2] = ["which is not enabled there", "which are not enabled there"];

/// The clause for members enabled under a `disable`: one, then more.
const ALSO_ENABLED: [&str; 2] = ["which is enabled there", "which are enabled there"];

/// The clause for members whose links neither verb reproduces.
const ALSO_NEITHER: &str = "whose links there neither command reproduces";

/// The clause for members whose own rows the plan does not carry with the
/// command: one, then more.
const ALSO_ROW_NOT_CARRIED: [&str; 2] = [
    "whose own row is not carried with this command",
    "whose own rows are not carried with this command",
];

/// The clause for instance members with no row under an `enable`: one,
/// then more.
const ALSO_INSTANCE_NEEDS_ROW: [&str; 2] = [
    "an instance with no row here to check its configuration",
    "instances with no row here to check their configuration",
];

/// The clause for protected members with no row under a `disable`.
const ALSO_IMAGE_NEEDS: &str = "which the image needs";

/// An `InstallFile` reason, between the file and the unit it belongs to.
const ALSO_INSTALL_FILE_SETS: &str = "sets [Install] for";

/// An `InstallFile` reason, after the unit, before the verb.
const ALSO_INSTALL_FILE_UNITS: &str = "so the units systemctl";

/// An `InstallFile` reason, after the verb.
const ALSO_INSTALL_FILE_REST: &str =
    "reaches through Also= in the image may not be the ones recorded.";

/// The header of the lines to add for a links mismatch.
const ALSO_TO_REPRODUCE: &str =
    "#   To reproduce the source host, add after the configuration COPY:";

/// The footer of the lines to add for a links mismatch.
const ALSO_EACH_FOLLOWS: &str =
    "#   Each command follows Also= in its turn. Check the result with systemctl is-enabled.";

/// The header of the lines to add for a links mismatch they cannot
/// reproduce: a member is `Other`, or a line is withheld. It takes the
/// place of [`ALSO_TO_REPRODUCE`], and no footer follows.
const ALSO_PARTIAL: &str = "#   These lines do not reproduce the source host. Check each unit, \
     then add after the configuration COPY:";

/// The header in place of [`ALSO_TO_REPRODUCE`] when the scan cannot show
/// that the lines reproduce the source host, before the opposite verb.
const ALSO_NOT_RECORDED: &str = "#   These lines may not reproduce the source host: the scan has \
     no full record of what else systemctl";

/// [`ALSO_NOT_RECORDED`]'s rest, after the members.
const ALSO_NOT_RECORDED_REST: &str = "would switch. Check, then add after the configuration COPY:";

/// In place of any line to add, when a member's own `Also=` leads back to
/// the unit: after the unit, before the members.
const ALSO_TOGETHER: &str = "switches together with";

/// [`ALSO_TOGETHER`]'s rest, after the members.
const ALSO_TOGETHER_REST: &str = "so no enable or disable command reproduces the source host. \
     Compare the links to each unit under /etc/systemd/system on the source host and in the \
     image, then add or remove what differs.";

/// The header of an `InstallFile` advisory's one line to add.
const ALSO_AFTER_READING: &str = "#   After reading that file, add after the configuration COPY:";

/// The clause of a `FleetAggregate` advisory, after the members.
const ALSO_FLEET_EVIDENCE: &str = "and fleet evidence may omit install metadata";

/// The header of a `FleetAggregate` advisory's one line to add, before
/// the unit.
const ALSO_FLEET_CHECK: &str = "#   Before adding this after the configuration COPY, check the \
     effective [Install] and Also= of";

/// The header of a `FleetAggregate` advisory's one line to add, after the
/// unit.
const ALSO_FLEET_CHECK_REST: &str = "in the image, and the intended state of each member:";

/// The state a command reproduces: `enabled` for `enable`.
fn state_word(action: UnitAction) -> &'static str {
    match action {
        UnitAction::Enable => "enabled",
        UnitAction::Disable => "disabled",
        UnitAction::Mask => "masked",
    }
}

/// `names` as a list: `a`, `a and b`, `a, b and c`.
fn name_list(names: &[UnitName]) -> String {
    match names {
        [] => String::new(),
        [one] => one.as_str().to_owned(),
        [rest @ .., last] => format!(
            "{} and {}",
            rest.iter()
                .map(UnitName::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            last.as_str()
        ),
    }
}

/// The singular or the plural of a clause, by how many members it names.
fn number(clause: [&'static str; 2], named: &[UnitName]) -> &'static str {
    if named.len() > 1 {
        clause[1]
    } else {
        clause[0]
    }
}

/// [`OmissionReason::AlsoMember`]'s text: rule 7's first line after
/// `Not carried: ` (§ 10.2). `further` adds its members and their clause
/// after the first group's.
fn also_reason_text(
    why: &AlsoWhy,
    verb: UnitAction,
    named: &[UnitName],
    further: Option<&(AlsoWhy, Vec<UnitName>)>,
) -> String {
    if let AlsoWhy::InstallFile { path } = why {
        return format!(
            "{path} {ALSO_INSTALL_FILE_SETS} {}, {ALSO_INSTALL_FILE_UNITS} {verb} \
             {ALSO_INSTALL_FILE_REST}",
            name_list(named)
        );
    }
    let mut text = format!(
        "systemctl {verb} on it also {verb}s {} {ALSO_NAMED_BY}, {}",
        name_list(named),
        also_clause(why, verb, named)
    );
    if let Some((why, names)) = further {
        text.push_str(&format!(
            ", and {}, {}",
            name_list(names),
            also_clause(why, verb, names)
        ));
    }
    text.push('.');
    text
}

/// The clause after the members a rule 7 first line names for `why`.
/// Conditions 1 and 2 give clause groups; an `InstallFile` reason is
/// written whole by [`also_reason_text`] and names no members, so its arm
/// gives the end of that sentence.
fn also_clause(why: &AlsoWhy, verb: UnitAction, named: &[UnitName]) -> &'static str {
    match why {
        AlsoWhy::InstallFile { .. } => ALSO_INSTALL_FILE_REST,
        AlsoWhy::LinksDiffer(MemberLinks::Unlinked) => number(ALSO_NOT_ENABLED, named),
        AlsoWhy::LinksDiffer(MemberLinks::Installed) => number(ALSO_ENABLED, named),
        AlsoWhy::LinksDiffer(MemberLinks::Other | MemberLinks::Inert) => ALSO_NEITHER,
        AlsoWhy::RowNotCarried => number(ALSO_ROW_NOT_CARRIED, named),
        AlsoWhy::NeedsOwnRow => match verb {
            UnitAction::Enable => number(ALSO_INSTANCE_NEEDS_ROW, named),
            UnitAction::Disable | UnitAction::Mask => ALSO_IMAGE_NEEDS,
        },
        AlsoWhy::FleetAggregate => ALSO_FLEET_EVIDENCE,
    }
}

/// The line an operator adds for one command: `RUN systemctl <verb> --
/// <unit>`, quoted as [`systemctl_lines`] quotes. The Containerfile's
/// comments and the refine page both print it.
pub(super) fn run_systemctl(verb: UnitAction, unit: &UnitName) -> String {
    format!("RUN systemctl {verb} -- {}", shell_word(unit.as_str()))
}

/// The lines rule 7 gives an operator to add ([`also_lines_to_add`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct LinesToAdd {
    /// The commands, in order.
    pub commands: Vec<String>,
    /// The verb undoing `Also=` and the members it is refused for, which
    /// have no command.
    withheld: Option<(UnitAction, Vec<UnitName>)>,
    /// What can be said of the result.
    pub outcome: AlsoOutcome,
}

/// How close the lines rule 7 gives come to the source host's links.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum AlsoOutcome {
    /// Rule 7 gives no claim with its lines, or gives no line.
    #[default]
    Unstated,
    /// The lines reproduce them.
    Reproduces,
    /// The snapshot has no full record of what a line for these members
    /// also switches, so the lines may fall short.
    NotRecorded(Vec<UnitName>),
    /// The lines fall short.
    FallsShort,
    /// No line can: these members and the unit switch together.
    SwitchTogether(Vec<UnitName>),
}

/// The verb that undoes `action`'s `Also=` on a member.
fn opposite_verb(action: UnitAction) -> UnitAction {
    match action {
        UnitAction::Enable => UnitAction::Disable,
        UnitAction::Disable | UnitAction::Mask => UnitAction::Enable,
    }
}

/// The lines to add for `action` on `name` when rule 7 declined it for
/// `reason`; none for any other reason, and none where rule 7 knows no
/// line. The one place they are built: [`also_advisory_lines`] writes them
/// into the Containerfile and the refine row shows the same commands.
///
/// A links mismatch gives the unit's own command and the opposite verb for
/// each member in `add`, when there is any such member, except a verb
/// § 10.3 refuses for that member ([`target_needs_unit`]). Where a
/// member's own `Also=` leads back to the unit it gives none at all. An
/// `InstallFile` and a `FleetAggregate` reason give the unit's own command.
pub(super) fn also_lines_to_add(
    name: &UnitName,
    action: UnitAction,
    reason: &OmissionReason,
) -> LinesToAdd {
    let OmissionReason::AlsoMember {
        why,
        further,
        add,
        undo,
        ..
    } = reason
    else {
        return LinesToAdd::default();
    };
    let own = run_systemctl(action, name);
    match why {
        AlsoWhy::LinksDiffer(_) if !add.is_empty() => {
            if let AlsoUndo::LeadsBack(members) = &**undo {
                return LinesToAdd {
                    outcome: AlsoOutcome::SwitchTogether(members.clone()),
                    ..LinesToAdd::default()
                };
            }
            let opposite = opposite_verb(action);
            let (withheld, suggested): (Vec<&UnitName>, Vec<&UnitName>) = add
                .iter()
                .partition(|member| target_needs_unit(member.as_str(), opposite));
            let other = AlsoWhy::LinksDiffer(MemberLinks::Other);
            let falls_short = !withheld.is_empty()
                || *why == other
                || further.as_deref().is_some_and(|(why, _)| *why == other);
            LinesToAdd {
                commands: std::iter::once(own)
                    .chain(
                        suggested
                            .iter()
                            .map(|member| run_systemctl(opposite, member)),
                    )
                    .collect(),
                outcome: match &**undo {
                    _ if falls_short => AlsoOutcome::FallsShort,
                    AlsoUndo::Disturbs | AlsoUndo::LeadsBack(_) => AlsoOutcome::FallsShort,
                    AlsoUndo::NotRecorded(members) => AlsoOutcome::NotRecorded(members.clone()),
                    AlsoUndo::Settles => AlsoOutcome::Reproduces,
                },
                withheld: Some((opposite, withheld.into_iter().cloned().collect())),
            }
        }
        AlsoWhy::InstallFile { .. } | AlsoWhy::FleetAggregate => LinesToAdd {
            commands: vec![own],
            ..LinesToAdd::default()
        },
        AlsoWhy::LinksDiffer(_) | AlsoWhy::RowNotCarried | AlsoWhy::NeedsOwnRow => {
            LinesToAdd::default()
        }
    }
}

/// § 10.8's `# Advisory:` line for the carried instance `unit` with data
/// under `/var`, unescaped.
fn data_under_var_line(unit: &UnitName, paths: &[String]) -> String {
    format!(
        "{}{} keeps data under {}, which the image does not carry. The carried enable may start \
         the unit on first boot: put the data in place before that boot, or the unit starts \
         without it.",
        DeclinedMarker::Advisory.prefix(),
        unit.as_str(),
        catalog::format_list(paths)
    )
}

/// Rule 7's block for a declined command (§ 10.2), unescaped; empty for
/// any other reason. The first line is [`declined_line`]'s, and the
/// commands are [`also_lines_to_add`]'s. For a links mismatch they sit
/// between a header that says they reproduce the source host and a footer
/// that says to check. [`ALSO_NOT_RECORDED`] takes the header's place when
/// the scan cannot show that, and [`ALSO_PARTIAL`], with no footer, when
/// they fall short; a member with a withheld line gets one saying the image
/// needs it. Units that switch together get [`ALSO_TOGETHER`]'s line and no
/// command. An `InstallFile` advisory's command
/// follows the file to read, and a `FleetAggregate` advisory's what to
/// check first; the other reasons add no line.
pub fn also_advisory_lines(
    name: &UnitName,
    action: UnitAction,
    reason: &OmissionReason,
) -> Vec<String> {
    let OmissionReason::AlsoMember { why, .. } = reason else {
        return Vec::new();
    };
    let to_add = also_lines_to_add(name, action, reason);
    let mut lines = vec![declined_line(name, action, reason).comment()];
    if let AlsoOutcome::SwitchTogether(members) = &to_add.outcome {
        lines.push(format!(
            "#   {} {ALSO_TOGETHER} {}, {ALSO_TOGETHER_REST}",
            name.as_str(),
            name_list(members)
        ));
    }
    if to_add.commands.is_empty() {
        return lines;
    }
    match why {
        AlsoWhy::LinksDiffer(_) => lines.push(match &to_add.outcome {
            AlsoOutcome::Reproduces => ALSO_TO_REPRODUCE.to_owned(),
            AlsoOutcome::NotRecorded(members) => format!(
                "{ALSO_NOT_RECORDED} {} {} {ALSO_NOT_RECORDED_REST}",
                opposite_verb(action),
                name_list(members)
            ),
            AlsoOutcome::FallsShort | AlsoOutcome::SwitchTogether(_) | AlsoOutcome::Unstated => {
                ALSO_PARTIAL.to_owned()
            }
        }),
        AlsoWhy::InstallFile { .. } => lines.push(ALSO_AFTER_READING.to_owned()),
        AlsoWhy::FleetAggregate => lines.push(format!(
            "{ALSO_FLEET_CHECK} {} {ALSO_FLEET_CHECK_REST}",
            name.as_str()
        )),
        AlsoWhy::RowNotCarried | AlsoWhy::NeedsOwnRow => {}
    }
    lines.extend(to_add.commands.iter().map(|line| format!("#     {line}")));
    if let Some((verb, members)) = &to_add.withheld {
        lines.extend(members.iter().map(|member| {
            format!(
                "#   No {verb} line for {}: {TARGET_NEEDS_UNIT}.",
                member.as_str()
            )
        }));
    }
    if matches!(
        to_add.outcome,
        AlsoOutcome::Reproduces | AlsoOutcome::NotRecorded(_)
    ) {
        lines.push(ALSO_EACH_FOLLOWS.to_owned());
    }
    lines
}

// ---------------------------------------------------------------------------
// § 10.9 hand-made link advisories
// ---------------------------------------------------------------------------

/// § 10.9's `StaticUnit` text after the link: it does not say who made
/// the link, which may be a hand or an `enable` before the section changed.
const LINK_STATIC_UNIT: &str = "[Install] section there does not make (it names no link: \
     none, only Also=, or a list a drop-in reset to empty). Not carried.";

/// § 10.9's `PartialInstall` text after the unit's name, before the link.
const LINK_PARTIAL_INSTALL: &str = "has some of the links its [Install] section names and \
     not others, so neither enable nor disable reproduces the source host. Not carried. Present:";

/// The start of the line that gives a command to carry a link or a mount
/// unit's state (§ 10.6, § 10.9), before the command.
const CARRY_PREFIX: &str = "#   To carry it, add after the configuration COPY:";

/// § 10.9's unit-level block, the second line's text after the unit name
/// (`The image's links for <unit>`).
const UNDETERMINED_CHECK: &str = "can differ from the source host's, including links its \
     package install made before these files are copied. Check them with systemctl is-enabled \
     in the image.";

/// [`UNDETERMINED_CHECK`] for a record with no install file, where no file
/// is copied.
const UNDETERMINED_CHECK_NO_FILE: &str = "can differ from the source host's, including links \
     its package install made. Check them with systemctl is-enabled in the image.";

/// § 10.9's sentence for an undetermined record with no install file.
const UNDETERMINED_ASSIGNS_ALSO: &str = "It assigns Also=, so the units it names are enabled \
     or disabled with it in the image, and inspectah could not list them to check.";

/// The sentence for an undetermined record with no install file whose
/// unit file could not be read as text: whether it assigns `Also=` is not
/// known.
const UNDETERMINED_MAY_ASSIGN_ALSO: &str = "It may assign Also=, so units it names may be \
     enabled or disabled with it in the image, and inspectah could not read it to check.";

/// Why a section cannot be relied on, in the words § 10.9 gives each
/// [`InstallUnknown`] reason.
pub fn install_unknown_words(reason: InstallUnknown) -> &'static str {
    match reason {
        InstallUnknown::Specifier => "a specifier inspectah does not expand",
        InstallUnknown::ForeignName => "a name this model does not admit",
        // True on both targets: systemd 252 (RHEL 9) reads no UpheldBy=
        // in [Install], so enable makes no link there; 254 added both the
        // key and the `.upholds/` directory.
        InstallUnknown::UpheldBy => {
            "UpheldBy=, which systemctl enable on systemd 254 or later turns into an .upholds link"
        }
        InstallUnknown::Unreadable => "a file of it inspectah could not read as text",
    }
}

/// The dependency `systemctl add-wants` or `add-requires` adds.
#[derive(Clone, Copy)]
pub(super) enum Dependency {
    Wants,
    Requires,
}

/// The line that makes `parent`'s link to `unit`. Neither verb reads
/// `[Install]`, so it makes that one link and switches no `Also=` unit
/// (measured on RHEL 9 and 10,
/// `process-docs/skills/real-host-validation-runs.md`). It succeeds when
/// the link is there.
pub(super) fn run_add_dependency(
    dependency: Dependency,
    parent: &UnitName,
    unit: &UnitName,
) -> String {
    let verb = match dependency {
        Dependency::Wants => "add-wants",
        Dependency::Requires => "add-requires",
    };
    format!(
        "RUN systemctl {verb} -- {} {}",
        shell_word(parent.as_str()),
        shell_word(unit.as_str())
    )
}

/// The line that removes the link at `path`. It never deletes a file, and
/// it succeeds when the link is not there: the package may be left out of
/// the image, and then there is nothing to remove.
pub(super) fn run_remove_link(path: &str) -> String {
    let path = shell_word(path);
    format!("RUN if test -L {path}; then rm -- {path}; fi")
}

/// The path of `link` in the image; `None` for relation `Also`, which is
/// not a link.
pub(super) fn etc_link_path(link: &ManualLink) -> Option<String> {
    LinkName::of(link).map(|name| name.etc_path())
}

/// How § 10.9 names a link: `<parent>.<relation>/<unit>` for a link in a
/// dependency directory, and for an alias the words `<parent> is a link to
/// <unit>`, which take the place of the path and of the `is a link` after
/// it. Relation `Also` is not a link and has no name here
/// ([`also_lines`]).
enum LinkName<'a> {
    Path { path: String, dir: DependencyDir },
    Alias { alias: &'a str, unit: &'a str },
}

/// The dependency directory a link sits in.
#[derive(Clone, Copy)]
enum DependencyDir {
    Wants,
    Requires,
    Upholds,
}

impl<'a> LinkName<'a> {
    /// The name of `link`, or `None` for relation `Also`.
    fn of(link: &'a ManualLink) -> Option<Self> {
        let (parent, unit) = (link.parent.as_str(), link.unit.as_str());
        let path = |suffix: &str, dir| {
            Some(Self::Path {
                path: format!("{parent}.{suffix}/{unit}"),
                dir,
            })
        };
        match link.relation {
            LinkRelation::Wants => path("wants", DependencyDir::Wants),
            LinkRelation::Requires => path("requires", DependencyDir::Requires),
            LinkRelation::Upholds => path("upholds", DependencyDir::Upholds),
            LinkRelation::Alias => Some(Self::Alias {
                alias: parent,
                unit,
            }),
            LinkRelation::Also => None,
        }
    }

    /// The words that open a sentence saying the link is on the host:
    /// `<path> is a link`, `<alias> is a link to <unit>`.
    fn is_a_link(&self) -> String {
        match self {
            Self::Path { path, .. } => format!("{path} is a link"),
            Self::Alias { alias, unit } => format!("{alias} is a link to {unit}"),
        }
    }

    /// The link as the subject of a sentence that does not say it is a
    /// link.
    fn subject(&self) -> String {
        match self {
            Self::Path { path, .. } => path.clone(),
            Self::Alias { alias, unit } => format!("{alias}, a link to {unit},"),
        }
    }

    /// Where the link sits in the image: under `/etc/systemd/system`, by
    /// its path or its alias name.
    fn etc_path(&self) -> String {
        match self {
            Self::Path { path, .. } => format!("{ETC_UNIT_DIR}/{path}"),
            Self::Alias { alias, .. } => format!("{ETC_UNIT_DIR}/{alias}"),
        }
    }
}

/// § 10.9's `HostInstallOnly` text after the link and before the unit.
const LINK_HOST_INSTALL_ONLY: &str = "is on the source host because";

/// § 10.9's `HostInstallOnly` text after `<unit>'s`.
const LINK_HOST_INSTALL_ONLY_REST: &str = "files under /etc/systemd/system name it, and the \
     package's unit does not. The image was linked from the package's unit, so it lacks this \
     link. Not carried.";

/// The start of a `HostInstallOnly` alias's second line: the files that
/// name the alias are copied.
const ALIAS_FILES_COPIED: &str = "The export copies those files.";

/// § 10.9's `VendorInstallOnly` text after the link and before the unit.
const LINK_VENDOR_INSTALL_ONLY: &str = "is not on the source host:";

/// § 10.9's `VendorInstallOnly` text after `<unit>'s`.
const LINK_VENDOR_INSTALL_ONLY_REST: &str = "files under /etc/systemd/system do not name it, \
     and the package's unit does. The image was linked from the package's unit, so it has this \
     link.";

/// § 10.9's start of the removal line, before [`run_remove_link`].
const LINK_REMOVE_PREFIX: &str = "#   To remove it, add after the configuration COPY:";

/// The line in place of the removal line when the export writes a file at
/// the link's path, before the path: the copied file replaces the link, and
/// advice never deletes a file the export carries.
const LINK_STAGED_FILE_PREFIX: &str = "#   The export copies a file to";

/// [`LINK_STAGED_FILE_PREFIX`]'s line after the path.
const LINK_STAGED_FILE_REST: &str = "which replaces this link in the image, so no line removes it.";

/// The line in place of the second one when the export leaves out the
/// unit's own file, before the path: without the unit, the command fails or
/// the link leads nowhere.
const LINK_UNIT_FILE_PREFIX: &str = "#   The unit's file,";

/// [`LINK_UNIT_FILE_PREFIX`]'s line after the path.
const LINK_UNIT_FILE_REST: &str = "is not in the export, and this link does not work without it.";

/// The comment lines of § 10.9 for one hand-made link, the one source for
/// the Containerfile and the view response. The lines are the spec's text
/// with the names filled in, `#` included, and are not escaped: each
/// surface escapes the finished line for itself.
///
/// - The first line by cause. For an alias, the link is named
///   `<alias> is a link to <unit>` in place of its path ([`LinkName`]).
/// - For the first four causes and `HostInstallOnly`, one more line by
///   relation: the `add-wants` or `add-requires` command, its operands
///   after `--`, for a `.wants` or `.requires` link; for an `.upholds` link, what
///   the link does and how to add it, since no verb makes one; for an
///   alias, how to carry it. A `HostDevice` link gets no command. While the
///   export leaves out the unit's own file ([`unit_file_left_out`]), a line
///   naming that file takes this one's place.
/// - For `VendorInstallOnly`, the line that removes the link the image
///   has, after a test that the path is a link. When
///   `staged` writes a file at that path, the copied file replaces the
///   link, and a line says so in place of the removal line.
/// - Relation `Also` is not a link: [`also_lines`].
pub fn manual_link_lines(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    link: &ManualLink,
) -> Vec<String> {
    let unit = link.unit.as_str();
    let parent = link.parent.as_str();
    let Some(name) = LinkName::of(link) else {
        return also_lines(link);
    };
    let first = match link.cause {
        ManualLinkCause::StaticUnit => format!(
            "# Advisory: {} on the source host that {unit}'s {LINK_STATIC_UNIT}",
            name.is_a_link()
        ),
        ManualLinkCause::NotInInstall => format!(
            "# Advisory: {} made by hand on the source host (the unit's [Install] section \
             does not name {parent}). Not carried.",
            name.is_a_link()
        ),
        ManualLinkCause::PartialInstall => {
            let present = match &name {
                LinkName::Path { path, .. } => path.clone(),
                LinkName::Alias { .. } => name.subject().trim_end_matches(',').to_owned(),
            };
            format!("# Advisory: {unit} {LINK_PARTIAL_INSTALL} {present}.")
        }
        ManualLinkCause::Undetermined { reason } => format!(
            "# Advisory: {} is not carried: the unit's [Install] section cannot be relied on \
             ({}).",
            name.subject(),
            install_unknown_words(reason)
        ),
        ManualLinkCause::HostDevice => {
            return vec![format!(
                "# Advisory: {unit} is tied to a device of the source host. Not carried."
            )];
        }
        ManualLinkCause::HostInstallOnly => format!(
            "# Advisory: {} {LINK_HOST_INSTALL_ONLY} {unit}'s {LINK_HOST_INSTALL_ONLY_REST}",
            name.subject()
        ),
        ManualLinkCause::VendorInstallOnly => {
            return vec![
                format!(
                    "# Advisory: {} {LINK_VENDOR_INSTALL_ONLY} {unit}'s \
                     {LINK_VENDOR_INSTALL_ONLY_REST}",
                    name.subject()
                ),
                {
                    let path = name.etc_path();
                    if is_staged(staged, &path) {
                        format!("{LINK_STAGED_FILE_PREFIX} {path}, {LINK_STAGED_FILE_REST}")
                    } else {
                        format!("{LINK_REMOVE_PREFIX} {}", run_remove_link(&path))
                    }
                },
            ];
        }
    };
    if let Some(path) = unit_file_left_out(snap, staged, &link.unit) {
        return vec![
            first,
            format!("{LINK_UNIT_FILE_PREFIX} {path}, {LINK_UNIT_FILE_REST}"),
        ];
    }
    let command = |dependency| {
        format!(
            "{CARRY_PREFIX} {}",
            run_add_dependency(dependency, &link.parent, &link.unit)
        )
    };
    let second = match name {
        LinkName::Path {
            dir: DependencyDir::Wants,
            ..
        } => command(Dependency::Wants),
        LinkName::Path {
            dir: DependencyDir::Requires,
            ..
        } => command(Dependency::Requires),
        // No release caveat: a drop-in `Upholds=` works on systemd 252
        // (RHEL 9) and 257 (RHEL 10), measured; only the link does not.
        LinkName::Path {
            dir: DependencyDir::Upholds,
            ..
        } => format!(
            "#   An .upholds link starts {unit} while {parent} is active and restarts it \
             whenever it stops, so adding it for a unit that becomes inactive after it exits, \
             such as a oneshot service without RemainAfterExit=yes, produces a restart loop. To \
             add it, put Upholds={unit} in a drop-in for {parent}."
        ),
        // The `/etc` files that name the alias are copied, so the advice
        // never asks for an `Alias=` the export already carries.
        LinkName::Alias { .. } if link.cause == ManualLinkCause::HostInstallOnly => format!(
            "#   {ALIAS_FILES_COPIED} To carry it, make the link in the Containerfile after the \
             configuration COPY, or run systemctl enable on {unit} after that COPY, which also \
             makes every other link its [Install] section and Also= name: check those first."
        ),
        LinkName::Alias { .. } => format!(
            "#   To carry it, make the link in the Containerfile after the configuration COPY, \
             or add Alias={parent} in a drop-in for {unit} and run systemctl enable on {unit} \
             after that COPY, which also makes every other link its [Install] section and \
             Also= name: check those first."
        ),
    };
    vec![first, second]
}

/// § 10.9's text for relation `Also`, which is not a link and has no
/// command: which side names `<unit>` in `Also=`, that the package install
/// in the image acted on the package's list, and to check `<unit>` with
/// `systemctl is-enabled` in the image. Only the two install-difference
/// causes name a relation `Also` (§ 6.6); any other has no text.
fn also_lines(link: &ManualLink) -> Vec<String> {
    let (owner, unit) = (link.parent.as_str(), link.unit.as_str());
    let side = match link.cause {
        ManualLinkCause::HostInstallOnly => format!(
            "{owner}'s files under /etc/systemd/system name {unit} in Also=, and the package's \
             unit does not."
        ),
        ManualLinkCause::VendorInstallOnly => format!(
            "{owner}'s package unit names {unit} in Also=, and its files under \
             /etc/systemd/system do not."
        ),
        ManualLinkCause::StaticUnit
        | ManualLinkCause::NotInInstall
        | ManualLinkCause::PartialInstall
        | ManualLinkCause::Undetermined { .. }
        | ManualLinkCause::HostDevice => return Vec::new(),
    };
    vec![
        format!("# Advisory: {side} {ALSO_PACKAGE_LIST}"),
        format!("#   Check {unit} with systemctl is-enabled in the image."),
    ]
}

/// § 10.9's `Also` text after which side names the unit.
const ALSO_PACKAGE_LIST: &str = "The package install in the image acted on the package's list.";

/// § 10.9's line for a unit whose install-difference advisories or
/// undetermined install block the export no longer supports: `excluded`
/// are its install files the export does not stage. Unescaped.
pub fn install_omitted_line(unit: &UnitName, excluded: &[String]) -> String {
    let unit = unit.as_str();
    format!(
        "# Omitted: {unit} links (excluded from the export: {}; the [Install] the image reads \
         is not the one recorded, so the source host's links for {unit} are not reproduced, and \
         links its package install made may remain in the image. Check them with systemctl \
         is-enabled in the image.)",
        excluded.join(", ")
    )
}

/// § 10.9's unit-level block for one undetermined install record, the one
/// source for the Containerfile and the view response, unescaped: its
/// install files come from a directory listing, so each surface escapes the
/// finished line for itself. A record with install files names them at
/// the end of the first line; one with none assigns `Also=`, which the
/// first line says instead, or, for a file that could not be read as text
/// ([`InstallUnknown::Unreadable`]), may assign it.
pub fn undetermined_install_lines(record: &UndeterminedInstall) -> Vec<String> {
    let unit = record.unit.as_str();
    let opening = format!(
        "# Advisory: {unit} is not carried: its [Install] section on the source host cannot be \
         relied on ({})",
        install_unknown_words(record.reason)
    );
    let (first, check) = if record.install_files.is_empty() {
        let also = match record.reason {
            InstallUnknown::Unreadable => UNDETERMINED_MAY_ASSIGN_ALSO,
            _ => UNDETERMINED_ASSIGNS_ALSO,
        };
        (format!("{opening}. {also}"), UNDETERMINED_CHECK_NO_FILE)
    } else {
        (
            format!(
                "{opening}, and these files under /etc/systemd/system change it: {}.",
                record.install_files.join(", ")
            ),
            UNDETERMINED_CHECK,
        )
    };
    vec![first, format!("#   The image's links for {unit} {check}")]
}

// ---------------------------------------------------------------------------
// § 10.6 mount, automount and swap advisories
// ---------------------------------------------------------------------------

/// The advisory's first line, after `<unit> is <state> on the source host.`
const MOUNT_ADVISORY_FACT: &str = "inspectah does not enable, disable or mask a mount, \
     automount or swap unit the administrator wrote.";

/// The state the first line names for a finding with no state change: an
/// `/etc` unit file that is neither enabled nor masked. It may be disabled
/// or static; the collector does not record which.
const MOUNT_STATE_NOT_RECORDED: &str = "not enabled";

/// The unit's file is in `staged_writes`.
const MOUNT_FILE_STAGED: &str = "#   Its unit file is copied into the image. No enable line is \
     written, but the unit still starts if another unit requires it or names its mount point \
     in RequiresMountsFor=, and it replaces a unit of the same name that the image ships.";

/// `mount_point` is one of [`BOOTC_OWNED_MOUNT_POINTS`].
const MOUNT_BOOTC_OWNED: &str = "#   bootc and ostree own this mount point on the target.";

/// The unit's file is in `staged_writes` and its mount point is one the
/// image manages, before the mount point.
const MOUNT_MANAGED_FILE_PREFIX: &str =
    "#   The copied file can replace the mount the image needs at";

/// [`MOUNT_MANAGED_FILE_PREFIX`]'s line after the mount point.
const MOUNT_MANAGED_FILE_REST: &str = "Exclude that file from the export.";

/// The unit is `tmp.mount` and its file is in `staged_writes`.
const MOUNT_TMP_FILE_STAGED: &str = "#   The bootc base image starts tmp.mount from a link it \
     ships, so this file replaces the unit that mounts /tmp on the target.";

/// A finding more than one host recorded, merged into one host's finding.
const MOUNT_MERGED_FROM_HOSTS: &str =
    "#   This describes one host's copy of the unit; the copy staged may differ.";

/// The first line's second sentence for a unit the stager renamed
/// ([`StagedRename::Made`]) that is not enabled on the source host.
const MOUNT_RENAMED_NOT_ENABLED: &str = "No enable line is written for it.";

/// The first line's second sentence for a unit the stager renamed that is
/// enabled on the source host and assigns `Also=` ([`renamed_enable`]).
const MOUNT_RENAMED_ASSIGNS_ALSO: &str = "No enable line is written for it, because its \
     [Install] section assigns Also= and systemctl enable would enable the units it names too.";

/// What the stager did with a mount finding's unit file whose mount point
/// passes through a base link into `/var`, or may
/// ([`StagedWrites::mount_renames`]).
pub(super) enum StagedRename<'s> {
    /// The file is written under the rename's name, `Where=` rewritten.
    Made(&'s MountRename),
    /// The source host already has a unit of the rename's name, so the
    /// file is staged unchanged under its own.
    NameTaken(&'s MountRename),
    /// The export cannot be sure the rename is right, so the file is
    /// staged unchanged under its own name and advised as it was before
    /// the export renamed any.
    Kept(&'s KeptWhy),
    /// The stager withheld the renamed file at the new name (a conflict
    /// there), so nothing is written for the unit and nothing is enabled:
    /// it is advised as it was before the export renamed any.
    Withheld(&'s MountRename),
}

/// The rename of `unit`'s file at `/etc/systemd/system/<unit>`, when the
/// stager decided one. Only a renamed file among the stager's final writes
/// is [`StagedRename::Made`], so only that one is enabled.
pub(super) fn staged_rename<'s>(
    unit: &UnitName,
    staged: &'s StagedWrites<'_>,
) -> Option<StagedRename<'s>> {
    let dest = Destination::new(&etc_unit_path(unit)).ok()?;
    match staged.mount_renames.get(&dest)? {
        MountDecision::Renamed(rename) if staged.writes.contains_key(&rename.destination) => {
            Some(StagedRename::Made(rename))
        }
        MountDecision::Renamed(rename) => Some(StagedRename::Withheld(rename)),
        MountDecision::NameTaken(rename) => Some(StagedRename::NameTaken(rename)),
        MountDecision::Kept(why) => Some(StagedRename::Kept(why)),
    }
}

/// The unit a renamed mount finding's enable names (Mark Russell,
/// 2026-12-19): the unit the stager wrote under its new name, when the
/// source host has it enabled and its `[Install]` section assigns no
/// `Also=`. The checks rule 7 makes of `Also=` members ([`rule_7_also`])
/// read the source host's name, so an enable under the new name that
/// would follow `Also=` is not written.
pub fn renamed_enable(finding: &MountUnitFinding, staged: &StagedWrites<'_>) -> Option<UnitName> {
    if finding.state_change.map(|(state, _)| state) != Some(UnitState::Enabled) {
        return None;
    }
    match staged_rename(finding.unit.name().as_unit_name(), staged)? {
        StagedRename::Made(rename) if !rename.assigns_also => Some(rename.unit.clone()),
        StagedRename::Made(_)
        | StagedRename::NameTaken(_)
        | StagedRename::Kept(_)
        | StagedRename::Withheld(_) => None,
    }
}

/// The line saying why a [`StagedRename::Kept`] unit is not renamed,
/// after the line saying it must be.
fn kept_line(why: &KeptWhy) -> String {
    let reason = match why {
        KeptWhy::Specifier => {
            "its Where= holds a % specifier, which the export does not expand".to_owned()
        }
        KeptWhy::CopiesDiffer => {
            "the included copies of its unit file differ in Where= or Also=".to_owned()
        }
        KeptWhy::AutomountPair => {
            "an automount and its mount unit are renamed by hand, as a pair".to_owned()
        }
    };
    format!("#   The export does not rename it: {reason}.")
}

/// The path the stager withheld `rename`'s file for: its own destination
/// when the included copies differ.
pub(super) fn rename_conflict<'s>(
    rename: &MountRename,
    staged: &'s StagedWrites<'_>,
) -> Option<&'s Destination> {
    staged.withheld.iter().find_map(|(dest, _, why)| match why {
        WithheldWhy::Conflict { other } if *dest == rename.destination => Some(other),
        _ => None,
    })
}

/// The line saying why a [`StagedRename::Withheld`] unit is not carried,
/// after the line saying it must be renamed: the conflict the stager
/// withheld its renamed file for.
fn withheld_line(rename: &MountRename, staged: &StagedWrites<'_>) -> String {
    let unit = rename.unit.as_str();
    let reason = match rename_conflict(rename, staged) {
        Some(other) if *other == rename.destination => {
            format!("the included copies of its renamed file, {unit}, differ")
        }
        Some(other) => format!(
            "its renamed file, {unit}, conflicts with {}",
            other.as_str()
        ),
        None => format!("its renamed file, {unit}, is withheld"),
    };
    format!("#   The export does not carry it: {reason}.")
}

/// The layout line of a renamed unit (`made`), or of one whose new name is
/// taken.
fn rename_line(r: &MountRename, made: bool) -> String {
    let (unit, mount_point, link) = (r.unit.as_str(), r.mount_point.as_str(), r.link.as_str());
    let link_target = &r.link_target;
    let fact = format!(
        "#   {link} is a link to {link_target} in the base image, and systemd refuses a mount \
         point that passes through a link"
    );
    if made {
        format!(
            "{fact}, so the unit file is copied into the image as {unit} with Where={mount_point}."
        )
    } else {
        format!(
            "{fact}. The unit needs the name {unit} with Where={mount_point}, which the source \
             host already gives another unit, so it is not renamed."
        )
    }
}

/// A mount or swap with `nofail` absent.
const MOUNT_NO_NOFAIL: &str = "#   No nofail option in the unit file. If the unit is started \
     at boot and its device is missing, units that require it fail, and boot can stop in \
     emergency mode.";

/// Whether `path` is `top` or a path under it, by whole components.
pub(super) fn is_or_is_under(path: &str, top: &str) -> bool {
    path.strip_prefix(top)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `mount_point` in normal form, as [`Destination::new`] makes one: empty
/// and `.` components dropped, so `/var/` is `/var` and `/srv//data` is
/// `/srv/data`. An absolute path with no other component is `/`. A path
/// `Destination` refuses for another reason (a `..` component, a control
/// character) is returned as written.
pub(super) fn normal_mount_point(mount_point: &str) -> String {
    match Destination::new(mount_point) {
        Ok(path) => path.as_str().to_owned(),
        Err(PathError::NoFileName) if mount_point.starts_with('/') => "/".to_owned(),
        Err(_) => mount_point.to_owned(),
    }
}

/// The comment lines of § 10.6 for one mount finding, in the table's
/// order: the one source for the Containerfile and the view response. The
/// lines are the spec's text with the unit, its state, the path and the
/// verb filled in, `#` included, and are not escaped: `mount_point` comes
/// from a host file, so each surface escapes the finished line for itself.
///
/// - Always, the first line. A finding with no state change names the
///   unit `not enabled`. For a unit the stager renamed
///   ([`StagedRename::Made`]) its second sentence says the image enables
///   it under the new name, when it is enabled, or that no enable line is
///   written, and why when the file assigns `Also=`.
/// - The merged line, when the finding's fleet counts show more than one
///   host recorded the unit: the finding is one host's, and the unit file
///   staged may be another's. Never on a single-host scan, which has no
///   fleet counts.
/// - The file line, when `staged` writes the unit's file at
///   `/etc/systemd/system/<unit>` ([`is_staged`]), so it follows the
///   config row's toggle.
/// - From `mount_point`, when there is one and the unit is not masked:
///   under `/usr`; one of [`BOOTC_OWNED_MOUNT_POINTS`]; under one of
///   [`BASE_VAR_SYMLINKS`] (naming that top-level directory, and for an
///   automount its matching mount unit too), unless the stager renamed
///   the unit's file or found its new name taken; after it, for a file the
///   stager kept under its own name ([`StagedRename::Kept`]), the line
///   saying why ([`kept_line`]), and for a renamed file the stager withheld
///   ([`StagedRename::Withheld`]), the conflict ([`withheld_line`]); under
///   one of
///   [`BASE_IMAGE_DIRECTORIES`]. Each is matched against the mount point in
///   normal form ([`normal_mount_point`]), and a line that shows the path
///   shows that form. A masked unit does not mount, so the layout of its
///   mount point does not bear on it.
/// - The rename line, when the stager renamed the unit's file or found its
///   new name taken ([`staged_rename`]): the base link, and the name and
///   `Where=` the file
///   is copied under, or, when the source host already has a unit of that
///   name, that it is not renamed. A renamed unit with a drop-in row gets
///   a line saying its drop-ins do not follow it.
/// - The `tmp.mount` line, when that unit's file is staged.
/// - The `nofail` line, for a mount or swap whose `nofail` is
///   `Some(false)` (its unit file was read and `Options=` has no
///   `nofail`), when the unit is not masked and `drop_ins` holds no row
///   for the unit. `None` (a mask with no unit file, a file that is not
///   text or could not be read) gets no line. A mount unit with no
///   `mount_point` gets none either: its file was not read, or has no
///   absolute `Where=` in its `[Mount]` section. The collector reads
///   `Options=` from the unit file alone, by logical line: a drop-in may
///   set `nofail`, so a unit with any drop-in row whose `unit` is its
///   name gets no line.
/// - The line that says to exclude the unit's file, when the unit's refine
///   row ([`mount_note`]) says that the export carries it for a mount point
///   the image manages.
/// - A `To carry it` line for each command that row gives, which decides
///   whether there is one.
pub fn mount_advisory_lines(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    finding: &MountUnitFinding,
) -> Vec<String> {
    let drop_ins = snap.units.as_ref().map_or(&[][..], |u| &u.drop_ins);
    let name = finding.unit.name();
    let unit = name.as_unit_name();
    let state = finding.state_change.map(|(state, _)| state);
    let masked = state == Some(UnitState::Masked);
    let state_text = state.map_or_else(|| MOUNT_STATE_NOT_RECORDED.to_owned(), |s| s.to_string());
    let rename = staged_rename(unit, staged);
    let second = match &rename {
        Some(StagedRename::Made(r)) if state == Some(UnitState::Enabled) => {
            if r.assigns_also {
                MOUNT_RENAMED_ASSIGNS_ALSO.to_owned()
            } else {
                format!("The image enables it as {}.", r.unit.as_str())
            }
        }
        Some(StagedRename::Made(_)) => MOUNT_RENAMED_NOT_ENABLED.to_owned(),
        Some(StagedRename::NameTaken(_) | StagedRename::Kept(_) | StagedRename::Withheld(_))
        | None => MOUNT_ADVISORY_FACT.to_owned(),
    };
    let mut lines = vec![format!(
        "# Advisory: {} is {state_text} on the source host. {second}",
        unit.as_str()
    )];
    // A merged finding is the whole finding of one host (`merge_items` in
    // `inspectah_core::aggregate::merge`); the unit file staged may be
    // another host's variant. A finding one host recorded, on a single
    // host or an aggregate, has no other copy to differ from.
    if merged_from_hosts(finding) {
        lines.push(MOUNT_MERGED_FROM_HOSTS.to_owned());
    }
    let file_staged = is_staged(staged, &etc_unit_path(unit));
    if file_staged {
        lines.push(MOUNT_FILE_STAGED.to_owned());
    }
    let mount_point = finding
        .mount_point
        .as_deref()
        .filter(|_| !masked)
        .map(normal_mount_point);
    if let Some(path) = mount_point.as_deref() {
        if is_or_is_under(path, IMAGE_USR) {
            lines.push(format!(
                "#   /usr is part of the read-only image on the target. The mount point must \
                 already exist in the image, and a mount there hides the image's own content \
                 under {path}."
            ));
        }
        if BOOTC_OWNED_MOUNT_POINTS.contains(&path) {
            lines.push(MOUNT_BOOTC_OWNED.to_owned());
        }
        let decided = matches!(
            rename,
            Some(StagedRename::Made(_) | StagedRename::NameTaken(_))
        );
        if !decided
            && let Some(top) = BASE_VAR_SYMLINKS
                .iter()
                .find(|top| is_or_is_under(path, top))
        {
            // An automount keeps its suffix, and its matching mount unit
            // is renamed with it (systemd.automount(5): an automount unit
            // needs a mount unit of the same name).
            lines.push(if name.kind() == StorageKind::Automount {
                format!(
                    "#   {top} is a symlink into /var in the RHEL bootc base image. The unit \
                     must be renamed for the resolved path (for /srv: var-srv.automount with \
                     Where=/var/srv), and so must its matching mount unit (var-srv.mount)."
                )
            } else {
                format!(
                    "#   {top} is a symlink into /var in the RHEL bootc base image. The unit \
                     must be renamed for the resolved path (for /srv: var-srv.mount with \
                     Where=/var/srv)."
                )
            });
            match &rename {
                Some(StagedRename::Kept(why)) => lines.push(kept_line(why)),
                Some(StagedRename::Withheld(r)) => lines.push(withheld_line(r, staged)),
                Some(StagedRename::Made(_) | StagedRename::NameTaken(_)) | None => {}
            }
        }
        if let Some(top) = BASE_IMAGE_DIRECTORIES
            .iter()
            .find(|top| is_or_is_under(path, top))
        {
            lines.push(format!(
                "#   {top} is a directory of the read-only image in the RHEL bootc base image, \
                 not a link into /var. The unit keeps its name. The mount point must already \
                 exist in the image, and a mount there hides the image's own content under \
                 {path}."
            ));
        }
    }
    let decided = match &rename {
        Some(StagedRename::Made(r)) => Some((*r, true)),
        Some(StagedRename::NameTaken(r)) => Some((*r, false)),
        Some(StagedRename::Kept(_) | StagedRename::Withheld(_)) | None => None,
    };
    if let Some((r, made)) = decided {
        lines.push(rename_line(r, made));
        if made && drop_ins.iter().any(|d| d.unit == unit.as_str()) {
            lines.push(format!(
                "#   Drop-ins for {} keep that name and do not apply to {}.",
                unit.as_str(),
                r.unit.as_str()
            ));
        }
    }
    let is_tmp_mount = unit.as_str() == TMP_MOUNT;
    if is_tmp_mount && file_staged {
        lines.push(MOUNT_TMP_FILE_STAGED.to_owned());
    }
    if !masked && lacks_nofail(finding, drop_ins) {
        lines.push(MOUNT_NO_NOFAIL.to_owned());
    }
    // The row's own decision and commands, so the page and this comment say
    // to exclude the same file, and offer the same commands or none.
    let note = mount_note(snap, staged, finding);
    if let FindingReason::MountPointManaged {
        mount_point,
        in_export: true,
    } = &note.reason
    {
        lines.push(format!(
            "{MOUNT_MANAGED_FILE_PREFIX} {mount_point}. {MOUNT_MANAGED_FILE_REST}"
        ));
    }
    lines.extend(
        note.commands
            .iter()
            .map(|command| format!("{CARRY_PREFIX} {command}")),
    );
    lines
}

/// Whether more than one host recorded the unit, so the finding is one
/// host's and the unit file staged may be another's.
pub(super) fn merged_from_hosts(finding: &MountUnitFinding) -> bool {
    finding.aggregate.as_ref().is_some_and(|a| a.count > 1)
}

/// Whether the unit of `finding` is known to have no `nofail` option.
pub(super) fn lacks_nofail(finding: &MountUnitFinding, drop_ins: &[SystemdDropIn]) -> bool {
    // A statement about the unit file's `Options=`, so it needs them read
    // (`Some(false)`), and a mount unit with a mount point. An automount
    // has no `Options=`.
    let name = finding.unit.name();
    let has_options = match name.kind() {
        StorageKind::Mount => finding.mount_point.is_some(),
        StorageKind::Swap => true,
        StorageKind::Automount => false,
    };
    // The collector reads `Options=` from the unit file alone. With a
    // drop-in row for the unit, a drop-in may set `nofail`, so the finding's
    // settings are not known to be the effective ones.
    let unit = name.as_unit_name().as_str();
    has_options && finding.nofail == Some(false) && !drop_ins.iter().any(|d| d.unit == unit)
}

// ---------------------------------------------------------------------------
// Rules 2, 3 and 4
// ---------------------------------------------------------------------------

/// Rule 2 (§ 10.2), every verb: a package-owned storage unit acts only on
/// its package's file. A unit file staged at its name is what the image
/// would load, so the command is declined with that file's path. Any write
/// at the destination is a unit file there, whatever offered it, so the
/// stager's yes or no ([`is_staged`]) is the whole question.
fn rule_2_storage_file(
    unit: &CarriedUnit,
    staged: &StagedWrites<'_>,
) -> Result<(), OmissionReason> {
    match unit {
        CarriedUnit::PackagedStorage(_) => {
            let path = etc_unit_path(unit.name());
            if is_staged(staged, &path) {
                Err(OmissionReason::StorageFileStaged { path })
            } else {
                Ok(())
            }
        }
        CarriedUnit::Ordinary(_) => Ok(()),
    }
}

/// Rule 3 (§ 10.2, § 10.3): no `disable` or `mask` of a unit the target
/// needs, and no `mask` of `tmp.mount` ([`target_needs_unit`]). Rendered as
/// a FIXME.
fn rule_3_target_needs_unit(name: &UnitName, action: UnitAction) -> Result<(), OmissionReason> {
    if target_needs_unit(name.as_str(), action) {
        Err(OmissionReason::TargetNeedsUnit)
    } else {
        Ok(())
    }
}

/// Rule 4 (§ 10.2), `mask` only: `systemctl mask` makes a link at
/// `/etc/systemd/system/<name>` after every `COPY` and exits 1 on a regular
/// file there, so a mask needs that path free of any staged file.
fn rule_4_mask_path(
    name: &UnitName,
    action: UnitAction,
    staged: &StagedWrites<'_>,
) -> Result<(), OmissionReason> {
    if action != UnitAction::Mask {
        return Ok(());
    }
    let path = etc_unit_path(name);
    if is_staged(staged, &path) {
        Err(OmissionReason::MaskPathOccupied { path })
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Rule 5, the row's own file
// ---------------------------------------------------------------------------

/// Where the image loads a unit file named `file` from `/etc`: the path a
/// config entry or drop-in row for it records, and refine's
/// `unit_file_path`.
pub fn etc_unit_path(file: &UnitName) -> String {
    format!("{ETC_UNIT_DIR}/{}", file.as_str())
}

/// Rule 5's fragment half (§ 10.2): the export stages exactly the unit
/// file the row recorded, or the command is declined.
///
/// - `Local`: the unit file at `/etc/systemd/system/<file>` is staged,
///   else [`OmissionReason::UnitFileNotStaged`].
/// - `Shadowed`: the shadow at `/etc/systemd/system/<file>` is staged,
///   else [`OmissionReason::InstallEvidenceChanged`] with its path.
/// - `Vendor`, a package-owned storage unit, and (for a mask, which this
///   rule never sees) `Absent`: no unit file is staged at the unit's name,
///   nor, for an instance recorded from its vendor template, at the
///   template's, else `InstallEvidenceChanged` with that path.
/// - `Unrecorded` with an owner: as `Vendor`, for the owner's file.
///   Without one, [`OmissionReason::UnitFileNotStaged`]: nothing shows the
///   image has the unit.
///
/// "Staged" is [`is_staged`], the stager's own answer by [`Destination`],
/// so the plan and the stager cannot disagree about a spelling. In a fleet
/// aggregate a staged `Local` or `Shadowed` file whose path holds more than
/// one content variant fails too: the row may have been recorded from
/// another variant.
fn rule_5_file(
    snap: &InspectionSnapshot,
    unit: &CarriedUnit,
    staged: &StagedWrites<'_>,
) -> Result<(), OmissionReason> {
    let fragment = match unit {
        CarriedUnit::Ordinary(ordinary) => ordinary.fragment(),
        CarriedUnit::PackagedStorage(_) => {
            return no_file_at(etc_unit_path(unit.name()), staged);
        }
    };
    match fragment {
        UnitFragment::Local { file } => {
            let path = etc_unit_path(file);
            if !is_staged(staged, &path) {
                return Err(OmissionReason::UnitFileNotStaged { path: Some(path) });
            }
            one_variant(snap, path)?;
            own_name_free(unit.name(), file, staged)
        }
        UnitFragment::Shadowed { file, .. } => {
            let path = etc_unit_path(file);
            if !is_staged(staged, &path) {
                return Err(OmissionReason::InstallEvidenceChanged {
                    path,
                    how: EvidenceChange::Missing,
                });
            }
            one_variant(snap, path)?;
            own_name_free(unit.name(), file, staged)
        }
        // An instance recorded from its vendor template: a template file
        // staged under `/etc` would load in the template's place, with an
        // `[Install]` nobody recorded.
        UnitFragment::Vendor { file, .. } => {
            no_file_at(etc_unit_path(unit.name()), staged)?;
            if file == unit.name() {
                return Ok(());
            }
            no_file_at(etc_unit_path(file), staged)
        }
        UnitFragment::Absent => no_file_at(etc_unit_path(unit.name()), staged),
        // A fleet row whose state only hosts at their preset hold: with
        // an owner a host's package data names, its file is that
        // package's vendor file, held to the vendor rule; with none,
        // nothing shows the image has the unit.
        UnitFragment::Unrecorded { owner: Some(owner) } => {
            no_file_at(etc_unit_path(unit.name()), staged)?;
            if owner.file == *unit.name() {
                return Ok(());
            }
            no_file_at(etc_unit_path(&owner.file), staged)
        }
        UnitFragment::Unrecorded { owner: None } => {
            Err(OmissionReason::UnitFileNotStaged { path: None })
        }
    }
}

/// Rule 5 asked of a timer's trigger (§ 10.2, "A timer's trigger is held
/// to the same rule"), for an `enable` that passed the timer's own file
/// and package. `Ok` for a unit that is not a timer. The timer's recorded
/// descriptions are its local one when there is one (the `/etc` file is
/// what loads), else its vendor one; each must pass, in order:
///
/// 1. every path in `trigger_drop_ins` is staged, else
///    [`OmissionReason::TimerTriggerEvidenceChanged`];
/// 2. the trigger is resolved, else
///    [`OmissionReason::TimerTriggerUnresolved`]. A timer with no
///    description records no trigger, which is read the same way;
/// 3. the trigger is not a local unit whose file is unstaged with nothing
///    else providing it ([`trigger_presence`]), else
///    [`OmissionReason::TimerTriggerNotStaged`].
///
/// A trigger a package ships is taken to be in the image whenever that
/// package may be (decision 9 of the Containerfile simplification spec).
fn timer_trigger_check(
    snap: &InspectionSnapshot,
    timer: &UnitName,
    presence: Option<&Presence<'_>>,
    staged: &StagedWrites<'_>,
) -> Result<(), OmissionReason> {
    if timer.kind() != UnitKind::Ordinary(OrdinaryKind::Timer) {
        return Ok(());
    }
    let stem = timer
        .as_str()
        .strip_suffix(".timer")
        .expect("a timer's name ends in .timer");
    let described: Vec<_> = snap
        .scheduled_tasks
        .iter()
        .flat_map(|st| &st.systemd_timers)
        .filter(|t| t.name == stem)
        .collect();
    let local: Vec<_> = described
        .iter()
        .copied()
        .filter(|t| t.source == "local")
        .collect();
    let recorded = if local.is_empty() { described } else { local };
    if recorded.is_empty() {
        return Err(OmissionReason::TimerTriggerUnresolved);
    }
    for description in recorded {
        if let Some(path) = description
            .trigger_drop_ins
            .iter()
            .find(|path| !is_staged(staged, path))
        {
            return Err(OmissionReason::TimerTriggerEvidenceChanged { path: path.clone() });
        }
        let TimerTrigger::Unit(trigger) = &description.trigger else {
            return Err(OmissionReason::TimerTriggerUnresolved);
        };
        if trigger_presence(snap, trigger, presence, staged) == TriggerPresence::Missing {
            return Err(OmissionReason::TimerTriggerNotStaged {
                trigger: trigger.clone(),
            });
        }
    }
    Ok(())
}

/// Whether the image has a timer's trigger ([`trigger_presence`]).
#[derive(PartialEq, Eq)]
enum TriggerPresence {
    /// Staged, shipped by a package that may be in the image, or not known
    /// to hang on anything the export decides.
    Provided,
    /// A local unit the image lacks.
    Missing,
}

/// Whether the image has `trigger`.
///
/// [`TriggerPresence::Missing`] for a local unit the image would lack: the
/// snapshot holds it as a unit file under `/etc/systemd/system` with no
/// vendor file of that name (a config entry at its path that shadows
/// nothing, or a state change recorded `Local`), that file is not staged,
/// and no package that may be in the image owns the config entry. A staged
/// generated unit of the name is a staged file at the path.
///
/// A package that owns the config entry and may be in the image provides
/// it; with no RPM section to decide its presence, it is taken to be
/// possible, as the presence tiers take an unproved absence. A vendor
/// trigger recorded by a state change, `Vendor` or a package-owned
/// storage unit, is provided by its package. A full shadow,
/// a `Shadowed` state change or a drop-in row at the path, is provided:
/// the vendor file loads whatever the export does with the shadow. The
/// file of an instance trigger is its template's unless the snapshot holds
/// one at the instance's own name ([`trigger_file`]).
fn trigger_presence(
    snap: &InspectionSnapshot,
    trigger: &UnitName,
    presence: Option<&Presence<'_>>,
    staged: &StagedWrites<'_>,
) -> TriggerPresence {
    let path = etc_unit_path(&trigger_file(snap, trigger));
    if is_staged(staged, &path) {
        return TriggerPresence::Provided;
    }
    let Ok(dest) = Destination::new(&path) else {
        return TriggerPresence::Provided;
    };
    let possible = |package: &str| presence.is_none_or(|p| p.packages.possible.contains(package));
    let at_dest = |p: &str| Destination::new(p).is_ok_and(|d| d == dest);
    let change = snap
        .units
        .iter()
        .flat_map(|u| &u.state_changes)
        .find(|sc| sc.unit().name() == trigger);
    if change.is_some_and(|sc| needs_its_package(sc.unit())) {
        return TriggerPresence::Provided;
    }
    let shadowed = change.is_some_and(|sc| {
        matches!(
            sc.unit(),
            CarriedUnit::Ordinary(ordinary) if matches!(ordinary.fragment(), UnitFragment::Shadowed { .. })
        )
    }) || snap
        .units
        .iter()
        .flat_map(|u| &u.drop_ins)
        .any(|d| at_dest(&d.path));
    if shadowed {
        return TriggerPresence::Provided;
    }
    let entries: Vec<_> = snap
        .config
        .iter()
        .flat_map(|c| &c.files)
        .filter(|f| at_dest(&f.path) && f.shadowed_by.is_none())
        .collect();
    let owners: Vec<&str> = entries
        .iter()
        .filter_map(|f| f.package.as_deref())
        .collect();
    if owners.iter().any(|owner| possible(owner)) {
        return TriggerPresence::Provided;
    }
    let local_change = change.is_some_and(|sc| {
        matches!(
            sc.unit(),
            CarriedUnit::Ordinary(ordinary) if matches!(ordinary.fragment(), UnitFragment::Local { .. })
        )
    });
    if local_change || !entries.is_empty() {
        TriggerPresence::Missing
    } else {
        TriggerPresence::Provided
    }
}

/// The unit file under `/etc/systemd/system` that loads for `trigger`: its
/// own, or, for an instance the snapshot holds nothing at the own name of
/// (no config entry, no drop-in row, no state change recorded from that
/// file), its template's, which is what systemd loads for it.
///
/// Only `/etc` evidence at the own name counts. An instance trigger with
/// a vendor file of its own under `/usr/lib` beside an `/etc` template is
/// mapped to the template, although systemd loads the instance's own file
/// first; with the template excluded, the timer is then declined as
/// `TimerTriggerNotStaged` although its trigger is provided. That errs
/// toward omitting an enable, never toward carrying one.
pub(super) fn trigger_file(snap: &InspectionSnapshot, trigger: &UnitName) -> UnitName {
    let Some(parts) = trigger.instance() else {
        return trigger.clone();
    };
    let Ok(own) = Destination::new(&etc_unit_path(trigger)) else {
        return trigger.clone();
    };
    let at_own = |p: &str| Destination::new(p).is_ok_and(|d| d == own);
    let held = snap
        .config
        .iter()
        .flat_map(|c| &c.files)
        .any(|f| at_own(&f.path))
        || snap
            .units
            .iter()
            .flat_map(|u| &u.drop_ins)
            .any(|d| at_own(&d.path))
        || snap
            .units
            .iter()
            .flat_map(|u| &u.state_changes)
            .filter(|sc| sc.unit().name() == trigger)
            .any(|sc| match sc.unit() {
                CarriedUnit::Ordinary(ordinary) => match ordinary.fragment() {
                    UnitFragment::Local { file } | UnitFragment::Shadowed { file, .. } => {
                        file == trigger
                    }
                    UnitFragment::Vendor { .. }
                    | UnitFragment::Absent
                    | UnitFragment::Unrecorded { .. } => false,
                },
                CarriedUnit::PackagedStorage(_) => false,
            });
    if held {
        trigger.clone()
    } else {
        parts.template()
    }
}

/// Whether rule 5 asks the presence tiers about the unit's package
/// (§ 10.2): only for a unit whose image file comes from that package, a
/// `Vendor` unit or a package-owned storage unit. A `Shadowed` unit's one
/// condition is its staged shadow, which the image loads with or without
/// the package; a `Local` unit has no owner; `Absent`, reached only by a
/// mask on a name with no unit file, has no owner either, so its mask is
/// carried.
fn needs_its_package(unit: &CarriedUnit) -> bool {
    match unit {
        CarriedUnit::PackagedStorage(_) => true,
        CarriedUnit::Ordinary(ordinary) => match ordinary.fragment() {
            UnitFragment::Vendor { .. } | UnitFragment::Unrecorded { owner: Some(_) } => true,
            UnitFragment::Shadowed { .. }
            | UnitFragment::Local { .. }
            | UnitFragment::Absent
            | UnitFragment::Unrecorded { owner: None } => false,
        },
    }
}

/// For an instance recorded from its template's file under `/etc`, `Ok`
/// when the export stages no unit file at the instance's own name, which
/// would load in its place (§ 10.2, rule 5 for every fragment). `Ok` when
/// `file` is the unit's own.
fn own_name_free(
    name: &UnitName,
    file: &UnitName,
    staged: &StagedWrites<'_>,
) -> Result<(), OmissionReason> {
    if file == name {
        return Ok(());
    }
    no_file_at(etc_unit_path(name), staged)
}

/// The `/etc` drop-in directories `enable` reads `[Install]` from for
/// `name`: its own `.d` and, for an instance, its template's. The
/// type-wide and dash-prefix directories are never among them (§ 10.2,
/// "Install files").
fn install_drop_in_dirs(name: &UnitName) -> Vec<String> {
    let mut dirs = vec![format!("{ETC_UNIT_DIR}/{}.d", name.as_str())];
    if let Some(parts) = name.instance() {
        dirs.push(format!("{ETC_UNIT_DIR}/{}.d", parts.template().as_str()));
    }
    dirs
}

/// What a path among a row's `install_drop_ins` is evidence of
/// ([`install_drop_in_role`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropInRole {
    /// An install file, or a drop-in ranked above `/etc` that hides one:
    /// the file `enable` reads `[Install]` from.
    Install,
    /// A runtime drop-in the collector recorded because its reset,
    /// replacement or hiding of a drop-in of its name changed what an
    /// instance reads (§ 7.5).
    InstanceNeeds,
}

/// What `path`, one of `change`'s `install_drop_ins`, is evidence of. The
/// row holds both kinds in one list (schema 28 has no field of its own for
/// the second), so the role is read from where the file is and what the
/// snapshot holds there:
///
/// - a path [`Destination`] refuses: `Install`, as rule 5 always read it;
/// - outside the unit's own and template `.d` (a type-wide or dash-prefix
///   directory, which `enable` never reads `[Install]` from):
///   `InstanceNeeds`;
/// - in one of them under `/etc/systemd/system`: `Install` when it has the
///   file name of one of the row's `vendor_drop_ins`, or when any config
///   entry or drop-in row at the path holds an `[Install]` section, or when
///   the snapshot holds nothing there; else `InstanceNeeds`;
/// - in one of them under another directory: `Install` when another
///   recorded path in one of them under `/etc/systemd/system` has its file
///   name, which it hides; else `InstanceNeeds`.
pub fn install_drop_in_role(
    snap: &InspectionSnapshot,
    change: &UnitStateChange,
    path: &str,
) -> DropInRole {
    let Ok(dest) = Destination::new(path) else {
        return DropInRole::Install;
    };
    let names = install_drop_in_names(change.unit().name());
    // The directory the drop-in is in, its name, and its file name.
    let in_install_dir = |dest: &Destination| -> Option<(String, String)> {
        let (dir, file) = dest.as_str().rsplit_once('/')?;
        let (root, dir_name) = dir.rsplit_once('/')?;
        names
            .iter()
            .any(|name| name == dir_name)
            .then(|| (root.to_owned(), file.to_owned()))
    };
    let Some((root, file)) = in_install_dir(&dest) else {
        return DropInRole::InstanceNeeds;
    };
    if root == ETC_UNIT_DIR {
        let mut contents = recorded_contents(snap, &dest).peekable();
        let install = change.vendor_drop_ins.contains(&file)
            || contents.peek().is_none()
            || contents.any(holds_install_section);
        return if install {
            DropInRole::Install
        } else {
            DropInRole::InstanceNeeds
        };
    }
    let hides = change.install_drop_ins.iter().any(|other| {
        Destination::new(other)
            .ok()
            .and_then(|other| in_install_dir(&other))
            .is_some_and(|(other_root, other_file)| {
                other_root == ETC_UNIT_DIR && other_file == file
            })
    });
    if hides {
        DropInRole::Install
    } else {
        DropInRole::InstanceNeeds
    }
}

/// The contents of every config entry and drop-in row at `dest`, whatever
/// their disposition.
fn recorded_contents<'s>(
    snap: &'s InspectionSnapshot,
    dest: &'s Destination,
) -> impl Iterator<Item = &'s str> + 's {
    let at_dest = move |p: &str| Destination::new(p).is_ok_and(|d| d == *dest);
    let config = snap
        .config
        .iter()
        .flat_map(|c| &c.files)
        .filter(move |f| at_dest(&f.path))
        .map(|f| f.content.as_str());
    let drop_ins = snap
        .units
        .iter()
        .flat_map(|u| &u.drop_ins)
        .filter(move |d| at_dest(&d.path))
        .map(|d| d.content.as_str());
    config.chain(drop_ins)
}

/// The `.d` directory names `enable` reads `[Install]` from for `name`:
/// its own and, for an instance, its template's.
fn install_drop_in_names(name: &UnitName) -> Vec<String> {
    let mut names = vec![format!("{}.d", name.as_str())];
    if let Some(parts) = name.instance() {
        names.push(format!("{}.d", parts.template().as_str()));
    }
    names
}

/// Rule 5 for every fragment, the drop-in half (§ 10.2): the install
/// drop-ins the export stages for the unit are exactly the row's
/// `install_drop_ins`, none missing and none added.
///
/// - Each recorded path is read through [`Destination`]; one that does not
///   parse, or is not staged, fails. In a fleet aggregate, one whose path
///   holds more than one content variant fails too ([`one_variant`]). The
///   recorded paths include a drop-in ranked above `/etc` that hides one
///   of the `/etc` ones, which the configuration export stages when it is
///   under `/etc/systemd/system.control` and included, and never when it
///   is under `/run`, and, for an instance, a runtime drop-in whose reset,
///   replacement or hiding changed what the instance reads (§ 7.5), which
///   is staged on the same terms.
/// - A staged drop-in systemd reads ([`systemd_reads_drop_in`]: a `.conf`
///   name that is not hidden) directly in one of [`install_drop_in_dirs`]
///   that the row does not record fails when it is an install file: it
///   holds an `[Install]` section ([`holds_install_section`]), or it has
///   the file name of one of the row's `vendor_drop_ins`.
///
/// Every failure names the path: a recorded path whose role
/// ([`install_drop_in_role`]) is `InstanceNeeds` is
/// [`OmissionReason::InstanceNeedsEvidenceChanged`], any other failure
/// [`OmissionReason::InstallEvidenceChanged`].
fn rule_5_drop_ins(
    snap: &InspectionSnapshot,
    change: &UnitStateChange,
    staged: &StagedWrites<'_>,
) -> Result<(), OmissionReason> {
    let changed = |path: &str, how| OmissionReason::InstallEvidenceChanged {
        path: path.to_owned(),
        how,
    };
    let recorded_changed = |path: &str, how| match install_drop_in_role(snap, change, path) {
        DropInRole::Install => changed(path, how),
        DropInRole::InstanceNeeds => OmissionReason::InstanceNeedsEvidenceChanged {
            path: path.to_owned(),
            how,
        },
    };
    let mut recorded = Vec::new();
    for path in &change.install_drop_ins {
        let Ok(dest) = Destination::new(path) else {
            return Err(changed(path, EvidenceChange::Missing));
        };
        if !staged.writes.contains_key(&dest) {
            return Err(recorded_changed(path, EvidenceChange::Missing));
        }
        if holds_variants(snap, &dest) {
            return Err(recorded_changed(path, EvidenceChange::Variants));
        }
        recorded.push(dest);
    }
    for dir in install_drop_in_dirs(change.unit().name()) {
        let Ok(start) = Destination::new(&dir) else {
            continue;
        };
        let prefix = format!("{}/", start.as_str());
        // Every path under the directory sorts after it and before any
        // path that does not start with its name.
        for (dest, write) in staged
            .writes
            .range(start.clone()..)
            .take_while(|(dest, _)| dest.as_str().starts_with(start.as_str()))
        {
            let Some(file) = dest.as_str().strip_prefix(&prefix) else {
                continue;
            };
            if file.contains('/') || !systemd_reads_drop_in(file) || recorded.contains(dest) {
                continue;
            }
            if holds_install_section(&write.content)
                || change.vendor_drop_ins.iter().any(|name| name == file)
            {
                return Err(changed(dest.as_str(), EvidenceChange::Extra));
            }
        }
    }
    Ok(())
}

/// `Ok` when the export stages no file at `path`.
fn no_file_at(path: String, staged: &StagedWrites<'_>) -> Result<(), OmissionReason> {
    if is_staged(staged, &path) {
        Err(OmissionReason::InstallEvidenceChanged {
            path,
            how: EvidenceChange::Extra,
        })
    } else {
        Ok(())
    }
}

/// `Ok` unless the snapshot is a fleet aggregate whose config entries and
/// drop-in rows at `path` hold more than one content, whichever of them is
/// selected ([`holds_variants`]).
fn one_variant(snap: &InspectionSnapshot, path: String) -> Result<(), OmissionReason> {
    match Destination::new(&path) {
        Ok(dest) if holds_variants(snap, &dest) => Err(OmissionReason::InstallEvidenceChanged {
            path,
            how: EvidenceChange::Variants,
        }),
        _ => Ok(()),
    }
}

/// Whether the snapshot is a fleet aggregate whose config entries and
/// drop-in rows at `dest` hold more than one content, whichever of them is
/// selected.
fn holds_variants(snap: &InspectionSnapshot, dest: &Destination) -> bool {
    if snap.aggregate_meta.is_none() {
        return false;
    }
    let contents: std::collections::BTreeSet<&str> = recorded_contents(snap, dest).collect();
    contents.len() > 1
}

// ---------------------------------------------------------------------------
// Rule 6, an instance's configuration
// ---------------------------------------------------------------------------

/// Rule 6 (§ 10.2, § 10.8), for an `enable` on a template instance: what
/// it reads is known ([`OmissionReason::InstanceNeedsUnknown`] when the
/// row's `needs_unknown` says it is not, whatever the row's name), and
/// every path in `required_config` is in the export as the source host had it.
/// For each path, in order, the config entries at it or under it decide,
/// in path order:
///
/// - a path with a `..` component: [`ConfigGap::Unverifiable`], naming
///   it, before anything is looked up;
/// - none: [`ConfigGap::NotInSnapshot`], naming the path. Package
///   ownership is no evidence (§ 10.8, "Only a file the export carries
///   passes");
/// - an entry whose content was not captured: [`ConfigGap::NotCaptured`];
/// - an entry the stager does not write, excluded, left out or withheld:
///   [`ConfigGap::Excluded`];
/// - an entry `snapshot.redactions` holds an `Inline`, `Excluded` or
///   `Removed` finding for: [`ConfigGap::Redacted`];
/// - on a fleet aggregate, an entry whose path holds more than one content
///   variant, whichever is staged: [`ConfigGap::FleetVariants`], as rule 5
///   declines such an install file ([`one_variant`]).
///
/// Each but the first names the entry's path. `Ok` holds the
/// [`CarryAdvisory::InstanceConfigUnchecked`] advisories of a passing
/// instance: one per entry with a `Flagged` finding, and one per entry when
/// the snapshot was taken with no redaction.
fn rule_6_instance_config(
    snap: &InspectionSnapshot,
    change: &UnitStateChange,
    staged: &StagedWrites<'_>,
) -> Result<Vec<CarryAdvisory>, OmissionReason> {
    let mut notes = Vec::new();
    if let Some(cause) = &change.needs_unknown {
        return Err(OmissionReason::InstanceNeedsUnknown {
            cause: cause.clone(),
        });
    }
    if change.unit().name().instance().is_none() {
        return Ok(notes);
    }
    let unredacted = matches!(snap.redaction_state, Some(RedactionState::Raw));
    let gap = |path: &str, gap| OmissionReason::InstanceConfigNotStaged {
        path: path.to_owned(),
        gap,
    };
    for required in &change.required_config {
        let at = match Destination::new(required) {
            Ok(at) => at,
            Err(PathError::Traversal) => return Err(gap(required, ConfigGap::Unverifiable)),
            Err(_) => return Err(gap(required, ConfigGap::NotInSnapshot)),
        };
        let under = format!("{}/", at.as_str());
        // Each entry at or under the path, by its destination, or by its
        // path as written when the stager refuses it (`None`): a refused
        // entry is never staged, so it declines the enable, not drops out.
        let mut entries: Vec<(String, Option<Destination>, _)> = snap
            .config
            .iter()
            .flat_map(|c| &c.files)
            .filter_map(|f| match Destination::new(&f.path) {
                Ok(d) if d == at || d.as_str().starts_with(&under) => {
                    Some((d.as_str().to_owned(), Some(d), f))
                }
                Ok(_) => None,
                Err(_) => lexically_under(&f.path, &at).then(|| (f.path.clone(), None, f)),
            })
            .collect();
        if entries.is_empty() {
            return Err(gap(required, ConfigGap::NotInSnapshot));
        }
        entries.sort_by(|(a, ..), (b, ..)| a.cmp(b));
        for (path, dest, entry) in entries {
            if !entry.content_captured() {
                return Err(gap(&path, ConfigGap::NotCaptured));
            }
            let Some(dest) = dest.filter(|d| staged.writes.contains_key(d)) else {
                return Err(gap(&path, ConfigGap::Excluded));
            };
            let path = dest.as_str();
            let findings: Vec<&RedactionKind> = snap
                .redactions
                .iter()
                .filter(|f| Destination::new(&f.path).is_ok_and(|d| d == dest))
                .map(|f| &f.kind)
                .collect();
            if findings.iter().any(|kind| match kind {
                RedactionKind::Inline | RedactionKind::Excluded | RedactionKind::Removed => true,
                RedactionKind::Flagged | RedactionKind::Kept => false,
            }) {
                return Err(gap(path, ConfigGap::Redacted));
            }
            if holds_variants(snap, &dest) {
                return Err(gap(path, ConfigGap::FleetVariants));
            }
            if unredacted || findings.contains(&&RedactionKind::Flagged) {
                notes.push(CarryAdvisory::InstanceConfigUnchecked {
                    path: path.to_owned(),
                });
            }
        }
    }
    Ok(notes)
}

/// Whether `path`, a path [`Destination`] refuses, sits at or under `at`
/// as written: its components, empty and `.` ones dropped, start with
/// `at`'s. Whatever follows (a `..`, a line break) is not interpreted, so a
/// refused entry whose written path starts inside `at` counts as under it.
fn lexically_under(path: &str, at: &Destination) -> bool {
    let mut components = path.split('/').filter(|c| !matches!(*c, "" | "."));
    at.as_str()
        .split('/')
        .skip(1)
        .all(|part| components.next() == Some(part))
}

// ---------------------------------------------------------------------------
// classify_service_presence: the tiered suppression model
// ---------------------------------------------------------------------------

/// Determine whether a unit's command is written plain or omitted, and
/// whether it carries advisory annotations (Mark Russell, 2026-11-21).
/// Every command written is plain (decision 9 of the Containerfile
/// simplification spec, Mark Russell, 2026-12-05): a package the host had
/// is assumed to reach the image.
///
/// The plan does not predict dnf's solver. It reads the packages that may
/// be in the image ([`Presence`]). Evaluated in order:
///
/// 1. `owning_package: None` → plain (an unknown owner).
/// 2. The owner certainly in the image: the baseline ships it, or the
///    Containerfile names it on an install line ([`export_installs`]) →
///    plain.
/// 3. The owner possibly in the image: an entry is included but not
///    named (an auto package kept as one provider dnf may pick, one an
///    operator included by hand, one rendered only as a manual step), or
///    an installed package may pull it in → plain. When in doubt, a
///    package is possible, never absent.
/// 4. The owner in `packages_added`, every entry excluded and nothing
///    installed may pull it in → Omit with `OmissionReason::NotCarried`
///    when every entry of the name is in `not_carried`, else
///    `OmissionReason::PackageExcluded`.
/// 5. Not found anywhere → Omit with `OmissionReason::NotInTargetImage`.
///
/// An included entry the export cannot install, with no included entry it
/// can, adds `PackageUnreachable` to whatever command is written.
fn classify_service_presence(unit: &CarriedUnit, presence: &Presence<'_>) -> PresenceDecision {
    let Some(owner) = unit.owning_package() else {
        return PresenceDecision::Emit(None);
    };
    let entries: Vec<&PackageEntry> = presence
        .rpm
        .packages_added
        .iter()
        .filter(|p| p.name == owner)
        .collect();
    let unreachable = !entries
        .iter()
        .any(|pkg| pkg.disposition.is_included() && is_package_installable(pkg))
        && entries
            .iter()
            .any(|pkg| pkg.disposition.is_included() && !is_package_installable(pkg));
    let advisory =
        unreachable.then(|| (owner.to_owned(), vec![AdvisoryReason::PackageUnreachable]));
    if presence.packages.possible.contains(owner) {
        return PresenceDecision::Emit(advisory);
    }
    if !entries.is_empty() {
        return PresenceDecision::Omit(excluded_reason(owner, &entries, &presence.not_carried));
    }
    PresenceDecision::Omit(OmissionReason::NotInTargetImage {
        package: owner.to_owned(),
    })
}

/// Why a unit whose owner has `packages_added` entries, every one excluded
/// and none possibly installed, is omitted. `not_carried` (the `name.arch`
/// ids of the not-carried list) only names the reason:
/// [`OmissionReason::NotCarried`] when every entry of the name is listed,
/// [`OmissionReason::PackageExcluded`] otherwise.
fn excluded_reason(
    owner: &str,
    entries: &[&PackageEntry],
    not_carried: &std::collections::HashSet<String>,
) -> OmissionReason {
    let package = owner.to_owned();
    if entries
        .iter()
        .all(|p| not_carried.contains(&format!("{}.{}", p.name, p.arch)))
    {
        OmissionReason::NotCarried { package }
    } else {
        OmissionReason::PackageExcluded { package }
    }
}

/// The presence decision for an aggregate snapshot.
///
/// An owner with entries, every one excluded and none possibly installed,
/// is omitted, `NotCarried` when the not-carried list names every entry.
/// So is one no host added and the baseline does not name
/// ([`FleetDrops`]), as `NotInTargetImage`. Every other owner is plain, as
/// on one host.
fn aggregate_presence(
    unit: &CarriedUnit,
    presence: &Presence<'_>,
    fleet: &FleetPresence<'_>,
) -> PresenceDecision {
    let Some(owner) = unit.owning_package() else {
        return PresenceDecision::Emit(None);
    };
    let entries: Vec<&PackageEntry> = presence
        .rpm
        .packages_added
        .iter()
        .filter(|p| p.name == owner)
        .collect();
    if !entries.is_empty() && !presence.packages.possible.contains(owner) {
        return PresenceDecision::Omit(excluded_reason(owner, &entries, &presence.not_carried));
    }
    if fleet.drops.as_ref().is_some_and(|d| d.dropped(owner)) {
        return PresenceDecision::Omit(OmissionReason::NotInTargetImage {
            package: owner.to_owned(),
        });
    }
    PresenceDecision::Emit(None)
}

/// What an aggregate's presence decision reads beyond the single-host
/// tiers: which packages no host added and the baseline does not name.
struct FleetPresence<'a> {
    drops: Option<FleetDrops<'a>>,
}

/// What the presence tiers read, computed once per plan.
struct Presence<'a> {
    rpm: &'a RpmSection,
    packages: ImagePackages,
    not_carried: std::collections::HashSet<String>,
    /// `Some` for an aggregate snapshot; see `aggregate_presence`.
    fleet: Option<FleetPresence<'a>>,
}

impl<'a> Presence<'a> {
    /// The tiers for `snap`, every repo file read from `parses`: one
    /// [`InstallRepos`] serves the installs and an aggregate's drops.
    fn new(
        snap: &'a InspectionSnapshot,
        rpm: &'a RpmSection,
        uploads: &VerifiedUploads,
        parses: &RepoParses,
    ) -> Self {
        let repos = InstallRepos::with_parses(snap, uploads, parses);
        let installs = export_installs(snap, &repos);
        // An id is `name.arch`, and an arch holds no `.`.
        let names = |ids: &std::collections::HashSet<String>| {
            ids.iter()
                .map(|id| id.rsplit_once('.').map_or(id.as_str(), |(name, _)| name))
                .map(str::to_owned)
                .collect::<std::collections::HashSet<String>>()
        };
        let mut possible = names(&installs.possible);
        possible.extend(snap.baseline.package_names().into_iter().map(str::to_owned));
        Self {
            rpm,
            packages: ImagePackages {
                possible,
                complete: every_installed_package_has_a_closure(rpm, &repos),
            },
            not_carried: not_carried_packages_with_parses(snap, uploads, parses)
                .into_iter()
                .map(|pkg| format!("{}.{}", pkg.name, pkg.arch))
                .collect(),
            fleet: snap.aggregate_meta.is_some().then(|| FleetPresence {
                drops: FleetDrops::of(snap, &repos),
            }),
        }
    }

    fn decide(&self, unit: &CarriedUnit) -> PresenceDecision {
        match &self.fleet {
            Some(fleet) => aggregate_presence(unit, self, fleet),
            None => classify_service_presence(unit, self),
        }
    }
}

// ---------------------------------------------------------------------------
// plan_units: the main entry point
// ---------------------------------------------------------------------------

/// Every carry advisory of the unit state row for `unit` (§ 3.4 rule 4
/// of the aggregate contract convergence spec): the row's own, from its
/// facts ([`inspectah_core::units::row_advisories`]), followed by the ones
/// `plan` gives it ([`UnitPlan::instance_advisories`]). `adds_links` says
/// the image gets the links, so only a row whose enable `plan` carries
/// has it. The single-host
/// projection and the aggregate handler both read a row's list here.
pub fn unit_row_advisories(
    snapshot: &InspectionSnapshot,
    plan: &UnitPlan,
    unit: &str,
) -> Vec<CarryAdvisory> {
    let enabled = plan
        .planned
        .iter()
        .any(|p| p.name.as_str() == unit && p.action == UnitAction::Enable);
    let mut advisories = inspectah_core::units::row_advisories(snapshot, unit);
    advisories.retain(|advisory| enabled || *advisory != CarryAdvisory::AddsLinks);
    advisories.extend(
        plan.instance_advisories
            .iter()
            .filter(|(name, _)| name.as_str() == unit)
            .map(|(_, advisory)| advisory.clone()),
    );
    advisories
}

/// The one check of the assembled export (§ 10.2): every included state
/// change, planned against `staged`, the decision the stager acts on. The
/// single authority for which unit-state `systemctl` lines the
/// Containerfile carries; refine reads the same plan.
///
/// Per state change, the rules of the § 10.2 table in its order; the first
/// that fails decides:
///
/// 1. Rule 2 ([`rule_2_storage_file`]), every verb: a package-owned
///    storage unit with a unit file staged at its name is declined.
/// 2. Rule 3 ([`rule_3_target_needs_unit`]), `disable` and `mask`: a unit
///    the target needs is not switched off (§ 10.3).
/// 3. Rule 4 ([`rule_4_mask_path`]), `mask` only: the mask's path must be
///    free of a staged unit file.
/// 4. Rule 5, the row's own file ([`rule_5_file`]), `enable` and
///    `disable`: the export stages the unit file the row recorded and no
///    other. A `mask` reads no `[Install]`, so this half does not apply to
///    it.
/// 5. Rule 5, the package, every verb, `mask` included, for a `Vendor` or
///    package-owned storage unit only ([`needs_its_package`]): the presence
///    tiers ([`classify_service_presence`]; an aggregate's are
///    [`aggregate_presence`]). A package certainly absent declines the
///    command; every other command is plain.
///    With no package section there is nothing to read and the unit is
///    emitted: there is no separate path without one.
/// 6. Rule 6 ([`rule_6_instance_config`]), `enable` on a template
///    instance: its configuration is in the export as the host had it.
///    Its advisories go to `instance_advisories` once the enable is
///    planned.
/// 7. Rule 7 ([`rule_7_also`]), `enable` and `disable` with `Also=`
///    members, once every row's result under the rules above is known:
///    the command becomes an advisory unless its members agree.
///
/// Every other command is planned. The included default target is held
/// to rule 5 ([`plan_default_target`]). Each mount finding gets its § 10.6
/// advisory lines against `staged`, in `mount_advisories`, and an enabled
/// one whose unit file the stager renamed for a base link into `/var` is
/// enabled under its new name ([`renamed_enable`]). The enable of the
/// unit inspectah generates is planned first ([`plan_generated`]), in
/// `workloads`, or declined in `generated_declined`: a generated
/// unit whose name a collected unit shares was withheld by the stager, so
/// the collected unit is planned against the files that remain.
///
/// `uploads` are the uploads this export proved, which decide whether a
/// package installs from one ([`InstallRepos::of`]); the scan and a fleet
/// pass an empty map. Repo files are parsed afresh; a caller that plans
/// over repo files it has already read shares its memo through
/// [`plan_units_with_parses`].
pub fn plan_units(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    uploads: &VerifiedUploads,
) -> UnitPlan {
    plan_units_with_parses(snap, staged, uploads, &RepoParses::new())
}

/// [`plan_units`], reading repo files from `parses`.
pub fn plan_units_with_parses(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    uploads: &VerifiedUploads,
    parses: &RepoParses,
) -> UnitPlan {
    let mut plan = UnitPlan::default();
    plan_generated(snap, staged, &mut plan);
    let presence = snap
        .rpm
        .as_ref()
        .map(|rpm| Presence::new(snap, rpm, uploads, parses));
    let Some(units) = &snap.units else {
        plan.image_packages = presence.map(|p| p.packages);
        return plan;
    };

    plan.excluded_updaters = units
        .state_changes
        .iter()
        .filter(|sc| !sc.disposition.is_included())
        .map(|sc| sc.unit().name())
        .filter(|name| is_runtime_updater(name.as_str()))
        .cloned()
        .collect();
    // The rows that pass rules 1 to 6, with their presence advisories and
    // instance configuration advisories. Rule 7 reads every row's result,
    // so it runs once all are known.
    type Passed<'s> = (
        &'s UnitStateChange,
        PlannedUnit,
        Option<ServiceAdvisory>,
        Vec<CarryAdvisory>,
    );
    let mut passed: Vec<Passed<'_>> = Vec::new();
    for sc in units
        .state_changes
        .iter()
        .filter(|sc| sc.disposition.is_included())
    {
        let name = sc.unit().name().clone();
        let action = sc.implied_action();
        let rules_2_to_4 = rule_2_storage_file(sc.unit(), staged)
            .and_then(|()| rule_3_target_needs_unit(&name, action))
            .and_then(|()| rule_4_mask_path(&name, action, staged));
        if let Err(reason) = rules_2_to_4 {
            plan.declined.push((name, action, reason));
            continue;
        }
        // `mask` reads no `[Install]`, so the file half of rule 5 does not
        // apply to it; the package half does (§ 10.2 "A mask follows the
        // package check").
        if action != UnitAction::Mask
            && let Err(reason) = rule_5_file(snap, sc.unit(), staged)
                .and_then(|()| rule_5_drop_ins(snap, sc, staged))
        {
            plan.declined.push((name, action, reason));
            continue;
        }
        let decision = presence
            .as_ref()
            .filter(|_| needs_its_package(sc.unit()))
            .map(|p| p.decide(sc.unit()));
        let advisory = match decision {
            Some(PresenceDecision::Omit(reason)) => {
                plan.declined.push((name, action, reason));
                continue;
            }
            Some(PresenceDecision::Emit(advisory_reasons)) => {
                advisory_reasons.map(|(owning_package, reasons)| ServiceAdvisory {
                    unit: name.clone(),
                    owning_package,
                    reasons,
                })
            }
            None => None,
        };
        if action == UnitAction::Enable
            && let Err(reason) = timer_trigger_check(snap, &name, presence.as_ref(), staged)
        {
            plan.declined.push((name, action, reason));
            continue;
        }
        let notes = if action == UnitAction::Enable {
            match rule_6_instance_config(snap, sc, staged) {
                Ok(notes) => notes,
                Err(reason) => {
                    plan.declined.push((name, action, reason));
                    continue;
                }
            }
        } else {
            Vec::new()
        };
        passed.push((sc, PlannedUnit { name, action }, advisory, notes));
    }
    let rows: BTreeMap<&UnitName, &UnitStateChange> = units
        .state_changes
        .iter()
        .map(|sc| (sc.unit().name(), sc))
        .collect();
    let carried: BTreeMap<&UnitName, UnitAction> = passed
        .iter()
        .map(|(_, planned, _, _)| (&planned.name, planned.action))
        .collect();
    let mut also_declined = Vec::new();
    for (sc, planned, advisory, notes) in &passed {
        match rule_7_also(snap, staged, sc, planned.action, &rows, &carried) {
            Ok(()) => {
                plan.advisories.extend(advisory.clone());
                plan.instance_advisories.extend(
                    notes
                        .iter()
                        .map(|note| (planned.name.clone(), note.clone())),
                );
                let carried_instance =
                    planned.action == UnitAction::Enable && planned.name.instance().is_some();
                // § 7.5, R3: the note on an instance whose reads are unknown
                // says the image enables it, so only a carried enable has it.
                if carried_instance && sc.reads_unknown {
                    plan.instance_advisories
                        .push((planned.name.clone(), CarryAdvisory::InstanceReadsUnknown));
                }
                if carried_instance && !sc.data_paths.is_empty() {
                    plan.instance_advisories.push((
                        planned.name.clone(),
                        CarryAdvisory::InstanceDataUnderVar {
                            paths: sc.data_paths.clone(),
                        },
                    ));
                }
                plan.planned.push(PlannedUnit {
                    name: planned.name.clone(),
                    action: planned.action,
                });
            }
            Err(reason) => also_declined.push((planned.name.clone(), planned.action, reason)),
        }
    }
    plan.declined.extend(also_declined);
    plan_default_target(snap, staged, presence.as_ref(), &mut plan);
    plan.mount_advisories = units
        .mount_findings
        .iter()
        .map(|finding| mount_advisory_lines(snap, staged, finding))
        .collect();
    plan.planned.extend(
        units
            .mount_findings
            .iter()
            .filter_map(|finding| renamed_enable(finding, staged))
            .map(|name| PlannedUnit {
                name,
                action: UnitAction::Enable,
            }),
    );
    let excluded = excluded_install_files(units, staged);
    let advise = |unit: &UnitName, files: &[String], lines: Vec<String>| match excluded
        .get(unit)
        .filter(|_| !files.is_empty())
    {
        Some(paths) => FindingAdvisory {
            lines: vec![install_omitted_line(unit, paths)],
            not_applied: paths.clone(),
        },
        None => FindingAdvisory {
            lines,
            not_applied: Vec::new(),
        },
    };
    plan.link_advisories = units
        .manual_links
        .iter()
        .map(|link| {
            advise(
                compared_unit(link),
                &link.install_files,
                manual_link_lines(snap, staged, link),
            )
        })
        .collect();
    plan.undetermined_advisories = units
        .undetermined_installs
        .iter()
        .map(|record| {
            advise(
                &record.unit,
                &record.install_files,
                undetermined_install_lines(record),
            )
        })
        .collect();
    plan.image_packages = presence.map(|p| p.packages);
    plan
}

/// Rule 5's file-half reason for a default target, restated for
/// `set-default`: [`rule_5_file`]'s `InstallEvidenceChanged` speaks of
/// `[Install]`, which `set-default` never reads. Every other reason is
/// kept.
fn set_default_reason(reason: OmissionReason) -> OmissionReason {
    let OmissionReason::InstallEvidenceChanged { path, how } = reason else {
        return reason;
    };
    match how {
        EvidenceChange::Missing => OmissionReason::DefaultTargetFileNotStaged { path },
        EvidenceChange::Extra => OmissionReason::DefaultTargetFileStaged { path },
        EvidenceChange::Variants => OmissionReason::DefaultTargetFileVariants { path },
    }
}

/// The included default target (§ 10.5), held to rule 5 as any row is:
/// the file half ([`rule_5_file`]), then, for a `Vendor` target, the
/// package half (the presence tiers). `set-default` reads no `[Install]`,
/// so rule 5's drop-in half has nothing to compare, and no other rule
/// applies to it. A target that passes is `default_target`; one that fails
/// is `default_target_declined` with the reason, the file half's
/// restated by [`set_default_reason`].
fn plan_default_target(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    presence: Option<&Presence<'_>>,
    plan: &mut UnitPlan,
) {
    let Some(default) = snap
        .units
        .as_ref()
        .and_then(|units| units.default_target.as_ref())
        .filter(|default| default.disposition.is_included())
    else {
        return;
    };
    let name = default.target.name().clone();
    let unit = CarriedUnit::from(default.target.clone());
    if let Err(reason) = rule_5_file(snap, &unit, staged) {
        plan.default_target_declined = Some((name, set_default_reason(reason)));
        return;
    }
    match presence
        .filter(|_| needs_its_package(&unit))
        .map(|p| p.decide(&unit))
    {
        Some(PresenceDecision::Omit(reason)) => {
            plan.default_target_declined = Some((name, reason));
            return;
        }
        Some(PresenceDecision::Emit(advisory_reasons)) => {
            plan.advisories
                .extend(
                    advisory_reasons.map(|(owning_package, reasons)| ServiceAdvisory {
                        unit: name.as_unit_name().clone(),
                        owning_package,
                        reasons,
                    }),
                );
        }
        None => {}
    }
    plan.default_target = Some(PlannedTarget { name });
}

// ---------------------------------------------------------------------------
// Rule 7, `Also=` members
// ---------------------------------------------------------------------------

/// Rule 7 (§ 10.2), for a row that passed rules 1 to 6: an `enable` or
/// `disable` whose `also` list is not empty is never carried in a fleet
/// aggregate ([`AlsoWhy::FleetAggregate`], naming every member), and on a
/// single host is carried only when three conditions hold, the first that
/// fails giving the [`AlsoWhy`]. `rows` is every state change by name, and
/// `carried` every row that passed rules 1 to 6, with its verb.
///
/// 1. Every member's links match the verb: `Installed` or `Inert` for
///    `enable`, `Unlinked` or `Inert` for `disable`.
/// 2. A member with a row is carried with the same verb; a member with no
///    row is not an instance under `enable` nor a protected unit under
///    `disable`.
/// 3. Neither the unit nor any member has an install file in the snapshot
///    ([`install_file_in_snapshot`]), staged or excluded.
///
/// The reason names the first member, in `also` order, that fails the
/// condition, and lists every member failing it: one group per link value
/// or cause, in `also` order within a group, the first member's group
/// first.
fn rule_7_also(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    sc: &UnitStateChange,
    action: UnitAction,
    rows: &BTreeMap<&UnitName, &UnitStateChange>,
    carried: &BTreeMap<&UnitName, UnitAction>,
) -> Result<(), OmissionReason> {
    if action == UnitAction::Mask || sc.also.is_empty() {
        return Ok(());
    }
    let declined = |member: &UnitName,
                    why: AlsoWhy,
                    named: Vec<UnitName>,
                    further: Option<Box<(AlsoWhy, Vec<UnitName>)>>,
                    add: Vec<UnitName>| {
        OmissionReason::AlsoMember {
            member: member.clone(),
            why,
            verb: action,
            named,
            further,
            undo: Box::new(also_undo(staged, sc, action, &add, rows)),
            add,
        }
    };
    // The members failing a condition, grouped by `fails`' reason, the
    // group of the first failing member first; that member is the reason's
    // `member`. A condition fails at most two ways, so there are at most
    // two groups.
    let failing = |fails: &dyn Fn(&AlsoMember) -> Option<AlsoWhy>, add: Vec<UnitName>| {
        let mut groups: Vec<(AlsoWhy, Vec<UnitName>)> = Vec::new();
        for m in &sc.also {
            if let Some(why) = fails(m) {
                match groups.iter_mut().find(|(seen, _)| *seen == why) {
                    Some((_, names)) => names.push(m.unit.clone()),
                    None => groups.push((why, vec![m.unit.clone()])),
                }
            }
        }
        let mut groups = groups.into_iter();
        if let Some((why, named)) = groups.next()
            && let Some(member) = named.first().cloned()
        {
            return Err(declined(
                &member,
                why,
                named,
                groups.next().map(Box::new),
                add,
            ));
        }
        Ok(())
    };
    // A fleet aggregate is always an advisory (§ 12): its evidence may lack
    // another host's install files, so no condition can be established.
    if snap.aggregate_meta.is_some()
        && let Some(first) = sc.also.first()
    {
        let every = sc.also.iter().map(|m| m.unit.clone()).collect();
        return Err(declined(
            &first.unit,
            AlsoWhy::FleetAggregate,
            every,
            None,
            Vec::new(),
        ));
    }
    let (matching, opposite) = match action {
        UnitAction::Enable => (MemberLinks::Installed, MemberLinks::Unlinked),
        UnitAction::Disable | UnitAction::Mask => (MemberLinks::Unlinked, MemberLinks::Installed),
    };
    let members_where = |test: &dyn Fn(&AlsoMember) -> bool| -> Vec<UnitName> {
        sc.also
            .iter()
            .filter(|m| test(m))
            .map(|m| m.unit.clone())
            .collect()
    };

    // Condition 1.
    failing(
        &|m| {
            (m.links != matching && m.links != MemberLinks::Inert)
                .then_some(AlsoWhy::LinksDiffer(m.links))
        },
        members_where(&|m| m.links == opposite),
    )?;

    // Condition 2.
    let own_rule = |m: &AlsoMember| -> Option<AlsoWhy> {
        if rows.contains_key(&m.unit) {
            return (carried.get(&m.unit) != Some(&action)).then_some(AlsoWhy::RowNotCarried);
        }
        let needs_row = match action {
            UnitAction::Enable => m.unit.instance().is_some(),
            UnitAction::Disable | UnitAction::Mask => target_needs_unit(m.unit.as_str(), action),
        };
        needs_row.then_some(AlsoWhy::NeedsOwnRow)
    };
    failing(&own_rule, Vec::new())?;

    // Condition 3.
    let own = install_file_in_snapshot(snap, staged, sc.unit().name(), &sc.vendor_drop_ins)
        .map(|path| (sc.unit().name(), &sc.also[0].unit, path));
    let file = own.or_else(|| {
        sc.also.iter().find_map(|m| {
            let mut vendor = m.vendor_drop_ins.clone();
            if let Some(row) = rows.get(&m.unit) {
                vendor.extend(row.vendor_drop_ins.iter().cloned());
            }
            install_file_in_snapshot(snap, staged, &m.unit, &vendor)
                .map(|path| (&m.unit, &m.unit, path))
        })
    });
    if let Some((of, member, path)) = file {
        return Err(declined(
            member,
            AlsoWhy::InstallFile { path },
            vec![of.clone()],
            None,
            Vec::new(),
        ));
    }
    Ok(())
}

/// What the lines of the verb undoing `action` would do for the members in
/// `add` ([`AlsoUndo`]), § 10.3's refused ones left out, since they get no
/// line.
///
/// A member with a row has every unit its own `Also=` reaches recorded in
/// it. One with none, such as a disabled unit at its preset, has no such
/// record. Then only the file the export writes at the member's own name in
/// [`ETC_UNIT_DIR`] is read, as a local unit has: systemd loads that file,
/// and nothing takes back an `Also=` in it. A drop-in or a template's file
/// can be hidden by another, so a name in one shows nothing here. The
/// file's silence shows nothing either, since a drop-in can add a name.
fn also_undo(
    staged: &StagedWrites<'_>,
    sc: &UnitStateChange,
    action: UnitAction,
    add: &[UnitName],
    rows: &BTreeMap<&UnitName, &UnitStateChange>,
) -> AlsoUndo {
    // A masked row's `[Install]` was not read, and systemd does not load a
    // masked unit's file.
    let masked = |row: &UnitStateChange| row.current_state() == UnitState::Masked;
    let named_by = |name: &UnitName| -> Vec<UnitName> {
        match rows.get(name) {
            Some(row) if masked(row) => Vec::new(),
            Some(row) => row.also.iter().map(|m| m.unit.clone()).collect(),
            None => Destination::new(&etc_unit_path(name))
                .ok()
                .and_then(|path| staged.writes.get(&path))
                .map(|write| install_also_names(&write.content))
                .unwrap_or_default(),
        }
    };
    let (mut leads_back, mut not_recorded) = (Vec::new(), Vec::new());
    let mut disturbs = false;
    let opposite = opposite_verb(action);
    for member in add
        .iter()
        .filter(|member| !target_needs_unit(member.as_str(), opposite))
    {
        let mut reached = BTreeSet::from([member.clone()]);
        let mut pending = vec![member.clone()];
        while let Some(name) = pending.pop() {
            for next in named_by(&name) {
                if reached.insert(next.clone()) {
                    pending.push(next);
                }
            }
        }
        if reached.contains(sc.unit().name()) {
            leads_back.push(member.clone());
        }
        if rows.get(member).is_none_or(|row| masked(row)) {
            not_recorded.push(member.clone());
        }
        disturbs |= reached.iter().any(|name| {
            !add.contains(name)
                && !sc
                    .also
                    .iter()
                    .any(|m| m.unit == *name && m.links == MemberLinks::Inert)
        });
    }
    if !leads_back.is_empty() {
        AlsoUndo::LeadsBack(leads_back)
    } else if disturbs {
        AlsoUndo::Disturbs
    } else if !not_recorded.is_empty() {
        AlsoUndo::NotRecorded(not_recorded)
    } else {
        AlsoUndo::Settles
    }
}

/// The first file the snapshot holds, staged or excluded, that is an
/// install file for `name` (§ 10.2 "Install files"): a unit file at
/// `/etc/systemd/system/<name>` or, for an instance, at its template's
/// name; or a drop-in systemd reads ([`systemd_reads_drop_in`]) directly
/// in one of [`install_drop_in_dirs`] that holds an `[Install]` section or
/// has one of `vendor_drop_ins`' file names. Config entries, then drop-in rows, then the files the export
/// writes, each by [`Destination`]; a path that does not parse is none.
fn install_file_in_snapshot(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    name: &UnitName,
    vendor_drop_ins: &[String],
) -> Option<String> {
    let template = name.instance().map(|parts| parts.template());
    let unit_files: Vec<Destination> = std::iter::once(etc_unit_path(name))
        .chain(template.map(|t| format!("{ETC_UNIT_DIR}/{}", t.as_str())))
        .filter_map(|path| Destination::new(&path).ok())
        .collect();
    let dirs: Vec<Destination> = install_drop_in_dirs(name)
        .iter()
        .filter_map(|dir| Destination::new(dir).ok())
        .collect();
    let is_install_file = |path: &str, content: &str| {
        let Ok(dest) = Destination::new(path) else {
            return false;
        };
        unit_files.contains(&dest)
            || dirs.iter().any(|dir| {
                dest.as_str()
                    .strip_prefix(dir.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
                    .is_some_and(|file| {
                        !file.contains('/')
                            && systemd_reads_drop_in(file)
                            && (holds_install_section(content)
                                || vendor_drop_ins.iter().any(|vendor| vendor == file))
                    })
            })
    };
    let config = snap
        .config
        .iter()
        .flat_map(|c| &c.files)
        .map(|f| (f.path.as_str(), f.content.as_str()));
    let drop_ins = snap
        .units
        .iter()
        .flat_map(|u| &u.drop_ins)
        .map(|d| (d.path.as_str(), d.content.as_str()));
    let writes = staged
        .writes
        .iter()
        .map(|(dest, write)| (dest.as_str(), write.content.as_ref()));
    config
        .chain(drop_ins)
        .chain(writes)
        .find(|(path, content)| is_install_file(path, content))
        .map(|(path, _)| path.to_owned())
}

/// The unit whose `[Install]` a link's `install_files` belong to: `unit`
/// for a link, `parent` for relation `Also` (§ 6.6).
fn compared_unit(link: &ManualLink) -> &UnitName {
    match link.relation {
        LinkRelation::Also => &link.parent,
        LinkRelation::Wants
        | LinkRelation::Requires
        | LinkRelation::Upholds
        | LinkRelation::Alias => &link.unit,
    }
}

/// For each unit with an install-difference link or an undetermined
/// install record, the install files those name that `staged` does not
/// write, in first-named order: one that does not parse as a
/// [`Destination`] counts as not staged (§ 6.7). Units with none are left
/// out.
fn excluded_install_files(
    units: &inspectah_core::types::units::UnitSection,
    staged: &StagedWrites<'_>,
) -> BTreeMap<UnitName, Vec<String>> {
    let mut excluded: BTreeMap<UnitName, Vec<String>> = BTreeMap::new();
    let named = units
        .manual_links
        .iter()
        .map(|link| (compared_unit(link), &link.install_files))
        .chain(
            units
                .undetermined_installs
                .iter()
                .map(|record| (&record.unit, &record.install_files)),
        );
    for (unit, files) in named {
        for path in files.iter().filter(|path| !is_staged(staged, path)) {
            let paths = excluded.entry(unit.clone()).or_default();
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
    }
    excluded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flatpak_service_constant_is_a_unit_name() {
        assert_eq!(flatpak_service_unit().as_str(), FLATPAK_SERVICE);
    }

    /// Each manual follow-up line, in full: the reason, then what to do,
    /// as a second sentence. No em dash: the line is generated text in
    /// the Containerfile the operator reads.
    #[test]
    fn each_manual_follow_up_line_reads_as_two_sentences() {
        let package = |state, source_repo: &str| PackageEntry {
            name: "tool".into(),
            arch: "x86_64".into(),
            state,
            source_repo: source_repo.into(),
            ..Default::default()
        };
        for (pkg, expected) in [
            (
                package(PackageState::LocalInstall, ""),
                "# TODO: 'tool.x86_64' was installed locally (state: local_install). \
                 Provide a .rpm or custom repo.",
            ),
            (
                package(PackageState::NoRepo, ""),
                "# TODO: 'tool.x86_64' has no repository source (state: no_repo). \
                 Provide a .rpm or custom repo.",
            ),
            (
                package(PackageState::Added, ""),
                "# TODO: 'tool.x86_64' has no recorded repository source. Verify how to \
                 reinstall it in the image.",
            ),
        ] {
            assert_eq!(
                manual_follow_up_line(&pkg).as_deref(),
                Some(expected),
                "{:?}",
                pkg.state
            );
        }
    }
}
