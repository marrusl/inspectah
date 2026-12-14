use super::finding::Disposition;
use serde::{Deserialize, Serialize};

use super::advisory::CarryAdvisory;
use super::aggregate::{AggregatePrevalence, ValueEntry};
use super::sysctl::SysctlSection;
use crate::aggregate::advisories::ItemTally;
use crate::cmdline::{canonical_spelling, kernel_name_eq};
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
    /// Every operator kernel argument, one row per name, in the order of
    /// each name's first occurrence: on a single host the host's own
    /// arguments, in a fleet every argument any host has (kernel argument
    /// rows spec § 5.1). Empty when the line has no operator argument.
    /// Each records a decision and a selection; its advisories are
    /// computed ([`ArgumentTally::advisories`]). Required: a payload
    /// without it is refused.
    pub argument_tallies: Vec<ArgumentTally>,
    /// One entry per occurrence of an operator argument, naming its
    /// tally's `name`, in the order the line holds them (§ 5.1): the order
    /// the kargs.d file writes. A fleet's is its hosts' orders merged
    /// ([`merge_argument_orders`]). Required.
    pub argument_order: Vec<String>,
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
            argument_order: _, // the order of `argument_tallies`' occurrences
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
            || !argument_tallies.is_empty()
            // An absent or empty locale file is known, but holds nothing:
            // every file on a host whose reads all failed reads as absent.
            || locale.as_ref().is_some_and(|l| !l.is_empty())
            || timezone.is_some()
            || !alternatives.is_empty()
    }
}

/// One kernel argument's value on one host (spec § 6.6): every occurrence
/// of the name on the host's line, in order, each `None` for a bare flag
/// and the text after the `=` otherwise.
pub type ArgumentValue = Vec<Option<String>>;

/// One operator kernel argument as a row (kernel argument rows spec
/// § 5.1): its name, the row's decision, the value it ships when included,
/// and each value the hosts give it with the hosts that give it. The carry
/// advisories are computed ([`Self::advisories`]) and never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgumentTally {
    /// The argument's name as the first host in hostname order spells it.
    /// Names that differ only in `-` and `_` are one argument, as the
    /// kernel compares them.
    pub name: String,
    /// The row's decision: included, or excluded with its reason
    /// (`not_on_every_host`, `per_host_content`,
    /// `unwritable_kernel_argument`, or the hosts' own).
    pub disposition: Disposition,
    /// The value the row ships when included.
    pub selected: ArgumentSelection,
    /// Each value with its hosts, in rank order: the most hosts first, a
    /// tie broken by the value's hash
    /// ([`crate::types::hash::value_hash`]). Never a typed value. Exactly
    /// one on a single host.
    pub values: Vec<ValueEntry<ArgumentValue>>,
    /// In a fleet, the row's prevalence and host decision counts, as
    /// `tuned_aggregate`. Absent on a single host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

/// The value a kernel argument row ships when included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ArgumentSelection {
    /// One of the row's `values`.
    Observed(ArgumentValue),
    /// The one value the operator typed in refine, held by no host.
    Typed(ArgumentValue),
}

impl ArgumentSelection {
    /// The selected value, observed or typed.
    pub fn value(&self) -> &ArgumentValue {
        match self {
            Self::Observed(value) | Self::Typed(value) => value,
        }
    }

    /// Whether the operator typed the value.
    pub fn is_typed(&self) -> bool {
        matches!(self, Self::Typed(_))
    }
}

impl ArgumentTally {
    /// The carry advisories of this argument in a fleet of `total` hosts:
    /// `tied_winner`, `minority_winner` and `payload_differs`, read at the
    /// selection ([`Self::selection_tally`]), so they describe what ships.
    pub fn advisories(&self, total: usize) -> Vec<CarryAdvisory> {
        let total = u32::try_from(total).unwrap_or(u32::MAX);
        self.selection_tally(total).advisories()
    }

    /// The tally of [`Self::values`] with the selection as its winner
    /// (kernel argument rows spec § 6.5). A typed selection is first added
    /// as an entry holding no host, so it wins at no host and no other
    /// count changes.
    pub fn selection_tally(&self, total: u32) -> ItemTally {
        let mut values = self.values.clone();
        if let ArgumentSelection::Typed(value) = &self.selected {
            values.push(ValueEntry {
                value: value.clone(),
                hosts: Vec::new(),
            });
        }
        ItemTally::of_selected_value(&values, self.selected.value(), total)
    }

    /// Whether every occurrence of the selection has a canonical spelling
    /// under the row's name ([`canonical_spelling`]).
    pub fn selection_writable(&self) -> bool {
        value_writable(&self.name, self.selected.value())
    }
}

/// Whether every occurrence of `value` has a canonical spelling under
/// `name` ([`canonical_spelling`]).
pub fn value_writable(name: &str, value: &ArgumentValue) -> bool {
    value
        .iter()
        .all(|occurrence| canonical_spelling(name, occurrence.as_deref()).is_some())
}

/// The argument `name` with `value` as written (kernel argument rows spec
/// § 4.3): each occurrence's canonical spelling, or, for one that has
/// none, `name` or `name=value` as it reads, joined by spaces.
pub fn argument_text(name: &str, value: &ArgumentValue) -> String {
    value
        .iter()
        .map(|occurrence| {
            canonical_spelling(name, occurrence.as_deref()).unwrap_or_else(|| match occurrence {
                Some(v) => format!("{name}={v}"),
                None => name.to_string(),
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A fleet's argument order (kernel argument rows spec § 5.1), from each
/// host's `argument_order` in hostname order: the first host's, followed,
/// for each later host, by its entries for names no earlier host holds, in
/// that host's order. A later host's name is matched to an earlier one by
/// [`kernel_name_eq`] and spelled as the first host that holds it spells
/// it.
pub fn merge_argument_orders(orders: &[Vec<String>]) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    for order in orders {
        let known = merged.clone();
        for entry in order {
            if !known.iter().any(|name| kernel_name_eq(name, entry)) {
                let spelled = merged
                    .iter()
                    .find(|name| kernel_name_eq(name, entry))
                    .cloned()
                    .unwrap_or_else(|| entry.clone());
                merged.push(spelled);
            }
        }
    }
    merged
}

/// The § 5.1 load check a kernel section breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KernelArgumentRule {
    /// Two tallies whose names the kernel reads as one.
    #[error("another argument has the same name, as the kernel compares names")]
    DuplicateName,
    /// A tally with no value.
    #[error("it records no value")]
    NoValue,
    /// A value, listed or selected, with no occurrence.
    #[error("a value has no occurrence")]
    EmptyValue,
    /// A single host's tally with more than one value.
    #[error("a single host records more than one value for it")]
    SingleHostValues,
    /// An observed selection that is none of the tally's values.
    #[error("its observed selection is none of its values")]
    ObservedNotListed,
    /// A typed selection that is one of the tally's values.
    #[error("its typed selection is one of its values")]
    TypedListed,
    /// An included tally whose selection has no canonical spelling.
    #[error("it is included with a selection that cannot be written")]
    IncludedUnwritable,
    /// An `argument_order` entry that names no tally.
    #[error("the argument order names it, but no argument has that name")]
    OrderUnknown,
    /// A tally `argument_order` never names.
    #[error("the argument order never names it")]
    OrderMissing,
}

impl KernelBootSection {
    /// The § 5.1 load checks on the argument rows: the first argument
    /// that breaks one, with the rule. `single_host` is a snapshot with no
    /// aggregate metadata.
    pub fn check_arguments(&self, single_host: bool) -> Result<(), (String, KernelArgumentRule)> {
        use KernelArgumentRule as Rule;
        let fail = |name: &str, rule| Err((name.to_string(), rule));
        for (i, tally) in self.argument_tallies.iter().enumerate() {
            let name = tally.name.as_str();
            if self.argument_tallies[..i]
                .iter()
                .any(|earlier| kernel_name_eq(&earlier.name, name))
            {
                return fail(name, Rule::DuplicateName);
            }
            if tally.values.is_empty() {
                return fail(name, Rule::NoValue);
            }
            if tally.values.iter().any(|v| v.value.is_empty()) || tally.selected.value().is_empty()
            {
                return fail(name, Rule::EmptyValue);
            }
            if single_host && tally.values.len() != 1 {
                return fail(name, Rule::SingleHostValues);
            }
            let listed = tally
                .values
                .iter()
                .any(|v| &v.value == tally.selected.value());
            match (&tally.selected, listed) {
                (ArgumentSelection::Observed(_), false) => {
                    return fail(name, Rule::ObservedNotListed);
                }
                (ArgumentSelection::Typed(_), true) => return fail(name, Rule::TypedListed),
                _ => {}
            }
            if tally.disposition.is_included() && !tally.selection_writable() {
                return fail(name, Rule::IncludedUnwritable);
            }
        }
        if let Some(entry) = self
            .argument_order
            .iter()
            .find(|entry| !self.argument_tallies.iter().any(|t| &t.name == *entry))
        {
            return fail(entry, Rule::OrderUnknown);
        }
        if let Some(tally) = self
            .argument_tallies
            .iter()
            .find(|t| !self.argument_order.contains(&t.name))
        {
            return fail(&tally.name, Rule::OrderMissing);
        }
        Ok(())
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
            argument_tallies: vec![],
            argument_order: vec![],
        };

        let json = serde_json::to_string(&section).unwrap();
        let parsed: KernelBootSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn absent_tuned_disposition_deserializes_as_excluded() {
        let json = r#"{"cmdline":"quiet","tuned_active":"my-custom-profile",
            "argument_tallies":[],"argument_order":[]}"#;
        let section: KernelBootSection = serde_json::from_str(json).unwrap();
        assert!(
            !section.tuned_disposition.is_included(),
            "absent tuned_disposition must not deserialize as included — an \
             undecided profile would be baked into the Containerfile"
        );
        assert_eq!(section.tuned_disposition, Disposition::excluded());
    }
}
