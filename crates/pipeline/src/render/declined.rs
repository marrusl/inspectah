//! What a refine row says about a command the plan declined: the reason as
//! a catalog message and the commands that go with it.
//!
//! The plan decides the reason ([`OmissionReason`]) and the Containerfile
//! describes it in a comment; this module turns the same reason into a
//! [`DeclinedReason`], whose sentence is in the catalog. The match is
//! exhaustive, so a new [`OmissionReason`] does not compile until it has
//! one. A command both print is built once ([`also_lines_to_add`]), and
//! every name in one goes through the checks the Containerfile's own
//! lines use.

use inspectah_core::baseline::{TMP_MOUNT, target_needs_unit};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::declined::{
    AlsoSwitch, DeclinedAction, DeclinedReason, DeclinedWarning, ExcludeFile, IncludeFile,
};
use inspectah_core::types::units::{
    InstanceNeedsUnknown, MemberLinks, TargetUnitName, UnitAction, UnitName,
};

use super::configtree::{Destination, Reservation, StagedFileKind, StagedWrites, is_staged};
use super::safety::{is_shell_operand, shell_word};
use super::unit_plan::{
    AlsoOutcome, AlsoWhy, ConfigGap, EvidenceChange, GeneratedDecline, GeneratedSource,
    OmissionReason, also_lines_to_add, etc_unit_path, run_systemctl, trigger_file,
};

/// Why a row's command is not in the export, and what to add by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declined {
    pub reason: DeclinedReason,
    /// What to know before running the commands. The page shows it between
    /// the sentence and the commands.
    pub warning: Option<DeclinedWarning>,
    /// The commands the sentence introduces, one line each: `RUN` lines
    /// for the Containerfile, or a command to run on the deployed host
    /// where the sentence says so. Empty when the sentence gives the
    /// whole of what to do.
    pub commands: Vec<String>,
}

/// The command a row stands for.
#[derive(Clone, Copy)]
enum Command<'a> {
    Unit(&'a UnitName, UnitAction),
    SetDefault(&'a TargetUnitName),
    /// The enable of a unit inspectah generates.
    Generated(&'a UnitName),
}

impl Command<'_> {
    fn action(self) -> DeclinedAction {
        match self {
            Self::Unit(_, action) => action.into(),
            Self::SetDefault(_) => DeclinedAction::SetDefault,
            Self::Generated(_) => DeclinedAction::Enable,
        }
    }

    fn unit(&self) -> &UnitName {
        match self {
            Self::Unit(unit, _) | Self::Generated(unit) => unit,
            Self::SetDefault(target) => target.as_unit_name(),
        }
    }

    /// The `RUN` line that carries the command.
    fn run_line(self) -> String {
        match self {
            Self::Unit(unit, action) => run_systemctl(action, unit),
            Self::Generated(unit) => run_systemctl(UnitAction::Enable, unit),
            Self::SetDefault(target) => format!(
                "RUN systemctl set-default -- {}",
                shell_word(target.as_unit_name().as_str())
            ),
        }
    }
}

/// What a unit row says for one entry of
/// [`UnitPlan::declined`](super::unit_plan::UnitPlan::declined).
pub fn declined_unit(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    unit: &UnitName,
    action: UnitAction,
    reason: &OmissionReason,
) -> Declined {
    declined(snap, staged, Command::Unit(unit, action), reason)
}

/// What the default target's row says for
/// [`UnitPlan::default_target_declined`](super::unit_plan::UnitPlan::default_target_declined).
pub fn declined_default_target(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    target: &TargetUnitName,
    reason: &OmissionReason,
) -> Declined {
    declined(snap, staged, Command::SetDefault(target), reason)
}

/// What the row that asked for a generated unit says for one entry of
/// [`UnitPlan::generated_declined`](super::unit_plan::UnitPlan::generated_declined).
pub fn declined_generated(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    decline: &GeneratedDecline,
) -> Declined {
    match decline.source {
        // The catalog's sentences for a generated unit name what this
        // service does; another source needs its own.
        GeneratedSource::FlatpakProvisioning => declined(
            snap,
            staged,
            Command::Generated(&decline.unit),
            &decline.reason,
        ),
    }
}

/// The reason and its commands ([`reason_and_commands`]), with the warning
/// the commands need, whatever the reason is.
fn declined(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    command: Command<'_>,
    reason: &OmissionReason,
) -> Declined {
    let mut declined = reason_and_commands(snap, staged, command, reason);
    if !declined.commands.is_empty() && !matches!(reason, OmissionReason::AlsoMember { .. }) {
        declined.warning = also_switched(snap, command);
    }
    declined
}

/// The warning that `command` also switches units through `Also=` which the
/// scan does not show to be that way on the source host; none when they
/// agree. The plan stops at the first rule that declines a unit, so a row
/// declined before rule 7 offers its command with its members unchecked. A
/// rule 7 reason names them itself.
///
/// The test is that rule's first condition. On a fleet every member counts,
/// as there: a host may have recorded none of them.
fn also_switched(snap: &InspectionSnapshot, command: Command<'_>) -> Option<DeclinedWarning> {
    let (switch, agrees) = match command {
        Command::Unit(_, UnitAction::Enable) => (AlsoSwitch::Enable, MemberLinks::Installed),
        Command::Unit(_, UnitAction::Disable) => (AlsoSwitch::Disable, MemberLinks::Unlinked),
        // Neither `mask` nor `set-default` follows `Also=`, and a generated
        // unit has none.
        Command::Unit(_, UnitAction::Mask) | Command::SetDefault(_) | Command::Generated(_) => {
            return None;
        }
    };
    let fleet = snap.aggregate_meta.is_some();
    let members: Vec<UnitName> = snap
        .units
        .iter()
        .flat_map(|units| &units.state_changes)
        .filter(|change| change.unit().name() == command.unit())
        .flat_map(|change| &change.also)
        .filter(|m| fleet || (m.links != agrees && m.links != MemberLinks::Inert))
        .map(|m| m.unit.clone())
        .collect();
    (!members.is_empty()).then_some(DeclinedWarning::AlsoSwitched { switch, members })
}

fn reason_and_commands(
    snap: &InspectionSnapshot,
    staged: &StagedWrites<'_>,
    command: Command<'_>,
    reason: &OmissionReason,
) -> Declined {
    let action = command.action();
    let only = |reason| Declined {
        reason,
        warning: None,
        commands: Vec::new(),
    };
    let then_add = |reason| Declined {
        reason,
        warning: None,
        commands: vec![command.run_line()],
    };
    let on_the_host = |reason| Declined {
        reason,
        warning: None,
        commands: vec![format!(
            "systemctl enable --now -- {}",
            shell_word(command.unit().as_str())
        )],
    };
    // A missing file: the command is the operator's only where no row can
    // bring the file back, since the plan writes it once one does.
    let missing = |path: &str, reason: &dyn Fn(IncludeFile) -> DeclinedReason| {
        let include = include_file(snap, path);
        if include.needs_command() {
            then_add(reason(include))
        } else {
            only(reason(include))
        }
    };
    let package_absent = |package: &str| {
        only(DeclinedReason::UnitPackageAbsent {
            action,
            package: package.to_owned(),
        })
    };
    // A command that switches the unit off has nothing to act on without
    // its package.
    let starts = matches!(action, DeclinedAction::Enable | DeclinedAction::SetDefault);
    match reason {
        OmissionReason::PackageExcluded { package }
        | OmissionReason::NotInTargetImage { package }
        | OmissionReason::NotCarried { package }
            if !starts =>
        {
            package_absent(package)
        }
        OmissionReason::PackageExcluded { package } => only(DeclinedReason::UnitPackageExcluded {
            action,
            package: package.clone(),
        }),
        OmissionReason::NotCarried { package } => only(DeclinedReason::UnitPackageNotNeeded {
            action,
            package: package.clone(),
        }),
        OmissionReason::NotInTargetImage { package } => {
            let install_line = is_shell_operand(package);
            Declined {
                reason: DeclinedReason::UnitPackageNotInImage {
                    action,
                    package: package.clone(),
                    install_line,
                },
                warning: None,
                commands: install_line
                    .then(|| format!("RUN dnf install -y {package}"))
                    .into_iter()
                    .chain([command.run_line()])
                    .collect(),
            }
        }
        OmissionReason::UnitFileNotStaged { path: None } => {
            then_add(DeclinedReason::UnitFileNotRecorded { action })
        }
        OmissionReason::UnitFileNotStaged { path: Some(path) }
            if matches!(command, Command::Generated(_)) =>
        {
            only(DeclinedReason::FlatpakUnitFileBlocked { path: path.clone() })
        }
        OmissionReason::UnitFileNotStaged { path: Some(path) }
        | OmissionReason::DefaultTargetFileNotStaged { path } => {
            missing(path, &|include| DeclinedReason::UnitFileNotInExport {
                action,
                path: path.clone(),
                include,
            })
        }
        OmissionReason::InstallEvidenceChanged { path, how } => match how {
            EvidenceChange::Missing => {
                missing(path, &|include| DeclinedReason::InstallFileNotInExport {
                    action,
                    path: path.clone(),
                    include,
                })
            }
            EvidenceChange::Extra => only(DeclinedReason::InstallFileNotUsed {
                action,
                path: path.clone(),
                exclude: exclude_file(staged, path),
            }),
            EvidenceChange::Variants => then_add(DeclinedReason::UnitFileVaries {
                action,
                path: path.clone(),
            }),
        },
        OmissionReason::InstanceNeedsEvidenceChanged { path, how } => match how {
            EvidenceChange::Variants => then_add(DeclinedReason::UnitFileVaries {
                action,
                path: path.clone(),
            }),
            EvidenceChange::Missing | EvidenceChange::Extra => {
                missing(path, &|include| DeclinedReason::InstanceDropInNotInExport {
                    action,
                    path: path.clone(),
                    include,
                })
            }
        },
        OmissionReason::DefaultTargetFileStaged { path }
        | OmissionReason::StorageFileStaged { path } => {
            only(DeclinedReason::OtherUnitFileInExport {
                action,
                path: path.clone(),
                exclude: exclude_file(staged, path),
            })
        }
        OmissionReason::DefaultTargetFileVariants { path } => {
            then_add(DeclinedReason::UnitFileVaries {
                action,
                path: path.clone(),
            })
        }
        OmissionReason::TargetNeedsUnit => only(
            if action == DeclinedAction::Mask && command.unit().as_str() == TMP_MOUNT {
                DeclinedReason::TmpMountNeeded
            } else {
                DeclinedReason::UnitNeededByImage { action }
            },
        ),
        OmissionReason::TimerTriggerEvidenceChanged { path } => {
            missing(path, &|include| DeclinedReason::TimerDropInNotInExport {
                path: path.clone(),
                include,
            })
        }
        OmissionReason::TimerTriggerUnresolved => then_add(DeclinedReason::TimerUnitNotKnown),
        OmissionReason::TimerTriggerNotStaged { trigger } => {
            let path = etc_unit_path(&trigger_file(snap, trigger));
            missing(&path, &|include| DeclinedReason::TimerUnitFileNotInExport {
                trigger: trigger.clone(),
                path: path.clone(),
                include,
            })
        }
        OmissionReason::MaskPathOccupied { path } => only(DeclinedReason::MaskBlockedByFile {
            path: path.clone(),
            exclude: exclude_file(staged, path),
        }),
        OmissionReason::GeneratedNameCollision { name, reserved_by } => {
            only(DeclinedReason::FlatpakUnitNameTaken {
                unit: name.clone(),
                has_row: match reserved_by {
                    Reservation::Row => true,
                    Reservation::Inventory => false,
                },
            })
        }
        OmissionReason::InstanceConfigNotStaged { path, gap } => {
            let path = path.clone();
            match gap {
                ConfigGap::Excluded => missing(&path, &|include| {
                    DeclinedReason::InstanceConfigNotInExport {
                        path: path.clone(),
                        include,
                    }
                }),
                ConfigGap::Redacted => on_the_host(DeclinedReason::InstanceConfigRedacted { path }),
                ConfigGap::NotCaptured | ConfigGap::NotInSnapshot => {
                    on_the_host(DeclinedReason::InstanceConfigNotInScan { path })
                }
                ConfigGap::FleetVariants => {
                    then_add(DeclinedReason::UnitFileVaries { action, path })
                }
                ConfigGap::Unverifiable => {
                    then_add(DeclinedReason::InstanceConfigPathNotFollowed { path })
                }
            }
        }
        OmissionReason::InstanceNeedsUnknown { cause } => then_add(match cause {
            InstanceNeedsUnknown::Uninterpretable { key, path, line } => {
                DeclinedReason::InstanceSettingNotUnderstood {
                    setting: key.clone(),
                    path: path.clone(),
                    line: *line,
                }
            }
            InstanceNeedsUnknown::Unreadable { path } => {
                DeclinedReason::InstanceDropInNotRead { path: path.clone() }
            }
        }),
        OmissionReason::AlsoMember {
            why,
            verb,
            named,
            further,
            ..
        } => also_declined(
            staged,
            command,
            reason,
            why,
            *verb,
            named,
            further.as_deref(),
        ),
    }
}

/// [`OmissionReason::AlsoMember`]'s reason and commands. The members named
/// are the ones the sentence's advice is about: for a links mismatch every
/// member that fails, otherwise one cause's members. A row that disagrees
/// is the cause to settle first, whichever member came first.
fn also_declined(
    staged: &StagedWrites<'_>,
    command: Command<'_>,
    reason: &OmissionReason,
    why: &AlsoWhy,
    verb: UnitAction,
    named: &[UnitName],
    further: Option<&(AlsoWhy, Vec<UnitName>)>,
) -> Declined {
    let unit = command.unit();
    let to_add = also_lines_to_add(unit, verb, reason);
    let switch = match verb {
        UnitAction::Enable => AlsoSwitch::Enable,
        UnitAction::Disable | UnitAction::Mask => AlsoSwitch::Disable,
    };
    let members = named.to_vec();
    match why {
        AlsoWhy::LinksDiffer(_) => {
            let members = members
                .into_iter()
                .chain(further.into_iter().flat_map(|(_, more)| more.clone()))
                .collect();
            Declined {
                // Neither "Add these lines, then check" sentence claims
                // that the lines reproduce the host, so it also serves
                // where the scan cannot show it.
                reason: match to_add.outcome {
                    AlsoOutcome::SwitchTogether(members) => {
                        DeclinedReason::AlsoSwitchTogether { switch, members }
                    }
                    AlsoOutcome::Unstated => DeclinedReason::AlsoNotMatched { switch, members },
                    AlsoOutcome::FallsShort => {
                        DeclinedReason::AlsoPartlyMatched { switch, members }
                    }
                    AlsoOutcome::Reproduces | AlsoOutcome::NotRecorded(_) => match switch {
                        AlsoSwitch::Enable => DeclinedReason::AlsoEnables { members },
                        AlsoSwitch::Disable => DeclinedReason::AlsoDisables { members },
                    },
                },
                warning: None,
                commands: to_add.commands,
            }
        }
        AlsoWhy::RowNotCarried => Declined {
            reason: DeclinedReason::AlsoRowDisagrees { switch, members },
            warning: None,
            commands: Vec::new(),
        },
        AlsoWhy::NeedsOwnRow => {
            if let Some((AlsoWhy::RowNotCarried, members)) = further {
                return Declined {
                    reason: DeclinedReason::AlsoRowDisagrees {
                        switch,
                        members: members.clone(),
                    },
                    warning: None,
                    commands: Vec::new(),
                };
            }
            match switch {
                AlsoSwitch::Enable => Declined {
                    reason: DeclinedReason::AlsoInstanceNotChecked { members },
                    warning: None,
                    commands: vec![run_systemctl(verb, unit)],
                },
                // `mask` does not follow `Also=`, so it leaves the members
                // alone; it fails where the export carries a file.
                AlsoSwitch::Disable => {
                    let can_mask = !target_needs_unit(unit.as_str(), UnitAction::Mask)
                        && !is_staged(staged, &etc_unit_path(unit));
                    Declined {
                        reason: DeclinedReason::AlsoNeededByImage { members, can_mask },
                        warning: None,
                        commands: can_mask
                            .then(|| run_systemctl(UnitAction::Mask, unit))
                            .into_iter()
                            .collect(),
                    }
                }
            }
        }
        AlsoWhy::InstallFile { path } => Declined {
            reason: DeclinedReason::AlsoSetByFile {
                action: command.action(),
                path: path.clone(),
            },
            warning: None,
            commands: to_add.commands,
        },
        AlsoWhy::FleetAggregate => Declined {
            reason: DeclinedReason::AlsoOnFleet { switch, members },
            warning: None,
            commands: to_add.commands,
        },
    }
}

/// How the file at `path`, which the export does not carry, gets into it:
/// by the row refine shows for it, a drop-in row before a config row, or
/// by hand when it has none.
pub(super) fn include_file(snap: &InspectionSnapshot, path: &str) -> IncludeFile {
    let dest = Destination::new(path).ok();
    let here = |p: &str| match &dest {
        Some(dest) => Destination::new(p).is_ok_and(|d| d == *dest),
        None => p == path,
    };
    let rows = |dispositions: Vec<&Disposition>, include, says_why| {
        let excluded = |d: &&Disposition| d.is_decided() && !d.is_included();
        if dispositions.is_empty() {
            None
        } else if dispositions.iter().all(excluded) {
            Some(include)
        } else {
            Some(says_why)
        }
    };
    let drop_ins = snap
        .units
        .iter()
        .flat_map(|units| &units.drop_ins)
        .filter(|d| here(&d.path) && !d.disposition.is_inventory())
        .map(|d| &d.disposition)
        .collect();
    let configs = snap
        .config
        .iter()
        .flat_map(|config| &config.files)
        .filter(|f| here(&f.path) && !f.disposition.is_inventory())
        .map(|f| &f.disposition)
        .collect();
    rows(
        drop_ins,
        IncludeFile::OnThisPage,
        IncludeFile::RowHereSaysWhy,
    )
    .or_else(|| {
        rows(
            configs,
            IncludeFile::UnderConfigurationFiles,
            IncludeFile::ConfigurationRowSaysWhy,
        )
    })
    .unwrap_or(if path.starts_with("/etc/") {
        IncludeFile::CopyFile
    } else {
        IncludeFile::CopySettings
    })
}

/// Where the row is that takes the file staged at `path` out of the
/// export.
fn exclude_file(staged: &StagedWrites<'_>, path: &str) -> ExcludeFile {
    let source = Destination::new(path)
        .ok()
        .and_then(|dest| staged.writes.get(&dest))
        .map(|write| write.source);
    if source == Some(StagedFileKind::DropIn) {
        ExcludeFile::OnThisPage
    } else {
        ExcludeFile::UnderConfigurationFiles
    }
}
