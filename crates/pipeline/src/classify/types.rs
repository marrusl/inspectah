//! The types the classifier decides in: a row's triage bucket, its
//! primary reason and its annotations.

use inspectah_core::catalog;
use inspectah_core::defaults::reasons::NeedsReviewCause;
use inspectah_core::defaults::rules::AnacondaClass;
use serde::{Deserialize, Serialize};

/// The wire name of [`TriageReason::UnresolvedRedactionHint`], which is
/// also its catalog key.
pub const UNRESOLVED_REDACTION_HINT: &str = "unresolved_redaction_hint";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageBucket {
    Baseline,
    Site,
    Investigate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregateBucket {
    Investigate,
    Divergent,
    Partial,
    Universal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prevalence {
    pub count: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregateTriage {
    pub bucket: AggregateBucket,
    pub prevalence: Prevalence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum Triage {
    #[serde(rename = "single_host")]
    SingleHost(TriageBucket),
    #[serde(rename = "aggregate")]
    Aggregate(AggregateTriage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageAnnotation {
    SensitivePath,
    FirstBootProvisioned,
    RequiresProjectedPackage { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageReason {
    PackageBaselineMatch,
    PackageUserAdded,
    PackageVersionChanged,
    PackageProvenanceUnavailable,
    PackageLocalInstall,
    PackageNoRepoSource,
    /// The scan's source-repo lookup failed for it
    /// ([`RepoAttribution::LookupFailed`](inspectah_core::types::repo::RepoAttribution::LookupFailed)).
    PackageSourceRepoUnknown,
    /// The scan could not run dnf to look up its source repo
    /// ([`LookupFailure::DnfUnavailable`](inspectah_core::types::repo::LookupFailure::DnfUnavailable)).
    PackageDnfUnavailable,
    PackageConfigCaptured,
    ConfigDefault,
    ConfigBaselineMatch,
    ConfigModified,
    ConfigUnowned,
    ConfigOrphaned,
    ServiceBaselineMatch,
    ServiceNonDefaultState,
    ServiceUnknownOrigin,
    ServiceDropInPresent,
    QuadletUserDeployed,
    QuadletPresentInBaseImage,
    FlatpakProvisionedOnFirstBoot,
    FlatpakIncompleteProvenance,
    TunedBaselineMatch,
    TunedNonDefaultProfile,
    TunedCustomProfile,
    TunedUnusualState,
    SensitivePath,
    PackagePlatformPlumbing,
    PackageInstallerDefault,
    PackageInstallerPromotedService,
    PackageInstallerPromotedConfig,
    PackageInstallerAmbiguous,
    PackageInstallerEvidenceUnavailable,
    /// A config file holds a value redaction flagged and could not
    /// resolve. Its text is the catalog entry for
    /// [`UNRESOLVED_REDACTION_HINT`].
    UnresolvedRedactionHint,
}

impl TriageReason {
    /// How the anaconda classifier classed a package, when this is one of
    /// its reasons.
    pub fn anaconda_class(&self) -> Option<AnacondaClass> {
        match self {
            Self::PackagePlatformPlumbing => Some(AnacondaClass::Platform),
            Self::PackageInstallerDefault => Some(AnacondaClass::InstallerDefault),
            Self::PackageInstallerPromotedService
            | Self::PackageInstallerPromotedConfig
            | Self::PackageInstallerAmbiguous
            | Self::PackageInstallerEvidenceUnavailable => Some(AnacondaClass::Kept),
            _ => None,
        }
    }

    pub fn display_string(&self) -> &'static str {
        match self {
            Self::PackageBaselineMatch => "Matches base image",
            Self::PackageUserAdded => "User-added package",
            Self::PackageVersionChanged => "Version changed from base image",
            Self::PackageProvenanceUnavailable => "Unknown origin \u{2014} no baseline available",
            Self::PackageLocalInstall => "Locally installed RPM \u{2014} not from a repository",
            Self::PackageNoRepoSource => "Unknown origin \u{2014} no repository source",
            Self::PackageSourceRepoUnknown => {
                "Source repo unknown \u{2014} re-scan with repository access"
            }
            Self::PackageDnfUnavailable => {
                "Source repo unknown \u{2014} make dnf usable on the host, then re-scan"
            }
            Self::PackageConfigCaptured => "Contents captured via config files",
            Self::ConfigDefault => "RPM default \u{2014} unmodified",
            Self::ConfigBaselineMatch => "Matches base image",
            Self::ConfigModified => "Modified from RPM default",
            Self::ConfigUnowned => "Not owned by any installed package",
            Self::ConfigOrphaned => "Orphaned \u{2014} owning package removed",
            Self::ServiceBaselineMatch => "Matches base image service state",
            Self::ServiceNonDefaultState => "Non-default service state",
            Self::ServiceUnknownOrigin => "Service not from any installed RPM",
            Self::ServiceDropInPresent => "Drop-in override present",
            Self::QuadletUserDeployed => "User-deployed container workload",
            Self::QuadletPresentInBaseImage => "Quadlet present in base image",
            Self::FlatpakProvisionedOnFirstBoot => "Flatpak provisioned at first boot",
            Self::FlatpakIncompleteProvenance => "Incomplete provenance for manifest",
            Self::TunedBaselineMatch => "Matches base image tuned profile",
            Self::TunedNonDefaultProfile => "Non-default tuned profile",
            Self::TunedCustomProfile => "Custom profile in /etc/tuned/",
            Self::TunedUnusualState => "Tuned in unusual state",
            Self::SensitivePath => "Security-sensitive path \u{2014} verify before including",
            Self::PackagePlatformPlumbing => "Platform plumbing \u{2014} excluded by boot chain",
            Self::PackageInstallerDefault => {
                "Installed by Anaconda, no active customization detected"
            }
            Self::PackageInstallerPromotedService => {
                "Installer package with active service and config"
            }
            Self::PackageInstallerPromotedConfig => "Installer package with modified configuration",
            Self::PackageInstallerAmbiguous => {
                "Installed by Anaconda \u{2014} review for user intent"
            }
            Self::PackageInstallerEvidenceUnavailable => {
                "Installer package \u{2014} evidence unavailable"
            }
            Self::UnresolvedRedactionHint => catalog::label(UNRESOLVED_REDACTION_HINT)
                .expect("the classifier's catalog test covers this key"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageTag {
    pub triage: Triage,
    pub primary_reason: TriageReason,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<TriageAnnotation>,
}

impl TriageTag {
    /// Why a package is in the investigate bucket (decision 42), or `None`
    /// when it is not, or when the anaconda rules put it there (they
    /// decide those themselves).
    pub fn needs_review_cause(&self) -> Option<NeedsReviewCause> {
        if self.bucket() != TriageBucket::Investigate {
            return None;
        }
        match self.primary_reason {
            TriageReason::PackageLocalInstall => Some(NeedsReviewCause::LocalInstall),
            TriageReason::PackageNoRepoSource => Some(NeedsReviewCause::NoRepoSource),
            TriageReason::PackageSourceRepoUnknown => Some(NeedsReviewCause::SourceRepoUnknown),
            TriageReason::PackageDnfUnavailable => Some(NeedsReviewCause::DnfUnavailable),
            TriageReason::PackageVersionChanged => Some(NeedsReviewCause::VersionDowngrade),
            TriageReason::PackageProvenanceUnavailable => Some(NeedsReviewCause::NoBaseline),
            _ => None,
        }
    }

    /// Returns the single-host bucket, or maps aggregate buckets to the closest
    /// single-host equivalent for filtering/counting purposes.
    pub fn bucket(&self) -> TriageBucket {
        match &self.triage {
            Triage::SingleHost(b) => *b,
            Triage::Aggregate(ft) => match ft.bucket {
                AggregateBucket::Investigate => TriageBucket::Investigate,
                AggregateBucket::Divergent => TriageBucket::Investigate,
                AggregateBucket::Partial => TriageBucket::Site,
                AggregateBucket::Universal => TriageBucket::Baseline,
            },
        }
    }
}
