//! What a refine row says about a link, an install section or a mount unit
//! that inspectah reports and has no decision for, as a catalog message:
//! one enum, tagged `kind`, each variant one catalog entry. The pipeline
//! (`inspectah_pipeline::render::unit_finding`) picks the reason and builds the
//! commands that go with it.

use serde::{Deserialize, Serialize};

use super::declined::IncludeFile;
use super::units::{InstallUnknown, ManualLinkCause, UnitName};

/// Why a link is not carried, as the sentence says it: a
/// [`ManualLinkCause`] whose link an operator can add, with an
/// undetermined section's reason in place of `Undetermined`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkCause {
    StaticUnit,
    NotInInstall,
    PartialInstall,
    HostInstallOnly,
    Specifier,
    ForeignName,
    UpheldBy,
    Unreadable,
}

impl LinkCause {
    /// The cause of a link to add; `None` for a link tied to a device, and
    /// for one the source host does not have.
    pub fn of(cause: ManualLinkCause) -> Option<Self> {
        Some(match cause {
            ManualLinkCause::StaticUnit => Self::StaticUnit,
            ManualLinkCause::NotInInstall => Self::NotInInstall,
            ManualLinkCause::PartialInstall => Self::PartialInstall,
            ManualLinkCause::HostInstallOnly => Self::HostInstallOnly,
            ManualLinkCause::Undetermined { reason } => match reason {
                InstallUnknown::Specifier => Self::Specifier,
                InstallUnknown::ForeignName => Self::ForeignName,
                InstallUnknown::UpheldBy => Self::UpheldBy,
                InstallUnknown::Unreadable => Self::Unreadable,
            },
            ManualLinkCause::HostDevice | ManualLinkCause::VendorInstallOnly => return None,
        })
    }

    /// Whether the package's own install may have made the link in the
    /// image, so a command that adds it has to work when it is there.
    pub fn may_be_in_image(self) -> bool {
        match self {
            Self::StaticUnit | Self::NotInInstall | Self::HostInstallOnly => false,
            Self::PartialInstall
            | Self::Specifier
            | Self::ForeignName
            | Self::UpheldBy
            | Self::Unreadable => true,
        }
    }
}

/// Why inspectah could not work out the links a unit's install settings
/// make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallTrouble {
    Specifier,
    ForeignName,
    UpheldBy,
    /// `UpheldBy=` on a source host whose systemd ignores it.
    UpheldByIgnored,
    Unreadable,
}

/// What is left to do for a mount unit the export renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenamedMountStep {
    Nothing,
    /// Its `Options=` has no `nofail`.
    AddNofail,
    /// Its drop-ins keep the old name, so they do not apply.
    MoveDropIns,
}

/// What a reported row says. Where the sentence ends in a colon, commands
/// follow it; the view carries them beside the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FindingReason {
    /// A `.wants` or `.requires` link the export does not make.
    LinkNotInImage { cause: LinkCause },
    /// An alias the export does not make.
    AliasNotInImage { cause: LinkCause },
    /// An `.upholds` link the export does not make. No `systemctl` verb
    /// makes one, so the sentence gives the setting that does the same.
    UpholdsLinkNotInImage {
        cause: LinkCause,
        unit: UnitName,
        parent: UnitName,
    },
    /// An `.upholds` link on a source host whose systemd ignores it.
    UpholdsLinkIgnored,
    /// A link to a unit whose own file is not in the export.
    LinkUnitFileNotInExport { path: String, include: IncludeFile },
    /// A link to a unit tied to a device of the source host.
    LinkTiedToDevice,
    /// A link the package makes and this host's files drop.
    LinkOnlyFromPackage,
    /// As [`Self::LinkOnlyFromPackage`], where the export writes a file at
    /// the link's path.
    LinkReplacedByFile,
    /// A unit that only this host's files name in `parent`'s `Also=`.
    PairedOnlyOnHost { parent: UnitName },
    /// A unit that only the package names in `parent`'s `Also=`.
    PairedOnlyByPackage { parent: UnitName },
    /// A file that sets the links is not in the export.
    LinkFileNotInExport { path: String, include: IncludeFile },
    /// A unit whose install settings inspectah could not work out.
    InstallSettingsUnknown { trouble: InstallTrouble },
    /// A mount unit the image enables under the name `unit`, because the
    /// image holds `link` as a link.
    MountEnabledRenamed {
        unit: UnitName,
        link: String,
        step: RenamedMountStep,
    },
    /// A renamed mount unit that is not enabled because it assigns `Also=`.
    MountRenamedNotEnabled {
        unit: UnitName,
        link: String,
        step: RenamedMountStep,
    },
    /// A renamed mount unit that is not enabled on the source host either.
    MountRenamedOff { unit: UnitName, link: String },
    /// A mount unit whose new name the source host gives another unit.
    MountNameTaken { unit: UnitName, link: String },
    /// A mount unit under a link of the image that the export does not
    /// rename. `pair`: it goes with an automount or a mount unit of the
    /// same name. `enabled`: the source host has it enabled.
    MountNeedsRename {
        link: String,
        pair: bool,
        enabled: bool,
    },
    /// A renamed mount unit whose file the export withholds: another file,
    /// `other`, is in its way, or its own copies differ.
    MountFileConflict {
        unit: UnitName,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        other: Option<String>,
    },
    /// A mount point the image manages. `in_export`: the export carries a
    /// unit file for it.
    MountPointManaged {
        mount_point: String,
        in_export: bool,
    },
    /// An enabled mount or automount unit whose mount point systemd cannot
    /// create on the target, since it is in the read-only image.
    MountOverImage {
        mount_point: String,
        lacks_nofail: bool,
    },
    /// An enabled mount, automount or swap unit, copied and not enabled.
    MountNotEnabled { lacks_nofail: bool },
    /// An enabled mount, automount or swap unit whose file is not in the
    /// export.
    MountFileNotInExport { path: String, include: IncludeFile },
    /// A unit that is not enabled on the source host either.
    MountOff { copied: bool },
    /// A masked mount, automount or swap unit.
    MountNotMasked,
    /// As [`Self::MountNotMasked`], where the export carries its file.
    MountMaskBlocked,
    /// A masked unit of a mount point the image manages.
    ManagedMountNotMasked { mount_point: String },
    /// A masked `tmp.mount`.
    TmpMountNotMasked,
    /// The administrator's `tmp.mount`, which the image starts.
    TmpMountReplaced,
}
