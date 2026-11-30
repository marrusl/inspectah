use super::finding::Disposition;
use serde::{Deserialize, Serialize};

use super::aggregate::AggregatePrevalence;
use super::sysctl::SysctlSection;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelModule {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub used_by: String,
    // A loaded module is informational: nothing in the Containerfile
    // mounts a decision on it, so an absent key must not read back as
    // an actionable, included finding.
    #[serde(default = "crate::types::finding::default_finding_inventory")]
    pub disposition: Disposition,
    pub aggregate: Option<AggregatePrevalence>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlternativeEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub status: String,
}

/// Unknown fields are refused, so a snapshot that still holds the removed
/// `grub_defaults` text does not load.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelBootSection {
    #[serde(default)]
    pub cmdline: String,
    /// The sysctl search path and runtime values, collected read-only.
    /// `None` when collection failed and on an aggregate.
    #[serde(default)]
    pub sysctl: Option<SysctlSection>,
    #[serde(default)]
    pub loaded_modules: Vec<KernelModule>,
    #[serde(default)]
    pub tuned_active: String,
    // Field-level `serde(default)` uses `Disposition::default()` (actionable,
    // included). A tuned profile that a snapshot never recorded a decision for
    // must not be baked into the Containerfile, so the default is excluded.
    #[serde(default = "crate::types::finding::default_finding_excluded")]
    pub tuned_disposition: Disposition,
    /// In a fleet, every active tuned profile the hosts have, by name, with
    /// the hosts that have it, in rank order: the most hosts first, a tie
    /// broken by the name's hash ([`crate::types::hash::value_hash`]). A
    /// host with no active profile is in no entry. `tuned_active` is the
    /// selected one. Absent on a single host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuned_values: Option<Vec<super::aggregate::ValueEntry<String>>>,
    pub locale: Option<String>,
    pub timezone: Option<String>,
    #[serde(default)]
    pub alternatives: Vec<AlternativeEntry>,
}

/// Returns true if the given tuned profile is a stock default that tuned's
/// recommendation engine would auto-select. These profiles ship with the
/// tuned package and are not admin-configured. Setting them to
/// profile_mode=manual in the Containerfile would override the automatic
/// selection, which is almost never the intent.
pub fn is_stock_tuned_profile(name: &str) -> bool {
    matches!(
        name,
        "throughput-performance"
            | "virtual-guest"
            | "balanced"
            | "desktop"
            | "latency-performance"
            | "network-latency"
            | "network-throughput"
            | "powersave"
            | "hpc-compute"
            | "intel-sst"
            | "optimize-serial-console"
            | "aws"
            | "atomic-guest"
            | "atomic-host"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    #[test]
    fn test_kernelboot_section_roundtrip() {
        let section = KernelBootSection {
            cmdline: "quiet crashkernel=auto".to_string(),
            sysctl: None,
            loaded_modules: vec![],
            tuned_active: "virtual-guest".to_string(),
            tuned_disposition: Disposition::included(),
            locale: Some("en_US.UTF-8".to_string()),
            timezone: Some("America/New_York".to_string()),
            alternatives: vec![],
            tuned_values: None,
        };

        let json = serde_json::to_string(&section).unwrap();
        let parsed: KernelBootSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn absent_tuned_disposition_deserializes_as_excluded() {
        let json = r#"{"cmdline":"quiet","tuned_active":"my-custom-profile"}"#;
        let section: KernelBootSection = serde_json::from_str(json).unwrap();
        assert!(
            !section.tuned_disposition.is_included(),
            "absent tuned_disposition must not deserialize as included — an \
             undecided profile would be baked into the Containerfile"
        );
        assert_eq!(section.tuned_disposition, Disposition::excluded());
    }
}
