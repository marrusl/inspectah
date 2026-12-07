//! Why a default is what it is, and why a row is locked.
//!
//! Each reason is a wire key (`kind`) plus typed fields. The snapshot and
//! the refine API carry these and never a sentence; each surface turns a
//! key into text from the catalog. [`DefaultReason`] sits only on a decided
//! row and [`LockReason`] only on a locked one, so a reason cannot be
//! written on the wrong disposition.

use serde::{Deserialize, Serialize};

use crate::types::machine_state::{CarriableMember, OverrideLevel};

/// Why a decided row's default is what it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DefaultReason {
    /// A carriable machine-state path. Holds a carriable member, so a
    /// credential cannot be named here.
    MachineState { member: CarriableMember },
    /// A configuration machine-state member whose content differs across
    /// a fleet's hosts.
    MachineStateVaries { member: CarriableMember },
    /// A unit that updates packages in place.
    RuntimeUpdater,
    /// An Orphaned config: its file name contains the name of a removed
    /// package.
    RemovedPackageLeftover { package: String },
    /// A language environment below high confidence.
    LowConfidence,
    /// An anaconda default package.
    InstallerDefault,
    /// A package whose install route is repo-less.
    UnknownProvenance,
    /// A package the classifier puts in its investigate bucket.
    NeedsReview { cause: NeedsReviewCause },
    /// A package that is not explicit, pulled in by `parents`. The field
    /// is omitted when no puller is known, and the catalog then says only
    /// that it was installed as a dependency.
    InstalledWith {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parents: Vec<String>,
    },
    /// An auto package nothing included pulls in.
    NotNeeded,
    /// An auto package that owns an enabled unit and is held.
    UnitOwnerHeld { hold: OwnerHold },
    /// A fleet row not present on every host.
    NotOnEveryHost,
    /// A fleet path whose winning variant is held by one host.
    PerHostContent,
    /// A fleet row whose hosts did not all include it, for differing or no
    /// stated reasons.
    NotIncludedOnEveryHost,
    /// A fleet unit row whose unit will not exist in the image. `package`
    /// names the package its file would come from, and is omitted when no
    /// package provides the unit (a local unit file the export does not
    /// carry).
    UnitNotInImage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        package: Option<String>,
    },
    /// A stock tuned profile in a fleet.
    StockTunedProfile,
    /// A SELinux file-context rule that a fleet's hosts set differently.
    ValueDiffersAcrossHosts,
    /// A fleet unmanaged path where some entries are offered and others
    /// not.
    EntryKindsDiffer,
    /// A repo file or key the repo ownership reconciliation excludes.
    RepoOwnership { cause: RepoOwnershipCause },
    /// A generated timer whose cron job is excluded.
    CronJobExcluded { cron_job: String },
    /// A fleet kernel argument whose winning value no spelling can write
    /// beside other arguments: an occurrence holds an odd number of `"`,
    /// which reads to the end of any line (spec § 6.6).
    UnwritableKernelArgument,
}

impl DefaultReason {
    /// The override level this reason puts a decided row at: `Plain` or
    /// `Warn`, never `Never` or `Locked`.
    pub fn level(&self) -> OverrideLevel {
        match self {
            Self::MachineState { member } => member.override_level(),
            Self::MachineStateVaries { .. }
            | Self::UnknownProvenance
            | Self::ValueDiffersAcrossHosts => OverrideLevel::Warn,
            Self::RuntimeUpdater
            | Self::RemovedPackageLeftover { .. }
            | Self::LowConfidence
            | Self::InstallerDefault
            | Self::NeedsReview { .. }
            | Self::InstalledWith { .. }
            | Self::NotNeeded
            | Self::UnitOwnerHeld { .. }
            | Self::NotOnEveryHost
            | Self::PerHostContent
            | Self::NotIncludedOnEveryHost
            | Self::UnitNotInImage { .. }
            | Self::StockTunedProfile
            | Self::EntryKindsDiffer
            | Self::RepoOwnership { .. }
            | Self::CronJobExcluded { .. }
            | Self::UnwritableKernelArgument => OverrideLevel::Plain,
        }
    }
}

/// Why the classifier puts a package in its investigate bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedsReviewCause {
    /// Installed from a local RPM.
    LocalInstall,
    /// No repo serves it.
    NoRepoSource,
    /// The scan's lookup of its source repo failed, so whether a repo
    /// serves it is unknown.
    SourceRepoUnknown,
    /// The scan could not run dnf to look up its source repo, so whether
    /// a repo serves it is unknown until dnf is usable.
    DnfUnavailable,
    /// Older than the base image's version.
    VersionDowngrade,
    /// No base image package list to compare with.
    NoBaseline,
}

/// Why an auto package that owns a unit enabled on the source host is not
/// carried by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerHold {
    /// It, or a package installing it may pull in, comes from a repo the
    /// host has disabled. The plain install line does not enable it.
    DisabledRepo,
    /// A package installing it may pull in has no repo the image enables
    /// to install it from by name: a local RPM, or one from a repo the
    /// export does not carry.
    NoRepo,
    /// It, or a package installing it may pull in, has a requirement that
    /// may need a package the host did not have
    /// (`RpmSection::unresolved_requirements`).
    Unresolved,
    /// It, or a package installing it may pull in, was installed from a
    /// repo the host enabled from a captured `.repo` file, and this export
    /// cannot install from: the operator excluded it in refine, or its
    /// file is not staged.
    RepoExcluded,
    /// A package installing it may pull in has no known source repo: the
    /// scan's lookup failed
    /// ([`RepoAttribution::LookupFailed`](crate::types::repo::RepoAttribution::LookupFailed)),
    /// so whether a repo serves it is unknown until a re-scan answers it.
    SourceRepoUnknown,
}

/// Why the repo ownership reconciliation excludes a repo file or key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoOwnershipCause {
    /// No kept repo section names it.
    Unnamed,
    /// A default repo file.
    DefaultRepo,
    /// A rejected key.
    RejectedKey,
    /// A key the base image already holds.
    BaseImageKey,
}

/// Why a row is locked: the item is on the host, and inspectah is certain
/// it is wrong for the target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LockReason {
    /// A service incompatible with an image-based host.
    IncompatibleService,
    /// inspectah's own COPR repo file.
    InspectahOwnRepo,
    /// An anaconda platform package.
    InstallerPlatform,
    /// A fleet machine-state member that names the machine, whose content
    /// differs across hosts.
    MachineIdentity { member: CarriableMember },
}
