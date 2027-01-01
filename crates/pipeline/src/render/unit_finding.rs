//! What a refine row says about a unit the export reports and gives no
//! decision for: a link, install settings inspectah could not work out, or
//! a mount, automount or swap unit the administrator wrote.
//!
//! The Containerfile describes the same findings in its comments
//! ([`manual_link_lines`](super::unit_plan::manual_link_lines),
//! [`undetermined_install_lines`](super::unit_plan::undetermined_install_lines),
//! [`mount_advisory_lines`](super::unit_plan::mount_advisory_lines)). This
//! module gives each a [`FindingReason`], whose sentence is in the catalog,
//! and its commands. Both read one rename decision, and a command both
//! print is built once. A mount unit's comment gives [`mount_note`]'s own
//! commands.

use inspectah_core::baseline::TMP_MOUNT;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::declined::{AlsoSwitch, DeclinedWarning};
use inspectah_core::types::unit_finding::{
    FindingReason, InstallTrouble, LinkCause, RenamedMountStep,
};
use inspectah_core::types::units::{
    AdminStorageFragment, InstallUnknown, LinkRelation, ManualLink, ManualLinkCause,
    MountUnitFinding, StorageKind, SystemdDropIn, UndeterminedInstall, UnitAction, UnitName,
    UnitState, install_also_names, systemd_reads_drop_in,
};

use super::configtree::{Destination, StagedWrites, is_staged};
use super::declined::include_file;
use super::mount_rename::{KeptWhy, MountRename, mount_unit_name};
use super::safety::shell_word;
use super::selinux::{BASE_VAR_SYMLINKS, BOOTC_OWNED_MOUNT_POINTS, RUNTIME_WRITABLE_DIRECTORIES};
use super::unit_plan::{
    Dependency, StagedRename, etc_link_path, etc_unit_path, is_or_is_under, lacks_nofail,
    merged_from_hosts, normal_mount_point, rename_conflict, run_add_dependency, run_remove_link,
    run_systemctl, staged_rename,
};

/// The major release whose systemd (252) ignores `.upholds/` links and
/// `UpheldBy=`, which systemd 254 added. Every other release a scan takes
/// (EL 10 and later, Fedora 41 and later) has a later one.
const UPHOLDS_IGNORED_MAJOR: u32 = 9;

/// Starts a systemd specifier in a unit file value.
const SPECIFIER_START: char = '%';

/// The directory `tmp.mount` mounts.
const TMP_DIRECTORY: &str = "/tmp";

/// Where a package puts unit files.
const VENDOR_UNIT_DIR: &str = "/usr/lib/systemd/system";

/// What a reported row says, and what to add by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingNote {
    pub reason: FindingReason,
    /// What to know before following the sentence.
    pub warnings: Vec<DeclinedWarning>,
    /// The commands the sentence introduces, one line each. Empty when the
    /// sentence gives the whole of what to do.
    pub commands: Vec<String>,
}

impl FindingNote {
    fn only(reason: FindingReason) -> Self {
        Self::with(reason, Vec::new())
    }

    fn with(reason: FindingReason, commands: Vec<String>) -> Self {
        Self {
            reason,
            warnings: Vec::new(),
            commands,
        }
    }
}

/// What the row of a hand-made link or an install difference says.
/// `not_applied` holds the install files behind it that the export does
/// not stage ([`FindingAdvisory`](super::unit_plan::FindingAdvisory)).
pub fn link_note(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    link: &ManualLink,
    not_applied: &[String],
) -> FindingNote {
    if let Some(note) = files_left_out(snap, not_applied) {
        return note;
    }
    let Some(path) = etc_link_path(link) else {
        return pairing_note(link);
    };
    let cause = match (link.cause, LinkCause::of(link.cause)) {
        (_, Some(cause)) => cause,
        (ManualLinkCause::VendorInstallOnly, None) => {
            return if is_staged(staged, &path) {
                FindingNote::only(FindingReason::LinkReplacedByFile)
            } else {
                FindingNote::with(
                    FindingReason::LinkOnlyFromPackage,
                    vec![run_remove_link(&path)],
                )
            };
        }
        (_, None) => return FindingNote::only(FindingReason::LinkTiedToDevice),
    };
    let depends = |dependency| {
        (
            FindingReason::LinkNotInImage { cause },
            Some(run_add_dependency(dependency, &link.parent, &link.unit)),
        )
    };
    let (reason, command) = match link.relation {
        LinkRelation::Wants => depends(Dependency::Wants),
        LinkRelation::Requires => depends(Dependency::Requires),
        LinkRelation::Alias => (
            FindingReason::AliasNotInImage { cause },
            Some(run_add_alias(&link.unit, &path, cause.may_be_in_image())),
        ),
        LinkRelation::Upholds | LinkRelation::Also if source_ignores_upholds(snap) => {
            return FindingNote::only(FindingReason::UpholdsLinkIgnored);
        }
        LinkRelation::Upholds | LinkRelation::Also => (
            FindingReason::UpholdsLinkNotInImage {
                cause,
                unit: link.unit.clone(),
                parent: link.parent.clone(),
            },
            None,
        ),
    };
    if let Some(path) = unit_file_left_out(snap, staged, &link.unit) {
        let include = include_file(snap, &path);
        return FindingNote::with(
            FindingReason::LinkUnitFileNotInExport { path, include },
            command
                .filter(|_| include.needs_command())
                .into_iter()
                .collect(),
        );
    }
    FindingNote::with(reason, command.into_iter().collect())
}

/// What the row of a unit named in another's `Also=` by one side only says.
/// The command is to run on both systems, not a line for the Containerfile.
fn pairing_note(link: &ManualLink) -> FindingNote {
    let parent = link.parent.clone();
    FindingNote::with(
        if link.cause == ManualLinkCause::VendorInstallOnly {
            FindingReason::PairedOnlyByPackage { parent }
        } else {
            FindingReason::PairedOnlyOnHost { parent }
        },
        vec![format!(
            "systemctl is-enabled -- {}",
            shell_word(link.unit.as_str())
        )],
    )
}

/// What the row of a unit whose install settings cannot be relied on says.
pub fn install_note(
    snap: &InspectionSnapshot,
    record: &UndeterminedInstall,
    not_applied: &[String],
) -> FindingNote {
    if let Some(note) = files_left_out(snap, not_applied) {
        return note;
    }
    let trouble = match record.reason {
        InstallUnknown::Specifier => InstallTrouble::Specifier,
        InstallUnknown::ForeignName => InstallTrouble::ForeignName,
        InstallUnknown::UpheldBy if source_ignores_upholds(snap) => InstallTrouble::UpheldByIgnored,
        InstallUnknown::UpheldBy => InstallTrouble::UpheldBy,
        InstallUnknown::Unreadable => InstallTrouble::Unreadable,
    };
    FindingNote {
        reason: FindingReason::InstallSettingsUnknown { trouble },
        // The record does not keep the names, and has no members to list.
        warnings: vec![DeclinedWarning::AlsoNotListed],
        commands: vec![run_systemctl(UnitAction::Enable, &record.unit)],
    }
}

/// What the row of a mount, automount or swap unit says. Its commands are
/// the ones the Containerfile's comment gives too
/// ([`mount_advisory_lines`](super::unit_plan::mount_advisory_lines)).
pub fn mount_note(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    finding: &MountUnitFinding,
) -> FindingNote {
    let mut note = own_mount_note(snap, staged, finding);
    if merged_from_hosts(finding) && carries_file(staged, finding.unit.name().as_unit_name()) {
        note.warnings
            .insert(0, DeclinedWarning::MountMergedFromHosts);
    }
    note
}

/// [`mount_note`] for the finding as recorded. The order is that of what
/// settles the rest: a mount the image has itself, a mask, a rename, a
/// missing file, a link on the way, then the unit's state.
fn own_mount_note(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    finding: &MountUnitFinding,
) -> FindingNote {
    let drop_ins = snap.units.as_ref().map_or(&[][..], |u| &u.drop_ins);
    let name = finding.unit.name();
    let unit = name.as_unit_name();
    let state = finding.state_change.map(|(state, _)| state);
    let (enabled, masked) = (
        state == Some(UnitState::Enabled),
        state == Some(UnitState::Masked),
    );
    let in_export = is_staged(staged, &etc_unit_path(unit));
    let is_tmp_mount = unit.as_str() == TMP_MOUNT;
    if let Some(mount_point) = managed_mount_point(finding)
        && (in_export || enabled || masked)
    {
        let mount_point = mount_point.to_owned();
        return FindingNote::only(if masked && !in_export {
            FindingReason::ManagedMountNotMasked { mount_point }
        } else {
            FindingReason::MountPointManaged {
                mount_point,
                in_export,
            }
        });
    }
    if masked {
        return if carries_file(staged, unit) {
            FindingNote::only(FindingReason::MountMaskBlocked)
        } else if is_tmp_mount {
            FindingNote::only(FindingReason::TmpMountNotMasked)
        } else {
            FindingNote::with(
                FindingReason::MountNotMasked,
                vec![run_systemctl(UnitAction::Mask, unit)],
            )
        };
    }
    let rename = staged_rename(unit, staged);
    let pair = name.kind() == StorageKind::Automount
        || matches!(rename, Some(StagedRename::Kept(KeptWhy::AutomountPair)));
    match rename {
        Some(StagedRename::Made(rename)) => {
            return renamed_note(staged, finding, rename, drop_ins);
        }
        Some(StagedRename::NameTaken(rename)) => {
            return FindingNote::only(FindingReason::MountNameTaken {
                unit: rename.unit.clone(),
                link: rename.link.as_str().to_owned(),
            });
        }
        Some(StagedRename::Withheld(rename)) => {
            return FindingNote::only(FindingReason::MountFileConflict {
                unit: rename.unit.clone(),
                other: rename_conflict(rename, staged)
                    .filter(|other| **other != rename.destination)
                    .map(|other| other.as_str().to_owned()),
            });
        }
        Some(StagedRename::Kept(_)) | None => {}
    }
    if is_tmp_mount && in_export {
        return FindingNote::only(FindingReason::TmpMountReplaced);
    }
    if !in_export {
        return FindingNote::only(if !enabled {
            FindingReason::MountOff { copied: false }
        } else if is_tmp_mount {
            // The image starts its own.
            FindingReason::MountPointManaged {
                mount_point: TMP_DIRECTORY.to_owned(),
                in_export,
            }
        } else {
            let path = match finding.unit.fragment() {
                AdminStorageFragment::UnownedVendor => {
                    format!("{VENDOR_UNIT_DIR}/{}", unit.as_str())
                }
                AdminStorageFragment::Local
                | AdminStorageFragment::Shadowed { .. }
                | AdminStorageFragment::MaskOnly
                | AdminStorageFragment::Unrecorded { .. } => etc_unit_path(unit),
            };
            let include = include_file(snap, &path);
            FindingReason::MountFileNotInExport { path, include }
        });
    }
    let mount_point = finding.mount_point.as_deref().and_then(plain_mount_point);
    let top_of = |tops: &[&'static str]| {
        let mount_point = mount_point.as_deref()?;
        tops.iter()
            .find(|top| is_or_is_under(mount_point, top))
            .copied()
    };
    if let Some(link) = top_of(BASE_VAR_SYMLINKS) {
        return FindingNote::only(FindingReason::MountNeedsRename {
            link: link.to_owned(),
            pair,
            enabled,
        });
    }
    if !enabled {
        return FindingNote::only(FindingReason::MountOff { copied: true });
    }
    let made_at_boot = top_of(RUNTIME_WRITABLE_DIRECTORIES).is_some();
    let lacks_nofail = lacks_nofail(finding, drop_ins);
    let enable = run_systemctl(UnitAction::Enable, unit);
    let (reason, commands) = match mount_point {
        Some(mount_point) if !made_at_boot => {
            // systemd expands a specifier, and `mkdir` would not.
            let mkdir = (!mount_point.contains(SPECIFIER_START))
                .then(|| format!("RUN mkdir -p -- {}", shell_word(&mount_point)));
            (
                FindingReason::MountOverImage {
                    mount_point,
                    lacks_nofail,
                },
                mkdir.into_iter().chain([enable]).collect(),
            )
        }
        _ => (
            FindingReason::MountNotEnabled { lacks_nofail },
            vec![enable],
        ),
    };
    FindingNote {
        reason,
        warnings: also_enabled(staged, unit).into_iter().collect(),
        commands,
    }
}

/// Whether the export has a file for the unit, under its own name or the
/// one the stager gave it.
fn carries_file(staged: &StagedWrites<'_>, unit: &UnitName) -> bool {
    is_staged(staged, &etc_unit_path(unit))
        || matches!(staged_rename(unit, staged), Some(StagedRename::Made(_)))
}

/// The mount point of the image's own ([`BOOTC_OWNED_MOUNT_POINTS`]) that a
/// mount or automount unit is for, by its `Where=`, or by its name, which
/// systemd ties to the path: a mask with no unit file has no `Where=`.
fn managed_mount_point(finding: &MountUnitFinding) -> Option<&'static str> {
    let name = finding.unit.name();
    let kind = name.kind();
    if kind == StorageKind::Swap {
        return None;
    }
    let mount_point = finding.mount_point.as_deref().map(normal_mount_point);
    BOOTC_OWNED_MOUNT_POINTS.iter().copied().find(|path| {
        mount_point.as_deref() == Some(path)
            || mount_unit_name(path, kind).as_ref() == Some(name.as_unit_name())
    })
}

/// What the row of a mount unit the stager wrote under a new name says.
/// The plan enables it under that name
/// ([`renamed_enable`](super::unit_plan::renamed_enable)) unless it assigns
/// `Also=`.
fn renamed_note(
    staged: &StagedWrites<'_>,
    finding: &MountUnitFinding,
    rename: &MountRename,
    drop_ins: &[SystemdDropIn],
) -> FindingNote {
    let old_name = finding.unit.name().as_unit_name().as_str();
    let (unit, link) = (rename.unit.clone(), rename.link.as_str().to_owned());
    if finding.state_change.map(|(state, _)| state) != Some(UnitState::Enabled) {
        return FindingNote::only(FindingReason::MountRenamedOff { unit, link });
    }
    let step = if drop_ins.iter().any(|d| d.unit == old_name) {
        RenamedMountStep::MoveDropIns
    } else if lacks_nofail(finding, drop_ins) {
        RenamedMountStep::AddNofail
    } else {
        RenamedMountStep::Nothing
    };
    if !rename.assigns_also {
        return FindingNote::only(FindingReason::MountEnabledRenamed { unit, link, step });
    }
    FindingNote {
        warnings: vec![also_enabled(staged, &unit).unwrap_or(DeclinedWarning::AlsoNotListed)],
        commands: vec![run_systemctl(UnitAction::Enable, &unit)],
        reason: FindingReason::MountRenamedNotEnabled { unit, link, step },
    }
}

/// The note that replaces a row's own while the export leaves out a file
/// behind it. It names the first; the row lists the rest.
fn files_left_out(snap: &InspectionSnapshot, not_applied: &[String]) -> Option<FindingNote> {
    let path = not_applied.first()?.clone();
    let include = include_file(snap, &path);
    Some(FindingNote::only(FindingReason::LinkFileNotInExport {
        path,
        include,
    }))
}

/// The path of `unit`'s own file, or its template's, when the scan has it
/// as a configuration file and the export does not write it. Then the image
/// has no such unit: a file that replaces a package's is a drop-in row, and
/// without it the package's unit is there.
pub(super) fn unit_file_left_out(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    unit: &UnitName,
) -> Option<String> {
    let template = unit.instance().map(|instance| instance.template());
    let paths: Vec<String> = std::iter::once(unit)
        .chain(template.as_ref())
        .map(etc_unit_path)
        .collect();
    if paths.iter().any(|path| is_staged(staged, path)) {
        return None;
    }
    paths.into_iter().find(|path| {
        snap.config
            .iter()
            .flat_map(|config| &config.files)
            .any(|file| file.path == *path && !file.disposition.is_inventory())
    })
}

/// The line that makes `path` another name for `unit`. `systemctl` has no
/// verb for it without `enable`, which makes the unit's other links too.
/// `ln` fails where something has the name; a link the package install may
/// have made there is left as it is.
fn run_add_alias(unit: &UnitName, path: &str, may_exist: bool) -> String {
    let (unit, path) = (shell_word(unit.as_str()), shell_word(path));
    if may_exist {
        format!("RUN test -L {path} || ln -s -- {unit} {path}")
    } else {
        format!("RUN ln -s -- {unit} {path}")
    }
}

/// Whether the source host's systemd ignores `.upholds/` links and
/// `UpheldBy=` ([`UPHOLDS_IGNORED_MAJOR`]).
fn source_ignores_upholds(snap: &InspectionSnapshot) -> bool {
    snap.os_release
        .as_ref()
        .is_some_and(|os| os.major() == Some(UPHOLDS_IGNORED_MAJOR))
}

/// `mount_point` in normal form, or `None` for a path a command or a rule
/// about the image's layout cannot use, such as one with a `..`.
fn plain_mount_point(mount_point: &str) -> Option<String> {
    let path = normal_mount_point(mount_point);
    (path == "/" || Destination::new(&path).is_ok()).then_some(path)
}

/// The warning that enabling `unit` also enables what its `Also=` names, in
/// the unit file and drop-ins the export writes for it. A finding records
/// none of them.
fn also_enabled(staged: &StagedWrites<'_>, unit: &UnitName) -> Option<DeclinedWarning> {
    let file = etc_unit_path(unit);
    let drop_in_dir = format!("{file}.d/");
    let mut members = Vec::new();
    for (path, write) in &staged.writes {
        let read = path.as_str() == file
            || path
                .as_str()
                .strip_prefix(&drop_in_dir)
                .is_some_and(|name| !name.contains('/') && systemd_reads_drop_in(name));
        if !read {
            continue;
        }
        for member in install_also_names(&write.content) {
            if member != *unit && !members.contains(&member) {
                members.push(member);
            }
        }
    }
    (!members.is_empty()).then_some(DeclinedWarning::AlsoSwitched {
        switch: AlsoSwitch::Enable,
        members,
    })
}
