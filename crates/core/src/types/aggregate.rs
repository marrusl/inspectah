use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::defaults::reasons::DefaultReason;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VariantSelection {
    #[default]
    Only,
    Selected,
    Alternative,
}

/// A fleet row's host counts as refine shows them beside its switch (spec
/// § 9.3, "On an aggregate row"): a catalog message, tagged `kind`, whose
/// fields are the row's [`AggregatePrevalence`] counts, as host counts or
/// as percents of the fleet, whichever display the operator chose. The UI
/// builds it from the counts the aggregate view sends and renders it from
/// the catalog, so the sentence is never written in code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FleetCounts {
    /// The hosts that have the row, of the fleet, and how many included
    /// it; `edited_on`, how many of those by an edit, is absent when none
    /// did.
    FleetHostCounts {
        count: u32,
        total: u32,
        included_on: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edited_on: Option<u32>,
    },
    /// The same counts in the fleet's percent display: `present` and
    /// `included` are whole percents of the fleet's hosts; `edited_on`
    /// stays a host count, absent when no host edited the row.
    FleetHostShares {
        present: u32,
        included: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edited_on: Option<u32>,
    },
}

/// The fleet banner's count of rows with versions and no picker (spec
/// § 9.3 item 1), by where they are: in the section on screen, or in the
/// others. A catalog message, tagged `kind`, built by the UI from the
/// aggregate summary's per-section counts, so no sentence is written in
/// code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VariantsWithoutPicker {
    /// Rows of the section on screen.
    VariantsWithoutPickerHere { count: u32 },
    /// Rows of every other section.
    VariantsWithoutPickerElsewhere { count: u32 },
}

/// How many of a fleet's items with versions the operator has reviewed, by
/// a mark or by picking a version: the toolbar's counter and the banner's
/// headline. A catalog message, tagged `kind`, built by the UI from the
/// items the aggregate summary lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VersionReview {
    /// Some may be left to review.
    VersionsReviewed { reviewed: u32, total: u32 },
    /// None is left.
    AllVersionsReviewed { total: u32 },
    /// Beside one item with no mark: the operator picked its version.
    ReviewedByPick,
}

/// What refine says of a fleet row's versions and values where they have
/// no picker, or beside it (spec § 9.2, "Each kind that has variants or
/// payloads"): a catalog message, tagged `kind`, built by the server for
/// an unmanaged entry that is not offered and by the UI from the counts
/// the aggregate view sends, so no sentence is written in code. A host
/// list is shown beside the sentence as data, not inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VariantDetail {
    /// A fleet path holds no selected version, so nothing ships at it.
    NoVersionSelected {},
    /// The selected version, by its hash prefix, is not among the options.
    SelectedVersionNotListed { hash: String },
    /// How many hosts hold a version or value.
    VersionHosts { hosts: u32 },
    /// How many hosts hold one version other than the kept one.
    OtherVersionHosts { hosts: u32 },
    /// A unit's kept state and how many hosts hold it.
    UnitStateHosts {
        state: crate::types::units::UnitState,
        hosts: u32,
    },
    /// A state other than the kept one, and how many hosts hold it.
    OtherStateHosts {
        state: crate::types::units::UnitState,
        hosts: u32,
    },
    /// An unmanaged entry that is a link, by its target (spec § 6.2).
    LinkTo { target: String },
    /// An unmanaged entry whose payload the export leaves out, and why.
    PayloadWithheld { cause: WithheldCause },
    /// An unmanaged entry with a key whose bytes no input tarball held.
    PayloadNotInInputs {},
    /// How many hosts hold the value a fleet machine-state row would ship:
    /// the confirmation names them (spec § 9.1, decision 53).
    ValueSharedHosts { hosts: u32 },
    /// How many hosts hold the file but whose copy could not be read, so
    /// whether they share the value is not known (spec § 9.1).
    CopyNotReadHosts { hosts: u32 },
    /// How many of the fleet's hosts never held the file (spec § 9.1).
    FileNeverHeldHosts { hosts: u32 },
    /// A version chosen on a configuration file the image carries changes
    /// what every machine built from it gets: the confirmation's sentence
    /// (spec § 9.1), its label the confirmation's title.
    VersionChangeShips {},
    /// A value row whose switch is off: the image keeps its own default,
    /// and the value chosen applies once the row is included (spec § 9.3,
    /// decision 40).
    ImageDefaultWhileExcluded {},
    /// Including a file-context rule that hosts set differently sets the
    /// most common value on every machine built from the image: the
    /// confirmation's sentence before each value and its hosts (spec
    /// § 9.1, decision 43), its label the confirmation's title.
    FcontextIncludeShips {},
    /// How many rows of a group carry a [`ComparisonNote`], in the group's
    /// header, since the group can be closed.
    RowsWithNote { count: u32 },
}

/// Why a fleet row's hosts may still differ although the scans recorded no
/// difference: a catalog message, tagged `kind`, that the server sends on
/// the row. It never moves the row to another group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ComparisonNote {
    /// The text was compared after redaction replaced a value in it.
    RedactedValuesMayDiffer {},
    /// The scans did not record all that the hosts hold.
    NotFullyCompared {},
}

/// Why a fleet row with versions offers no choice of one: a catalog
/// message, tagged `kind`, that the server sends on the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VersionNote {
    /// A compose file that is a configuration row too, which decides.
    VersionChosenInConfiguration {},
}

/// Why an unmanaged entry's payload ships nothing (spec § 6.2's table of
/// entries that are not offered).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithheldCause {
    /// Text that is not UTF-8, which redaction cannot check.
    NotUtf8,
    /// Text too large for redaction to read whole.
    TooLarge,
    /// A file whose text changed after the scan read it.
    ChangedSinceScan,
    /// A link whose target held a credential.
    LinkTargetCredential,
    /// A row the bundler did not write.
    NotWritten,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatePrevalence {
    #[serde(default)]
    pub count: i32,
    #[serde(default)]
    pub total: i32,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Aggregate host count across all content variants of the same item.
    /// Only set for items with content variants (configs, drop-ins, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate_count: Option<i32>,
    /// Aggregate host list across all content variants of the same item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate_hosts: Option<Vec<String>>,
    /// For an item merged to one representative payload, the hosts whose
    /// payload is the representative's, sorted. Absent when every host in
    /// `hosts` had the same payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_hosts: Option<Vec<String>>,
    /// For an item merged to one representative payload, how many hosts
    /// hold each other payload, in the merge's rank order. Empty when
    /// every host had the representative's payload. The winner advisories
    /// read it (spec § 6.8: a tie is shown as a tie).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_payload_counts: Vec<u32>,
    /// Of the hosts that have the item, how many included it: an untouched
    /// row no host-fact rule excluded, or an operator's include (spec
    /// § 4.4). Counted over the item, every content variant together.
    #[serde(default)]
    pub included_on: u32,
    /// How many of the `included_on` hosts included it by an operator's
    /// edit ("included on 15, 3 by an edit").
    #[serde(default)]
    pub edited_on: u32,
    /// How many of the hosts that have the item made no decision on it: an
    /// informational row there.
    #[serde(default)]
    pub no_decision: u32,
    /// For a package, the number of hosts on which it is explicit. Absent
    /// on every other kind, and on a package until the merge records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_on: Option<u32>,
    /// For a package, the number of hosts that installed it with the
    /// anaconda installer (`source_repo` `anaconda`), whichever host's
    /// payload the merge kept. The `installer_platform` lock reads it
    /// (spec § 4.6 step 3). Zero on every other kind.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub anaconda_on: u32,
    /// The hosts that excluded the item, untouched, by a host-fact rule or
    /// as a runtime updater, grouped by that reason in the order the
    /// reasons were first seen in host order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<ReasonHosts>,
    /// At a carriable machine-state path a fleet merges with its content
    /// (spec § 6.9), the hosts whose read of the file failed, sorted. Each
    /// is present (in `aggregate_hosts`), holds no variant and keeps no
    /// row of its own (§ 7.1, "A failed read at a carriable path").
    /// Empty everywhere else: an unread copy at any other path keeps its
    /// own informational row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread_hosts: Vec<String>,
}

impl AggregatePrevalence {
    /// Whether the hosts that have the item hold more than one version or
    /// state of it: a content item with more than one entry, or an item
    /// merged to one payload that not every host holds.
    pub fn hosts_differ(&self) -> bool {
        self.aggregate_count.is_some() || self.payload_hosts.is_some()
    }
}

/// Serde helper: skip a zero count.
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// The hosts that gave one exclusion reason for a fleet item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasonHosts {
    /// The reason each of `hosts` excluded the item for.
    pub reason: DefaultReason,
    /// The hosts, in the merge's host order.
    pub hosts: Vec<String>,
}

/// One value a fleet's hosts hold for a row that keeps a single value
/// (the default target, the active tuned profile, a file-context rule),
/// with the hosts that hold it, in the merge's host order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEntry<T> {
    pub value: T,
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregateMeta {
    #[serde(default)]
    pub source_hosts: Vec<String>,
    #[serde(default)]
    pub total_hosts: i32,
    #[serde(default)]
    pub min_prevalence: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregateSnapshotMeta {
    pub label: String,
    pub host_count: usize,
    pub hostnames: Vec<String>,
    pub merged_at: String,
    #[serde(default)]
    pub baseline_provisional: bool,
    #[serde(default)]
    pub section_host_counts: BTreeMap<String, usize>,
    /// One metadata record per host, in the merge's host order, so
    /// `hosts[i].name == hostnames[i]` (spec § 6.11). Empty on a snapshot
    /// built without a merge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<HostRecord>,
}

/// How a fleet host's name was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostNameSource {
    /// The scan read the name from the host. A snapshot that predates the
    /// recorded `hostname_source` reads as detected too.
    Detected,
    /// The `INSPECTAH_HOSTNAME` override set the name.
    Override,
    /// The scan found no name; the record's name is the label the
    /// aggregate gave the host (`<unnamed N, ...>`).
    Unnamed,
}

/// One host's metadata in a fleet, kept as its own record in place of
/// one `meta` map merged across hosts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostRecord {
    /// The host's label in the fleet: its name, or the aggregate's label
    /// for a host with none.
    pub name: String,
    /// How `name` was obtained.
    pub name_source: HostNameSource,
    /// The rest of the host's `meta` as the scan wrote it: every key but
    /// `hostname`, which is `name`.
    #[serde(default)]
    pub meta: BTreeMap<String, serde_json::Value>,
    /// The base this host's packages were checked against. The merged
    /// snapshot keeps one `baseline`, so this is the only record of a host
    /// whose base was another minor or digest.
    pub baseline: HostBaseline,
}

/// The release and digest of the base one host was checked against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBaseline {
    /// The base's `VERSION_ID`, or `None` when its os-release has none.
    pub version_id: Option<String>,
    /// The digest of the base image the scan extracted.
    pub image_digest: String,
}

impl HostBaseline {
    /// The release and digest of `baseline`. An empty `VERSION_ID` reads
    /// as absent, so a base with no version never compares equal to one
    /// whose version is the empty string.
    pub fn of(baseline: &crate::baseline::BaselineData) -> Self {
        let version_id = &baseline.release.version_id;
        Self {
            version_id: (!version_id.is_empty()).then(|| version_id.clone()),
            image_digest: baseline.image_digest.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PrevalenceZone {
    Divergent,
    NearConsensus,
    Consensus,
}

/// Tracks which repo a package was sourced from and how many hosts used it.
/// Used to detect repo-source conflicts in aggregate merge (e.g., nginx from epel
/// on 2 hosts vs appstream on 1 host).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSourceEntry {
    pub repo: String,
    pub host_count: usize,
}

/// How a fleet's target was chosen, derived from the aggregate snapshot
/// for display: the snapshot records `baseline_provisional` and the
/// target's strategy, not this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetAgreement {
    /// Every host that records a target was scanned against this one.
    Unanimous,
    /// The hosts were scanned against several targets, and the fleet took
    /// the most common, whatever strategy that host's scan recorded.
    Provisional,
    /// The operator chose it. `CliOverride` is the strategy both the
    /// aggregate's `--target-image` and a scan's `--base-image` record, so
    /// a fleet whose hosts all agree on a target scanned with
    /// `--base-image` reads as chosen too.
    Chosen,
}

impl TargetAgreement {
    /// The agreement of a fleet whose meta records `provisional` and
    /// whose target was resolved by `strategy`. `provisional` comes
    /// first: an aggregate `--target-image` records it false, so a
    /// provisional fleet picked its target itself, even when the picked
    /// host's scan recorded `CliOverride`.
    pub fn of(provisional: bool, strategy: &crate::baseline::ResolutionStrategy) -> Self {
        if provisional {
            Self::Provisional
        } else if *strategy == crate::baseline::ResolutionStrategy::CliOverride {
            Self::Chosen
        } else {
            Self::Unanimous
        }
    }

    /// The audit report's wording.
    pub fn audit_label(self) -> &'static str {
        match self {
            Self::Unanimous => "Unanimous (all hosts match)",
            Self::Provisional => "Provisional (multiple target images detected)",
            Self::Chosen => "Chosen by the operator (--target-image or --base-image)",
        }
    }

    /// The short form the HTML report and the aggregate command print.
    pub fn word(self) -> &'static str {
        match self {
            Self::Unanimous => "unanimous",
            Self::Provisional => "provisional",
            Self::Chosen => "chosen by the operator",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// How a fleet's target was chosen: hosts that disagree first, then
    /// the operator's choice.
    #[test]
    fn target_agreement_table() {
        use crate::baseline::ResolutionStrategy;
        let cases = [
            (
                false,
                ResolutionStrategy::OsRelease,
                TargetAgreement::Unanimous,
            ),
            (
                false,
                ResolutionStrategy::BootcStatus,
                TargetAgreement::Unanimous,
            ),
            (
                true,
                ResolutionStrategy::OsRelease,
                TargetAgreement::Provisional,
            ),
            (
                false,
                ResolutionStrategy::CliOverride,
                TargetAgreement::Chosen,
            ),
            (
                true,
                ResolutionStrategy::CliOverride,
                TargetAgreement::Provisional,
            ),
        ];
        for (provisional, strategy, expected) in cases {
            assert_eq!(
                TargetAgreement::of(provisional, &strategy),
                expected,
                "{strategy:?}, provisional {provisional}"
            );
        }
    }

    #[test]
    fn test_aggregate_prevalence_roundtrip() {
        let fp = AggregatePrevalence {
            count: 3,
            total: 5,
            hosts: vec!["host1".into(), "host2".into(), "host3".into()],
            ..Default::default()
        };
        let json = serde_json::to_string(&fp).unwrap();
        let parsed: AggregatePrevalence = serde_json::from_str(&json).unwrap();
        assert_eq!(fp, parsed);
    }

    #[test]
    fn test_aggregate_prevalence_null_deserialize() {
        let val: Option<AggregatePrevalence> = serde_json::from_str("null").unwrap();
        assert!(val.is_none());
    }

    #[test]
    fn test_variant_selection_default() {
        let vs = VariantSelection::default();
        assert_eq!(vs, VariantSelection::Only);
    }

    #[test]
    fn test_variant_selection_serde_roundtrip() {
        for variant in [
            VariantSelection::Only,
            VariantSelection::Selected,
            VariantSelection::Alternative,
        ] {
            let json = serde_json::to_string(&variant).unwrap();
            let parsed: VariantSelection = serde_json::from_str(&json).unwrap();
            assert_eq!(variant, parsed);
        }
    }

    #[test]
    fn test_aggregate_snapshot_meta_roundtrip() {
        let meta = AggregateSnapshotMeta {
            label: "web-servers".into(),
            host_count: 50,
            hostnames: vec!["host-a".into(), "host-b".into()],
            merged_at: "2026-05-20T12:00:00Z".into(),
            baseline_provisional: true,
            section_host_counts: BTreeMap::from([("config".into(), 48usize), ("rpm".into(), 50)]),
            hosts: Vec::new(),
        };
        let json = serde_json::to_string(&meta).unwrap();
        let parsed: AggregateSnapshotMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(meta, parsed);
    }
}
