//! Why the export writes no command for a unit, as a catalog message: one
//! enum, tagged `kind`, each variant one catalog entry. The refine page
//! shows the sentence, and the commands that go with it, on the row. The
//! plan (`inspectah_pipeline::render::unit_plan`) decides the reason; the
//! pipeline turns it into one of these with an exhaustive match, so a new
//! reason there cannot compile without a sentence here.

use serde::{Deserialize, Serialize};

use super::units::{UnitAction, UnitName};

/// What the image does not get: the start of the sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclinedAction {
    Enable,
    Disable,
    Mask,
    SetDefault,
}

impl From<UnitAction> for DeclinedAction {
    fn from(action: UnitAction) -> Self {
        match action {
            UnitAction::Enable => Self::Enable,
            UnitAction::Disable => Self::Disable,
            UnitAction::Mask => Self::Mask,
        }
    }
}

/// Which way a command that follows `Also=` switches the other units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlsoSwitch {
    Enable,
    Disable,
}

/// How the operator gets a missing file into the export, by where the
/// file has a row. Only the two copies leave the plan unchanged, so only
/// they come with a command to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncludeFile {
    /// Include its row, which is on the Systemd Units page.
    OnThisPage,
    /// Include its row under Configuration Files.
    UnderConfigurationFiles,
    /// Its row on the Systemd Units page says why it is left out, and an
    /// include there does not change that.
    RowHereSaysWhy,
    /// As [`Self::RowHereSaysWhy`], for a row under Configuration Files.
    ConfigurationRowSaysWhy,
    /// It has no row, and its path is under `/etc`.
    CopyFile,
    /// It has no row, and `/etc` is not where it is, such as a drop-in
    /// under `/run`.
    CopySettings,
}

impl IncludeFile {
    /// Whether the operator adds the unit's command by hand as well.
    pub fn needs_command(self) -> bool {
        matches!(self, Self::CopyFile | Self::CopySettings)
    }
}

/// Where the row is that takes a file out of the export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcludeFile {
    /// On the Systemd Units page.
    OnThisPage,
    /// Under Configuration Files.
    UnderConfigurationFiles,
}

/// What the operator must know before following a row's advice, and the
/// reason does not say. Tagged `kind`, as a reason is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeclinedWarning {
    /// The unit's own command also switches `members`, which the source
    /// host does not have that way, or whose state there is not known.
    AlsoSwitched {
        switch: AlsoSwitch,
        members: Vec<UnitName>,
    },
    /// The unit's own `enable` also enables what its `Also=` names, which
    /// inspectah could not list.
    AlsoNotListed,
    /// More than one host has the mount unit, and the export carries one
    /// host's file, which may not be the one the row describes.
    MountMergedFromHosts,
}

/// Why the export writes no command for a unit.
///
/// Where the sentence ends in a colon, commands follow it; the view
/// carries them beside the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeclinedReason {
    /// A masked `tmp.mount`.
    TmpMountNeeded,
    /// The image needs the unit, or needs it unmasked.
    UnitNeededByImage { action: DeclinedAction },
    /// An enable or a `set-default`, and the package is excluded.
    UnitPackageExcluded {
        action: DeclinedAction,
        package: String,
    },
    /// An enable or a `set-default`, and the package is left out because
    /// nothing included needs it.
    UnitPackageNotNeeded {
        action: DeclinedAction,
        package: String,
    },
    /// An enable or a `set-default`, and no scan data puts the package in
    /// the image. `install_line`: whether the commands install it, which
    /// they do when its name can be written in a `RUN` line.
    UnitPackageNotInImage {
        action: DeclinedAction,
        package: String,
        install_line: bool,
    },
    /// A disable or a mask, and the package is not in the image.
    UnitPackageAbsent {
        action: DeclinedAction,
        package: String,
    },
    /// The unit's own file is not in the export.
    UnitFileNotInExport {
        action: DeclinedAction,
        path: String,
        include: IncludeFile,
    },
    /// A fleet row whose unit file no host recorded.
    UnitFileNotRecorded { action: DeclinedAction },
    /// The export carries a unit file that would load in place of the
    /// recorded one.
    OtherUnitFileInExport {
        action: DeclinedAction,
        path: String,
        exclude: ExcludeFile,
    },
    /// The export carries a file at the path a mask needs.
    MaskBlockedByFile { path: String, exclude: ExcludeFile },
    /// A file that sets what starts the unit is not in the export.
    InstallFileNotInExport {
        action: DeclinedAction,
        path: String,
        include: IncludeFile,
    },
    /// The export carries a file the recorded unit did not use.
    InstallFileNotUsed {
        action: DeclinedAction,
        path: String,
        exclude: ExcludeFile,
    },
    /// The hosts of a fleet hold different versions of a file the unit
    /// depends on.
    UnitFileVaries {
        action: DeclinedAction,
        path: String,
    },
    /// A drop-in that changes what an instance reads is not in the export.
    InstanceDropInNotInExport {
        action: DeclinedAction,
        path: String,
        include: IncludeFile,
    },
    /// The drop-in that names a timer's unit is not in the export.
    TimerDropInNotInExport { path: String, include: IncludeFile },
    /// The unit a timer starts is not known.
    TimerUnitNotKnown,
    /// The file of the unit a timer starts is not in the export.
    TimerUnitFileNotInExport {
        trigger: UnitName,
        path: String,
        include: IncludeFile,
    },
    /// An instance's configuration file is not in the export.
    InstanceConfigNotInExport { path: String, include: IncludeFile },
    /// Redaction changed an instance's configuration file.
    InstanceConfigRedacted { path: String },
    /// The scan holds no copy of an instance's configuration.
    InstanceConfigNotInScan { path: String },
    /// An instance's configuration path holds a `..`.
    InstanceConfigPathNotFollowed { path: String },
    /// A setting that names a file for the instance was not understood.
    InstanceSettingNotUnderstood {
        setting: String,
        path: String,
        line: usize,
    },
    /// A drop-in, or a directory of them, could not be read on the host.
    InstanceDropInNotRead { path: String },
    /// Enabling would also enable units the host has off.
    AlsoEnables { members: Vec<UnitName> },
    /// Disabling would also disable units the host has on.
    AlsoDisables { members: Vec<UnitName> },
    /// The command would also switch units the host has another way, and
    /// the lines to add come close without matching it.
    AlsoPartlyMatched {
        switch: AlsoSwitch,
        members: Vec<UnitName>,
    },
    /// The command would also switch units the host has another way, and
    /// no line to add is known.
    AlsoNotMatched {
        switch: AlsoSwitch,
        members: Vec<UnitName>,
    },
    /// The source host has the unit one way and `members` the other, and
    /// each one's `Also=` names the other, directly or through another
    /// unit, so every command switches them together. No command is given.
    AlsoSwitchTogether {
        switch: AlsoSwitch,
        members: Vec<UnitName>,
    },
    /// The command would also switch units whose own rows do not.
    AlsoRowDisagrees {
        switch: AlsoSwitch,
        members: Vec<UnitName>,
    },
    /// Enabling would also enable instances with no row, whose
    /// configuration was not checked.
    AlsoInstanceNotChecked { members: Vec<UnitName> },
    /// Disabling would also disable units the image needs. `can_mask`:
    /// whether a mask of the unit itself is the way round it.
    AlsoNeededByImage {
        members: Vec<UnitName>,
        can_mask: bool,
    },
    /// A file under `/etc` takes part in which units switch together.
    AlsoSetByFile {
        action: DeclinedAction,
        path: String,
    },
    /// A fleet: its hosts may not agree on the units that switch together.
    AlsoOnFleet {
        switch: AlsoSwitch,
        members: Vec<UnitName>,
    },
    /// The service that installs Flatpak applications has the name of a
    /// unit from the host. `has_row`: whether that unit has a row to
    /// exclude.
    FlatpakUnitNameTaken { unit: UnitName, has_row: bool },
    /// The file of the service that installs Flatpak applications cannot
    /// be written beside another file the export carries.
    FlatpakUnitFileBlocked { path: String },
}
