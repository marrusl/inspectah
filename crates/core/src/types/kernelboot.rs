use super::finding::Disposition;
use serde::{Deserialize, Serialize};

use super::advisory::CarryAdvisory;
use super::aggregate::{AggregatePrevalence, ValueEntry};
use super::sysctl::SysctlSection;
use crate::aggregate::advisories::ItemTally;
use crate::defaults::reasons::DefaultReason;
use crate::locale::LocaleSettings;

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
    /// In a fleet, the active tuned profile's prevalence, as a default
    /// target's: `count` and `hosts` are the hosts that hold the selected
    /// profile, `aggregate_count` every host that holds one when hosts
    /// differ, and the decision tallies (spec § 4.4) are the hosts'.
    /// Absent on a single host and when no host has a profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuned_aggregate: Option<AggregatePrevalence>,
    /// In a fleet, every operator kernel argument any host has, one tally
    /// per name, in the order the carried `cmdline` writes them (spec
    /// § 6.6). Each holds facts only; its advisories are computed
    /// ([`ArgumentTally::advisories`]). Absent on a single host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_tallies: Option<Vec<ArgumentTally>>,
    /// Every setting the host's `/etc/locale.conf` holds: empty when the
    /// file is absent or sets nothing, `None` when it could not be read.
    /// [`crate::locale::locale_outcome`] decides what the image gets.
    pub locale: Option<LocaleSettings>,
    pub timezone: Option<String>,
    #[serde(default)]
    pub alternatives: Vec<AlternativeEntry>,
}

impl KernelBootSection {
    /// Whether the section holds anything read from a host. The collector
    /// keeps a section whose primary reads all failed, with an empty
    /// command line, no modules and no sysctl search path; with no
    /// optional read either, it holds nothing.
    pub fn any_read(&self) -> bool {
        // Every field, so a new one has to say whether it is read.
        let Self {
            cmdline,
            sysctl,
            loaded_modules,
            tuned_active,
            tuned_disposition: _, // a decision, not a read
            tuned_values,
            tuned_aggregate,
            argument_tallies,
            locale,
            timezone,
            alternatives,
        } = self;
        !cmdline.is_empty()
            || sysctl.is_some()
            || !loaded_modules.is_empty()
            || !tuned_active.is_empty()
            || tuned_values.as_ref().is_some_and(|v| !v.is_empty())
            || tuned_aggregate.is_some()
            || argument_tallies.as_ref().is_some_and(|t| !t.is_empty())
            // An absent or empty locale file is known, but holds nothing:
            // every file on a host whose reads all failed reads as absent.
            || locale.as_ref().is_some_and(|l| !l.is_empty())
            || timezone.is_some()
            || !alternatives.is_empty()
    }
}

/// One kernel argument across a fleet (spec § 6.6): its name, whether the
/// fleet carries it and why not, and each value the hosts give it with
/// the hosts that give it. Facts only: the carry advisories are computed
/// from them ([`Self::advisories`]) and never stored (§ 3.4 rule 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgumentTally {
    /// The argument's name as the first host in hostname order spells it.
    /// Names that differ only in `-` and `_` are one argument, as the
    /// kernel compares them.
    pub name: String,
    /// Whether the fleet's `cmdline` carries the argument.
    pub carried: bool,
    /// Why it is not carried: `not_on_every_host` or `per_host_content`.
    /// `None` when it is carried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<DefaultReason>,
    /// Each value with its hosts, in rank order, the winner first: the
    /// most hosts first, a tie broken by the value's hash
    /// ([`crate::types::hash::value_hash`]). A host's value is every
    /// occurrence of the name on its line, in order, each `None` for a
    /// bare flag (`nosmt`) and the text after the `=` otherwise, which may
    /// be empty.
    pub values: Vec<ValueEntry<Vec<Option<String>>>>,
}

impl ArgumentTally {
    /// The carry advisories of this argument in a fleet of `total` hosts:
    /// `tied_winner`, `minority_winner` and `payload_differs`, read from
    /// [`Self::values`] as for any value list ([`ItemTally::of_values`]).
    pub fn advisories(&self, total: usize) -> Vec<CarryAdvisory> {
        let total = u32::try_from(total).unwrap_or(u32::MAX);
        ItemTally::of_values(&self.values, total).advisories()
    }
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
            locale: Some(LocaleSettings::parse("LANG=en_US.UTF-8\n")),
            timezone: Some("America/New_York".to_string()),
            alternatives: vec![],
            tuned_values: None,
            tuned_aggregate: None,
            argument_tallies: None,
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
