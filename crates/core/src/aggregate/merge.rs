use crate::types::{Disposition, FindingKind};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::types::aggregate::{AggregatePrevalence, RepoSourceEntry, VariantSelection};

/// What a merge rule writes over a row's disposition: a decided row takes
/// `include` and keeps its reason, with no edit; a locked or informational
/// row offers no decision and is kept as it is.
fn merged_include(disposition: &Disposition, include: bool) -> Disposition {
    match disposition {
        Disposition::Decided { reason, .. } => Disposition::decided(include, reason.clone()),
        Disposition::Locked { .. } | Disposition::Informational { .. } => disposition.clone(),
    }
}

/// Trait for types that participate in aggregate prevalence tracking.
///
/// Every type that can be merged across multiple host snapshots implements
/// this trait. The generic merge engine uses these methods to group items
/// by identity, attach prevalence metadata, and handle content variants.
pub trait AggregateMergeable: Clone {
    /// Unique identity key for grouping across hosts.
    fn identity_key(&self) -> Cow<'_, str>;

    /// Mutable reference to the aggregate prevalence field.
    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence>;

    /// Set the include flag on this item.
    fn set_include(&mut self, val: bool);

    /// Mutable reference to the variant selection field, if this type supports variants.
    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        None
    }

    /// Content-based variant key for detecting differing content at the same path.
    /// Returns `None` for types without content variants (e.g., packages).
    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        None
    }

    /// Whether this observation carries the item's content.
    ///
    /// An observation that does not (the collector found the item but
    /// could not read it) says nothing about what the content is, so
    /// [`merge_with_variants`] keeps it out of every content variant.
    fn content_captured(&self) -> bool {
        true
    }

    /// The host path this row stages or exports a file at, or `None` for a
    /// row that writes no file (a package, a module stream, a unit state).
    /// Required, with no default, so every mergeable type answers whether
    /// a machine-state class path can reach it ([`merge_items`]).
    fn destination(&self) -> Option<&str>;

    /// Whether this observation's payload may represent the item. An
    /// unusable one (a key the scan refused to store) is chosen only when
    /// no host has a usable payload.
    fn usable_payload(&self) -> bool {
        true
    }
}

/// Normalized paths that are a machine-state class row on at least one
/// host: a `config.withheld` or `unmanaged_files.withheld` row, or a
/// `MachineState` entry. Built from rows, not from the rule table, so a
/// path withheld on one host by alias or inode is in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassPaths(std::collections::BTreeSet<String>);

impl ClassPaths {
    /// The class paths of every host.
    pub fn from_hosts(hosts: &[crate::snapshot::InspectionSnapshot]) -> Self {
        let mut paths = std::collections::BTreeSet::new();
        for host in hosts {
            if let Some(config) = &host.config {
                paths.extend(config.withheld.iter().map(|w| class_key(&w.path)));
                paths.extend(
                    config
                        .files
                        .iter()
                        .filter(|f| f.disposition.is_machine_state())
                        .map(|f| class_key(&f.path)),
                );
            }
            if let Some(unmanaged) = &host.unmanaged_files {
                paths.extend(unmanaged.withheld.iter().map(|w| class_key(&w.path)));
            }
        }
        Self(paths)
    }

    /// Whether `path`, normalized, is a class path.
    pub fn contains(&self, path: &str) -> bool {
        self.0.contains(&class_key(path))
    }
}

/// The key a path is compared under: its normal form, or itself when it
/// has none.
fn class_key(path: &str) -> String {
    crate::machine_state::normal_path(path).unwrap_or_else(|| path.to_string())
}

// ---------------------------------------------------------------------------
// RPM types
// ---------------------------------------------------------------------------

use crate::types::rpm::{EnabledModuleStream, PackageEntry, RepoFile, VersionLockEntry};

impl AggregateMergeable for PackageEntry {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Owned(format!("{}.{}", self.name, self.arch))
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for RepoFile {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }

    fn usable_payload(&self) -> bool {
        self.rejected.is_none()
    }
}

impl AggregateMergeable for EnabledModuleStream {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Owned(format!("{}:{}", self.module_name, self.stream))
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for VersionLockEntry {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Owned(format!("{}.{}", self.name, self.arch))
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Config types
// ---------------------------------------------------------------------------

use crate::types::config::ConfigFileEntry;
use crate::types::machine_state::{
    MachineStateMember, WithheldConfigEntry, WithheldUnmanagedEntry,
};

impl AggregateMergeable for ConfigFileEntry {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        use sha2::{Digest, Sha256};
        Some(Cow::Owned(format!(
            "{:x}",
            Sha256::digest(self.content.as_bytes())
        )))
    }

    fn content_captured(&self) -> bool {
        ConfigFileEntry::content_captured(self)
    }
}

// ---------------------------------------------------------------------------
// Service types
// ---------------------------------------------------------------------------

use crate::types::units::{MountUnitFinding, SystemdDropIn, UnitStateChange};

/// Identity on the unit name, as for a state change (§ 12). Hosts that
/// disagree about a field collapse to one finding: [`merge_items`] keeps
/// the whole finding the most hosts recorded, a tie going to the first host
/// by hostname.
impl AggregateMergeable for MountUnitFinding {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(self.unit.name().as_unit_name().as_str())
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    /// A finding is reported, never carried, and has no include flag:
    /// narrowing has nothing to set (§ 12).
    fn set_include(&mut self, _val: bool) {}
}

impl AggregateMergeable for UnitStateChange {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(self.unit().name().as_str())
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for SystemdDropIn {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        use sha2::{Digest, Sha256};
        Some(Cow::Owned(format!(
            "{:x}",
            Sha256::digest(self.content.as_bytes())
        )))
    }
}

// ---------------------------------------------------------------------------
// Container types
// ---------------------------------------------------------------------------

use crate::types::containers::{ComposeFile, FlatpakApp, QuadletUnit};

impl AggregateMergeable for QuadletUnit {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        use sha2::{Digest, Sha256};
        Some(Cow::Owned(format!(
            "{:x}",
            Sha256::digest(self.content.as_bytes())
        )))
    }
}

impl AggregateMergeable for ComposeFile {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        use sha2::{Digest, Sha256};
        let serialized = serde_json::to_string(&self.images).unwrap_or_default();
        Some(Cow::Owned(format!(
            "{:x}",
            Sha256::digest(serialized.as_bytes())
        )))
    }
}

impl AggregateMergeable for FlatpakApp {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Owned(format!("{}.{}.{}", self.app_id, self.remote, self.branch))
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Network types
// ---------------------------------------------------------------------------

use crate::types::network::{FirewallZone, NMConnection};

impl AggregateMergeable for NMConnection {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for FirewallZone {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Security types
// ---------------------------------------------------------------------------

use crate::types::selinux::SelinuxPortLabel;

impl AggregateMergeable for SelinuxPortLabel {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Owned(format!("{}:{}", self.protocol, self.port))
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Kernel/boot types
// ---------------------------------------------------------------------------

use crate::types::kernelboot::KernelModule;

impl AggregateMergeable for KernelModule {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.name)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Non-RPM types
// ---------------------------------------------------------------------------

use crate::types::nonrpm::{NonRpmItem, UnmanagedFile, UnmanagedFileSection};

impl AggregateMergeable for NonRpmItem {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        // Composite key: method determines the ecosystem, path provides
        // the environment scope. Falls back to name for legacy items
        // that lack a path (binary detection, etc.).
        if self.path.is_empty() {
            Cow::Borrowed(&self.name)
        } else {
            let ecosystem = match self.method.as_str() {
                "pip list" | "pip dist-info" | "venv" => "pip",
                "npm lockfile" => "npm",
                "gem lockfile" => "gem",
                _ => "other",
            };
            Cow::Owned(format!("{ecosystem}:{}", self.path))
        }
    }

    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        use sha2::{Digest, Sha256};
        // Hash method + packages for language environment items.
        // For non-language pathful items with empty packages (binary
        // detections, etc.), include additional differentiating fields
        // to prevent silently collapsing divergent metadata.
        let mut hasher = Sha256::new();
        hasher.update(self.method.as_bytes());
        hasher.update(b"\n");
        if self.packages.is_empty() {
            // Non-language items: include name, version, and content
            // to differentiate items at the same path with different metadata.
            hasher.update(self.name.as_bytes());
            hasher.update(b"\n");
            hasher.update(self.version.as_bytes());
            hasher.update(b"\n");
            hasher.update(self.content.as_bytes());
            hasher.update(b"\n");
        } else {
            // Language items: sort by (name, version) before hashing to
            // prevent false variant divergence from different filesystem
            // enumeration order.
            let mut sorted: Vec<_> = self.packages.iter().collect();
            sorted.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
            for pkg in &sorted {
                hasher.update(format!("{}={}\n", pkg.name, pkg.version).as_bytes());
            }
        }
        Some(Cow::Owned(format!("{:x}", hasher.finalize())))
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for UnmanagedFile {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        // File path is the stable identity for unmanaged files.
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }

    /// The digest of the bytes the export ships, so hosts whose files
    /// differ only in a secret redaction replaced are one variant. `None`
    /// when nothing ships: such a row joins no variant's vote.
    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        if self.content_hash.is_empty() {
            None
        } else {
            Some(Cow::Borrowed(&self.content_hash))
        }
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }
}

// ---------------------------------------------------------------------------
// Scheduled task types
// ---------------------------------------------------------------------------

use crate::types::scheduled::{AtJob, CronJob, GeneratedTimerUnit, SystemdTimer};

impl AggregateMergeable for CronJob {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.path)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for SystemdTimer {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.name)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    /// A timer is a description with no include flag (§ 8 of the units
    /// spec): its state is a unit row and its file a config entry, each
    /// merged with its own flag.
    fn set_include(&mut self, _val: bool) {}
}

impl AggregateMergeable for AtJob {
    /// The host path this row stages at.
    fn destination(&self) -> Option<&str> {
        Some(&self.file)
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.file)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

impl AggregateMergeable for GeneratedTimerUnit {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.name)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Storage types
// ---------------------------------------------------------------------------

use crate::types::storage::FstabEntry;

impl AggregateMergeable for FstabEntry {
    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.mount_point)
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        &mut self.aggregate
    }

    fn set_include(&mut self, val: bool) {
        self.disposition = merged_include(&self.disposition, val);
    }
}

// ---------------------------------------------------------------------------
// Generic merge engine
// ---------------------------------------------------------------------------

/// Merge items from multiple host snapshots into a deduplicated list with
/// aggregate prevalence metadata.
///
/// Each input tuple is `(host_index, item)` where `host_index` refers to
/// the position in `hostnames`. Items are grouped by identity key, and each
/// group gets a [`AggregatePrevalence`] recording how many hosts (and which ones)
/// contributed that item. Types that support content variants are further
/// sub-grouped by content hash (see [`merge_with_variants`]).
///
/// The returned list is sorted by identity key for deterministic output.
///
/// Every observation whose destination is a machine-state class path is
/// dropped before anything groups, so no section keeps an ordinary row or
/// a variant at a path that is one host's identity or credential.
pub fn merge_items<T: AggregateMergeable + serde::Serialize>(
    items: Vec<(usize, T)>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Vec<T> {
    let mut groups: HashMap<String, Vec<(usize, T)>> = HashMap::new();
    for (host_idx, item) in items {
        if item.destination().is_some_and(|d| class.contains(d)) {
            continue;
        }
        let key = item.identity_key().into_owned();
        groups.entry(key).or_default().push((host_idx, item));
    }

    let mut result: Vec<T> = Vec::new();
    for group in groups.values_mut() {
        group.sort_by_key(|(idx, _)| *idx);

        let mut hosts: Vec<String> = group
            .iter()
            .map(|(idx, _)| hostnames[*idx].clone())
            .collect();
        hosts.sort();
        hosts.dedup();

        // Any row with a key: a row without one (an unmanaged file that
        // shipped no bytes) joins the uncaptured sub-group.
        let has_variants = group
            .iter()
            .any(|(_, item)| item.content_variant_key().is_some());

        if has_variants {
            result.extend(merge_with_variants(group, total_hosts, hostnames));
        } else {
            // Find the most-prevalent payload within same-identity items.
            // Items share identity_key but may differ in non-key fields
            // (e.g., same package name+arch but different versions).
            // `(payload, count, first position, usable, hosts)`.
            type PayloadCount = (String, usize, usize, bool, Vec<String>);
            let mut payload_counts: Vec<PayloadCount> = Vec::new();
            for (pos, (host_idx, item)) in group.iter().enumerate() {
                let key = normalized_row(item);
                let host = hostnames[*host_idx].clone();
                if let Some(entry) = payload_counts.iter_mut().find(|(k, ..)| k == &key) {
                    entry.1 += 1;
                    entry.4.push(host);
                } else {
                    payload_counts.push((key, 1, pos, item.usable_payload(), vec![host]));
                }
            }
            // A usable payload first, then the most prevalent; tie-break by
            // first-seen (= first by hostname).
            payload_counts.sort_by(|a, b| {
                b.3.cmp(&a.3)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            let winner_idx = payload_counts[0].2;
            let mut winner_hosts = payload_counts[0].4.clone();
            winner_hosts.sort();
            winner_hosts.dedup();
            let payload_hosts = (winner_hosts != hosts).then_some(winner_hosts);

            let count = hosts.len() as i32;
            let mut representative = group[winner_idx].1.clone();
            *representative.aggregate_mut() = Some(AggregatePrevalence {
                count,
                total: total_hosts as i32,
                hosts,
                payload_hosts,
                ..Default::default()
            });
            representative.set_include(true);
            result.push(representative);
        }
    }

    // Narrowing pass: non-universal items get include=false
    narrow_non_universal(&mut result);

    result.sort_by(|a, b| a.identity_key().cmp(&b.identity_key()));
    result
}

/// An observation's row as [`merge_items`] compares it: serialized with
/// its prevalence cleared and its include set, so two hosts' rows that
/// differ only in those compare equal.
fn normalized_row<T: AggregateMergeable + serde::Serialize>(item: &T) -> String {
    let mut normalized = item.clone();
    *normalized.aggregate_mut() = None;
    normalized.set_include(true);
    serde_json::to_string(&normalized).unwrap_or_default()
}

/// The sub-group an observation joins in [`merge_with_variants`].
///
/// Observations whose content was not captured share one group of their
/// own, whatever their (empty) content hashes to. Keying them by hash
/// would put a host that could not read a file into the same group as a
/// host whose copy really is empty, and count it as a vote for that empty
/// payload: the merged entry would then claim every host and be included,
/// and the export would copy an empty file over the one the first host
/// could not read.
///
/// An observation with no variant key (an unmanaged file whose export
/// ships no bytes: a symlink, a withheld payload) is no vote for any
/// content either, but its row is all there is of it: a link's target, a
/// withheld payload's reason. So such observations group by the whole
/// row, as [`merge_items`] compares rows with no key, and each distinct
/// row is an entry of its own: one host's link target is never reported
/// as another's, whatever order the hosts come in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum VariantKey {
    Captured(String),
    NotCaptured,
    /// The observation's row, serialized with its prevalence cleared and
    /// its include set, so rows that differ only in those are one entry.
    NoDigest(String),
}

impl VariantKey {
    /// Whether this sub-group carries content a variant can be chosen by.
    fn is_content(&self) -> bool {
        matches!(self, Self::Captured(_))
    }
}

/// Sub-groups variant-capable items by content hash and assigns variant
/// selection roles.
///
/// - Single content variant across all hosts: [`VariantSelection::Only`]
/// - Multiple variants: most-prevalent is [`VariantSelection::Selected`],
///   rest are [`VariantSelection::Alternative`]. Ties are broken by
///   lexicographic content hash for deterministic output.
///
/// Observations whose content was not captured form their own entry, and
/// observations with no variant key an entry per distinct row (see
/// [`VariantKey`]). Both keep the disposition the collector gave them, and
/// rank after every captured variant, so they are never `Selected` over
/// real content. Every host they name still counts toward the path's
/// aggregate host list, so no captured variant reaches `count == total`
/// while a host could not be read, and narrowing leaves it excluded.
fn merge_with_variants<T: AggregateMergeable + serde::Serialize>(
    group: &mut [(usize, T)],
    total_hosts: usize,
    hostnames: &[String],
) -> Vec<T> {
    let mut subgroups: HashMap<VariantKey, Vec<(usize, &T)>> = HashMap::new();
    for (idx, item) in group.iter() {
        let key = match item.content_variant_key() {
            Some(key) if item.content_captured() => VariantKey::Captured(key.into_owned()),
            Some(_) => VariantKey::NotCaptured,
            None => VariantKey::NoDigest(normalized_row(item)),
        };
        subgroups.entry(key).or_default().push((*idx, item));
    }

    fn unique_hosts<U: AggregateMergeable>(
        subgroup: &[(usize, &U)],
        hostnames: &[String],
    ) -> Vec<String> {
        let mut hosts: Vec<String> = subgroup
            .iter()
            .map(|(idx, _)| hostnames[*idx].clone())
            .collect();
        hosts.sort();
        hosts.dedup();
        hosts
    }

    // Single variant across all hosts — mark as Only
    if subgroups.len() == 1 {
        let (_, subgroup) = subgroups.into_iter().next().unwrap();
        let hosts = unique_hosts(&subgroup, hostnames);
        let mut item = subgroup[0].1.clone();
        *item.aggregate_mut() = Some(AggregatePrevalence {
            count: hosts.len() as i32,
            total: total_hosts as i32,
            hosts,
            ..Default::default()
        });
        item.set_include(true);
        // variant_selection_mut defaults to Only, no change needed
        return vec![item];
    }

    // Multiple variants — compute aggregate prevalence (union of all hosts
    // across all variants), then rank by per-variant prevalence.
    let aggregate_hosts = {
        let mut all: Vec<String> = subgroups
            .values()
            .flat_map(|sg| sg.iter().map(|(idx, _)| hostnames[*idx].clone()))
            .collect();
        all.sort();
        all.dedup();
        all
    };
    let aggregate_count = aggregate_hosts.len() as i32;

    let mut ranked: Vec<(VariantKey, Vec<(usize, &T)>)> = subgroups.into_iter().collect();
    ranked.sort_by(|(key_a, hosts_a), (key_b, hosts_b)| {
        let count_a = {
            let mut h: Vec<usize> = hosts_a.iter().map(|(i, _)| *i).collect();
            h.sort();
            h.dedup();
            h.len()
        };
        let count_b = {
            let mut h: Vec<usize> = hosts_b.iter().map(|(i, _)| *i).collect();
            h.sort();
            h.dedup();
            h.len()
        };
        let uncaptured_a = !key_a.is_content();
        let uncaptured_b = !key_b.is_content();
        uncaptured_a
            .cmp(&uncaptured_b)
            .then_with(|| count_b.cmp(&count_a))
            .then_with(|| key_a.cmp(key_b))
    });

    let mut variant_results = Vec::new();
    for (i, (_key, subgroup)) in ranked.iter().enumerate() {
        let hosts = unique_hosts(subgroup, hostnames);
        let mut item = subgroup[0].1.clone();
        *item.aggregate_mut() = Some(AggregatePrevalence {
            count: hosts.len() as i32,
            total: total_hosts as i32,
            hosts,
            aggregate_count: Some(aggregate_count),
            aggregate_hosts: Some(aggregate_hosts.clone()),
            payload_hosts: None,
        });
        item.set_include(true);
        if let Some(vs) = item.variant_selection_mut() {
            *vs = if i == 0 {
                VariantSelection::Selected
            } else {
                VariantSelection::Alternative
            };
        }
        variant_results.push(item);
    }

    // Narrowing pass: non-universal items get include=false
    narrow_non_universal(&mut variant_results);

    variant_results
}

/// Post-merge narrowing: set `include = false` for items that are not
/// universal across all hosts in the aggregate (count < total).
///
/// This is the single place where aggregate narrowing happens — called after
/// both `merge_items` and `merge_with_variants` produce their results.
fn narrow_non_universal<T: AggregateMergeable>(items: &mut [T]) {
    for item in items.iter_mut() {
        let dominated = item
            .aggregate_mut()
            .as_ref()
            .is_some_and(|f| f.count < f.total);
        if dominated {
            item.set_include(false);
        }
    }
}

// ===========================================================================
// Dedup helpers
// ===========================================================================

/// Deduplicate and sort string lists from multiple hosts.
pub fn dedup_strings(lists: Vec<Vec<String>>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for list in lists {
        for item in list {
            if seen.insert(item.clone()) {
                result.push(item);
            }
        }
    }
    result.sort();
    result
}

/// Semantic identity for an [`FcontextRule`], used to dedup across hosts:
/// `Label` and `Unlabel` share one key on `(spec, file_type)` -- they are
/// the same local-database entry (policycoreutils' `fcontextRecords`
/// addresses both by this pair), mutually exclusive, and a host replaying
/// both in sequence would silently let the second overwrite the first with
/// no record. `Equivalence` keys on `subject`, `Unparsed` on `raw`.
fn fcontext_rule_key(rule: &FcontextRule) -> (u8, String, String) {
    match rule {
        FcontextRule::Label {
            spec, file_type, ..
        }
        | FcontextRule::Unlabel {
            spec, file_type, ..
        } => (0, spec.clone(), format!("{file_type:?}")),
        FcontextRule::Equivalence { subject, .. } => (1, subject.clone(), String::new()),
        FcontextRule::Unparsed { raw } => (2, raw.clone(), String::new()),
    }
}

/// Merges `fcontext_rules` across hosts by semantic key rather than string
/// equality, preserving order: hostname order (the order `sections` is
/// given in), then each host's own collected order. Losing that order would
/// silently change which overlapping local expression the target policy
/// resolves to by recency (see `collect_fcontext_rules`).
///
/// One row survives per key, not one per content variant (spec § 3.1):
/// "hosts that disagree on the context for one key keep the first in
/// hostname order." Two surviving `Label` rows on one `(spec, file_type)`
/// would both render, and under § 3.1 rule 1's `-d`-then-`-a` replay the
/// second would silently overwrite the first in the built image -- the
/// precise failure the shared-key merge exists to surface, re-created
/// through a different door.
///
/// A row's disposition is narrowed on content, matching the engine: included
/// only when every host in the run carries the key with the same content
/// (`count == total` on the surviving content, not merely on the key). A
/// content disagreement excludes the row, the same way `narrow_non_universal`
/// excludes every variant of a contested item in `merge_with_variants` --
/// an included fcontext rule renders as an active `semanage fcontext -a`, so
/// shipping a contested row would silently impose one host's label on hosts
/// that disagree.
///
/// A disagreement on content does not vanish, it moves into metadata:
/// `count`/`hosts` describe the hosts that share the surviving row's exact
/// content, while `aggregate_count`/`aggregate_hosts` describe every host
/// carrying the key under any content -- set only when a disagreement
/// actually exists, per their own doc comments ("only set for items with
/// content variants"). That gives a future renderer's audit report what it
/// needs to name both sides of the disagreement, without adding a row that
/// could itself be replayed.
fn merge_fcontext_rules(
    sections: &[Option<SelinuxSection>],
    total_hosts: usize,
    hostnames: &[String],
) -> Vec<FcontextRule> {
    // Group raw (host_idx, rule) pairs by semantic key, in first-seen key
    // order.
    let mut key_order: Vec<(u8, String, String)> = Vec::new();
    let mut by_key: HashMap<(u8, String, String), Vec<(usize, FcontextRule)>> = HashMap::new();

    for (host_idx, section) in sections.iter().enumerate() {
        let Some(section) = section else { continue };
        for rule in &section.fcontext_rules {
            let key = fcontext_rule_key(rule);
            if !by_key.contains_key(&key) {
                key_order.push(key.clone());
            }
            by_key
                .entry(key)
                .or_default()
                .push((host_idx, rule.clone()));
        }
    }

    let mut result = Vec::new();
    for key in key_order {
        let entries = by_key
            .remove(&key)
            .expect("key was just recorded in key_order");

        // Universality is evaluated over every host carrying the key under
        // any content.
        let mut key_host_idxs: Vec<usize> = entries.iter().map(|(idx, _)| *idx).collect();
        key_host_idxs.sort_unstable();
        key_host_idxs.dedup();
        let mut key_hosts: Vec<String> = key_host_idxs
            .iter()
            .map(|&i| hostnames[i].clone())
            .collect();
        key_hosts.sort();
        key_hosts.dedup();

        // Sub-group by exact content, in first-seen order. `entries` was
        // built host-by-host in ascending index order, preserving each
        // host's own collected order within that, so `variants[0]` is
        // exactly the first content seen in hostname order -- the
        // survivor the spec names.
        let mut variants: Vec<(FcontextRule, Vec<usize>)> = Vec::new();
        for (host_idx, rule) in entries {
            match variants.iter_mut().find(|(r, _)| *r == rule) {
                Some((_, idxs)) => idxs.push(host_idx),
                None => variants.push((rule, vec![host_idx])),
            }
        }

        let has_disagreement = variants.len() > 1;
        let (mut rule, rep_idxs) = variants.remove(0);
        let mut rep_hosts: Vec<String> = rep_idxs.iter().map(|&i| hostnames[i].clone()).collect();
        rep_hosts.sort();
        rep_hosts.dedup();
        let include = rep_hosts.len() == total_hosts;

        let prevalence = AggregatePrevalence {
            count: rep_hosts.len() as i32,
            total: total_hosts as i32,
            hosts: rep_hosts,
            aggregate_count: has_disagreement.then_some(key_hosts.len() as i32),
            aggregate_hosts: has_disagreement.then_some(key_hosts),
            payload_hosts: None,
        };
        match &mut rule {
            FcontextRule::Label {
                disposition,
                aggregate,
                ..
            }
            | FcontextRule::Unlabel {
                disposition,
                aggregate,
                ..
            }
            | FcontextRule::Equivalence {
                disposition,
                aggregate,
                ..
            } => {
                *disposition = merged_include(disposition, include);
                *aggregate = Some(prevalence);
            }
            FcontextRule::Unparsed { .. } => {}
        }
        result.push(rule);
    }

    result
}

/// Deduplicate JSON values by serialized equality.
pub fn dedup_json_values(lists: Vec<Vec<serde_json::Value>>) -> Vec<serde_json::Value> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for list in lists {
        for item in list {
            let key = serde_json::to_string(&item).unwrap_or_default();
            if seen.insert(key) {
                result.push(item);
            }
        }
    }
    result
}

/// Collect items from optional sections, pairing each with its host index.
fn collect_items<S, T, F>(sections: &[Option<S>], extractor: F) -> Vec<(usize, T)>
where
    T: Clone,
    F: Fn(&S) -> &Vec<T>,
{
    let mut items = Vec::new();
    for (idx, section) in sections.iter().enumerate() {
        if let Some(s) = section {
            for item in extractor(s) {
                items.push((idx, item.clone()));
            }
        }
    }
    items
}

/// Give every captured GPG key all the `gpgkey=` references any host
/// recorded for its path, before [`merge_items`] keeps one host's entry.
///
/// The references describe how the hosts' repo files name the key, not
/// the key: one host may name `RPM-GPG-KEY-EPEL-10` literally and another
/// as `RPM-GPG-KEY-EPEL-$releasever_major`. Unioned first, they neither
/// split the key's prevalence nor drop a spelling a merged repo file still
/// uses. Keys at different paths stay apart, so an EL9 and an EL10 key
/// named by one literal both keep it.
fn union_gpgkey_references(mut items: Vec<(usize, RepoFile)>) -> Vec<(usize, RepoFile)> {
    let mut by_path: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (_, key) in &items {
        by_path
            .entry(key.path.clone())
            .or_default()
            .extend(key.gpgkey_references.iter().cloned());
    }
    for (_, key) in &mut items {
        if let Some(references) = by_path.get(&key.path) {
            key.gpgkey_references.clone_from(references);
        }
    }
    items
}

/// Keep a base-image mark (`evidence`: a key's `shipped_by_base`, a repo
/// file's `verified_base_owner`) on an entry only where every host that
/// has a file at its path recorded it; one host without it makes the
/// fleet carry the host's copy, since that host's image needs it.
fn keep_base_evidence_where_every_host_agrees(
    mut items: Vec<(usize, RepoFile)>,
    evidence: fn(&mut RepoFile) -> &mut Option<String>,
) -> Vec<(usize, RepoFile)> {
    let mut every_host: HashMap<String, bool> = HashMap::new();
    for (_, entry) in &mut items {
        let marked = evidence(entry).is_some();
        *every_host.entry(entry.path.clone()).or_insert(true) &= marked;
    }
    for (_, entry) in &mut items {
        if every_host.get(&entry.path) == Some(&false) {
            *evidence(entry) = None;
        }
    }
    items
}

/// Collect string lists from optional sections.
fn collect_string_lists<S, F>(sections: &[Option<S>], extractor: F) -> Vec<Vec<String>>
where
    F: Fn(&S) -> &Vec<String>,
{
    sections
        .iter()
        .filter_map(|s| s.as_ref().map(|s| extractor(s).clone()))
        .collect()
}

/// Pick an optional scalar value from the first host (sorted by hostname).
fn first_host_option<S, T, F>(
    sections: &[Option<S>],
    hostnames: &[String],
    extractor: F,
) -> Option<T>
where
    T: Clone,
    F: Fn(&S) -> &Option<T>,
{
    let mut pairs: Vec<(&str, &T)> = Vec::new();
    for (idx, section) in sections.iter().enumerate() {
        if let Some(s) = section
            && let Some(val) = extractor(s)
        {
            pairs.push((hostnames.get(idx).map(|s| s.as_str()).unwrap_or(""), val));
        }
    }
    pairs.sort_by_key(|(h, _)| *h);
    pairs.first().map(|(_, v)| (*v).clone())
}

/// Pick the most-prevalent non-empty string value across hosts.
///
/// Counts occurrences of each distinct value. Returns the value with the
/// highest count. Tie-break: first seen (which is first by sorted hostname
/// since sections are pre-sorted). Returns empty string if no section has
/// a non-empty value.
fn most_prevalent_scalar<S, F>(sections: &[Option<S>], extractor: F) -> String
where
    F: Fn(&S) -> &str,
{
    let mut counts: Vec<(String, usize)> = Vec::new();
    for section in sections.iter().flatten() {
        let val = extractor(section);
        if val.is_empty() {
            continue;
        }
        if let Some(entry) = counts.iter_mut().find(|(v, _)| v == val) {
            entry.1 += 1;
        } else {
            counts.push((val.to_string(), 1));
        }
    }
    // Stable: highest count first; ties preserve insertion order (first-seen)
    counts.sort_by(|(_, a), (_, b)| b.cmp(a));
    counts.first().map(|(v, _)| v.clone()).unwrap_or_default()
}

/// Check whether a scalar field has the same value on every host that
/// has the section present.
///
/// Used for tuned universality: a custom profile is only included when
/// every host agrees on the same active profile.
fn is_scalar_universal<S, F>(sections: &[Option<S>], accessor: F, winner: &str) -> bool
where
    F: Fn(&S) -> &str,
{
    sections.iter().flatten().all(|s| accessor(s) == winner)
}

/// Pick the most-prevalent bool value across hosts.
///
/// Counts `true` vs `false` occurrences. Returns the value with the higher
/// count. Tie-break: `false` wins (conservative default).
fn most_prevalent_bool<S, F>(sections: &[Option<S>], extractor: F) -> bool
where
    F: Fn(&S) -> bool,
{
    let mut true_count: usize = 0;
    let mut false_count: usize = 0;
    for section in sections.iter().flatten() {
        if extractor(section) {
            true_count += 1;
        } else {
            false_count += 1;
        }
    }
    true_count > false_count
}

// ===========================================================================
// Section adapters
// ===========================================================================

use crate::types::config::ConfigSection;
use crate::types::containers::ContainerSection;
use crate::types::kernelboot::{KernelBootSection, is_stock_tuned_profile};
use crate::types::network::NetworkSection;
use crate::types::nonrpm::NonRpmSoftwareSection;
use crate::types::rpm::RpmSection;
use crate::types::scheduled::ScheduledTaskSection;
use crate::types::selinux::{
    DisabledModule, FcontextRule, FcontextSource, ModuleOrigin, SelinuxBoolean,
    SelinuxBooleanConflict, SelinuxSection,
};
use crate::types::storage::StorageSection;
use crate::types::units::{
    AlsoMember, DefaultTarget, MemberLinks, UnitInventoryEntry, UnitName, UnitSection, UnitState,
};
use crate::types::users::{LocalUserDelivery, UserGroupSection};

/// Pick an optional scalar value from a specific host index.
/// Falls back to `None` if the host has no section or the field is empty.
fn baseline_host_option<S, T, F>(
    sections: &[Option<S>],
    baseline_idx: usize,
    extractor: F,
) -> Option<T>
where
    T: Clone,
    F: Fn(&S) -> &Option<T>,
{
    sections
        .get(baseline_idx)
        .and_then(|s| s.as_ref())
        .and_then(|s| extractor(s).clone())
}

/// Merge RPM sections from multiple hosts.
///
/// `baseline_host_idx` identifies which sorted host's baseline-bearing fields
/// to use (e.g. `baseline_package_names`, `base_image`).
/// When `None`, no baseline is selected and baseline fields use defaults.
///
/// Returns `(merged_section, repo_conflicts)` where `repo_conflicts` maps
/// `name.arch` identity keys to the distinct repos with host counts, only
/// for packages installed from 2+ different repos across the aggregate.
pub fn merge_rpm_sections(
    sections: Vec<Option<RpmSection>>,
    total_hosts: usize,
    hostnames: &[String],
    baseline_host_idx: Option<usize>,
    class: &ClassPaths,
) -> Option<(RpmSection, HashMap<String, Vec<RepoSourceEntry>>)> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let packages_added = merge_items(
        collect_items(&sections, |s| &s.packages_added),
        total_hosts,
        hostnames,
        class,
    );
    let base_image_only = merge_items(
        collect_items(&sections, |s| &s.base_image_only),
        total_hosts,
        hostnames,
        class,
    );
    let repo_files = merge_items(
        keep_base_evidence_where_every_host_agrees(
            collect_items(&sections, |s| &s.repo_files),
            |f| &mut f.verified_base_owner,
        ),
        total_hosts,
        hostnames,
        class,
    );
    let gpg_keys = merge_items(
        keep_base_evidence_where_every_host_agrees(
            union_gpgkey_references(collect_items(&sections, |s| &s.gpg_keys)),
            |k| &mut k.shipped_by_base,
        ),
        total_hosts,
        hostnames,
        class,
    );
    // The merge includes every universal item. A key every host left to
    // the base image, a rejected key, a default repo file and an entry no
    // representative repo file names are excluded by the repo ownership
    // pass `merge_snapshots` runs once every section is merged.
    let module_streams = merge_items(
        collect_items(&sections, |s| &s.module_streams),
        total_hosts,
        hostnames,
        class,
    );
    let version_locks = merge_items(
        collect_items(&sections, |s| &s.version_locks),
        total_hosts,
        hostnames,
        class,
    );

    // Dedup string lists
    let dnf_history_removed =
        dedup_strings(collect_string_lists(&sections, |s| &s.dnf_history_removed));
    let module_stream_conflicts = dedup_strings(collect_string_lists(&sections, |s| {
        &s.module_stream_conflicts
    }));
    let multiarch_packages =
        dedup_strings(collect_string_lists(&sections, |s| &s.multiarch_packages));
    let duplicate_packages =
        dedup_strings(collect_string_lists(&sections, |s| &s.duplicate_packages));
    let ostree_removals = dedup_strings(collect_string_lists(&sections, |s| &s.ostree_removals));

    // Dedup version_changes by name.arch
    let version_changes = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for vc in &s.version_changes {
                let key = format!("{}.{}", vc.name, vc.arch);
                if seen.insert(key) {
                    result.push(vc.clone());
                }
            }
        }
        result.sort_by(|a, b| {
            let ka = format!("{}.{}", a.name, a.arch);
            let kb = format!("{}.{}", b.name, b.arch);
            ka.cmp(&kb)
        });
        result
    };

    // Dedup ostree_overrides by name
    let ostree_overrides = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for oo in &s.ostree_overrides {
                if seen.insert(oo.name.clone()) {
                    result.push(oo.clone());
                }
            }
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    };

    // Dedup rpm_va by the whole row. One path can carry more than one
    // observation: a replaced owner's all-dots row and the replacing
    // package's flagged row, or different flags on different hosts. A
    // path-only key kept whichever came first and dropped the rest.
    let rpm_va = {
        let mut result: Vec<_> = sections
            .iter()
            .flatten()
            .flat_map(|s| s.rpm_va.iter().cloned())
            .collect();
        result
            .sort_by(|a, b| (&a.path, &a.flags, &a.package).cmp(&(&b.path, &b.flags, &b.package)));
        result.dedup();
        result
    };

    // --- Leaf intersection across authoritative hosts ---
    // An authoritative host has leaf_packages: Some(_).
    // Hosts with leaf_packages: None (degraded) are skipped entirely.
    let authoritative_indices: Vec<usize> = sections
        .iter()
        .enumerate()
        .filter(|(_, s)| s.as_ref().and_then(|s| s.leaf_packages.as_ref()).is_some())
        .map(|(i, _)| i)
        .collect();

    let leaf_authority_hosts = Some(authoritative_indices.len() as u32);
    let leaf_total_hosts = Some(total_hosts as u32);

    let (leaf_packages, leaf_union, auto_packages, leaf_dep_tree) =
        if authoritative_indices.is_empty() {
            // All hosts degraded — no leaf truth available.
            (
                None,
                None,
                None,
                serde_json::Value::Object(serde_json::Map::new()),
            )
        } else {
            // Compute intersection AND union of authoritative hosts' leaf sets.
            // Intersection: packages that are leaves on ALL authoritative hosts
            //   → used to filter universal packages (keeps only true leaves).
            // Union: packages that are a leaf on ANY authoritative host
            //   → used to filter partial-prevalence packages (a package present
            //     on 2 of 3 hosts can't be in the intersection because host 3
            //     doesn't have it, but it should survive if it's a leaf where
            //     it exists).
            let leaf_sets: Vec<HashSet<String>> = authoritative_indices
                .iter()
                .map(|&i| {
                    sections[i]
                        .as_ref()
                        .unwrap()
                        .leaf_packages
                        .as_ref()
                        .unwrap()
                        .iter()
                        .cloned()
                        .collect()
                })
                .collect();

            let mut intersection = leaf_sets[0].clone();
            let mut union = leaf_sets[0].clone();
            for set in &leaf_sets[1..] {
                intersection.retain(|pkg| set.contains(pkg));
                union.extend(set.iter().cloned());
            }
            let mut sorted_leaf: Vec<String> = intersection.into_iter().collect();
            sorted_leaf.sort();

            // Aggregate auto_packages: None (not independently meaningful).
            let auto = None;

            // Dep tree for the intersection leaves: each leaf's closures on
            // every authoritative host, joined. One host's closure is not
            // enough to say what installing the leaf installs: a host where
            // a dependency is itself user-installed leaves it out, since the
            // collector records auto dependencies only, and the merge then
            // drops that dependency for not being a leaf everywhere.
            let leaf_ids: HashSet<&str> = sorted_leaf.iter().map(|s| s.as_str()).collect();
            let dep_tree = {
                let mut joined: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
                for &i in &authoritative_indices {
                    let tree = &sections[i].as_ref().unwrap().leaf_dep_tree;
                    for (leaf, deps) in tree.as_object().into_iter().flatten() {
                        if !leaf_ids.contains(leaf.as_str()) {
                            continue;
                        }
                        joined.entry(leaf.as_str()).or_default().extend(
                            deps.as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(serde_json::Value::as_str),
                        );
                    }
                }
                serde_json::Value::Object(
                    joined
                        .into_iter()
                        .map(|(leaf, deps)| (leaf.to_string(), serde_json::json!(deps)))
                        .collect(),
                )
            };

            (Some(sorted_leaf), Some(union), auto, dep_tree)
        };

    let versionlock_command_output =
        first_host_option(&sections, hostnames, |s| &s.versionlock_command_output);

    // Baseline-bearing fields: source from the winning baseline host (not first-sorted).
    // This ensures RPM section baseline data is consistent with the top-level
    // baseline selection in the orchestrator.
    let (baseline_package_names, baseline_module_streams, base_image, baseline_suppressed) =
        if let Some(idx) = baseline_host_idx {
            (
                baseline_host_option(&sections, idx, |s| &s.baseline_package_names),
                baseline_host_option(&sections, idx, |s| &s.baseline_module_streams),
                baseline_host_option(&sections, idx, |s| &s.base_image),
                baseline_host_option(&sections, idx, |s| &s.baseline_suppressed),
            )
        } else {
            // No baseline selected — use defaults
            (None, None, None, None)
        };
    // file_ownership: dedup by package_name
    let file_ownership = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for entry in &s.file_ownership {
                if seen.insert(entry.package_name.clone()) {
                    result.push(entry.clone());
                }
            }
        }
        result.sort_by(|a, b| a.package_name.cmp(&b.package_name));
        result
    };

    // Filter packages_added to leaf-only when authoritative leaf data exists.
    // This MUST happen before repo-conflict detection so that auto/transitive
    // packages cannot appear in the repo_conflicts map.
    //
    // Two-tier filter:
    //   - Universal packages (count >= total, i.e. present on all hosts):
    //     keep only if in the leaf intersection (leaf on ALL authoritative
    //     hosts). A universal package that is auto on some hosts is not a
    //     user-intent package aggregate-wide.
    //   - Partial packages (count < total, i.e. not on every host): keep
    //     if in the leaf union (leaf on ANY authoritative host). These
    //     can't appear in the intersection because hosts that don't have
    //     them won't list them as leaves. Without the union check they
    //     would be silently deleted from the output.
    let packages_added = if let Some(ref leaf_set) = leaf_packages {
        let leaf_intersection: HashSet<&str> = leaf_set.iter().map(|s| s.as_str()).collect();
        let leaf_any: HashSet<&str> = leaf_union
            .as_ref()
            .map(|u| u.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default();
        packages_added
            .into_iter()
            .filter(|pkg| {
                let id = format!("{}.{}", pkg.name, pkg.arch);
                let is_universal = pkg.aggregate.as_ref().is_some_and(|f| f.count >= f.total);
                if is_universal {
                    leaf_intersection.contains(id.as_str())
                } else {
                    leaf_any.contains(id.as_str())
                }
            })
            .collect()
    } else {
        packages_added
    };

    // Closures for every package the merge kept, the partial ones
    // included, from every authoritative host that has it. A kept package
    // the operator includes installs its dependencies, so without its
    // closure the fleet would read a dependency it drops as absent from an
    // image that installs it. The closures keep a dependency a host also
    // user-installed, which the leaf tree leaves out.
    //
    // What it certainly installs is what it certainly installs on every
    // such host: a host where another package, or the base image, also
    // provides the capability shows the image need not install it. What it
    // may install is everything either map records on any host, so an
    // absence claim still rests on all of it.
    let (dep_closures, dep_alternatives) = if authoritative_indices.is_empty() {
        (None, None)
    } else {
        let kept: HashSet<String> = packages_added
            .iter()
            .map(|pkg| format!("{}.{}", pkg.name, pkg.arch))
            .collect();
        let mut installs: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        let mut may_install: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        for &i in &authoritative_indices {
            let Some(section) = sections[i].as_ref() else {
                continue;
            };
            let alternatives = section.dep_alternatives.as_ref();
            for (id, deps) in section.dep_closures.iter().flatten() {
                if !kept.contains(id) {
                    continue;
                }
                let host_installs: BTreeSet<&str> = deps.iter().map(String::as_str).collect();
                installs
                    .entry(id.clone())
                    .and_modify(|joined| joined.retain(|dep| host_installs.contains(dep)))
                    .or_insert_with(|| host_installs.clone());
                let maybe = may_install.entry(id.clone()).or_default();
                maybe.extend(host_installs);
                maybe.extend(
                    alternatives
                        .and_then(|alts| alts.get(id))
                        .into_iter()
                        .flatten()
                        .map(String::as_str),
                );
            }
        }
        let to_vec = |deps: &BTreeSet<&str>| -> Vec<String> {
            deps.iter().map(|dep| (*dep).to_string()).collect()
        };
        let alternatives = may_install
            .iter()
            .map(|(id, maybe)| (id.clone(), to_vec(&(maybe - &installs[id]))))
            .collect::<BTreeMap<String, Vec<String>>>();
        let installs = installs
            .iter()
            .map(|(id, deps)| (id.clone(), to_vec(deps)))
            .collect::<BTreeMap<String, Vec<String>>>();
        (Some(installs), Some(alternatives))
    };

    // Force include=true for leaf intersection survivors.
    // Packages in the intersection are leaves on ALL authoritative hosts —
    // they should be included in the Containerfile regardless of what
    // narrow_non_universal() did (which uses total host count including
    // degraded hosts, so a package can be in the intersection yet have
    // count < total).
    //
    // Packages that survived via the leaf union but are NOT in the
    // intersection keep their include flag as-is (narrow_non_universal set
    // include=false for partials, and that's the correct Containerfile
    // decision).
    let mut packages_added = packages_added;
    if let Some(ref leaf_set) = leaf_packages {
        let leaf_intersection: HashSet<&str> = leaf_set.iter().map(|s| s.as_str()).collect();
        for pkg in &mut packages_added {
            let id = format!("{}.{}", pkg.name, pkg.arch);
            if leaf_intersection.contains(id.as_str()) {
                pkg.disposition = FindingKind::included().into();
            }
        }
    }

    // Detect repo-source conflicts: packages installed from different repos
    // across the aggregate. Only tracks conflicts when repos span different tiers
    // (e.g., epel vs baseos). Same-tier differences (e.g., anaconda vs baseos)
    // are not meaningful conflicts.
    let repo_conflicts = {
        use crate::types::repo::repo_tier;

        let mut conflicts: HashMap<String, Vec<RepoSourceEntry>> = HashMap::new();
        for pkg in &packages_added {
            let key = format!("{}.{}", pkg.name, pkg.arch);
            let mut repo_counts: HashMap<String, usize> = HashMap::new();
            for section in sections.iter().flatten() {
                for host_pkg in &section.packages_added {
                    if host_pkg.name == pkg.name
                        && host_pkg.arch == pkg.arch
                        && !host_pkg.source_repo.is_empty()
                    {
                        *repo_counts
                            .entry(host_pkg.source_repo.to_lowercase())
                            .or_insert(0) += 1;
                    }
                }
            }
            if repo_counts.len() >= 2 {
                // Check if all repos map to the same tier -- if so, skip.
                let tiers: HashSet<_> = repo_counts
                    .keys()
                    .map(|r| std::mem::discriminant(&repo_tier(r)))
                    .collect();
                if tiers.len() < 2 {
                    continue;
                }
                let mut entries: Vec<RepoSourceEntry> = repo_counts
                    .into_iter()
                    .map(|(repo, host_count)| RepoSourceEntry { repo, host_count })
                    .collect();
                entries.sort_by(|a, b| {
                    b.host_count
                        .cmp(&a.host_count)
                        .then_with(|| a.repo.cmp(&b.repo))
                });
                conflicts.insert(key, entries);
            }
        }
        conflicts
    };

    // Reconcile source_repo with repo-majority winner: for any package
    // that appears in the conflict map, overwrite its source_repo with the
    // winning repo (highest host_count, alphabetical tie-break — same sort
    // already applied above). merge_items picks the representative by
    // full-payload prevalence, which can disagree with repo majority when
    // the majority repo is split across multiple payload variants.
    let packages_added = {
        let mut pkgs = packages_added;
        for pkg in &mut pkgs {
            let key = format!("{}.{}", pkg.name, pkg.arch);
            if let Some(entries) = repo_conflicts.get(&key)
                && let Some(winner) = entries.first()
            {
                pkg.source_repo = winner.repo.clone();
            }
        }
        pkgs
    };

    Some((
        RpmSection {
            packages_added,
            base_image_only,
            rpm_va,
            // A scan-time fact no snapshot records; no inspector reads a
            // fleet section.
            rpm_va_complete: false,
            repo_files,
            gpg_keys,
            dnf_history_removed,
            version_changes,
            leaf_packages,
            auto_packages,
            leaf_dep_tree,
            dep_closures,
            dep_alternatives,
            unresolved_requirements: None,
            module_streams,
            version_locks,
            module_stream_conflicts,
            baseline_module_streams,
            versionlock_command_output,
            multiarch_packages,
            duplicate_packages,
            ostree_overrides,
            ostree_removals,
            base_image,
            baseline_package_names,
            leaf_authority_hosts,
            leaf_total_hosts,
            baseline_suppressed,
            file_ownership,
            installed_groups: None,
        },
        repo_conflicts,
    ))
}

/// Merge config sections from multiple hosts.
pub fn merge_config_sections(
    sections: Vec<Option<ConfigSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<ConfigSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    // The generic merge never sees a class path: its observations, class
    // rows and ordinary ones alike, go to the class merge, so a payload
    // every host shares cannot be included and content cannot split one
    // path into variants.
    let files = merge_items(
        collect_items(&sections, |s| &s.files),
        total_hosts,
        hostnames,
        class,
    );

    let mut by_path: std::collections::BTreeMap<String, Vec<ClassObservation>> =
        std::collections::BTreeMap::new();
    for (idx, section) in sections.iter().enumerate() {
        let Some(section) = section else { continue };
        for entry in section.files.iter().filter(|f| class.contains(&f.path)) {
            let member = entry
                .disposition
                .machine_state_member()
                .map(MachineStateMember::Carriable);
            by_path
                .entry(class_key(&entry.path))
                .or_default()
                .push(ClassObservation {
                    host: idx,
                    member,
                    kind: entry.kind.clone(),
                    package: entry.package.clone(),
                    mode: None,
                    size: None,
                });
        }
        for row in &section.withheld {
            by_path
                .entry(class_key(&row.path))
                .or_default()
                .push(ClassObservation {
                    host: idx,
                    member: Some(row.member),
                    kind: row.kind.clone(),
                    package: row.package.clone(),
                    mode: row.mode,
                    size: row.size,
                });
        }
    }
    let withheld = by_path
        .into_iter()
        .filter_map(|(path, observations)| {
            let rep = class_representative(&observations)?;
            Some(WithheldConfigEntry {
                path,
                kind: rep.kind.clone(),
                package: rep.package.clone(),
                member: rep.member?,
                mode: rep.mode,
                size: rep.size,
                aggregate: Some(class_prevalence(&observations, total_hosts, hostnames)),
            })
        })
        .collect();

    Some(ConfigSection { files, withheld })
}

/// One host's observation of a class path, in any form: a withheld row,
/// a captured carriable entry (its content dropped), or an ordinary entry
/// on a host where the path is not a class row (`member` is `None`), which
/// contributes its host and nothing else.
#[derive(Debug, Clone)]
struct ClassObservation {
    host: usize,
    member: Option<MachineStateMember>,
    kind: crate::types::config::ConfigFileKind,
    package: Option<String>,
    mode: Option<u32>,
    size: Option<u64>,
}

/// The observation a merged class row takes its fields from: the member is
/// the first one, in hostname order, that is not `Carriable(_)`, else the
/// first `Carriable(_)` one; the other fields come from the first host
/// whose observation has that member. Observations arrive in host order.
fn class_representative(observations: &[ClassObservation]) -> Option<&ClassObservation> {
    observations
        .iter()
        .find(|o| matches!(o.member, Some(m) if !matches!(m, MachineStateMember::Carriable(_))))
        .or_else(|| observations.iter().find(|o| o.member.is_some()))
}

/// The hosts that have a class path, in any form.
fn class_prevalence(
    observations: &[ClassObservation],
    total_hosts: usize,
    hostnames: &[String],
) -> AggregatePrevalence {
    let mut hosts: Vec<String> = observations
        .iter()
        .map(|o| hostnames[o.host].clone())
        .collect();
    hosts.sort();
    hosts.dedup();
    AggregatePrevalence {
        count: hosts.len() as i32,
        total: total_hosts as i32,
        hosts,
        ..Default::default()
    }
}

/// Merge service sections from multiple hosts.
pub fn merge_service_sections(
    sections: Vec<Option<UnitSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<UnitSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let observed = collect_items(&sections, |s| &s.state_changes);
    let mut state_changes = merge_items(observed.clone(), total_hosts, hostnames, class);
    for change in &mut state_changes {
        union_lists(change, &observed);
    }
    // `merge_items` includes every row on every host, so a runtime updater
    // each host excluded would come out included (§ 12 "The exception").
    for change in &mut state_changes {
        crate::baseline::apply_runtime_updater_default(change);
    }
    let drop_ins = merge_items(
        collect_items(&sections, |s| &s.drop_ins),
        total_hosts,
        hostnames,
        class,
    );
    let inventory = merge_unit_inventory(&sections);
    let enabled_on_any_host: Vec<UnitName> = sections
        .iter()
        .flatten()
        .flat_map(|s| &s.inventory)
        .filter(|entry| entry.state == UnitState::Enabled)
        .map(|entry| entry.unit.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mount_findings = merge_items(
        collect_items(&sections, |s| &s.mount_findings),
        total_hosts,
        hostnames,
        class,
    );

    let manual_links = merge_by_first_host(
        collect_items(&sections, |s| &s.manual_links),
        |a, b| a.relation == b.relation && a.parent == b.parent && a.unit == b.unit,
        |link| (&mut link.install_files, &mut link.aggregate),
        total_hosts,
        hostnames,
    );
    let undetermined_installs = merge_by_first_host(
        collect_items(&sections, |s| &s.undetermined_installs),
        |a, b| a.unit == b.unit,
        |record| (&mut record.install_files, &mut record.aggregate),
        total_hosts,
        hostnames,
    );

    Some(UnitSection {
        state_changes,
        inventory,
        drop_ins,
        mount_findings,
        manual_links,
        undetermined_installs,
        default_target: merge_default_target(&sections, total_hosts, hostnames),
        enabled_on_any_host,
    })
}

/// The default target of an aggregate (§ 12): the target the most hosts
/// set, a tie going to the first host in hostname order, as that host
/// recorded it. Its prevalence counts the hosts that set it, and it is
/// excluded unless every host did, the rule [`narrow_non_universal`]
/// applies: a host that sets another target, or none, disagrees. `None`
/// when no host sets one.
fn merge_default_target(
    sections: &[Option<UnitSection>],
    total_hosts: usize,
    hostnames: &[String],
) -> Option<DefaultTarget> {
    let mut groups: Vec<(DefaultTarget, Vec<String>)> = Vec::new();
    for (host_idx, target) in sections.iter().enumerate().filter_map(|(idx, section)| {
        section
            .as_ref()
            .and_then(|s| s.default_target.as_ref())
            .map(|t| (idx, t))
    }) {
        let host = hostnames[host_idx].clone();
        match groups
            .iter_mut()
            .find(|(first, _)| first.target.name() == target.target.name())
        {
            Some((_, hosts)) => hosts.push(host),
            None => groups.push((target.clone(), vec![host])),
        }
    }
    // The first group with the most hosts: `max_by_key` keeps the last of
    // equals, so the search runs from the end.
    let (mut target, mut hosts) = groups
        .into_iter()
        .rev()
        .max_by_key(|(_, hosts)| hosts.len())?;
    hosts.sort();
    let count = hosts.len();
    if count < total_hosts {
        target.disposition = merged_include(&target.disposition, false);
    }
    target.aggregate = Some(AggregatePrevalence {
        count: count as i32,
        total: total_hosts as i32,
        hosts,
        ..Default::default()
    });
    Some(target)
}

/// Gives the merged `change` the union of the list fields of every row
/// `observed` holds for its unit (§ 12): `install_drop_ins`,
/// `vendor_drop_ins`, `required_config` and `data_paths` sorted, as the
/// collector records them, the first host's `needs_unknown` of any host
/// that recorded one, since one host's unknown needs leave the fleet's
/// unknown too, and `also` in
/// the order the hosts recorded its members, host by host. A member that
/// two hosts record with different `links` becomes
/// [`MemberLinks::Other`], and its `vendor_drop_ins` are the union of the
/// names.
fn union_lists(change: &mut UnitStateChange, observed: &[(usize, UnitStateChange)]) {
    let rows: Vec<&UnitStateChange> = observed
        .iter()
        .map(|(_, row)| row)
        .filter(|row| row.unit().name() == change.unit().name())
        .collect();
    change.install_drop_ins = dedup_strings(
        rows.iter()
            .map(|row| row.install_drop_ins.clone())
            .collect(),
    );
    change.vendor_drop_ins =
        dedup_strings(rows.iter().map(|row| row.vendor_drop_ins.clone()).collect());
    change.required_config =
        dedup_strings(rows.iter().map(|row| row.required_config.clone()).collect());
    change.data_paths = dedup_strings(rows.iter().map(|row| row.data_paths.clone()).collect());
    change.needs_unknown = rows.iter().find_map(|row| row.needs_unknown.clone());
    let mut also: Vec<AlsoMember> = Vec::new();
    for member in rows.iter().flat_map(|row| &row.also) {
        match also.iter_mut().find(|seen| seen.unit == member.unit) {
            Some(seen) => {
                if seen.links != member.links {
                    seen.links = MemberLinks::Other;
                }
                seen.vendor_drop_ins = dedup_strings(vec![
                    std::mem::take(&mut seen.vendor_drop_ins),
                    member.vendor_drop_ins.clone(),
                ]);
            }
            None => also.push(member.clone()),
        }
    }
    change.also = also;
}

/// Merges findings that have no include flag and keep the first host's
/// value (§ 12): one row per group of findings `same` puts together, in the
/// order the first of each was recorded. The row is the first host's
/// finding in hostname order, with the `install_files` of every host's
/// finding in the group, in first-recorded order, and a prevalence that
/// counts every host that recorded one. `parts` gives a finding's
/// `install_files` and `aggregate`.
fn merge_by_first_host<T: Clone>(
    items: Vec<(usize, T)>,
    same: impl Fn(&T, &T) -> bool,
    parts: impl Fn(&mut T) -> (&mut Vec<String>, &mut Option<AggregatePrevalence>),
    total_hosts: usize,
    hostnames: &[String],
) -> Vec<T> {
    let mut groups: Vec<(T, Vec<String>)> = Vec::new();
    for (host_idx, mut item) in items {
        let host = hostnames[host_idx].clone();
        match groups.iter_mut().find(|(first, _)| same(first, &item)) {
            Some((first, hosts)) => {
                let (files, _) = parts(&mut item);
                let files = std::mem::take(files);
                let (merged, _) = parts(first);
                for file in files {
                    if !merged.contains(&file) {
                        merged.push(file);
                    }
                }
                if !hosts.contains(&host) {
                    hosts.push(host);
                }
            }
            None => groups.push((item, vec![host])),
        }
    }
    groups
        .into_iter()
        .map(|(mut row, mut hosts)| {
            hosts.sort();
            let (_, aggregate) = parts(&mut row);
            *aggregate = Some(AggregatePrevalence {
                count: hosts.len() as i32,
                total: total_hosts as i32,
                hosts,
                ..Default::default()
            });
            row
        })
        .collect()
}

/// Merge the unit inventories of every host into one entry per unit name,
/// sorted by name.
///
/// The entry keeps the state the most hosts have. A tie goes to the state
/// seen first, which is the first host by hostname since sections are
/// pre-sorted, as in [`most_prevalent_scalar`]. The preset is the one the
/// first host with the winning state recorded.
fn merge_unit_inventory(sections: &[Option<UnitSection>]) -> Vec<UnitInventoryEntry> {
    let mut by_unit: BTreeMap<&UnitName, Vec<&UnitInventoryEntry>> = BTreeMap::new();
    for entry in sections.iter().flatten().flat_map(|s| &s.inventory) {
        by_unit.entry(&entry.unit).or_default().push(entry);
    }

    by_unit
        .into_values()
        .map(|entries| {
            let mut counts: Vec<(UnitState, usize)> = Vec::new();
            for entry in &entries {
                match counts.iter_mut().find(|(state, _)| *state == entry.state) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((entry.state, 1)),
                }
            }
            // Stable: highest count first; ties keep first-seen order.
            counts.sort_by(|(_, a), (_, b)| b.cmp(a));
            let winner = counts[0].0;
            entries
                .into_iter()
                .find(|e| e.state == winner)
                .expect("the winning state was counted from these entries")
                .clone()
        })
        .collect()
}

/// Merge container sections from multiple hosts.
pub fn merge_container_sections(
    sections: Vec<Option<ContainerSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<ContainerSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let quadlet_units = merge_items(
        collect_items(&sections, |s| &s.quadlet_units),
        total_hosts,
        hostnames,
        class,
    );
    let compose_files = merge_items(
        collect_items(&sections, |s| &s.compose_files),
        total_hosts,
        hostnames,
        class,
    );

    // Skip running_containers — runtime state, not config
    let running_containers = Vec::new();

    let flatpak_apps = merge_items(
        collect_items(&sections, |s| &s.flatpak_apps),
        total_hosts,
        hostnames,
        class,
    );

    Some(ContainerSection {
        quadlet_units,
        compose_files,
        running_containers,
        flatpak_apps,
    })
}

/// Merge network sections from multiple hosts.
pub fn merge_network_sections(
    sections: Vec<Option<NetworkSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<NetworkSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let connections = merge_items(
        collect_items(&sections, |s| &s.connections),
        total_hosts,
        hostnames,
        class,
    );
    let firewall_zones = merge_items(
        collect_items(&sections, |s| &s.firewall_zones),
        total_hosts,
        hostnames,
        class,
    );

    // Dedup firewall_direct_rules by identity (all fields)
    let firewall_direct_rules = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for rule in &s.firewall_direct_rules {
                let key = format!(
                    "{}:{}:{}:{}:{}",
                    rule.ipv, rule.table, rule.chain, rule.priority, rule.args
                );
                if seen.insert(key) {
                    result.push(rule.clone());
                }
            }
        }
        result
    };

    // Dedup static_routes by path
    let static_routes = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for route in &s.static_routes {
                if seen.insert(route.path.clone()) {
                    result.push(route.clone());
                }
            }
        }
        result.sort_by(|a, b| a.path.cmp(&b.path));
        result
    };

    let ip_routes = dedup_strings(collect_string_lists(&sections, |s| &s.ip_routes));
    let ip_rules = dedup_strings(collect_string_lists(&sections, |s| &s.ip_rules));
    let hosts_additions = dedup_strings(collect_string_lists(&sections, |s| &s.hosts_additions));

    // Dedup proxy by source
    let proxy = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for entry in &s.proxy {
                if seen.insert(entry.source.clone()) {
                    result.push(entry.clone());
                }
            }
        }
        result.sort_by(|a, b| a.source.cmp(&b.source));
        result
    };

    // Most-prevalent value for resolv_provenance
    let resolv_provenance = most_prevalent_scalar(&sections, |s| &s.resolv_provenance);

    Some(NetworkSection {
        connections,
        firewall_zones,
        firewall_direct_rules,
        static_routes,
        ip_routes,
        ip_rules,
        resolv_provenance,
        hosts_additions,
        proxy,
    })
}

/// Merge storage sections from multiple hosts.
pub fn merge_storage_sections(
    sections: Vec<Option<StorageSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<StorageSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let fstab_entries = merge_items(
        collect_items(&sections, |s| &s.fstab_entries),
        total_hosts,
        hostnames,
        class,
    );

    // Dedup mount_points by target
    let mount_points = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for mp in &s.mount_points {
                if seen.insert(mp.target.clone()) {
                    result.push(mp.clone());
                }
            }
        }
        result.sort_by(|a, b| a.target.cmp(&b.target));
        result
    };

    // Dedup lvm_info by lv_name + vg_name
    let lvm_info = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for vol in &s.lvm_info {
                let key = format!("{}/{}", vol.vg_name, vol.lv_name);
                if seen.insert(key) {
                    result.push(vol.clone());
                }
            }
        }
        result.sort_by(|a, b| {
            let ka = format!("{}/{}", a.vg_name, a.lv_name);
            let kb = format!("{}/{}", b.vg_name, b.lv_name);
            ka.cmp(&kb)
        });
        result
    };

    // Dedup var_directories by path, first host in hostname order wins —
    // except that a backed verdict beats an `Unbacked` one.
    //
    // `Unbacked` is the one verdict carrying no provenance, and one
    // image serves the whole fleet: any host's carried fragment creates
    // the directory on every host, so keeping `Unbacked` because its
    // host sorted first makes the export provision a path the merged
    // config section already creates — a duplicate `d` line with
    // order-dependent mode resolution. The preference is conditioned on
    // the backed verdict naming a creator the export can carry; see
    // `VarDirBacking::names_a_carryable_creator`. The single-host rule
    // in the storage inspector points the other way for the reason its
    // comment gives: there, over-provisioning is free.
    let var_directories = {
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut result: Vec<crate::types::storage::VarDirectory> = Vec::new();
        for s in sections.iter().flatten() {
            for dir in &s.var_directories {
                match index.get(dir.path.as_str()) {
                    None => {
                        index.insert(dir.path.as_str(), result.len());
                        result.push(dir.clone());
                    }
                    Some(&at) => {
                        let survivor_unbacked = result[at]
                            .backing
                            .as_ref()
                            .is_none_or(|b| !b.names_a_carryable_creator());
                        let challenger_carries = dir
                            .backing
                            .as_ref()
                            .is_some_and(|b| b.names_a_carryable_creator());
                        if survivor_unbacked && challenger_carries {
                            result[at] = dir.clone();
                        }
                    }
                }
            }
        }
        result.sort_by(|a, b| a.path.cmp(&b.path));
        result
    };

    // Dedup credential_refs by mount_point + credential_path
    let credential_refs = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for cr in &s.credential_refs {
                let key = format!("{}:{}", cr.mount_point, cr.credential_path);
                if seen.insert(key) {
                    result.push(cr.clone());
                }
            }
        }
        result.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
        result
    };

    Some(StorageSection {
        fstab_entries,
        mount_points,
        lvm_info,
        var_directories,
        credential_refs,
        unbacked_var_advisory: None,
    })
}

/// Merge scheduled task sections from multiple hosts.
pub fn merge_scheduled_sections(
    sections: Vec<Option<ScheduledTaskSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<ScheduledTaskSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let cron_jobs = merge_items(
        collect_items(&sections, |s| &s.cron_jobs),
        total_hosts,
        hostnames,
        class,
    );
    let systemd_timers = merge_items(
        collect_items(&sections, |s| &s.systemd_timers),
        total_hosts,
        hostnames,
        class,
    );
    let at_jobs = merge_items(
        collect_items(&sections, |s| &s.at_jobs),
        total_hosts,
        hostnames,
        class,
    );
    let generated_timer_units = merge_items(
        collect_items(&sections, |s| &s.generated_timer_units),
        total_hosts,
        hostnames,
        class,
    );

    Some(ScheduledTaskSection {
        cron_jobs,
        systemd_timers,
        at_jobs,
        generated_timer_units,
    })
}

/// Merge SELinux sections from multiple hosts.
pub fn merge_selinux_sections(
    sections: Vec<Option<SelinuxSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<SelinuxSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let port_labels = merge_items(
        collect_items(&sections, |s| &s.port_labels),
        total_hosts,
        hostnames,
        class,
    );

    let custom_modules = dedup_strings(collect_string_lists(&sections, |s| &s.custom_modules));
    let fcontext_rules = merge_fcontext_rules(&sections, total_hosts, hostnames);
    let fcontext_source = if sections
        .iter()
        .flatten()
        .all(|s| s.fcontext_source == FcontextSource::PolicyStore)
    {
        FcontextSource::PolicyStore
    } else {
        FcontextSource::SemanageList
    };

    let disabled_modules = merge_disabled_modules(&sections);
    let (boolean_overrides, boolean_conflicts) = merge_selinux_booleans(&sections, hostnames);

    // Most-prevalent scalar fields
    let mode = most_prevalent_scalar(&sections, |s| &s.mode);
    let fips_mode = most_prevalent_bool(&sections, |s| s.fips_mode);

    Some(SelinuxSection {
        mode,
        custom_modules,
        disabled_modules,
        boolean_overrides,
        boolean_conflicts,
        fcontext_rules,
        fcontext_source,
        fips_mode,
        port_labels,
    })
}

/// The modules any host turned off with `semodule -d`, once per name and
/// sorted. A name local on one host and packaged on another is local:
/// some host needs it carried before it can be disabled.
fn merge_disabled_modules(sections: &[Option<SelinuxSection>]) -> Vec<DisabledModule> {
    let mut by_name: BTreeMap<&str, ModuleOrigin> = BTreeMap::new();
    for module in sections.iter().flatten().flat_map(|s| &s.disabled_modules) {
        let origin = by_name.entry(&module.name).or_insert(module.origin);
        *origin = (*origin).min(module.origin);
    }
    by_name
        .into_iter()
        .map(|(name, origin)| DisabledModule {
            name: name.to_string(),
            origin,
        })
        .collect()
}

/// The fleet's persistent booleans, split into the ones every host that
/// sets them agrees on and the ones hosts set to different values.
///
/// An agreed boolean is listed once, in the order hosts first name it. A
/// boolean one host sets on and another off becomes a
/// [`SelinuxBooleanConflict`] naming the hosts on each side, and is not in
/// the agreed list: replaying both values would let host order choose the
/// image's. A host that names a boolean twice holds the value it names
/// last, as `booleans.local` does when libsemanage applies it in order.
fn merge_selinux_booleans(
    sections: &[Option<SelinuxSection>],
    hostnames: &[String],
) -> (Vec<SelinuxBoolean>, Vec<SelinuxBooleanConflict>) {
    // name -> (hosts that set it on, hosts that set it off)
    let mut hosts: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for (idx, section) in sections.iter().enumerate() {
        let Some(section) = section else { continue };
        let host = hostnames.get(idx).cloned().unwrap_or_default();
        let mut values: HashMap<&str, bool> = HashMap::new();
        for boolean in &section.boolean_overrides {
            values.insert(&boolean.name, boolean.value);
            if !order.contains(&boolean.name) {
                order.push(boolean.name.clone());
            }
        }
        for (name, value) in values {
            let (on, off) = hosts.entry(name.to_string()).or_default();
            if value { on } else { off }.insert(host.clone());
        }
        // An aggregate merged again keeps the conflicts it already found.
        for conflict in &section.boolean_conflicts {
            let (on, off) = hosts.entry(conflict.name.clone()).or_default();
            on.extend(conflict.on_hosts.iter().cloned());
            off.extend(conflict.off_hosts.iter().cloned());
            if !order.contains(&conflict.name) {
                order.push(conflict.name.clone());
            }
        }
    }

    let mut agreed = Vec::new();
    let mut conflicts = Vec::new();
    for name in order {
        let (on, off) = hosts.remove(&name).unwrap_or_default();
        match (on.is_empty(), off.is_empty()) {
            (false, false) => conflicts.push(SelinuxBooleanConflict {
                name,
                on_hosts: on.into_iter().collect(),
                off_hosts: off.into_iter().collect(),
            }),
            (false, true) => agreed.push(SelinuxBoolean { name, value: true }),
            (true, false) => agreed.push(SelinuxBoolean { name, value: false }),
            (true, true) => {}
        }
    }
    conflicts.sort_by(|a, b| a.name.cmp(&b.name));
    (agreed, conflicts)
}

/// Merge kernel/boot sections from multiple hosts.
pub fn merge_kernelboot_sections(
    sections: Vec<Option<KernelBootSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<KernelBootSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let loaded_modules = merge_items(
        collect_items(&sections, |s| &s.loaded_modules),
        total_hosts,
        hostnames,
        class,
    );
    // Dedup alternatives by name
    let alternatives = {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for s in sections.iter().flatten() {
            for alt in &s.alternatives {
                if seen.insert(alt.name.clone()) {
                    result.push(alt.clone());
                }
            }
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    };

    // Most-prevalent scalars
    let cmdline = most_prevalent_scalar(&sections, |s| &s.cmdline);
    let tuned_active = most_prevalent_scalar(&sections, |s| &s.tuned_active);
    // locale/timezone: pass through from first host sorted by hostname (per spec)
    let locale = first_host_option(&sections, hostnames, |s| &s.locale);
    let timezone = first_host_option(&sections, hostnames, |s| &s.timezone);

    // Tuned include is a composition of two rules:
    // 1. Classifier: stock profiles (virtual-guest, throughput-performance,
    //    etc.) are excluded — they are auto-selected by tuned's recommendation
    //    engine and including them would override that.
    // 2. Universality: non-stock profiles are included only if the winner
    //    profile is universal across all hosts. A custom profile on 2/3 hosts
    //    is not aggregate consensus, so it should not be included.
    let tuned_include = !tuned_active.is_empty()
        && !is_stock_tuned_profile(&tuned_active)
        && is_scalar_universal(&sections, |s| &s.tuned_active, &tuned_active);

    Some(KernelBootSection {
        cmdline,
        // The sysctl section explains one host's files; an aggregate has
        // no host to explain.
        sysctl: None,
        loaded_modules,
        tuned_disposition: FindingKind::from_bool(tuned_include).into(),
        tuned_active,
        locale,
        timezone,
        alternatives,
    })
}

/// Merge non-RPM software sections from multiple hosts.
pub fn merge_nonrpm_sections(
    sections: Vec<Option<NonRpmSoftwareSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<NonRpmSoftwareSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let items = merge_items(
        collect_items(&sections, |s| &s.items),
        total_hosts,
        hostnames,
        class,
    );

    // env_files are ConfigFileEntry — merge with variants
    let env_files = merge_items(
        collect_items(&sections, |s| &s.env_files),
        total_hosts,
        hostnames,
        class,
    );

    Some(NonRpmSoftwareSection { items, env_files })
}

/// Merge unmanaged file sections from multiple hosts.
///
/// Uses Plan 2's UnmanagedFileSection contract: `items` (not `files`),
/// with `total_size` and `total_count` recomputed from merged items.
pub fn merge_unmanaged_file_sections(
    sections: Vec<Option<UnmanagedFileSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<UnmanagedFileSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let items = merge_items(
        collect_items(&sections, |s| &s.items),
        total_hosts,
        hostnames,
        class,
    );

    // Recompute totals from merged items.
    let total_size: u64 = items.iter().map(|f| f.size).sum();
    let total_count = items.len();

    // One withheld row per path, from every host's withheld rows; hosts
    // that have the path as an item count toward its prevalence.
    let mut by_path: std::collections::BTreeMap<String, Vec<ClassObservation>> =
        std::collections::BTreeMap::new();
    for (idx, section) in sections.iter().enumerate() {
        let Some(section) = section else { continue };
        for row in &section.withheld {
            by_path
                .entry(class_key(&row.path))
                .or_default()
                .push(ClassObservation {
                    host: idx,
                    member: Some(row.member),
                    kind: Default::default(),
                    package: None,
                    mode: row.mode,
                    size: row.size,
                });
        }
    }
    for (idx, section) in sections.iter().enumerate() {
        let Some(section) = section else { continue };
        for item in &section.items {
            if let Some(observations) = by_path.get_mut(&class_key(&item.path)) {
                observations.push(ClassObservation {
                    host: idx,
                    member: None,
                    kind: Default::default(),
                    package: None,
                    mode: None,
                    size: None,
                });
            }
        }
    }
    let withheld = by_path
        .into_iter()
        .filter_map(|(path, mut observations)| {
            observations.sort_by_key(|o| o.host);
            let rep = class_representative(&observations)?;
            Some(WithheldUnmanagedEntry {
                path,
                member: rep.member?,
                mode: rep.mode,
                size: rep.size,
                aggregate: Some(class_prevalence(&observations, total_hosts, hostnames)),
            })
        })
        .collect();

    Some(UnmanagedFileSection {
        items,
        usr_entries: Vec::new(),
        total_size,
        total_count,
        withheld,
    })
}

use crate::types::ownership::{Detection, OwnershipSection};

/// Merge the ownership sections' ACL and capability detections (spec § 6
/// item 4): the union of every host's paths, and every host's gaps, each
/// naming the host it came from. `hostnames[i]` names `sections[i]`, as
/// `aggregate_meta` does. The `paths`, `users` and `groups` maps are the
/// convergence spec's to merge and stay empty here. `None` when no host
/// recorded ownership.
pub fn merge_ownership_sections(
    sections: &[Option<&OwnershipSection>],
    hostnames: &[String],
) -> Option<OwnershipSection> {
    if sections.iter().all(Option::is_none) {
        return None;
    }
    let merge = |detection: fn(&OwnershipSection) -> &Detection| {
        let mut merged = Detection::default();
        for (section, host) in sections.iter().zip(hostnames) {
            let Some(found) = section.map(detection) else {
                continue;
            };
            merged.paths.extend(found.paths.iter().cloned());
            merged.gaps.extend(found.gaps.iter().map(|gap| {
                let mut gap = gap.clone();
                gap.host = Some(host.clone());
                gap
            }));
        }
        merged
    };
    Some(OwnershipSection {
        acl: merge(|s| &s.acl),
        capabilities: merge(|s| &s.capabilities),
        ..Default::default()
    })
}

/// Merge users/groups sections from multiple hosts.
///
/// Users and groups are `Vec<serde_json::Value>` — deduplicated by the
/// `"name"` field extracted from each JSON object. For users, group
/// membership lists are merged (union). For groups, member lists are
/// merged (union).
pub fn merge_usersgroups_sections(
    sections: Vec<Option<UserGroupSection>>,
    _total_hosts: usize,
    _hostnames: &[String],
) -> Option<UserGroupSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    // A user's supplementary groups are the union across hosts, and each
    // group keeps the first-seen gid, as the user keeps its first-seen
    // `uid` and `gid`. A host whose group has another gid is not
    // reconciled here: the Containerfile refuses a user whose group's gid
    // disagrees with an earlier user's.
    let users = merge_json_by_name(
        sections
            .iter()
            .filter_map(|s| s.as_ref().map(|s| &s.users))
            .collect(),
        &["supplementary_groups"],
        &["group_gids"],
    );
    let groups = merge_json_by_name(
        sections
            .iter()
            .filter_map(|s| s.as_ref().map(|s| &s.groups))
            .collect(),
        &["members"],
        &[],
    );

    let sudoers_rules = dedup_strings(collect_string_lists(&sections, |s| &s.sudoers_rules));
    let passwd_entries = dedup_strings(collect_string_lists(&sections, |s| &s.passwd_entries));
    let shadow_entries = dedup_strings(collect_string_lists(&sections, |s| &s.shadow_entries));
    let group_entries = dedup_strings(collect_string_lists(&sections, |s| &s.group_entries));
    let gshadow_entries = dedup_strings(collect_string_lists(&sections, |s| &s.gshadow_entries));
    let subuid_entries = dedup_strings(collect_string_lists(&sections, |s| &s.subuid_entries));
    let subgid_entries = dedup_strings(collect_string_lists(&sections, |s| &s.subgid_entries));

    // Dedup ssh_authorized_keys_refs by JSON equality
    let ssh_authorized_keys_refs = dedup_json_values(
        sections
            .iter()
            .filter_map(|s| s.as_ref().map(|s| s.ssh_authorized_keys_refs.clone()))
            .collect(),
    );

    Some(UserGroupSection {
        // Nothing promotes the switch from a host: a fleet starts at the
        // production path, like a scan.
        local_user_delivery: LocalUserDelivery::Provisioning,
        users,
        groups,
        sudoers_rules,
        ssh_authorized_keys_refs,
        passwd_entries,
        shadow_entries,
        group_entries,
        gshadow_entries,
        subuid_entries,
        subgid_entries,
    })
}

/// Merge JSON objects by their `"name"` field, union-merging array fields
/// and object fields. An object field keeps every key, with the first-seen
/// value for a key two objects share.
fn merge_json_by_name(
    all_lists: Vec<&Vec<serde_json::Value>>,
    union_array_fields: &[&str],
    union_object_fields: &[&str],
) -> Vec<serde_json::Value> {
    let mut by_name: HashMap<String, serde_json::Value> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for list in all_lists {
        for item in list {
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            if let Some(existing) = by_name.get_mut(&name) {
                // Union array fields
                for field in union_array_fields {
                    if let (Some(existing_arr), Some(new_arr)) = (
                        existing.get(*field).and_then(|v| v.as_array()).cloned(),
                        item.get(*field).and_then(|v| v.as_array()),
                    ) {
                        let mut merged = existing_arr;
                        for val in new_arr {
                            if !merged.contains(val) {
                                merged.push(val.clone());
                            }
                        }
                        merged.sort_by(|a, b| {
                            let sa = serde_json::to_string(a).unwrap_or_default();
                            let sb = serde_json::to_string(b).unwrap_or_default();
                            sa.cmp(&sb)
                        });
                        if let Some(obj) = existing.as_object_mut() {
                            obj.insert(field.to_string(), serde_json::Value::Array(merged));
                        }
                    }
                }
                for field in union_object_fields {
                    let Some(new_obj) = item.get(*field).and_then(|v| v.as_object()) else {
                        continue;
                    };
                    let Some(existing_obj) = existing.as_object_mut() else {
                        continue;
                    };
                    let merged = existing_obj
                        .entry(field.to_string())
                        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                    if let Some(merged) = merged.as_object_mut() {
                        for (key, value) in new_obj {
                            merged.entry(key.clone()).or_insert_with(|| value.clone());
                        }
                    }
                }
            } else {
                order.push(name.clone());
                by_name.insert(name, item.clone());
            }
        }
    }

    order.sort();
    order
        .iter()
        .filter_map(|name| by_name.remove(name))
        .collect()
}

#[cfg(test)]
mod tests {

    /// Collect case 28, the merge half: a drop-in observation at a path
    /// that is a class row on another host is dropped before any grouping,
    /// in every section that merges through `merge_items`.
    #[test]
    fn merge_items_drops_every_observation_at_a_class_path() {
        use crate::snapshot::InspectionSnapshot;
        use crate::types::config::ConfigFileKind;
        use crate::types::machine_state::{MachineStateMember, WithheldConfigEntry};
        use crate::types::units::SystemdDropIn;
        const PATH: &str = "/etc/systemd/system/app.service.d/key.conf";
        let host_a = InspectionSnapshot {
            config: Some(ConfigSection {
                withheld: vec![WithheldConfigEntry {
                    path: PATH.into(),
                    kind: ConfigFileKind::Unowned,
                    package: None,
                    member: MachineStateMember::PrivateKeyFile,
                    mode: None,
                    size: None,
                    aggregate: None,
                }],
                ..Default::default()
            }),
            ..InspectionSnapshot::new()
        };
        let class = ClassPaths::from_hosts(&[host_a]);
        assert!(class.contains("/etc/systemd/system/./app.service.d/key.conf"));
        let drop_in = SystemdDropIn {
            unit: "app.service".into(),
            path: PATH.into(),
            content: "[Service]\nEnvironment=ROLE=worker\n".into(),
            ..Default::default()
        };
        let merged = merge_items(
            vec![(1, drop_in)],
            2,
            &["host-a".into(), "host-b".into()],
            &class,
        );
        assert!(merged.is_empty());
    }
    use super::*;

    #[test]
    fn test_package_merge_tracks_repo_conflict() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        let host_a_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "epel".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "appstream".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_c_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "epel".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let hostnames = vec!["host-a".into(), "host-b".into(), "host-c".into()];

        let (merged, repo_conflicts) = merge_rpm_sections(
            vec![Some(host_a_rpm), Some(host_b_rpm), Some(host_c_rpm)],
            3,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        let nginx = merged
            .packages_added
            .iter()
            .find(|p| p.name == "nginx")
            .expect("nginx should be in merged output");
        assert_eq!(nginx.source_repo, "epel"); // majority wins

        assert!(repo_conflicts.contains_key("nginx.x86_64"));
        let conflict = &repo_conflicts["nginx.x86_64"];
        assert_eq!(conflict.len(), 2);
        assert_eq!(conflict[0].repo, "epel");
        assert_eq!(conflict[0].host_count, 2);
        assert_eq!(conflict[1].repo, "appstream");
        assert_eq!(conflict[1].host_count, 1);
    }

    /// Build a one-package section whose only variable is which repo
    /// serves `epel-release`. Every host agrees the package is
    /// repo-enabling and leaves the annotation empty, so
    /// `repo_enabling_from` is the *only* difference between payloads:
    /// a fleet behind different mirrors, which is the case this field
    /// newly splits.
    #[cfg(test)]
    fn repo_enabling_section(serving: &str) -> crate::types::rpm::RpmSection {
        use crate::types::repo::RepoId;
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        RpmSection {
            packages_added: vec![PackageEntry {
                name: "epel-release".into(),
                arch: "noarch".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "@commandline".into(),
                repo_enabling_from: vec![RepoId::new(serving)],
                repoless_annotation: String::new(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn test_merge_votes_on_repo_enabling_from_alone() {
        use crate::types::repo::RepoId;

        let hostnames: Vec<String> = vec!["host-a".into(), "host-b".into(), "host-c".into()];
        let merge_serving = |a: &str, b: &str, c: &str| {
            merge_rpm_sections(
                vec![
                    Some(repo_enabling_section(a)),
                    Some(repo_enabling_section(b)),
                    Some(repo_enabling_section(c)),
                ],
                3,
                &hostnames,
                None,
                &crate::aggregate::merge::ClassPaths::default(),
            )
            .expect("merge should succeed")
            .0
        };

        let merged = merge_serving("epel", "epel-mirror", "epel");
        assert_eq!(
            merged.packages_added[0].repo_enabling_from,
            vec![RepoId::new("epel")],
            "the majority's serving repo should land in the aggregate"
        );

        // Inverting the majority inverts the result: the vote really is
        // reading this field, not something that happens to vary with it.
        let merged_inverted = merge_serving("epel-mirror", "epel", "epel-mirror");
        assert_eq!(
            merged_inverted.packages_added[0].repo_enabling_from,
            vec![RepoId::new("epel-mirror")]
        );

        // Only *which value* lands changes. Prevalence is counted over
        // the whole identity group, not the winning payload, so the
        // split costs the package none of its host count.
        let prevalence = merged.packages_added[0]
            .aggregate
            .as_ref()
            .expect("aggregated package should carry prevalence");
        assert_eq!(prevalence.count, 3, "every host has the package");
        assert_eq!(prevalence.total, 3);
        assert_eq!(prevalence.hosts, hostnames);
    }

    /// A replaced owner's all-dots row and the replacing package's flagged
    /// row share one path. Both observations survive the merge whatever
    /// order the rows or the hosts come in, and identical rows collapse.
    #[test]
    fn rpm_va_keeps_every_distinct_observation_at_a_path() {
        use crate::types::rpm::RpmVaEntry;
        let row = |flags: &str| RpmVaEntry {
            path: "/etc/x".into(),
            flags: flags.into(),
            package: None,
        };
        let replaced = row(".........");
        let modified = row("S.5....T.");
        let section = |rows: &[&RpmVaEntry]| RpmSection {
            rpm_va: rows.iter().map(|r| (*r).clone()).collect(),
            ..Default::default()
        };
        let merged = |sections: Vec<RpmSection>| {
            let hostnames: Vec<String> = (0..sections.len()).map(|i| format!("h{i}")).collect();
            let total = sections.len();
            merge_rpm_sections(
                sections.into_iter().map(Some).collect(),
                total,
                &hostnames,
                None,
                &ClassPaths::default(),
            )
            .expect("merge should succeed")
            .0
            .rpm_va
        };
        let expected = vec![replaced.clone(), modified.clone()];
        let cases: Vec<(&str, Vec<RpmSection>)> = vec![
            (
                "one host, replaced first",
                vec![section(&[&replaced, &modified])],
            ),
            (
                "one host, modified first",
                vec![section(&[&modified, &replaced])],
            ),
            (
                "two hosts, each row once",
                vec![section(&[&replaced]), section(&[&modified])],
            ),
            (
                "two hosts, reversed",
                vec![section(&[&modified]), section(&[&replaced])],
            ),
            (
                "two hosts, both rows on each",
                vec![
                    section(&[&replaced, &modified]),
                    section(&[&modified, &replaced]),
                ],
            ),
        ];
        for (name, sections) in cases {
            assert_eq!(merged(sections), expected, "{name}");
        }
    }

    #[test]
    fn test_merge_drops_repo_providing_packages() {
        let hostnames: Vec<String> = vec!["host-a".into(), "host-b".into()];
        let (merged, _) = merge_rpm_sections(
            vec![
                Some(repo_enabling_section("epel")),
                Some(repo_enabling_section("epel")),
            ],
            2,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        // The aggregate no longer emits the dead key at all, rather than
        // emitting the union of empty lists every host reported.
        let json = serde_json::to_value(&merged).expect("aggregate should serialize");
        assert!(
            json.get("repo_providing_packages").is_none(),
            "repo_providing_packages must not appear in the aggregate"
        );
        // The new field does survive the merge into the aggregate JSON.
        assert_eq!(
            json["packages_added"][0]["repo_enabling_from"],
            serde_json::json!(["epel"])
        );
    }

    #[test]
    fn test_merge_no_conflict_single_repo() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        let sections = vec![
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    source_repo: "baseos".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    source_repo: "baseos".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        ];

        let hostnames = vec!["host-a".into(), "host-b".into()];
        let (merged, conflicts) = merge_rpm_sections(
            sections,
            2,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert_eq!(merged.packages_added[0].source_repo, "baseos");
        assert!(conflicts.is_empty());
    }

    #[test]
    fn test_merge_repo_conflict_tie() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        let sections = vec![
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                    source_repo: "epel".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                    source_repo: "appstream".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        ];

        let hostnames = vec!["host-a".into(), "host-b".into()];
        let (merged, conflicts) = merge_rpm_sections(
            sections,
            2,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        let nginx = merged
            .packages_added
            .iter()
            .find(|p| p.name == "nginx")
            .expect("nginx should be in merged output");
        // At equal host_count, alphabetical tie-break makes appstream the
        // winner — reconciliation overwrites source_repo accordingly.
        assert_eq!(nginx.source_repo, "appstream");

        let conflict = &conflicts["nginx.x86_64"];
        assert_eq!(conflict.len(), 2);
        assert_eq!(conflict[0].repo, "appstream"); // alpha first at equal count
        assert_eq!(conflict[0].host_count, 1);
        assert_eq!(conflict[1].repo, "epel");
        assert_eq!(conflict[1].host_count, 1);
    }

    #[test]
    fn test_same_tier_repos_not_counted_as_conflict() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        // anaconda and baseos are both Distro tier -- no real conflict.
        let sections = vec![
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    source_repo: "anaconda".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    source_repo: "baseos".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    source_repo: "baseos".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        ];

        let hostnames = vec!["host-a".into(), "host-b".into(), "host-c".into()];
        let (_, conflicts) = merge_rpm_sections(
            sections,
            3,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert!(
            !conflicts.contains_key("bash.x86_64"),
            "same-tier repos (anaconda vs baseos) should not be counted as conflict"
        );
    }

    #[test]
    fn test_cross_tier_repos_counted_as_conflict() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        // baseos (Distro) vs epel (ThirdParty) is a real conflict.
        let sections = vec![
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                    source_repo: "baseos".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "nginx".into(),
                    arch: "x86_64".into(),
                    source_repo: "epel".into(),
                    state: PackageState::Added,
                    disposition: FindingKind::included().into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        ];

        let hostnames = vec!["host-a".into(), "host-b".into()];
        let (_, conflicts) = merge_rpm_sections(
            sections,
            2,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert!(
            conflicts.contains_key("nginx.x86_64"),
            "cross-tier repos (baseos vs epel) should be counted as conflict"
        );
    }

    #[test]
    fn test_config_variant_aggregate_prevalence() {
        use crate::types::config::{ConfigFileEntry, ConfigSection};

        // 3 hosts: web-01 has no /etc/chrony.conf, web-02 has content A,
        // web-03 has content B. Per-variant prevalence is 1/3 each.
        // Aggregate prevalence should be 2/3.
        let host_a_cfg = ConfigSection {
            files: vec![], // web-01 has no chrony.conf
            withheld: Vec::new(),
        };
        let host_b_cfg = ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/chrony.conf".into(),
                content: "server ntp1.example.com".into(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            withheld: Vec::new(),
        };
        let host_c_cfg = ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/chrony.conf".into(),
                content: "server ntp2.example.com".into(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            withheld: Vec::new(),
        };

        let hostnames = vec!["web-01".into(), "web-02".into(), "web-03".into()];
        let merged = merge_config_sections(
            vec![Some(host_a_cfg), Some(host_b_cfg), Some(host_c_cfg)],
            3,
            &hostnames,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        let chrony_entries: Vec<_> = merged
            .files
            .iter()
            .filter(|f| f.path == "/etc/chrony.conf")
            .collect();
        assert_eq!(chrony_entries.len(), 2, "should have 2 content variants");

        for entry in &chrony_entries {
            let agg = entry
                .aggregate
                .as_ref()
                .expect("should have aggregate prevalence");
            // Per-variant: each has 1 host
            assert_eq!(agg.count, 1, "per-variant count should be 1");
            assert_eq!(agg.total, 3, "total should be 3");
            // Aggregate: union of both variants = 2 hosts
            assert_eq!(agg.aggregate_count, Some(2), "aggregate count should be 2");
            let agg_hosts = agg
                .aggregate_hosts
                .as_ref()
                .expect("should have aggregate hosts");
            assert_eq!(agg_hosts.len(), 2);
            assert!(agg_hosts.contains(&"web-02".to_string()));
            assert!(agg_hosts.contains(&"web-03".to_string()));
        }
    }

    /// One host's observation of a config path, for the uncaptured-content
    /// merge tests.
    #[derive(Clone, Copy)]
    enum Observed {
        /// Captured, with this content (empty included).
        Captured(&'static str),
        /// Found, but the content could not be read.
        NotCaptured,
    }

    const UNCAPTURED_PATH: &str = "/etc/example.conf";
    const UNCAPTURED_RATIONALE: &str = "Content not captured: permission denied reading the file.";

    fn observed_entry(observed: Observed) -> crate::types::config::ConfigFileEntry {
        use crate::types::AdvisoryType;
        use crate::types::config::ConfigFileEntry;

        match observed {
            Observed::Captured(content) => ConfigFileEntry {
                path: UNCAPTURED_PATH.into(),
                content: content.into(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            },
            Observed::NotCaptured => ConfigFileEntry {
                path: UNCAPTURED_PATH.into(),
                disposition: FindingKind::advisory(
                    AdvisoryType::ContentNotCaptured,
                    UNCAPTURED_RATIONALE,
                )
                .into(),
                ..Default::default()
            },
        }
    }

    fn merge_observed(observations: &[Observed]) -> Vec<crate::types::config::ConfigFileEntry> {
        use crate::types::config::ConfigSection;

        let hostnames: Vec<String> = (1..=observations.len())
            .map(|i| format!("web-{i:02}"))
            .collect();
        let sections = observations
            .iter()
            .map(|o| {
                Some(ConfigSection {
                    files: vec![observed_entry(*o)],
                    withheld: Vec::new(),
                })
            })
            .collect();
        merge_config_sections(
            sections,
            observations.len(),
            &hostnames,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed")
        .files
    }

    /// A host that could not read a file is no evidence of its content. It
    /// does not join the variant of a host whose copy is really empty, keeps
    /// its advisory and reason, and is never `Selected` over captured
    /// content. Each case is run with the hosts in both orders, since the
    /// first host of a variant is the one its merged entry is cloned from.
    #[test]
    fn an_uncaptured_config_is_no_vote_for_any_payload() {
        use Observed::{Captured, NotCaptured};

        // (observations by host, captured content expected Selected, its count)
        let cases: &[(&[Observed], &str, i32)] = &[
            (&[Captured(""), NotCaptured], "", 1),
            (
                &[Captured("a=1\n"), Captured("a=1\n"), NotCaptured],
                "a=1\n",
                2,
            ),
            (&[NotCaptured, NotCaptured, Captured("a=1\n")], "a=1\n", 1),
        ];
        for (observations, selected_content, selected_count) in cases {
            for order in [
                observations.to_vec(),
                observations.iter().rev().copied().collect(),
            ] {
                let total = order.len() as i32;
                let uncaptured_hosts: Vec<String> = order
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| matches!(o, NotCaptured))
                    .map(|(i, _)| format!("web-{:02}", i + 1))
                    .collect();
                let merged = merge_observed(&order);
                let label = format!("{} hosts, uncaptured on {uncaptured_hosts:?}", order.len());

                assert_eq!(merged.len(), 2, "{label}: {merged:?}");
                assert!(
                    merged.iter().all(|e| !e.disposition.is_included()),
                    "{label}: no host's copy reached every host, so nothing is included: {merged:?}"
                );

                let selected = merged
                    .iter()
                    .find(|e| e.content_captured())
                    .unwrap_or_else(|| panic!("{label}: a captured variant: {merged:?}"));
                assert_eq!(selected.content, *selected_content, "{label}");
                assert_eq!(
                    selected.variant_selection,
                    VariantSelection::Selected,
                    "{label}"
                );
                let prevalence = selected.aggregate.as_ref().expect("prevalence");
                assert_eq!(prevalence.count, *selected_count, "{label}: votes");
                assert_eq!(prevalence.aggregate_count, Some(total), "{label}");

                let uncaptured = merged
                    .iter()
                    .find(|e| !e.content_captured())
                    .unwrap_or_else(|| panic!("{label}: the uncaptured entry: {merged:?}"));
                assert_eq!(
                    uncaptured.disposition,
                    observed_entry(NotCaptured).disposition,
                    "{label}: the advisory and its reason survive"
                );
                assert_eq!(
                    uncaptured.variant_selection,
                    VariantSelection::Alternative,
                    "{label}"
                );
                let prevalence = uncaptured.aggregate.as_ref().expect("prevalence");
                assert_eq!(prevalence.hosts, uncaptured_hosts, "{label}");
            }
        }
    }

    /// When no host could read the file, the merge has one entry: the
    /// advisory, on every host, never included.
    #[test]
    fn a_config_no_host_could_read_merges_to_one_advisory() {
        let merged = merge_observed(&[Observed::NotCaptured, Observed::NotCaptured]);

        assert_eq!(merged.len(), 1, "{merged:?}");
        let entry = &merged[0];
        assert_eq!(
            entry.disposition,
            observed_entry(Observed::NotCaptured).disposition
        );
        assert!(!entry.disposition.is_included());
        assert_eq!(entry.variant_selection, VariantSelection::Only);
        let prevalence = entry.aggregate.as_ref().expect("prevalence");
        assert_eq!((prevalence.count, prevalence.total), (2, 2));
    }

    /// Regression: when the majority repo is split across multiple payload
    /// variants (different versions), merge_items picks the representative
    /// by full-payload prevalence which may disagree with repo majority.
    /// The reconciliation step must overwrite source_repo with the
    /// repo-majority winner.
    #[test]
    fn test_merge_source_repo_follows_majority_not_payload() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        // host-a: nginx from appstream, version 1.0
        let host_a_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "appstream".into(),
                version: "1.0".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        // host-b: nginx from epel, version 1.1
        let host_b_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "epel".into(),
                version: "1.1".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        // host-c: nginx from epel, version 1.2
        let host_c_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: FindingKind::included().into(),
                source_repo: "epel".into(),
                version: "1.2".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let hostnames = vec!["host-a".into(), "host-b".into(), "host-c".into()];

        let (merged, repo_conflicts) = merge_rpm_sections(
            vec![Some(host_a_rpm), Some(host_b_rpm), Some(host_c_rpm)],
            3,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        let nginx = merged
            .packages_added
            .iter()
            .find(|p| p.name == "nginx")
            .expect("nginx should be in merged output");

        // Repo majority is epel (2/3), but payload prevalence is 1/1/1
        // so merge_items could pick any payload. The reconciliation step
        // must overwrite source_repo with the repo-majority winner.
        assert_eq!(
            nginx.source_repo, "epel",
            "source_repo must follow repo majority (epel), not payload prevalence"
        );

        // Verify conflict map is correct
        assert!(repo_conflicts.contains_key("nginx.x86_64"));
        let conflict = &repo_conflicts["nginx.x86_64"];
        assert_eq!(conflict.len(), 2);
        assert_eq!(conflict[0].repo, "epel");
        assert_eq!(conflict[0].host_count, 2);
        assert_eq!(conflict[1].repo, "appstream");
        assert_eq!(conflict[1].host_count, 1);
    }

    #[test]
    fn flatpak_different_remotes_not_collapsed() {
        use crate::types::containers::{ContainerSection, FlatpakApp};

        // Same app_id but different remotes — must produce two distinct items.
        // Previously collapsed by app_id-only dedup.
        let host_a = ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b = ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                remote: "fedora".into(),
                branch: "stable".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let merged = merge_container_sections(
            vec![Some(host_a), Some(host_b)],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert_eq!(
            merged.flatpak_apps.len(),
            2,
            "same app_id with different remotes must not be collapsed"
        );
        let remotes: Vec<&str> = merged
            .flatpak_apps
            .iter()
            .map(|a| a.remote.as_str())
            .collect();
        assert!(remotes.contains(&"fedora"));
        assert!(remotes.contains(&"flathub"));

        // Each distinct identity appears on exactly 1 of 2 hosts
        for app in &merged.flatpak_apps {
            let agg = app
                .aggregate
                .as_ref()
                .expect("flatpak should have aggregate data");
            assert_eq!(agg.count, 1);
            assert_eq!(agg.total, 2);
        }
    }

    #[test]
    fn flatpak_same_identity_deduped() {
        use crate::types::containers::{ContainerSection, FlatpakApp};

        // Same (app_id, remote, branch) across hosts with different remote_url.
        // remote_url is render metadata — these should collapse to one entry.
        let host_a = ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                remote_url: "https://dl.flathub.org/repo/".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b = ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                remote_url: "https://mirror.example.com/flathub/".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let merged = merge_container_sections(
            vec![Some(host_a), Some(host_b)],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert_eq!(
            merged.flatpak_apps.len(),
            1,
            "same (app_id, remote, branch) must collapse despite different remote_url"
        );

        let agg = merged.flatpak_apps[0]
            .aggregate
            .as_ref()
            .expect("merged flatpak should have aggregate data");
        assert_eq!(agg.count, 2, "present on both hosts");
        assert_eq!(agg.total, 2);
        assert!(agg.hosts.contains(&"host-a".to_string()));
        assert!(agg.hosts.contains(&"host-b".to_string()));
    }

    #[test]
    fn flatpak_different_branches_not_collapsed() {
        use crate::types::containers::{ContainerSection, FlatpakApp};

        // Same app_id and remote but different branch — two distinct items.
        let host_a = ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b = ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.mozilla.Firefox".into(),
                remote: "flathub".into(),
                branch: "beta".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let merged = merge_container_sections(
            vec![Some(host_a), Some(host_b)],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert_eq!(
            merged.flatpak_apps.len(),
            2,
            "same app_id with different branches must not be collapsed"
        );

        // Each branch variant appears on exactly 1 of 2 hosts
        for app in &merged.flatpak_apps {
            let agg = app
                .aggregate
                .as_ref()
                .expect("flatpak should have aggregate data");
            assert_eq!(agg.count, 1);
            assert_eq!(agg.total, 2);
        }
    }

    // -----------------------------------------------------------------------
    // Aggregate narrowing tests (Task 11)
    // -----------------------------------------------------------------------

    #[test]
    fn aggregate_merge_non_universal_quadlet_excluded() {
        use crate::types::containers::{ContainerSection, QuadletUnit};

        // Quadlet appears on 2 of 3 hosts
        let host_a = ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "myapp.container".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b = ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "myapp.container".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_c = ContainerSection {
            ..Default::default()
        };

        let merged = merge_container_sections(
            vec![Some(host_a), Some(host_b), Some(host_c)],
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert_eq!(merged.quadlet_units.len(), 1);
        let q = &merged.quadlet_units[0];
        let agg = q.aggregate.as_ref().expect("should have aggregate data");
        assert_eq!(agg.count, 2);
        assert_eq!(agg.total, 3);
        assert!(
            !q.disposition.is_included(),
            "non-universal quadlet must have include=false"
        );
    }

    #[test]
    fn aggregate_merge_universal_quadlet_included() {
        use crate::types::containers::{ContainerSection, QuadletUnit};

        // Quadlet appears on all 3 hosts
        let make_host = || ContainerSection {
            quadlet_units: vec![QuadletUnit {
                name: "myapp.container".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let merged = merge_container_sections(
            vec![Some(make_host()), Some(make_host()), Some(make_host())],
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert_eq!(merged.quadlet_units.len(), 1);
        let q = &merged.quadlet_units[0];
        let agg = q.aggregate.as_ref().expect("should have aggregate data");
        assert_eq!(agg.count, 3);
        assert_eq!(agg.total, 3);
        assert!(
            q.disposition.is_included(),
            "universal quadlet must have include=true"
        );
    }

    #[test]
    fn aggregate_merge_tuned_universal_stock_excluded() {
        use crate::types::kernelboot::KernelBootSection;

        // All 3 hosts have virtual-guest (stock profile)
        let make_host = || KernelBootSection {
            tuned_active: "virtual-guest".into(),
            ..Default::default()
        };

        let merged = merge_kernelboot_sections(
            vec![Some(make_host()), Some(make_host()), Some(make_host())],
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert!(
            !merged.tuned_disposition.is_included(),
            "stock tuned profile must be excluded even when universal"
        );
    }

    #[test]
    fn aggregate_merge_tuned_universal_custom_included() {
        use crate::types::kernelboot::KernelBootSection;

        // All 3 hosts have my-custom-profile
        let make_host = || KernelBootSection {
            tuned_active: "my-custom-profile".into(),
            ..Default::default()
        };

        let merged = merge_kernelboot_sections(
            vec![Some(make_host()), Some(make_host()), Some(make_host())],
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert!(
            merged.tuned_disposition.is_included(),
            "custom tuned profile universal across all hosts must be included"
        );
    }

    #[test]
    fn aggregate_merge_tuned_non_universal_custom_excluded() {
        use crate::types::kernelboot::KernelBootSection;

        // 2 of 3 hosts have my-custom-profile, 1 has something else
        let host_a = KernelBootSection {
            tuned_active: "my-custom-profile".into(),
            ..Default::default()
        };
        let host_b = KernelBootSection {
            tuned_active: "my-custom-profile".into(),
            ..Default::default()
        };
        let host_c = KernelBootSection {
            tuned_active: "throughput-performance".into(),
            ..Default::default()
        };

        let merged = merge_kernelboot_sections(
            vec![Some(host_a), Some(host_b), Some(host_c)],
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        assert!(
            !merged.tuned_disposition.is_included(),
            "non-universal custom tuned profile must be excluded"
        );
    }

    #[test]
    fn aggregate_merge_narrowing_applies_to_all_item_types() {
        // Verify narrowing works generically through merge_items
        // by testing with PackageEntry (non-variant type)
        let items: Vec<(usize, PackageEntry)> = vec![
            (
                0,
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    ..Default::default()
                },
            ),
            (
                1,
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    ..Default::default()
                },
            ),
            // host 2 does NOT have httpd
        ];

        let result = merge_items(
            items,
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &ClassPaths::default(),
        );
        assert_eq!(result.len(), 1);
        let pkg = &result[0];
        assert!(
            !pkg.disposition.is_included(),
            "non-universal package must have include=false after narrowing"
        );
        assert_eq!(pkg.aggregate.as_ref().unwrap().count, 2);
    }

    #[test]
    fn aggregate_merge_narrowing_universal_item_stays_included() {
        // All 3 hosts have the same package
        let items: Vec<(usize, PackageEntry)> = vec![
            (
                0,
                PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    ..Default::default()
                },
            ),
            (
                1,
                PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    ..Default::default()
                },
            ),
            (
                2,
                PackageEntry {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    ..Default::default()
                },
            ),
        ];

        let result = merge_items(
            items,
            3,
            &["host-a".into(), "host-b".into(), "host-c".into()],
            &ClassPaths::default(),
        );
        assert_eq!(result.len(), 1);
        let pkg = &result[0];
        assert!(
            pkg.disposition.is_included(),
            "universal package must remain include=true"
        );
        assert_eq!(pkg.aggregate.as_ref().unwrap().count, 3);
    }

    #[test]
    fn leaf_filter_preserves_partial_packages_with_include_false() {
        // Scenario: 3 hosts, all authoritative for leaf classification.
        //   - "vim" is a leaf on all 3 hosts (universal leaf) → kept, include=true
        //   - "htop" is a leaf on hosts A and B only (partial leaf) → kept, include=false
        //   - "glibc" is on all 3 hosts but NOT a leaf (transitive) → filtered out
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        let make_section = |pkgs: Vec<(&str, &str)>, leaves: Vec<&str>| -> RpmSection {
            RpmSection {
                packages_added: pkgs
                    .into_iter()
                    .map(|(name, arch)| PackageEntry {
                        name: name.into(),
                        arch: arch.into(),
                        state: PackageState::Added,
                        disposition: FindingKind::included().into(),
                        ..Default::default()
                    })
                    .collect(),
                leaf_packages: Some(leaves.into_iter().map(String::from).collect()),
                leaf_dep_tree: serde_json::json!({}),
                ..Default::default()
            }
        };

        // Host A: has vim, htop, glibc; leaves are vim and htop
        let host_a = make_section(
            vec![("vim", "x86_64"), ("htop", "x86_64"), ("glibc", "x86_64")],
            vec!["vim.x86_64", "htop.x86_64"],
        );
        // Host B: has vim, htop, glibc; leaves are vim and htop
        let host_b = make_section(
            vec![("vim", "x86_64"), ("htop", "x86_64"), ("glibc", "x86_64")],
            vec!["vim.x86_64", "htop.x86_64"],
        );
        // Host C: has vim, glibc (NO htop); leaves are vim only
        let host_c = make_section(
            vec![("vim", "x86_64"), ("glibc", "x86_64")],
            vec!["vim.x86_64"],
        );

        let hostnames = vec!["host-a".into(), "host-b".into(), "host-c".into()];
        let (merged, _conflicts) = merge_rpm_sections(
            vec![Some(host_a), Some(host_b), Some(host_c)],
            3,
            &hostnames,
            None,
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .expect("merge should succeed");

        // vim: universal leaf → present with include=true
        let vim = merged
            .packages_added
            .iter()
            .find(|p| p.name == "vim")
            .expect("vim should survive leaf filter");
        assert!(
            vim.disposition.is_included(),
            "universal leaf vim must have include=true"
        );
        assert_eq!(vim.aggregate.as_ref().unwrap().count, 3);

        // htop: partial leaf (2/3 hosts) → present with include=false
        let htop = merged
            .packages_added
            .iter()
            .find(|p| p.name == "htop")
            .expect("partial leaf htop must survive leaf filter, not be deleted");
        assert!(
            !htop.disposition.is_included(),
            "partial leaf htop must have include=false (narrow_non_universal)"
        );
        assert_eq!(htop.aggregate.as_ref().unwrap().count, 2);

        // glibc: transitive on all hosts (not a leaf anywhere) → filtered out
        let glibc = merged.packages_added.iter().find(|p| p.name == "glibc");
        assert!(
            glibc.is_none(),
            "transitive package glibc must be filtered out by leaf filter"
        );
    }

    #[test]
    fn nonrpm_aggregate_identity_key_composite() {
        use crate::types::nonrpm::NonRpmItem;

        let item = NonRpmItem {
            name: "requests".to_string(),
            path: "/opt/myapp/venv".to_string(),
            method: "venv".to_string(),
            ..Default::default()
        };
        assert_eq!(item.identity_key().as_ref(), "pip:/opt/myapp/venv");
    }

    #[test]
    fn nonrpm_aggregate_identity_key_npm() {
        use crate::types::nonrpm::NonRpmItem;

        let item = NonRpmItem {
            name: "express".to_string(),
            path: "/srv/webapp".to_string(),
            method: "npm lockfile".to_string(),
            ..Default::default()
        };
        assert_eq!(item.identity_key().as_ref(), "npm:/srv/webapp");
    }

    #[test]
    fn nonrpm_aggregate_identity_key_fallback() {
        use crate::types::nonrpm::NonRpmItem;

        let item = NonRpmItem {
            name: "custom-binary".to_string(),
            path: String::new(),
            method: "binary".to_string(),
            ..Default::default()
        };
        assert_eq!(item.identity_key().as_ref(), "custom-binary");
    }

    #[test]
    fn nonrpm_merge_100_pct_prevalence_includes() {
        use crate::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};

        // Two hosts, same environment on both → 100% prevalence → include: true
        let section_a = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                name: "myapp-venv".to_string(),
                path: "/opt/myapp/venv".to_string(),
                method: "venv".to_string(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            env_files: vec![],
        });
        let section_b = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                name: "myapp-venv".to_string(),
                path: "/opt/myapp/venv".to_string(),
                method: "venv".to_string(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            env_files: vec![],
        });

        let merged = merge_nonrpm_sections(
            vec![section_a, section_b],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        let item = &merged.items[0];
        let agg = item.aggregate.as_ref().unwrap();
        assert_eq!(agg.count, 2);
        assert_eq!(agg.total, 2);
        assert!(
            item.disposition.is_included(),
            "100% prevalence should default to include: true"
        );
    }

    #[test]
    fn nonrpm_merge_partial_prevalence_excludes() {
        use crate::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};

        // Two hosts, environment on only one → 50% prevalence → include: false
        let section_a = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                name: "myapp-venv".to_string(),
                path: "/opt/myapp/venv".to_string(),
                method: "venv".to_string(),
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            env_files: vec![],
        });
        let section_b = Some(NonRpmSoftwareSection {
            items: vec![],
            env_files: vec![],
        });

        let merged = merge_nonrpm_sections(
            vec![section_a, section_b],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        let item = &merged.items[0];
        let agg = item.aggregate.as_ref().unwrap();
        assert_eq!(agg.count, 1);
        assert_eq!(agg.total, 2);
        assert!(
            !item.disposition.is_included(),
            "partial prevalence should default to include: false"
        );
    }

    // -----------------------------------------------------------------------
    // UnmanagedFile merge tests
    // -----------------------------------------------------------------------

    #[test]
    fn unmanaged_file_merge_by_path_same_content() {
        use crate::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        // Same path + same content hash -> single merged item
        let section_a = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".to_string(),
                size: 52_000_000,
                disposition: FindingKind::included().into(),
                content_hash: "aaa111".to_string(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 52_000_000,
            total_count: 1,
            withheld: Vec::new(),
        });
        let section_b = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".to_string(),
                size: 52_000_000,
                disposition: FindingKind::included().into(),
                content_hash: "aaa111".to_string(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 52_000_000,
            total_count: 1,
            withheld: Vec::new(),
        });

        let merged = merge_unmanaged_file_sections(
            vec![section_a, section_b],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        // Same path + same content hash -> merged into one item.
        assert_eq!(merged.items.len(), 1);
        let file = &merged.items[0];
        assert_eq!(file.path, "/opt/splunk/bin/splunkd");
        let agg = file.aggregate.as_ref().unwrap();
        assert_eq!(agg.count, 2);
        assert_eq!(agg.total, 2);
        // Totals recomputed
        assert_eq!(merged.total_count, 1);
        assert_eq!(merged.total_size, 52_000_000);
    }

    #[test]
    fn unmanaged_file_merge_by_path_different_content_creates_variants() {
        use crate::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        // Same path but different content hashes -> two variant entries
        let section_a = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".to_string(),
                size: 52_000_000,
                disposition: FindingKind::included().into(),
                content_hash: "aaa111".to_string(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 52_000_000,
            total_count: 1,
            withheld: Vec::new(),
        });
        let section_b = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/splunk/bin/splunkd".to_string(),
                size: 52_000_000,
                disposition: FindingKind::included().into(),
                content_hash: "bbb222".to_string(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 52_000_000,
            total_count: 1,
            withheld: Vec::new(),
        });

        let merged = merge_unmanaged_file_sections(
            vec![section_a, section_b],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        // Different content hashes -> two variant entries, each on one host.
        assert_eq!(merged.items.len(), 2);
        for file in &merged.items {
            assert_eq!(file.path, "/opt/splunk/bin/splunkd");
            let agg = file.aggregate.as_ref().unwrap();
            assert_eq!(agg.count, 1);
            assert_eq!(agg.total, 2);
        }
        // Totals recomputed from the two variant items
        assert_eq!(merged.total_count, 2);
        assert_eq!(merged.total_size, 104_000_000);
    }

    /// A host whose row ships no bytes (withheld, or a snapshot written
    /// without bundling) has no digest. Beside a host that has one, it
    /// joins no variant's vote, ranks after it, and keeps that variant
    /// from reading as universal; it never panics the merge, in either
    /// host order.
    #[test]
    fn unmanaged_file_without_a_digest_joins_no_variant() {
        use crate::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
        let section = |hash: &str| {
            Some(UnmanagedFileSection {
                items: vec![UnmanagedFile {
                    path: "/opt/app/service.conf".to_string(),
                    disposition: FindingKind::included().into(),
                    content_hash: hash.to_string(),
                    ..Default::default()
                }],
                total_count: 1,
                ..Default::default()
            })
        };
        for sections in [
            vec![section("aaa111"), section("")],
            vec![section(""), section("aaa111")],
        ] {
            let merged = merge_unmanaged_file_sections(
                sections,
                2,
                &["host-a".into(), "host-b".into()],
                &crate::aggregate::merge::ClassPaths::default(),
            )
            .unwrap();
            assert_eq!(merged.items.len(), 2, "{:#?}", merged.items);
            let hashed = merged
                .items
                .iter()
                .find(|f| f.content_hash == "aaa111")
                .expect("the digested row");
            assert_eq!(hashed.variant_selection, VariantSelection::Selected);
            assert_eq!(hashed.aggregate.as_ref().unwrap().count, 1);
            assert!(!hashed.disposition.is_included(), "not universal");
        }
    }

    /// Rows with no digest beside one that has a digest each keep their
    /// own row: host A ships a regular file, and B and C either link to
    /// different targets or one links and the other is withheld. Each
    /// observation is an entry naming only its own host, ranked after the
    /// shipped file, with the same result in either host order, so no
    /// host's link target or classification is reported as another's.
    #[test]
    fn unmanaged_rows_without_a_digest_keep_their_own_metadata() {
        use crate::types::nonrpm::{
            FileType, PayloadRedaction, UncheckedPayload, UnmanagedFile, UnmanagedFileSection,
        };
        const PATH: &str = "/opt/app/current";
        let section = |item: UnmanagedFile| {
            Some(UnmanagedFileSection {
                items: vec![UnmanagedFile {
                    path: PATH.to_string(),
                    disposition: FindingKind::included().into(),
                    ..item
                }],
                total_count: 1,
                ..Default::default()
            })
        };
        let file = || UnmanagedFile {
            file_type: FileType::Config,
            content_hash: "aaa111".to_string(),
            ..Default::default()
        };
        let link = |target: &str| UnmanagedFile {
            file_type: FileType::Symlink,
            link_target: target.to_string(),
            ..Default::default()
        };
        let withheld = || UnmanagedFile {
            file_type: FileType::Config,
            payload_redaction: PayloadRedaction::Withheld(UncheckedPayload::NotUtf8),
            ..Default::default()
        };

        /// Host C's row, and what C's merged entry must hold.
        type Case = (UnmanagedFile, fn(&UnmanagedFile) -> bool);
        let cases: [Case; 2] = [
            (link("release-c"), |f| f.link_target == "release-c"),
            (withheld(), |f| f.payload_redaction.withheld().is_some()),
        ];
        for (host_c, is_host_c) in cases {
            let forward = (
                vec![
                    section(file()),
                    section(link("release-b")),
                    section(host_c.clone()),
                ],
                vec!["host-a".to_string(), "host-b".into(), "host-c".into()],
            );
            let reverse = (
                vec![
                    section(host_c.clone()),
                    section(link("release-b")),
                    section(file()),
                ],
                vec!["host-c".to_string(), "host-b".into(), "host-a".into()],
            );
            let mut results = Vec::new();
            for (sections, hostnames) in [forward, reverse] {
                let merged = merge_unmanaged_file_sections(
                    sections,
                    3,
                    &hostnames,
                    &crate::aggregate::merge::ClassPaths::default(),
                )
                .unwrap();
                assert_eq!(merged.items.len(), 3, "{:#?}", merged.items);
                let hosts = |f: &UnmanagedFile| f.aggregate.as_ref().unwrap().hosts.clone();
                let shipped = merged.items.iter().find(|f| f.content_hash == "aaa111");
                let shipped = shipped.expect("the shipped file's entry");
                assert_eq!(shipped.variant_selection, VariantSelection::Selected);
                assert_eq!(hosts(shipped), ["host-a"]);
                let b = merged.items.iter().find(|f| f.link_target == "release-b");
                let b = b.expect("host B's link keeps its target");
                assert_eq!(hosts(b), ["host-b"], "{b:#?}");
                assert_eq!(b.variant_selection, VariantSelection::Alternative);
                let c = merged.items.iter().find(|f| is_host_c(f));
                let c = c.expect("host C's row keeps its own metadata");
                assert_eq!(hosts(c), ["host-c"], "{c:#?}");
                assert_eq!(c.variant_selection, VariantSelection::Alternative);
                for f in &merged.items {
                    let agg = f.aggregate.as_ref().unwrap();
                    assert_eq!(agg.aggregate_count, Some(3), "{f:#?}");
                    assert_eq!(agg.payload_hosts, None, "{f:#?}");
                    assert!(!f.disposition.is_included(), "not universal: {f:#?}");
                }
                results.push(merged.items);
            }
            assert_eq!(results[0], results[1], "host order changes nothing");
        }
    }

    #[test]
    fn unmanaged_file_merge_100_pct_prevalence_includes() {
        use crate::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        // File present on all hosts -> 100% -> include: true
        let section_a = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/app/server".to_string(),
                size: 10_000,
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 10_000,
            total_count: 1,
            withheld: Vec::new(),
        });
        let section_b = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/app/server".to_string(),
                size: 10_000,
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 10_000,
            total_count: 1,
            withheld: Vec::new(),
        });

        let merged = merge_unmanaged_file_sections(
            vec![section_a, section_b],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        let file = &merged.items[0];
        let agg = file.aggregate.as_ref().unwrap();
        assert_eq!(agg.count, 2);
        assert_eq!(agg.total, 2);
        assert!(
            file.disposition.is_included(),
            "100% prevalence should default to include: true"
        );
    }

    #[test]
    fn unmanaged_file_merge_partial_prevalence_excludes() {
        use crate::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        // File on 1 of 2 hosts -> 50% -> include: false
        let section_a = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: "/opt/app/server".to_string(),
                size: 10_000,
                disposition: FindingKind::included().into(),
                ..Default::default()
            }],
            usr_entries: Vec::new(),
            total_size: 10_000,
            total_count: 1,
            withheld: Vec::new(),
        });
        let section_b = Some(UnmanagedFileSection {
            items: vec![],
            usr_entries: Vec::new(),
            total_size: 0,
            total_count: 0,
            withheld: Vec::new(),
        });

        let merged = merge_unmanaged_file_sections(
            vec![section_a, section_b],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        let file = &merged.items[0];
        let agg = file.aggregate.as_ref().unwrap();
        assert_eq!(agg.count, 1);
        assert_eq!(agg.total, 2);
        assert!(
            !file.disposition.is_included(),
            "partial prevalence should default to include: false"
        );
    }

    #[test]
    fn nonrpm_non_language_items_different_metadata_produce_different_variants() {
        use crate::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};

        // Two hosts have the same binary at the same path but different versions.
        // With the old variant key (method+packages only), both would hash identically
        // because packages is empty. The fix includes name+version+content.
        let host_a = NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/bin/server".into(),
                name: "server".into(),
                method: "binary".into(),
                version: "1.0.0".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b = NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/bin/server".into(),
                name: "server".into(),
                method: "binary".into(),
                version: "2.0.0".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let merged = merge_nonrpm_sections(
            vec![Some(host_a), Some(host_b)],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();

        // Items at the same identity key with different variant keys should
        // produce 2 entries (one per version), not silently collapse to 1.
        let server_items: Vec<_> = merged
            .items
            .iter()
            .filter(|i| i.path == "/opt/app/bin/server")
            .collect();
        assert_eq!(
            server_items.len(),
            2,
            "non-language items with different metadata must not collapse"
        );
    }
}
