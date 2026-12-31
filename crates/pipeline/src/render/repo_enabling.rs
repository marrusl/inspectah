//! Export-time proof for repo-enabling packages.
//!
//! A repo-enabling package carries the repository definition that an
//! enabled repo on the source host served it from. The scan records those
//! sections in `repo_enabling_from`: **non-empty means the host's repos
//! proved they serve it by name**, and that is the one source for that
//! fact. Nothing here re-derives it from a name suffix, from
//! `repoless_annotation`'s text, or from anything else.
//!
//! What this module adds is the half the scan could not know. Includes are
//! a refine decision made after the scan, so between classification and
//! render a serving section can be dropped from the export, carried with
//! `enabled=0`, or left without the key it names -- and the package's own
//! repo files can be dropped out from under it. When no proof survives,
//! the package is demoted to the repo-less rendering rather than installed
//! by name from a definition the export does not carry.
//!
//! **Non-empty is therefore no longer the same as "will install by
//! name".** A demoted package keeps `repo_enabling_from` -- what the host
//! proved did not stop being true -- and gains a `repoless_annotation`
//! beside it. The two fields answer different questions and the pair is
//! the state the renderer and the refine view both read:
//! [`repo_enabling_export`] is the only thing that decides which.

use std::collections::{BTreeMap, BTreeSet};

use inspectah_core::repo_ownership::{OwnedKind, repo_ownership, repo_ownership_with};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::VariantSelection;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::repo::{
    self as repo, RepoId, RepoParses, RepoSectionDef, SectionId, parse_repo_sections,
    section_spelling,
};
use inspectah_core::types::rpm::{PackageEntry, RpmSection};
use inspectah_core::types::verified_upload::VerifiedUploads;

use super::repoless::InstallRepos;

/// Where a `.repo` file lives.
const YUM_REPOS_DIR: &str = "/etc/yum.repos.d/";

/// Directories whose contents make up the repository definition an export
/// carries, mirroring the set the scan classified over.
const REPO_CONFIG_DIRS: [&str; 2] = [YUM_REPOS_DIR, "/etc/pki/rpm-gpg/"];

/// What a `.repo` file is named.
const REPO_FILE_SUFFIX: &str = ".repo";

/// What the Containerfile and the projection name when a package loses
/// the route it installed by on the source host: a repo-enabling package
/// its proof ([`serving_loss`]), or any other package its repo
/// ([`lost_route_loss`]).
pub(crate) struct ServingLoss {
    /// The serving section the export no longer provides.
    pub id: RepoId,
    /// The repo whose re-inclusion in refine serves the package again
    /// ([`toggle_restores`]). `None` when no repo switch refine offers
    /// would: the advice that names one is dropped rather than invented.
    pub restore: Option<Restore>,
}

/// A repo switch that restores a package's route.
pub(crate) struct Restore {
    /// The repo, spelled as its section is.
    pub repo: String,
    /// Its switch is a full one, which also re-includes its packages; a
    /// carriage-only switch brings back its files and keys alone
    /// ([`control`]).
    pub cascades: bool,
}

/// The export-time status of one package's repo-enabling proof.
pub(crate) enum RepoEnablingExport {
    /// `repo_enabling_from` is empty: the package is not repo-enabling.
    NotEnabling,
    /// A serving section survives the export, and every repo file and key
    /// the package itself provides is still included.
    Served,
    /// No proof survives. The package installs from a repo definition this
    /// export does not carry; [`serving_loss`] says what would restore it.
    Lost,
}

/// Decide whether `pkg`'s repo-enabling proof survives this export.
///
/// A serving id survives when the definition dnf uses for it among the
/// repo files the build has when it installs ([`InstallRepos::effective`]:
/// the first file in dnf's read order, with the content the export
/// stages) is *enabled*, has a *source*, and is *keyed* (every key dnf
/// needs for it is a key the image has, [`serves`]). Another file
/// defining the
/// same id does not count: dnf drops it as "listed more than once". The
/// files and keys the package itself owns are checked too: a dropped
/// `epel.repo` leaves nothing to install from even when another file
/// still defines the serving section.
pub(crate) fn repo_enabling_export(
    rpm: &RpmSection,
    repos: &InstallRepos,
    pkg: &PackageEntry,
) -> RepoEnablingExport {
    if pkg.repo_enabling_from.is_empty() {
        return RepoEnablingExport::NotEnabling;
    }
    if dropped_owned_path(rpm, pkg).is_some() {
        return RepoEnablingExport::Lost;
    }
    if pkg.repo_enabling_from.iter().any(|id| {
        repos
            .effective(id)
            .is_some_and(|sec| serves(rpm, repos, &sec))
    }) {
        RepoEnablingExport::Served
    } else {
        RepoEnablingExport::Lost
    }
}

/// What to name for `pkg`, a package whose proof this export lost
/// ([`RepoEnablingExport::Lost`]): its first serving id, and the first
/// repo whose re-inclusion in refine would serve it again.
///
/// **The advice names only a control refine offers.** The repo toggle is
/// the one control for a repo's `.repo` file and the keys it names: their
/// Configuration Files rows, where the config walk records one, are
/// read-only inventory decided under Repositories. What brings a repo
/// file and its keys back is the repo toggle, which also re-includes the
/// repo's packages.
/// So the candidates are repos, each judged by doing what the toggle
/// does ([`toggle_restores`]), in this order:
///
/// 1. the serving ids, in `repo_enabling_from` order, spelled as a
///    captured section spells them;
/// 2. the sections the package's own repo files define, sorted: a dropped
///    `vendor.repo` comes back only with a repo it defines.
///
/// Each must be a repo whose switch can bring back what it owns
/// ([`control`]): a full switch, or a carriage-only one, which a distro
/// repo such as a `company.repo`'s `[baseos]` has. `None` only for a
/// package that is not repo-enabling or a snapshot with no RPM section,
/// neither of which can lose a proof.
///
/// Separate from the verdict because answering it re-stages the export
/// once per candidate, which only the advice needs.
pub(crate) fn serving_loss(snap: &InspectionSnapshot, pkg: &PackageEntry) -> Option<ServingLoss> {
    let rpm = snap.rpm.as_ref()?;
    let first_id = pkg.repo_enabling_from.first()?;
    let spellings: Vec<String> = rpm
        .selected_repo_files()
        .flat_map(|f| parse_repo_sections(&f.content))
        .map(|s| s.id.as_str().to_owned())
        .collect();
    let serving = pkg.repo_enabling_from.iter().filter_map(|id| {
        section_spelling(spellings.iter().map(String::as_str), id.as_str()).map(str::to_owned)
    });
    let owned_paths: Vec<&str> = rpm
        .file_ownership
        .iter()
        .filter(|entry| entry.package_name == pkg.name)
        .flat_map(|entry| entry.paths.iter().map(String::as_str))
        .collect();
    let owned: BTreeSet<String> = rpm
        .selected_repo_files()
        .filter(|f| owned_paths.contains(&f.path.as_str()))
        .flat_map(|f| parse_repo_sections(&f.content))
        .map(|s| s.id.as_str().to_owned())
        .collect();
    let parses = RepoParses::new();
    let restore = first_restoring(snap, &parses, serving.chain(owned), |proposed| {
        // Repo loss only, which no upload changes.
        let repos = InstallRepos::of(proposed, &VerifiedUploads::new());
        proposed.rpm.as_ref().is_some_and(|rpm| {
            matches!(
                repo_enabling_export(rpm, &repos, pkg),
                RepoEnablingExport::Served
            )
        })
    });
    Some(ServingLoss {
        id: first_id.clone(),
        restore,
    })
}

/// What to name for a package whose route is `section`, a section the
/// build cannot install it from ([`InstallRepos::lost_route`]): that
/// repo, when its switch brings the route back, judged by the same
/// route-loss decision ([`InstallRepos::is_lost`]) over the export as the
/// switch would leave it. A route's loss depends on the section alone, so
/// every package on it gets the same answer, and a caller asks once per
/// exact section. Repo files are read from `parses`.
pub(crate) fn lost_route_loss(
    snap: &InspectionSnapshot,
    section: &SectionId,
    parses: &RepoParses,
) -> ServingLoss {
    let restore = first_restoring(snap, parses, [section.as_str().to_owned()], |proposed| {
        // Repo loss only, which no upload changes.
        !InstallRepos::with_parses(proposed, &VerifiedUploads::new(), parses).is_lost(section)
    });
    ServingLoss {
        id: RepoId::new(section.as_str()),
        restore,
    }
}

/// The first of `candidates`, without repeats, whose switch refine offers
/// ([`control`]) and whose re-inclusion makes `restored` true of the
/// export ([`toggle_restores`]). Repo files are read from `parses`.
fn first_restoring(
    snap: &InspectionSnapshot,
    parses: &RepoParses,
    candidates: impl IntoIterator<Item = String>,
    restored: impl Fn(&InspectionSnapshot) -> bool,
) -> Option<Restore> {
    let rpm = snap.rpm.as_ref()?;
    let sections = RepoSections::of(rpm, parses);
    let mut tried: BTreeSet<String> = BTreeSet::new();
    candidates
        .into_iter()
        .filter(|repo| tried.insert(repo.clone()))
        .filter_map(|repo| {
            control(rpm, &sections, &repo).map(|cascades| Restore { repo, cascades })
        })
        .find(|restore| toggle_restores(snap, &restore.repo, &restored))
}

/// Every section the snapshot's repo files define, each file parsed once,
/// with the definition the host's dnf uses for each exact spelling
/// ([`repo::effective_sections`]). [`control`] asks this for every
/// candidate and every owner section; asking [`repo::toggleable`] per
/// section re-parses every file each time, which is quadratic in a large
/// file such as a subscribed host's `redhat.repo`.
struct RepoSections<'a> {
    effective: BTreeMap<SectionId, (&'a str, RepoSectionDef)>,
    /// Where the files were read from, so [`control`]'s ownership map
    /// reads the same parses.
    parses: &'a RepoParses,
}

impl<'a> RepoSections<'a> {
    fn of(rpm: &'a RpmSection, parses: &'a RepoParses) -> Self {
        Self {
            effective: repo::effective_sections(rpm.selected_repo_files().flat_map(|f| {
                parses
                    .sections(&f.content)
                    .to_vec()
                    .into_iter()
                    .map(move |sec| (f.path.as_str(), f.content.as_str(), sec))
            })),
            parses,
        }
    }

    /// Every exact spelling any repo file defines.
    fn spellings(&self) -> impl Iterator<Item = &str> {
        self.effective.keys().map(SectionId::as_str)
    }

    /// [`repo::toggleable`] over these sections: the section spelled as
    /// [`section_spelling`] picks for `repo`, judged by core's
    /// [`repo::toggleable_definition`].
    fn toggleable(&self, repo: &str) -> bool {
        section_spelling(self.spellings(), repo)
            .and_then(|spelling| self.effective.get(&SectionId::new(spelling)))
            .is_some_and(|(_, def)| repo::toggleable_definition(repo, def))
    }
}

/// Whether dnf can install a package by name from `sec`, the definition
/// it uses for a section when the package phase installs: enabled, with a
/// source to fetch from (`baseurl`, `metalink` or `mirrorlist` left
/// defined), and every key dnf needs for it in the image
/// ([`RepoSectionDef::required_keys`]: every key it names, unless the
/// host turned signature checking off for it in the options the build's
/// dnf reads, [`InstallRepos::dnf`], and then none). An enabled
/// copy of the section with no source cannot supply the package,
/// whichever file it sits in. The repo-enabling proof and the route-loss
/// decision (`repoless::route_lost`) both read it.
pub(crate) fn serves(rpm: &RpmSection, repos: &InstallRepos, sec: &RepoSectionDef) -> bool {
    sec.enabled && sec.has_source && keys_included(rpm, repos, sec.required_keys(repos.dnf()))
}

/// The switch refine gives `repo` that can bring back what it owns, if
/// any: `Some(true)` for a full switch, which also cascades to its
/// packages (core's [`repo::toggleable`] over the snapshot's repo files,
/// read from `sections`), `Some(false)` for a carriage-only one. The repo ownership spec's § 5.2,
/// both clauses, as refine's `RepoState` computes them:
///
/// 1. a repo that is not toggleable has a carriage-only switch when it
///    owns a carriable entry and can keep one: the host enabled it in a
///    file that defines it, or a package is attributed to it, by exact
///    spelling first ([`section_spelling`]);
/// 2. and also when it owns a carriable entry that no owner with a full
///    switch or a switch from the first clause owns, such as a file whose
///    every section the host disabled.
fn control(rpm: &RpmSection, sections: &RepoSections<'_>, repo: &str) -> Option<bool> {
    if sections.toggleable(repo) {
        return Some(true);
    }
    let ownership = repo_ownership_with(rpm, sections.parses);
    let carriable: BTreeSet<Destination> = [
        (OwnedKind::RepoFile, &rpm.repo_files),
        (OwnedKind::GpgKey, &rpm.gpg_keys),
    ]
    .into_iter()
    .flat_map(|(kind, list)| list.iter().map(move |entry| (kind, entry)))
    .filter(|(kind, entry)| ownership.carriable(*kind, entry))
    .filter_map(|(_, entry)| Destination::new(&entry.path).ok())
    .collect();
    let carriable_owned = |section: &SectionId| -> Vec<Destination> {
        ownership
            .owned_by(section)
            .into_iter()
            .filter(|d| carriable.contains(*d))
            .cloned()
            .collect()
    };
    let attributed: BTreeSet<&str> = rpm
        .packages_added
        .iter()
        .filter_map(|p| section_spelling(sections.spellings(), &p.source_repo))
        .collect();
    let first_clause = |section: &SectionId| {
        sections.toggleable(section.as_str())
            || (!carriable_owned(section).is_empty()
                && (attributed.contains(section.as_str())
                    || ownership
                        .entries()
                        .flat_map(|(_, e)| &e.owners)
                        .any(|o| o.section == *section && o.enabled)))
    };
    let section = SectionId::new(repo);
    let owned = carriable_owned(&section);
    if owned.is_empty() {
        return None;
    }
    if first_clause(&section) {
        return Some(false);
    }
    let orphaned = owned.iter().any(|dest| {
        ownership
            .get(dest)
            .is_some_and(|e| e.owners.iter().all(|o| !first_clause(&o.section)))
    });
    orphaned.then_some(false)
}

/// Whether re-including `repo` in refine makes `restored` true of the
/// export re-staged as the toggle leaves it: every carriable repo file and
/// key that exact section owns included (`RepoOwnership::carriable`:
/// owned, not locked, not a default repo file, a rejected key or a key the
/// base image ships). The caller says what restored means: a repo-enabling
/// package's proof served again, or a lost route carried again.
///
/// Re-staging, rather than adding files to the current set, is what keeps
/// the advice honest: a repo whose file is disabled, shadowed by one dnf
/// reads earlier, or withheld by the stager (a config entry at
/// `a.repo/stray` withholds both it and `a.repo`), or one that leaves a
/// file the package owns dropped, would not recover the proof, and advice
/// naming it would send the operator in a circle. The packages the toggle
/// also re-includes play no part in the proof.
fn toggle_restores(
    snap: &InspectionSnapshot,
    repo: &str,
    restored: impl Fn(&InspectionSnapshot) -> bool,
) -> bool {
    let mut proposed = snap.clone();
    let Some(rpm) = proposed.rpm.as_mut() else {
        return false;
    };
    // The include arm's rule: every carriable entry the repo owns.
    let ownership = repo_ownership(rpm);
    let owned: Vec<Destination> = ownership
        .owned_by(&SectionId::new(repo))
        .into_iter()
        .cloned()
        .collect();
    for (kind, list) in [
        (OwnedKind::RepoFile, &mut rpm.repo_files),
        (OwnedKind::GpgKey, &mut rpm.gpg_keys),
    ] {
        for entry in list.iter_mut() {
            let at_owned = Destination::new(&entry.path).is_ok_and(|d| owned.contains(&d));
            // A fleet path's include is carried by its selected variant.
            let alternative = entry.variant_selection == VariantSelection::Alternative;
            if at_owned && !alternative && ownership.carriable(kind, entry) {
                entry.disposition = Disposition::included();
            }
        }
    }
    restored(&proposed)
}

/// Whether every `gpgkey=file://` path a section names is a key the image
/// has when the package phase installs: one the GPG Keys section copies
/// ([`InstallRepos::copies_key`]: included, and actually staged, so a key
/// the stager withholds or refuses does not count), or one the base image
/// ships ([`RepoFile::shipped_by_base`]). A path written with dnf variables
/// names the key the scan recorded at the expanded path
/// ([`RepoFile::is_key_named_by`]).
///
/// Shared with `repoless::disabled_repo_install`: a section dnf cannot
/// verify packages from is no more installable from a disabled repo than
/// from a repo-enabling one.
///
/// [`RepoFile::is_key_named_by`]: inspectah_core::types::rpm::RepoFile::is_key_named_by
/// [`RepoFile::shipped_by_base`]: inspectah_core::types::rpm::RepoFile::shipped_by_base
pub(crate) fn keys_included<'a>(
    rpm: &RpmSection,
    repos: &InstallRepos,
    mut paths: impl Iterator<Item = &'a str>,
) -> bool {
    paths.all(|path| {
        rpm.gpg_keys.iter().any(|k| {
            k.is_key_named_by(path) && (k.shipped_by_base.is_some() || repos.copies_key(&k.path))
        })
    })
}

/// The first repo file or key the package provides that this export has
/// dropped, if any.
fn dropped_owned_path<'a>(rpm: &'a RpmSection, pkg: &PackageEntry) -> Option<&'a str> {
    let owned = rpm
        .file_ownership
        .iter()
        .find(|entry| entry.package_name == pkg.name)?;
    owned
        .paths
        .iter()
        .filter(|path| REPO_CONFIG_DIRS.iter().any(|dir| path.starts_with(dir)))
        .find(|path| {
            !rpm.repo_files
                .iter()
                .chain(rpm.gpg_keys.iter())
                .any(|f| f.path == **path && f.is_in_image())
        })
        .map(|path| path.as_str())
}

/// The basename of the `.repo` file this package provides, when the
/// export captured one.
///
/// `min()` is both the choice and the ordering: with several files there
/// is no "first" to prefer, and picking the least makes the answer a
/// property of the set rather than of the order the host listed them.
pub(crate) fn owned_repo_file_name<'a>(rpm: &'a RpmSection, pkg: &PackageEntry) -> Option<&'a str> {
    rpm.file_ownership
        .iter()
        .find(|entry| entry.package_name == pkg.name)?
        .paths
        .iter()
        .filter(|path| path.starts_with(YUM_REPOS_DIR) && path.ends_with(REPO_FILE_SUFFIX))
        .min()
        .and_then(|path| path.rsplit('/').next())
}

/// The repo-less annotation of a package whose route this export lost: a
/// repo-enabling package whose serving definition it no longer carries, or
/// any other package whose repo it no longer carries
/// ([`InstallRepos::lost_route`]). `None` when the route stands.
///
/// The package's disposition plays no part, so this is also what an
/// excluded package's annotation becomes once it is included
/// ([`demote_lost_routes`]).
pub fn lost_route_annotation(
    rpm: &RpmSection,
    repos: &InstallRepos,
    pkg: &PackageEntry,
) -> Option<String> {
    let id = match repo_enabling_export(rpm, repos, pkg) {
        RepoEnablingExport::Lost => pkg.repo_enabling_from.first()?.clone(),
        RepoEnablingExport::Served => return None,
        RepoEnablingExport::NotEnabling => RepoId::new(repos.lost_route(pkg)?.as_str()),
    };
    Some(format!(
        "No repo source: the repo that served {} ({id}) is not carried by this export",
        pkg.name
    ))
}

/// Annotate every included package whose route this export lost
/// ([`lost_route_annotation`]).
///
/// The annotation is what the refine view keys the upload control off, so
/// the demotion has to land on the projection rather than only in the
/// rendered Containerfile. Excluded packages are left alone: a package the
/// export is not installing has no route to lose. The route itself never
/// reads the annotation back ([`route_for`](super::repoless::route_for)),
/// so a demoted package renders the same FIXME as on a path that never
/// annotates it.
///
/// `repos` is [`InstallRepos::of`] this snapshot with no proved upload:
/// repo loss only, which no upload changes. The caller builds it so a
/// refine projection can share one build with
/// [`hold_owners_losing_a_repo`](super::not_carried::hold_owners_losing_a_repo).
/// The set reads the include decisions, the repo files and the staging,
/// never `repoless_annotation`, the one field this writes, so it stays
/// the snapshot's after the demotion.
pub fn demote_lost_routes(snap: &mut InspectionSnapshot, repos: &InstallRepos) {
    debug_assert!(
        repos.uploads().is_empty(),
        "repo loss is decided before any upload is proved"
    );
    let Some(rpm) = snap.rpm.as_mut() else {
        return;
    };
    let demoted: Vec<(usize, String)> = rpm
        .packages_added
        .iter()
        .enumerate()
        .filter(|(_, pkg)| pkg.disposition.is_included())
        .filter_map(|(i, pkg)| Some((i, lost_route_annotation(rpm, repos, pkg)?)))
        .collect();
    for (i, annotation) in demoted {
        rpm.packages_added[i].repoless_annotation = annotation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::rpm::RepoFile;

    /// A section's key counts as present when the export copies it or the
    /// base image ships it; an excluded key with no such reason does not.
    #[test]
    fn a_key_the_base_image_ships_is_present_in_the_image() {
        const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release";
        let cases = [
            ("copied", Disposition::included(), None, true),
            (
                "left to the base image",
                Disposition::excluded(),
                Some("redhat-release"),
                true,
            ),
            ("excluded", Disposition::excluded(), None, false),
        ];
        for (name, disposition, shipped_by_base, present) in cases {
            let snap = InspectionSnapshot {
                rpm: Some(RpmSection {
                    gpg_keys: vec![RepoFile {
                        path: KEY.into(),
                        disposition,
                        shipped_by_base: shipped_by_base.map(String::from),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            };
            let rpm = snap.rpm.as_ref().expect("an rpm section");
            assert_eq!(
                keys_included(
                    rpm,
                    &InstallRepos::of(&snap, &Default::default()),
                    [KEY].into_iter()
                ),
                present,
                "{name}"
            );
        }
    }

    /// dnf keeps the last `gpgkey=` of a reopened section, so a key an
    /// earlier block named and a later one replaced does not cost the
    /// package its proof.
    #[test]
    fn a_replaced_key_the_export_lacks_does_not_demote_the_package() {
        const CARRIED: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9";
        let rpm = RpmSection {
            repo_files: vec![RepoFile {
                path: "/etc/yum.repos.d/epel.repo".into(),
                content: format!(
                    "[epel]\nbaseurl=https://example.invalid/epel\n\
                     gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-gone\n\
                     [epel]\ngpgkey=file://{CARRIED}\n"
                ),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            gpg_keys: vec![RepoFile {
                path: CARRIED.into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let pkg = PackageEntry {
            name: "epel-release".into(),
            repo_enabling_from: vec![RepoId::new("epel")],
            disposition: Disposition::included(),
            ..Default::default()
        };
        let snap = InspectionSnapshot {
            rpm: Some(rpm),
            ..Default::default()
        };
        let rpm = snap.rpm.as_ref().expect("an rpm section");
        assert!(matches!(
            repo_enabling_export(rpm, &InstallRepos::of(&snap, &Default::default()), &pkg),
            RepoEnablingExport::Served
        ));
    }

    /// The annotation does not read the package's disposition: an excluded
    /// `epel-release` whose repo file is left out says what it will say
    /// once included.
    #[test]
    fn a_lost_route_is_annotated_whether_or_not_the_package_is_included() {
        let mut epel = repo_file(
            "/etc/yum.repos.d/epel.repo",
            "[epel]\nbaseurl=https://example.invalid/epel\n",
        );
        let annotation = |epel: &RepoFile, disposition: Disposition| {
            let snap = InspectionSnapshot {
                rpm: Some(RpmSection {
                    repo_files: vec![epel.clone()],
                    ..Default::default()
                }),
                ..Default::default()
            };
            let pkg = PackageEntry {
                name: "epel-release".into(),
                repo_enabling_from: vec![RepoId::new("epel")],
                disposition,
                ..Default::default()
            };
            lost_route_annotation(
                snap.rpm.as_ref().expect("an rpm section"),
                &InstallRepos::of(&snap, &Default::default()),
                &pkg,
            )
        };
        assert_eq!(annotation(&epel, Disposition::excluded()), None);
        epel.disposition = Disposition::excluded();
        for disposition in [Disposition::excluded(), Disposition::included()] {
            assert_eq!(
                annotation(&epel, disposition).as_deref(),
                Some(
                    "No repo source: the repo that served epel-release (epel) is not carried \
                     by this export"
                )
            );
        }
    }

    fn repo_file(path: &str, content: &str) -> RepoFile {
        RepoFile {
            path: path.into(),
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }
    }

    /// The parse-once lookup answers as core's per-section
    /// `repo::toggleable` does: an id defined in two files takes the
    /// definition dnf reads first, whichever order the snapshot lists
    /// them in; a case variant stands in only when it is the one any file
    /// defines; a distro id never cascades.
    #[test]
    fn repo_sections_toggleable_matches_the_per_section_lookup() {
        let rpm = RpmSection {
            repo_files: vec![
                repo_file(
                    "/etc/yum.repos.d/b.repo",
                    "[dup]\nenabled=1\n[epel]\nenabled=0\n[mixed]\nenabled=1\n\
                     [late]\nenabled=1\n[off]\nenabled=0\n",
                ),
                repo_file(
                    "/etc/yum.repos.d/a.repo",
                    "[dup]\nenabled=0\n[epel]\nenabled=1\n[Site]\nenabled=1\n\
                     [baseos]\nenabled=1\n[Mixed]\nenabled=1\n",
                ),
            ],
            ..Default::default()
        };
        let files: Vec<(&str, &str)> = rpm
            .repo_files
            .iter()
            .map(|f| (f.path.as_str(), f.content.as_str()))
            .collect();
        let parses = RepoParses::new();
        let sections = RepoSections::of(&rpm, &parses);
        let ids = [
            "dup",
            "DUP",
            "epel",
            "EPEL",
            "Site",
            "site",
            "SITE",
            "baseos",
            "BaseOS",
            "rhel-9-for-x86_64-baseos-rpms",
            "Mixed",
            "mixed",
            "MIXED",
            "late",
            "off",
            "missing",
        ];
        for id in ids {
            assert_eq!(
                sections.toggleable(id),
                repo::toggleable(files.iter().copied(), id),
                "{id}"
            );
        }
        // The fixture exercises both answers, not one.
        assert!(sections.toggleable("epel") && !sections.toggleable("dup"));
        let parsed: BTreeSet<String> = files
            .iter()
            .flat_map(|(_, content)| parse_repo_sections(content))
            .map(|sec| sec.id.as_str().to_owned())
            .collect();
        let spellings: BTreeSet<String> = sections.spellings().map(str::to_owned).collect();
        assert_eq!(spellings, parsed);
    }

    /// `control` parses each repo file a fixed number of times, however
    /// many sections own a file: asking `repo::toggleable` once per owner
    /// section re-parsed every file per section. Every section here is
    /// disabled, so the carriage-only clause asks about each owner of the
    /// file before it finds the file orphaned.
    #[test]
    fn control_parses_repo_files_a_fixed_number_of_times() {
        for sections in [10, 200] {
            let content: String = (0..sections)
                .map(|i| format!("[s{i}]\nenabled=0\nbaseurl=https://example.invalid/{i}\n"))
                .collect();
            let rpm = RpmSection {
                repo_files: vec![repo_file("/etc/yum.repos.d/vendor.repo", &content)],
                ..Default::default()
            };
            inspectah_core::types::repo::parse_count::reset();
            let parses = RepoParses::new();
            let index = RepoSections::of(&rpm, &parses);
            assert_eq!(control(&rpm, &index, "s0"), Some(false), "{sections}");
            // One parse, which the sections and the ownership map share.
            assert_eq!(
                inspectah_core::types::repo::parse_count::get(),
                1,
                "{sections} sections"
            );
        }
    }
}
