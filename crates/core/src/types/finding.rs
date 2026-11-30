use super::advisory::ReportAdvisory;
use super::machine_state::{CarriableMember, OverrideLevel};
use crate::defaults::reasons::DefaultReason;
use serde::{Deserialize, Serialize};

/// The report advisory kinds under the name `FindingKind` uses; one enum,
/// so the two names cannot drift apart.
pub use super::advisory::ReportAdvisoryType as AdvisoryType;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingKind {
    Actionable {
        include: bool,
    },
    Advisory {
        advisory_type: AdvisoryType,
        rationale: String,
    },
    /// Informational inventory — displayed but never included in
    /// Containerfile output and non-toggleable across all interactive
    /// surfaces. Used for network findings.
    Inventory,
    /// A configuration file that belongs to one machine. Excluded by
    /// default; `include` is true only after an operator override. Only a
    /// carriable member can be named here, so a credential cannot be
    /// included.
    MachineState {
        member: CarriableMember,
        include: bool,
    },
}

impl Default for FindingKind {
    fn default() -> Self {
        Self::included()
    }
}

impl FindingKind {
    pub fn included() -> Self {
        Self::Actionable { include: true }
    }

    pub fn excluded() -> Self {
        Self::Actionable { include: false }
    }

    pub fn advisory(advisory_type: AdvisoryType, rationale: impl Into<String>) -> Self {
        Self::Advisory {
            advisory_type,
            rationale: rationale.into(),
        }
    }

    pub fn inventory() -> Self {
        Self::Inventory
    }

    /// Convert a legacy bool into FindingKind (true → included, false → excluded).
    pub fn from_bool(include: bool) -> Self {
        if include {
            Self::included()
        } else {
            Self::excluded()
        }
    }

    /// Merge-safe include setter: preserves Advisory and Inventory semantics.
    /// Only Actionable findings have their include flag changed; Advisory and
    /// Inventory findings are non-toggleable and pass through unchanged.
    ///
    /// A machine-state finding keeps its variant: only its `include`
    /// changes, and only when the member is overridable.
    pub fn with_include(&self, val: bool) -> Self {
        match self {
            Self::Advisory { .. } | Self::Inventory => self.clone(),
            Self::MachineState { member, .. } => {
                if member.override_level() == super::machine_state::OverrideLevel::Never {
                    self.clone()
                } else {
                    Self::MachineState {
                        member: *member,
                        include: val,
                    }
                }
            }
            Self::Actionable { .. } => Self::from_bool(val),
        }
    }

    pub fn is_included(&self) -> bool {
        matches!(
            self,
            Self::Actionable { include: true } | Self::MachineState { include: true, .. }
        )
    }

    /// Whether this is a machine-state class row.
    pub fn is_machine_state(&self) -> bool {
        matches!(self, Self::MachineState { .. })
    }

    pub fn is_advisory(&self) -> bool {
        matches!(self, Self::Advisory { .. })
    }

    pub fn is_inventory(&self) -> bool {
        matches!(self, Self::Inventory)
    }
}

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

impl Disposition {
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
    /// `fleet` says whether the snapshot is a fleet's. It changes nothing
    /// yet: a fleet machine-state row on a member that names the machine
    /// goes to `Warn` once members carry that property.
    pub fn level(&self, _fleet: bool) -> OverrideLevel {
        match self {
            Self::Decided { reason: None, .. } => OverrideLevel::Plain,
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

/// Serde default helper: returns `FindingKind::excluded()`.
/// Used for fields that default to excluded (e.g. tuned_disposition).
pub fn default_finding_excluded() -> FindingKind {
    FindingKind::excluded()
}

/// Serde default helper: returns `FindingKind::inventory()`.
/// Used for fields that default to inventory (e.g. network items).
pub fn default_finding_inventory() -> FindingKind {
    FindingKind::inventory()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_finding_kind_serde_roundtrip_actionable() {
        let kind = FindingKind::included();
        let json = serde_json::to_string(&kind).unwrap();
        let parsed: FindingKind = serde_json::from_str(&json).unwrap();
        assert_eq!(kind, parsed);
        assert!(parsed.is_included());
        assert!(!parsed.is_advisory());
    }

    #[test]
    fn test_finding_kind_serde_roundtrip_advisory() {
        let kind = FindingKind::advisory(AdvisoryType::UnbackedVarDir, "No tmpfiles.d backing");
        let json = serde_json::to_string(&kind).unwrap();
        let parsed: FindingKind = serde_json::from_str(&json).unwrap();
        assert_eq!(kind, parsed);
        assert!(!parsed.is_included());
        assert!(parsed.is_advisory());
    }

    #[test]
    fn test_advisory_json_shape() {
        let kind = FindingKind::advisory(AdvisoryType::Modernization, "xinetd is deprecated");
        let json = serde_json::to_string(&kind).unwrap();
        assert!(json.contains(r#""kind":"advisory"#));
        assert!(json.contains(r#""advisory_type":"modernization"#));
        assert!(json.contains(r#""rationale":"xinetd is deprecated"#));
    }

    #[test]
    fn test_finding_kind_serde_roundtrip_inventory() {
        let kind = FindingKind::inventory();
        let json = serde_json::to_string(&kind).unwrap();
        let parsed: FindingKind = serde_json::from_str(&json).unwrap();
        assert_eq!(kind, parsed);
        assert!(!parsed.is_included());
        assert!(!parsed.is_advisory());
        assert!(parsed.is_inventory());
    }

    #[test]
    fn test_inventory_json_shape() {
        let kind = FindingKind::inventory();
        let json = serde_json::to_string(&kind).unwrap();
        assert!(json.contains(r#""kind":"inventory"#));
        // No additional fields — unit variant
        assert!(!json.contains("include"));
        assert!(!json.contains("advisory_type"));
    }

    #[test]
    fn machine_state_round_trips_and_toggles_in_place() {
        let kind = FindingKind::MachineState {
            member: CarriableMember::IscsiInitiatorName,
            include: false,
        };
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"machine_state","member":"iscsi_initiator_name","include":false}"#
        );
        assert_eq!(serde_json::from_str::<FindingKind>(&json).unwrap(), kind);
        assert!(!kind.is_included());
        assert!(kind.is_machine_state());
        assert!(!kind.is_advisory() && !kind.is_inventory());
        let on = kind.with_include(true);
        assert!(on.is_included());
        assert!(on.is_machine_state());
        assert_eq!(on.with_include(false), kind);
    }

    #[test]
    fn a_credential_cannot_be_a_machine_state_disposition() {
        let json = r#"{"kind":"machine_state","member":"kerberos_keytab","include":true}"#;
        assert!(serde_json::from_str::<FindingKind>(json).is_err());
    }

    #[test]
    fn test_default_is_included() {
        let kind = FindingKind::default();
        assert!(kind.is_included());
    }
}
