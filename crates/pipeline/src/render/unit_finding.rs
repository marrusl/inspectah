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
//! print is built once.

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
use super::mount_rename::{KeptWhy, MountRename};
use super::safety::shell_word;
use super::selinux::{
    BASE_IMAGE_DIRECTORIES, BASE_VAR_SYMLINKS, BOOTC_OWNED_MOUNT_POINTS, IMAGE_USR,
};
use super::unit_plan::{
    Dependency, StagedRename, etc_link_path, etc_unit_path, is_or_is_under, lacks_nofail,
    normal_mount_point, rename_conflict, run_add_dependency, run_remove_link, run_systemctl,
    staged_rename,
};

/// The major release whose systemd (252) ignores `.upholds/` links and
/// `UpheldBy=`, which systemd 254 added. Every other release a scan takes
/// (EL 10 and later, Fedora 41 and later) has a later one.
const UPHOLDS_IGNORED_MAJOR: u32 = 9;

/// Starts a systemd specifier in a unit file value.
const SPECIFIER_START: char = '%';

/// Where a package puts unit files.
const VENDOR_UNIT_DIR: &str = "/usr/lib/systemd/system";

/// What a reported row says, and what to add by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingNote {
    pub reason: FindingReason,
    /// What to know before running the commands.
    pub warning: Option<DeclinedWarning>,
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
            warning: None,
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
            run_add_dependency(dependency, &link.parent, &link.unit),
        )
    };
    let (reason, command) = match link.relation {
        LinkRelation::Wants => depends(Dependency::Wants),
        LinkRelation::Requires => depends(Dependency::Requires),
        LinkRelation::Alias => (
            FindingReason::AliasNotInImage { cause },
            run_add_alias(&link.unit, &path, cause.may_be_in_image()),
        ),
        LinkRelation::Upholds | LinkRelation::Also => {
            return FindingNote::only(if source_ignores_upholds(snap) {
                FindingReason::UpholdsLinkIgnored
            } else {
                FindingReason::UpholdsLinkNotInImage {
                    cause,
                    unit: link.unit.clone(),
                    parent: link.parent.clone(),
                }
            });
        }
    };
    if let Some(path) = unit_file_left_out(snap, staged, &link.unit) {
        let include = include_file(snap, &path);
        return FindingNote::with(
            FindingReason::LinkUnitFileNotInExport { path, include },
            include
                .needs_command()
                .then_some(command)
                .into_iter()
                .collect(),
        );
    }
    FindingNote::with(reason, vec![command])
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
        warning: Some(DeclinedWarning::AlsoNotListed),
        commands: vec![run_systemctl(UnitAction::Enable, &record.unit)],
    }
}

/// What the row of a mount, automount or swap unit says. The order is that
/// of what settles the rest: a mask, a rename, a place the image manages, a
/// missing file, a link on the way, then the unit's state.
pub fn mount_note(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    finding: &MountUnitFinding,
) -> FindingNote {
    let drop_ins = snap.units.as_ref().map_or(&[][..], |u| &u.drop_ins);
    let name = finding.unit.name();
    let unit = name.as_unit_name();
    let state = finding.state_change.map(|(state, _)| state);
    let in_export = is_staged(staged, &etc_unit_path(unit));
    let is_tmp_mount = unit.as_str() == TMP_MOUNT;
    if state == Some(UnitState::Masked) {
        return if in_export {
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
    let enabled = state == Some(UnitState::Enabled);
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
    let mount_point = finding.mount_point.as_deref().and_then(plain_mount_point);
    if let Some(mount_point) = &mount_point
        && BOOTC_OWNED_MOUNT_POINTS.contains(&mount_point.as_str())
        && (in_export || enabled)
    {
        return FindingNote::only(FindingReason::MountPointManaged {
            mount_point: mount_point.clone(),
            in_export,
        });
    }
    let enable = || run_systemctl(UnitAction::Enable, unit);
    if !in_export {
        return if enabled {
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
            let by_hand = include.needs_command();
            FindingNote {
                reason: FindingReason::MountFileNotInExport { path, include },
                // The export has no file to read `Also=` from.
                warning: by_hand.then_some(DeclinedWarning::AlsoNotListed),
                commands: by_hand.then(enable).into_iter().collect(),
            }
        } else {
            FindingNote::only(FindingReason::MountOff { copied: false })
        };
    }
    let under = |tops: &[&'static str]| {
        let mount_point = mount_point.as_deref()?;
        tops.iter()
            .find(|top| is_or_is_under(mount_point, top))
            .copied()
    };
    if let Some(link) = under(BASE_VAR_SYMLINKS) {
        return FindingNote::only(FindingReason::MountNeedsRename {
            link: link.to_owned(),
            pair,
            enabled,
        });
    }
    if !enabled {
        return FindingNote::only(FindingReason::MountOff { copied: true });
    }
    let lacks_nofail = lacks_nofail(finding, drop_ins);
    let in_image = under(&[IMAGE_USR])
        .or_else(|| under(BASE_IMAGE_DIRECTORIES))
        .and(mount_point.as_ref())
        // systemd expands a specifier, and `mkdir` would not.
        .filter(|path| !path.contains(SPECIFIER_START));
    let (reason, commands) = match in_image {
        Some(path) => (
            FindingReason::MountOverImage {
                mount_point: path.clone(),
                lacks_nofail,
            },
            vec![format!("RUN mkdir -p -- {}", shell_word(path)), enable()],
        ),
        None => (
            FindingReason::MountNotEnabled { lacks_nofail },
            vec![enable()],
        ),
    };
    FindingNote {
        reason,
        warning: also_enabled(staged, unit),
        commands,
    }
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
        warning: also_enabled(staged, &unit).or(Some(DeclinedWarning::AlsoNotListed)),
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
fn unit_file_left_out(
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
