//! Effective `/var` backing at export (spec § 3.4).
//!
//! The snapshot verdict says what created a directory on the source
//! host. This module answers the different question the export has to
//! answer: does that creator reach the image? A creator "reaches the
//! image" only on proof; where the export has no proof either way the
//! outcome says so rather than guessing.
//!
//! The snapshot verdict is never rewritten — [`VarDirOutcome`] carries
//! it beside the outcome so the audit report and the view can show both.

use std::collections::{HashMap, HashSet};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::rpm::RpmSection;
use inspectah_core::types::storage::{
    ETC_TMPFILES_PREFIX, RUN_TMPFILES_PREFIX, USR_TMPFILES_PREFIX, VarDirBacking,
    declaring_unit_label,
};
use inspectah_core::types::verified_upload::VerifiedUploads;

use super::configtree::{Destination, StagedWrites, is_staged, staged_writes};
use super::unit_plan::{installs_on_its_own_route, pulled_in_by_included};

/// The directories a unit file can sit in and still be a unit file this
/// export can reason about.
///
/// The collector's grep is recursive over these two roots, so a file
/// matching `*.service` inside `multi-user.target.wants/`, a
/// `<unit>.service.d/` drop-in directory, or any other nested directory
/// reaches `declared_by` even though the system manager would never run
/// it as a unit. Matched against a path's parent exactly, because a
/// substring test does not work here and three rounds of narrowing one
/// proved it: `/systemd/` admitted user units, `/systemd/system/`
/// admitted `multi-user.target.wants/` links, and excluding those would
/// have admitted `.requires/` and drop-in `.d/` directories next. A unit
/// file lives at exactly `<unit-dir>/<name>` and is never nested, so an
/// exact parent match rules out every nested shape at once rather than
/// one per round.
const SYSTEM_UNIT_DIRS: [&str; 2] = ["/etc/systemd/system", "/usr/lib/systemd/system"];

/// The system unit directory whose files the export writes itself,
/// rather than carrying inside a package. Which of the two roots a
/// declaring path sits in decides whether an operator's include
/// decision or a package's carriage settles it.
const ETC_UNIT_DIR: &str = "/etc/systemd/system";

/// The `/var` paths the install `RUN`'s cleanup removes, as the shell
/// globs it passes to `rm -rf`. Only a trailing `*` is a glob. The
/// cleanup line and [`left_out_of_var_provisioning`] both read this list,
/// so a path the build deletes is never one `migrated-var.conf` creates.
pub const BUILD_REMOVED_VAR_PATHS: &[&str] =
    &["/var/log/dnf*", "/var/log/hawkey.log", "/var/log/rhsm"];

/// The `/var` trees the package manager and the services that use them
/// fill on their own: caches and dnf state. Nothing here is migrated
/// data, so `migrated-var.conf` creates nothing in them.
const BUILD_STATE_VAR_TREES: [&str; 2] = ["/var/cache", "/var/lib/dnf"];

/// Whether `migrated-var.conf` leaves the directory at `path` out (spec
/// § 7.9): it is in a cache or dnf state tree, or the install `RUN`
/// removes it or a directory above it. Applied beside the creator filter
/// ([`effective_var_backing`]), whose outcome it does not change.
///
/// Neither the base's `/var` nor its tmpfiles configuration is read: a
/// carried `/etc/tmpfiles.d` file overrides a base file of the same name
/// whole, so a path the base declares is no proof the image creates it.
pub fn left_out_of_var_provisioning(path: &str) -> bool {
    BUILD_STATE_VAR_TREES
        .iter()
        .any(|tree| is_at_or_under(path, tree))
        || BUILD_REMOVED_VAR_PATHS
            .iter()
            .any(|glob| removed_by_glob(path, glob))
}

/// Whether `path` is `root` or lies under it.
fn is_at_or_under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether `rm -rf <glob>` removes `path`: the glob's last component,
/// with a trailing `*` matching any suffix, names `path` or a directory
/// above it.
fn removed_by_glob(path: &str, glob: &str) -> bool {
    let Some((parent, last)) = glob.rsplit_once('/') else {
        return false;
    };
    let Some(rest) = path
        .strip_prefix(parent)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let name = rest.split('/').next().unwrap_or(rest);
    match last.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == last,
    }
}

/// What the export can say about one `/var` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveBacking {
    /// A creator the export carries already makes this directory.
    Carried,
    /// The export must make the directory itself. `lost` names the
    /// creator the source host had and this export does not carry, when
    /// the verdict named one.
    Provision { lost: Option<String> },
    /// The export can neither place the creator nor rule it out.
    Unresolved {
        creator: String,
        reason: UnresolvedReason,
    },
}

/// Why an outcome is [`EffectiveBacking::Unresolved`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnresolvedReason {
    /// No `rpm.file_ownership` entry names the tmpfiles.d fragment.
    UnownedFragment,
    /// The unit is neither a `config.files` entry nor RPM-owned.
    UnownedUnit,
    /// No baseline is known, so the target base package set is unknown.
    BaseUnknown,
}

impl UnresolvedReason {
    /// The clause the FIXME, the audit report, and the view's rationale
    /// all use, so one wording serves the three surfaces.
    pub fn reason_text(&self) -> &'static str {
        match self {
            Self::UnownedFragment => "no package owns that file",
            Self::UnownedUnit => "no package owns that unit",
            Self::BaseUnknown => "the target base package set is unknown",
        }
    }
}

/// One directory's source verdict beside the outcome the export reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarDirOutcome {
    pub path: String,
    pub source: Option<VarDirBacking>,
    pub outcome: EffectiveBacking,
}

/// Reconcile every `/var` directory's verdict against what the export
/// carries, in `storage.var_directories` order. `uploads` are the uploads
/// the export proved, which decide what installs from one
/// ([`export_install_set`]); the scan and the fleet merge pass an empty
/// map.
pub fn effective_var_backing(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> Vec<VarDirOutcome> {
    let Some(storage) = &snap.storage else {
        return Vec::new();
    };
    let evidence = Evidence::from_snapshot(snap, uploads);
    storage
        .var_directories
        .iter()
        .map(|d| VarDirOutcome {
            path: d.path.clone(),
            source: d.backing.clone(),
            outcome: classify(d.backing.as_ref(), &evidence),
        })
        .collect()
}

/// Whether the export carries the package a creator belongs to.
enum Carriage {
    Carried,
    Lost,
    Unknown,
}

/// Whether one unit file reaches the image, carrying the reason when
/// the export cannot tell.
enum UnitReach {
    Carried,
    Lost,
    Unresolved(UnresolvedReason),
}

/// The two sets the proof is made from (§ 3.4), plus the lookups that
/// place a creator in them.
struct Evidence<'a> {
    /// The stager's decision: an `/etc` fragment or unit file reaches the
    /// image when the export writes a file at its destination
    /// ([`is_staged`]), whatever section offered it and however its path
    /// is spelled. A file the stager withholds (a conflict) or refuses is
    /// not carried, whatever its row's include decision.
    staged: StagedWrites<'a>,
    /// Every path `rpm.file_ownership` names, to its owning package.
    file_owners: HashMap<&'a str, &'a str>,
    /// The names of the `packages_added` entries the export installs
    /// ([`export_install_set`]).
    install_set: HashSet<&'a str>,
    /// `None` means no base set is known, which is not the same as an
    /// empty one: membership cannot be ruled out either way.
    baseline: Option<HashSet<&'a str>>,
}

impl<'a> Evidence<'a> {
    fn from_snapshot(snap: &'a InspectionSnapshot, uploads: &VerifiedUploads) -> Self {
        let mut file_owners = HashMap::new();
        let mut install_set = HashSet::new();
        let mut baseline = None;
        if let Some(rpm) = &snap.rpm {
            for entry in &rpm.file_ownership {
                for path in &entry.paths {
                    file_owners
                        .entry(path.as_str())
                        .or_insert(entry.package_name.as_str());
                }
            }
            install_set = export_install_set(snap, rpm, uploads);
            baseline = rpm
                .baseline_package_names
                .as_ref()
                .map(|names| names.iter().map(String::as_str).collect());
        }

        Self {
            staged: staged_writes(snap),
            file_owners,
            install_set,
            baseline,
        }
    }

    /// Whether the unit file at `path` reaches the image.
    ///
    /// An `/etc` unit file is carried when the stager writes it: the
    /// export writes the file itself. A vendor unit file is carried with
    /// its package. `path` is read in normal form ([`Destination`]), so
    /// another spelling of a unit directory is that directory.
    fn unit_file_reach(&self, path: &str) -> UnitReach {
        let Ok(dest) = Destination::new(path) else {
            return UnitReach::Lost;
        };
        let Some((parent, _)) = dest.as_str().rsplit_once('/') else {
            return UnitReach::Lost;
        };
        if !SYSTEM_UNIT_DIRS.contains(&parent) {
            // Nested under a unit directory rather than in one: an
            // enablement link, a drop-in, or a file that merely ends in
            // `.service`. The system manager runs none of them, so a
            // directive in one creates nothing.
            return UnitReach::Lost;
        }
        if parent == ETC_UNIT_DIR {
            // The config walk records every admin-written unit file in
            // this directory, and a full shadow is a drop-in row, so the
            // stager's answer covers both.
            return if is_staged(&self.staged, dest.as_str()) {
                UnitReach::Carried
            } else {
                UnitReach::Lost
            };
        }
        match self.file_owners.get(dest.as_str()) {
            Some(package) => match self.carriage(package) {
                Carriage::Carried => UnitReach::Carried,
                Carriage::Lost => UnitReach::Lost,
                Carriage::Unknown => UnitReach::Unresolved(UnresolvedReason::BaseUnknown),
            },
            None => UnitReach::Unresolved(UnresolvedReason::UnownedUnit),
        }
    }

    /// A provider package is carried when it is in the exported install
    /// set or in the known target base, lost when a baseline is known
    /// and it is in neither, unknown when no baseline is known.
    fn carriage(&self, package: &str) -> Carriage {
        if self.install_set.contains(package) {
            return Carriage::Carried;
        }
        match &self.baseline {
            Some(baseline) if baseline.contains(package) => Carriage::Carried,
            Some(_) => Carriage::Lost,
            None => Carriage::Unknown,
        }
    }
}

/// The names of the `packages_added` entries the export installs:
/// the included ones it installs on their own route
/// ([`installs_on_its_own_route`]), and the ones a leaf or carried unit
/// owner it installs pulls in ([`pulled_in_by_included`]) whatever their own
/// disposition, since dnf installs those with the leaf.
///
/// Deliberately wider than the Containerfile's own install loop,
/// which also applies the leaf filter, `baseline_suppressed`, and
/// group-member suppression. Each of those three drops a package
/// that is in the built image anyway — a transitive dependency dnf
/// pulls in, one the base already has, one its group installs — so
/// counting them as carried is the correct answer, and the loop's
/// set would read a directory backed by a transitively installed
/// package as `Provision`.
///
/// The repo-enabling demotion is the one filter that removes a
/// package the image will not have, so it is applied here, to the
/// pulled-in packages as well as the included ones. An included one
/// that was uploaded installs from the upload, so the demotion does
/// not remove it.
///
/// Keyed by package name, because `/var` evidence and the ownership
/// plan's directory check name an owner by name (`file_ownership`,
/// `RpmOwned`). `pulled_in_by_included` answers in `name.arch` ids, so
/// an entry joins by its own `name.arch` and is stored by `name`.
pub(crate) fn export_install_set<'a>(
    snap: &'a InspectionSnapshot,
    rpm: &'a RpmSection,
    uploads: &VerifiedUploads,
) -> HashSet<&'a str> {
    let repos = super::repoless::InstallRepos::of(snap, uploads);
    let pulled_in = pulled_in_by_included(snap, &repos);
    rpm.packages_added
        .iter()
        .filter(|pkg| {
            // Installed on the route the Containerfile renders it by,
            // which already applies the repo-enabling demotion and its
            // upload recovery, or by dnf with the installed leaf that
            // needs it. A pulled-in repo-enabling package whose serving
            // repo the export dropped is demoted to a FIXME and never
            // installed.
            installs_on_its_own_route(rpm, &repos, pkg)
                || (pulled_in.contains(&format!("{}.{}", pkg.name, pkg.arch))
                    && !matches!(
                        super::repo_enabling::repo_enabling_export(rpm, &repos, pkg),
                        super::repo_enabling::RepoEnablingExport::Lost
                    ))
        })
        .map(|pkg| pkg.name.as_str())
        .collect()
}

/// The § 3.4 table, one arm per source backing.
fn classify(backing: Option<&VarDirBacking>, evidence: &Evidence) -> EffectiveBacking {
    // A directory with no verdict carries no creator to place, which is
    // what `Unbacked` means for the export.
    let Some(backing) = backing else {
        return EffectiveBacking::Provision { lost: None };
    };

    match backing {
        VarDirBacking::Unbacked => EffectiveBacking::Provision { lost: None },

        VarDirBacking::Tmpfiles { conf, .. } => {
            if conf.starts_with(RUN_TMPFILES_PREFIX) {
                // A runtime fragment is not image content, so the
                // directory is always the export's to make.
                EffectiveBacking::Provision {
                    lost: Some(conf.clone()),
                }
            } else if conf.starts_with(USR_TMPFILES_PREFIX) {
                match evidence.file_owners.get(conf.as_str()) {
                    Some(package) => from_carriage(evidence.carriage(package), conf),
                    None => EffectiveBacking::Unresolved {
                        creator: conf.clone(),
                        reason: UnresolvedReason::UnownedFragment,
                    },
                }
            } else {
                // An `/etc` fragment follows the stager and never the
                // provider: the export carries the file itself, when it
                // writes it. The collector reads no directory other than
                // the three, so this arm is the `/etc` one.
                debug_assert!(conf.starts_with(ETC_TMPFILES_PREFIX));
                if is_staged(&evidence.staged, conf) {
                    EffectiveBacking::Carried
                } else {
                    EffectiveBacking::Provision {
                        lost: Some(conf.clone()),
                    }
                }
            }
        }

        VarDirBacking::StateDirectory { declared_by }
        | VarDirBacking::CacheDirectory { declared_by }
        | VarDirBacking::LogsDirectory { declared_by } => classify_declarers(declared_by, evidence),

        VarDirBacking::RpmOwned { package } => from_carriage(evidence.carriage(package), package),
    }
}

/// Reconcile the unit files that declare a directory against what the
/// export carries.
///
/// The question is whether a unit file *that declares this directory*
/// reaches the image, which is not the question "is a unit of that
/// filename carried". A vendor unit of the same name as an excluded
/// `/etc` shadow is routinely carried while declaring nothing, and
/// reading its installation as proof is what called an excluded
/// full shadow's directory `Carried`.
fn classify_declarers(declared_by: &[String], evidence: &Evidence) -> EffectiveBacking {
    let mut unresolved: Option<UnresolvedReason> = None;
    for path in declared_by {
        match evidence.unit_file_reach(path) {
            UnitReach::Carried => return EffectiveBacking::Carried,
            // One declarer the export cannot place leaves the whole
            // verdict unplaceable, however many others it ruled out.
            UnitReach::Unresolved(reason) => unresolved = unresolved.or(Some(reason)),
            UnitReach::Lost => {}
        }
    }
    let label = declaring_unit_label(declared_by);
    match unresolved {
        Some(reason) => EffectiveBacking::Unresolved {
            creator: label,
            reason,
        },
        // Every declarer is accounted for and none reaches the image.
        // An empty `declared_by` lands here too, with no creator to name.
        None if declared_by.is_empty() => EffectiveBacking::Provision { lost: None },
        None => EffectiveBacking::Provision { lost: Some(label) },
    }
}

fn from_carriage(carriage: Carriage, creator: &str) -> EffectiveBacking {
    match carriage {
        Carriage::Carried => EffectiveBacking::Carried,
        Carriage::Lost => EffectiveBacking::Provision {
            lost: Some(creator.to_string()),
        },
        Carriage::Unknown => EffectiveBacking::Unresolved {
            creator: creator.to_string(),
            reason: UnresolvedReason::BaseUnknown,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_out_of_var_provisioning_matches_trees_and_removed_globs() {
        let cases = [
            ("/var/cache", true),
            ("/var/cache/man/en", true),
            ("/var/cachefiles", false),
            ("/var/lib/dnf", true),
            ("/var/lib/dnf/repos", true),
            ("/var/lib/dnfx", false),
            ("/var/log/dnf", true),
            ("/var/log/dnf.rpm.log", true),
            ("/var/log/dnf/sub", true),
            ("/var/log/hawkey.log", true),
            ("/var/log/hawkey.logs", false),
            ("/var/log/rhsm", true),
            ("/var/log/rhsm/old", true),
            ("/var/log/rhsmx", false),
            ("/var/log", false),
            ("/var/log/myapp", false),
            ("/var/lib/myapp", false),
        ];
        for (path, expected) in cases {
            assert_eq!(left_out_of_var_provisioning(path), expected, "{path}");
        }
    }
}
