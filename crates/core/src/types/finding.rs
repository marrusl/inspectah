use super::advisory::ReportAdvisory;
use super::machine_state::{CarriableMember, OverrideLevel};
use crate::defaults::reasons::DefaultReason;
use serde::{Deserialize, Serialize};

/// The report advisory kinds under a shorter name; one enum, so the two
/// names cannot drift apart.
pub use super::advisory::ReportAdvisoryType as AdvisoryType;

/// What the operator can do with a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Disposition {
    /// A decision is offered on this row. `include` is the answer in force.
    Decided {
        include: bool,
        /// Why the default is what it is, when a rule set it. Kept when an
        /// operator edits the row.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<DefaultReason>,
        /// An operator action set `include`.
        #[serde(default)]
        edited: bool,
    },
    /// The item is on the host and never ships. No decision is offered.
    Locked {
        reason: crate::defaults::reasons::LockReason,
    },
    /// This row offers no decision. Whether the thing it describes ships
    /// is decided on another row, or it does not ship.
    Informational {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        advisory: Option<ReportAdvisory>,
    },
}

/// An absent `disposition` key on a row whose field names no other default
/// reads as included, with no reason and no edit.
impl Default for Disposition {
    fn default() -> Self {
        Self::included()
    }
}

impl Disposition {
    /// Informational, with no advisory: a row that offers no decision.
    pub fn informational() -> Self {
        Self::Informational { advisory: None }
    }

    /// Whether the row is locked: on the host, never shipped, no decision
    /// offered.
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Locked { .. })
    }

    /// Whether this is a machine-state class row (see
    /// [`Self::machine_state_member`]).
    pub fn is_machine_state(&self) -> bool {
        self.machine_state_member().is_some()
    }

    /// Whether this is an informational row carrying a report advisory.
    pub fn is_advisory(&self) -> bool {
        self.advisory().is_some()
    }

    /// Whether this is an informational row with no advisory.
    pub fn is_inventory(&self) -> bool {
        matches!(self, Self::Informational { advisory: None })
    }

    /// Whether the row offers a decision.
    pub fn is_decided(&self) -> bool {
        matches!(self, Self::Decided { .. })
    }

    /// Whether the row is informational.
    pub fn is_informational(&self) -> bool {
        matches!(self, Self::Informational { .. })
    }

    /// The report advisory an informational row carries, if any.
    pub fn advisory(&self) -> Option<&ReportAdvisory> {
        match self {
            Self::Informational { advisory } => advisory.as_ref(),
            Self::Decided { .. } | Self::Locked { .. } => None,
        }
    }

    /// The carriable member a machine-state row names: a decided row with a
    /// `machine_state` or `machine_state_varies` reason, or a row locked as
    /// `machine_identity`.
    pub fn machine_state_member(&self) -> Option<CarriableMember> {
        match self {
            Self::Decided {
                reason:
                    Some(
                        DefaultReason::MachineState { member }
                        | DefaultReason::MachineStateVaries { member },
                    ),
                ..
            }
            | Self::Locked {
                reason: crate::defaults::reasons::LockReason::MachineIdentity { member },
            } => Some(*member),
            _ => None,
        }
    }

    /// Included, with no reason and no edit.
    pub fn included() -> Self {
        Self::from_bool(true)
    }

    /// Excluded, with no reason and no edit.
    pub fn excluded() -> Self {
        Self::from_bool(false)
    }

    /// Decided as `include`, with no reason and no edit.
    pub fn from_bool(include: bool) -> Self {
        Self::decided(include, None)
    }

    /// What a default rule writes: `include` and its reason, no edit.
    pub fn decided(include: bool, reason: Option<DefaultReason>) -> Self {
        Self::Decided {
            include,
            reason,
            edited: false,
        }
    }

    /// What an operator op writes: `include`, the reason kept, and
    /// `edited` set. A locked or informational row offers no decision and
    /// is returned unchanged; the op is refused before it gets here.
    pub fn with_edit(&self, include: bool) -> Self {
        match self {
            Self::Decided { reason, .. } => Self::Decided {
                include,
                reason: reason.clone(),
                edited: true,
            },
            Self::Locked { .. } | Self::Informational { .. } => self.clone(),
        }
    }

    /// Whether the row ships.
    pub fn is_included(&self) -> bool {
        matches!(self, Self::Decided { include: true, .. })
    }

    /// How an include is offered on this row: `Plain` or `Warn` for a
    /// decided row, read from its reason (`Plain` with none), and `Locked`
    /// for a row that offers no decision. Never `Never`.
    ///
    /// `fleet` says whether the snapshot is a fleet's. In a fleet a
    /// `machine_state` row on a member that names the machine is at `Warn`
    /// whatever the member's own level (spec § 6.9, decision 37): one
    /// click would otherwise ship one host's identity to hosts that never
    /// held the file.
    pub fn level(&self, fleet: bool) -> OverrideLevel {
        match self {
            Self::Decided { reason: None, .. } => OverrideLevel::Plain,
            Self::Decided {
                reason: Some(DefaultReason::MachineState { member }),
                ..
            } if fleet && member.names_machine() => OverrideLevel::Warn,
            Self::Decided {
                reason: Some(reason),
                ..
            } => reason.level(),
            Self::Locked { .. } | Self::Informational { .. } => OverrideLevel::Locked,
        }
    }
}

/// Which count a row falls in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    /// In the image.
    Included,
    /// Left out of the image, by a rule, an edit or a lock.
    Excluded,
    /// Never a candidate for the image, or another row decides it.
    Informational,
}

/// The Export dialog's line for the informational rows its stats count
/// (spec § 9.3 item 1): a catalog message, tagged `kind`, built by the UI
/// from the stats it is given, so the sentence is never written in code.
/// The variant names what was summed: a single host's stats count
/// packages and configs only, a fleet's every section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InformationalRows {
    /// Informational package and configuration rows.
    InformationalPackageAndConfigRows { count: u32 },
    /// Informational rows of every section.
    InformationalRowsInAllSections { count: u32 },
}

/// The bucket a disposition counts in. Every count is built with this.
pub fn bucket(d: &Disposition) -> Bucket {
    match d {
        Disposition::Decided { include: true, .. } => Bucket::Included,
        Disposition::Decided { include: false, .. } | Disposition::Locked { .. } => {
            Bucket::Excluded
        }
        Disposition::Informational { .. } => Bucket::Informational,
    }
}

/// Spec field name: `shadow_type` (not `override_type`)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShadowType {
    DropIn,
    FullShadow,
}

/// Serde default helper: excluded, with no reason and no edit.
/// Used for fields that default to excluded (e.g. tuned_disposition).
pub fn default_finding_excluded() -> Disposition {
    Disposition::excluded()
}

/// Serde default helper: informational, with no advisory.
/// Used for fields that default to informational (e.g. network items).
pub fn default_finding_inventory() -> Disposition {
    Disposition::informational()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_is_included() {
        assert_eq!(Disposition::default(), Disposition::included());
    }
}
