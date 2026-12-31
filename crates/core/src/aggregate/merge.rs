use crate::types::Disposition;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::types::aggregate::{AggregatePrevalence, RepoSourceEntry, ValueEntry, VariantSelection};
use crate::types::hash::{ContentHash, value_hash};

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

    /// The row's disposition, or `None` for a type that has none (a
    /// finding or a description that is reported, never carried). The
    /// merge reads each host's to record what the host decided; it writes
    /// none.
    fn disposition(&self) -> Option<&Disposition>;

    /// The row's disposition, for the fleet pass that decides it.
    fn disposition_mut(&mut self) -> Option<&mut Disposition>;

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

    /// Whether this host's row is missing the fact its decision rests on,
    /// so it carries no information beside a host that has it: a package
    /// whose source-repo lookup failed. Such a host's untouched decision
    /// neither includes nor vetoes while another host knows the fact
    /// (`facts::record_contributions`), and its payload loses to the
    /// known one ([`Self::usable_payload`]).
    fn fact_unknown(&self) -> bool {
        false
    }

    /// The row's acknowledgement flag, for a type that has one. Like the
    /// disposition, it is a decision, not part of the payload, so
    /// [`payload_of`] clears it.
    fn acknowledged_mut(&mut self) -> Option<&mut bool> {
        None
    }

    /// For a row with no [`Self::content_variant_key`], the value spec
    /// § 6.2's "What is compared" reads, serialized: rows with the same one
    /// are one entry. `None` compares the whole payload ([`payload_of`]).
    fn observation_key(&self) -> Option<String> {
        None
    }

    /// Whether an entry with no content key can be the winner of a path
    /// where no entry has content (an unmanaged link, which ships when it
    /// wins). A row with no payload at all (a placeholder, an unread copy)
    /// cannot: it is never `Selected`.
    fn observation_can_win(&self) -> bool {
        false
    }

    /// Whether another section owns this row's carriage (a config row
    /// whose path a drop-in or a repo file carries, `ConfigShadow`). Such
    /// a row is inventory: the ownership pass reads the carrying row's
    /// hosts, not this one's.
    fn carriage_shadowed(&self) -> bool {
        false
    }
}

/// Normalized paths that are a machine-state class row on at least one
/// host: a `config.withheld` or `unmanaged_files.withheld` row, or a
/// machine-state entry. Built from rows, not from the rule table, so a
/// path withheld on one host by alias or inode is in it.
///
/// One kind of class path is carved out (spec § 6.9): a carriable rule's
/// own path whose every observation, on every host, is that member's own
/// entry or that member's withheld row after a failed read, with at least
/// one entry. It is merged by the generic merge with its content, its
/// variants and their hosts, and is not [`Self::contains`]ed. Every other
/// class path (an alias, an inode twin, a path withheld under another
/// member on any host, a path some host holds in another section, or one
/// where every read failed) stays one withheld row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassPaths {
    /// The class paths that stay one withheld row.
    withheld: BTreeSet<String>,
    /// The carriable paths § 6.9's carve-out merges.
    carried: BTreeSet<String>,
}

/// How one host holds a class path, for the carve-out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassObservationKind {
    /// The carriable member's own entry, at the member's rule path.
    OwnEntry,
    /// The member's withheld row at its rule path: a failed read.
    FailedRead,
    /// Anything else at the path.
    Other,
}

/// The destination of every row outside `config.files`, by normalized
/// path: what the carve-out counts as another observation.
struct OtherRows<'a>(&'a mut BTreeMap<String, Vec<ClassObservationKind>>);

impl super::facts::RowVisitor for OtherRows<'_> {
    fn rows<T: AggregateMergeable>(&mut self, kind: super::facts::RowKind, rows: &[T]) {
        if kind == super::facts::RowKind::ConfigFile {
            return;
        }
        for dest in rows.iter().filter_map(|r| r.destination()) {
            self.0
                .entry(class_key(dest))
                .or_default()
                .push(ClassObservationKind::Other);
        }
    }
}

impl ClassPaths {
    /// The class paths of every host, and the carriable paths among them
    /// that § 6.9's carve-out merges.
    pub fn from_hosts(hosts: &[crate::snapshot::InspectionSnapshot]) -> Self {
        use crate::machine_state::{RuleTarget, classify_path};
        let own_member = |path: &str| match classify_path(path) {
            Some(RuleTarget::Carriable(m)) => Some(m),
            _ => None,
        };
        let mut class = BTreeSet::new();
        let mut seen: BTreeMap<String, Vec<ClassObservationKind>> = BTreeMap::new();
        for host in hosts {
            if let Some(config) = &host.config {
                for w in &config.withheld {
                    let key = class_key(&w.path);
                    let failed_read = own_member(&key)
                        .is_some_and(|m| w.member == MachineStateMember::Carriable(m));
                    seen.entry(key.clone()).or_default().push(if failed_read {
                        ClassObservationKind::FailedRead
                    } else {
                        ClassObservationKind::Other
                    });
                    class.insert(key);
                }
                for f in &config.files {
                    let key = class_key(&f.path);
                    let member = f.disposition.machine_state_member();
                    let own = member.is_some() && member == own_member(&key);
                    seen.entry(key.clone()).or_default().push(if own {
                        ClassObservationKind::OwnEntry
                    } else {
                        ClassObservationKind::Other
                    });
                    if member.is_some() {
                        class.insert(key);
                    }
                }
            }
            if let Some(unmanaged) = &host.unmanaged_files {
                for w in &unmanaged.withheld {
                    let key = class_key(&w.path);
                    seen.entry(key.clone())
                        .or_default()
                        .push(ClassObservationKind::Other);
                    class.insert(key);
                }
            }
            super::facts::visit_rows(host, &mut OtherRows(&mut seen));
        }
        let carried: BTreeSet<String> = class
            .iter()
            .filter(|key| {
                let observed = seen.get(*key).map_or(&[][..], Vec::as_slice);
                own_member(key).is_some()
                    && observed.contains(&ClassObservationKind::OwnEntry)
                    && !observed.contains(&ClassObservationKind::Other)
            })
            .cloned()
            .collect();
        let withheld = class.difference(&carried).cloned().collect();
        Self { withheld, carried }
    }

    /// Whether `path`, normalized, is a class path that stays one withheld
    /// row. A carriable path the carve-out merges is not.
    pub fn contains(&self, path: &str) -> bool {
        self.withheld.contains(&class_key(path))
    }

    /// Whether `path`, normalized, is a carriable path § 6.9's carve-out
    /// merges with its content.
    pub fn carried(&self, path: &str) -> bool {
        self.carried.contains(&class_key(path))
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
    fn acknowledged_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.acknowledged)
    }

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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }

    /// A failed source-repo lookup carries no information, so a record
    /// whose source is known wins over it whatever the prevalence or hash
    /// order; only when every host's lookup failed is it kept.
    fn usable_payload(&self) -> bool {
        !self.fact_unknown()
    }

    fn fact_unknown(&self) -> bool {
        self.repo_attribution.lookup_failed()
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }

    fn usable_payload(&self) -> bool {
        self.rejected.is_none()
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    /// SHA-256 of the stored content: repo files are a variant kind (spec
    /// § 6.8). GPG keys share the type but not the picker: their merge
    /// wraps each in [`GpgKeyRow`], which has no key.
    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Owned(
            ContentHash::from_content(self.content.as_bytes())
                .as_str()
                .to_owned(),
        ))
    }
}

/// A GPG key as the merge groups it: one row per path, the most prevalent
/// payload kept, as before repo files became a variant kind. Only the
/// merge sees the wrapper.
#[derive(Clone, serde::Serialize)]
#[serde(transparent)]
struct GpgKeyRow(RepoFile);

impl AggregateMergeable for GpgKeyRow {
    fn destination(&self) -> Option<&str> {
        self.0.destination()
    }

    fn identity_key(&self) -> Cow<'_, str> {
        self.0.identity_key()
    }

    fn aggregate_mut(&mut self) -> &mut Option<AggregatePrevalence> {
        self.0.aggregate_mut()
    }

    fn disposition(&self) -> Option<&Disposition> {
        self.0.disposition()
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        self.0.disposition_mut()
    }

    fn usable_payload(&self) -> bool {
        self.0.usable_payload()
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    /// `None` for a link placeholder (a cross-tree symlink or a user unit
    /// enablement link): it has no payload to key, so [`merge_with_variants`] groups it by its whole row, apart
    /// from every content variant and from the hosts whose read failed
    /// (spec § 6.1: present, no variant). Its empty content would
    /// otherwise hash like a genuinely empty file.
    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        use sha2::{Digest, Sha256};
        if self.is_link_placeholder() {
            return None;
        }
        Some(Cow::Owned(format!(
            "{:x}",
            Sha256::digest(self.content.as_bytes())
        )))
    }

    fn content_captured(&self) -> bool {
        ConfigFileEntry::content_captured(self)
    }

    fn carriage_shadowed(&self) -> bool {
        self.shadowed_by.is_some()
    }
}

// ---------------------------------------------------------------------------
// Service types
// ---------------------------------------------------------------------------

use crate::types::units::{MountUnitFinding, SystemdDropIn, UnitStateChange};

/// Identity on the unit name, as for a state change (§ 12). Hosts that
/// disagree about a field collapse to one finding: [`merge_items`] keeps
/// the whole finding the most hosts recorded, a tie broken by the
/// finding's hash (spec § 6.8, which a mount finding follows as a payload
/// with no rule of its own).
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

    /// A finding is reported, never carried, and has no include flag
    /// (§ 12).
    fn disposition(&self) -> Option<&Disposition> {
        None
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        None
    }
}

/// A unit's state rows are merged by [`merge_unit_states`], not by
/// [`merge_items`]: a unit's state is a payload whose votes include the
/// hosts at their preset (spec § 6.4). The trait gives the fleet pass the
/// row's identity and disposition.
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Owned(self.version_key().as_str().to_owned()))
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }
}

// ---------------------------------------------------------------------------
// Network types
// ---------------------------------------------------------------------------

use crate::types::network::{FirewallZone, NMConnection};

impl AggregateMergeable for NMConnection {
    fn acknowledged_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.acknowledged)
    }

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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }
}

// ---------------------------------------------------------------------------
// Non-RPM types
// ---------------------------------------------------------------------------

use crate::types::nonrpm::{
    FileType, NonRpmItem, PayloadRedaction, UnmanagedFile, UnmanagedFileSection,
};

impl AggregateMergeable for NonRpmItem {
    fn acknowledged_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.acknowledged)
    }

    /// Stages no file.
    fn destination(&self) -> Option<&str> {
        None
    }

    /// The text of [`NonRpmItem::identity`]: ecosystem and path, or the
    /// name of an item with no path. Refine's `ItemId::NonRpm` holds the
    /// same identity, so a row and an op name the item the merge built.
    fn identity_key(&self) -> Cow<'_, str> {
        Cow::Owned(self.identity().to_string())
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
            // Non-language items: include name and content
            // to differentiate items at the same path with different metadata.
            hasher.update(self.name.as_bytes());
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }

    /// The digest of the bytes the export ships, so hosts whose files
    /// differ only in a secret redaction replaced are one variant. `None`
    /// when the row is not offered (nothing ships, or no input held the
    /// bytes its key names): such a row joins no variant's vote.
    fn content_variant_key(&self) -> Option<Cow<'_, str>> {
        self.is_offered()
            .then_some(Cow::Borrowed(self.content_hash.as_str()))
    }

    fn variant_selection_mut(&mut self) -> Option<&mut VariantSelection> {
        Some(&mut self.variant_selection)
    }

    fn acknowledged_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.acknowledged)
    }

    /// Spec § 6.2, "What is compared", for an entry that is not offered:
    /// a key no input held its bytes for compares that key, a link shipped
    /// as read its target, anything else (a withheld payload, a link
    /// withheld for its target, a row the bundler did not write) its
    /// `payload_redaction` with its cause. Never its size, timestamps,
    /// provenance or decision fields.
    fn observation_key(&self) -> Option<String> {
        if self.is_offered() {
            return None;
        }
        let compared = if self.payload_not_in_inputs() {
            UnmanagedObservation::NotInInputs {
                content_hash: &self.content_hash,
            }
        } else if self.file_type == FileType::Symlink && self.payload_redaction.is_unchanged() {
            UnmanagedObservation::Link {
                link_target: &self.link_target,
            }
        } else {
            UnmanagedObservation::NotShipped {
                payload_redaction: self.payload_redaction,
            }
        };
        Some(serde_json::to_string(&compared).unwrap_or_default())
    }

    /// A link ships when it wins a path where no entry is offered.
    fn observation_can_win(&self) -> bool {
        true
    }
}

/// The one field spec § 6.2 compares for an unmanaged entry not offered,
/// tagged so a link target never equals a withheld payload's cause.
#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum UnmanagedObservation<'a> {
    NotInInputs { content_hash: &'a str },
    Link { link_target: &'a str },
    NotShipped { payload_redaction: PayloadRedaction },
}

// ---------------------------------------------------------------------------
// Scheduled task types
// ---------------------------------------------------------------------------

use crate::types::scheduled::{AtJob, CronJob, Crontab, CrontabProblem, SystemdTimer};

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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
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
    fn disposition(&self) -> Option<&Disposition> {
        None
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        None
    }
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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }
}

// ---------------------------------------------------------------------------
// Storage types
// ---------------------------------------------------------------------------

use crate::types::storage::FstabEntry;

impl AggregateMergeable for FstabEntry {
    fn acknowledged_mut(&mut self) -> Option<&mut bool> {
        Some(&mut self.acknowledged)
    }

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

    fn disposition(&self) -> Option<&Disposition> {
        Some(&self.disposition)
    }

    fn disposition_mut(&mut self) -> Option<&mut Disposition> {
        Some(&mut self.disposition)
    }
}

// ---------------------------------------------------------------------------
// Generic merge engine
// ---------------------------------------------------------------------------

/// Merge items from multiple host snapshots into a deduplicated list with
/// aggregate prevalence metadata.
///
/// Each input tuple is `(host_index, item)` where `host_index` refers to
/// the position in `hostnames`, the merge's host order. Items are grouped
/// by identity key, and each group gets a [`AggregatePrevalence`]
/// recording how many hosts (and which ones) contributed that item. Types
/// that support content variants, and rows compared by an observation key,
/// are further sub-grouped by what they ship (see [`merge_with_variants`]).
///
/// Every other kind has one payload per item (spec § 6.8): the row as it
/// ships ([`payload_of`]). The most prevalent payload wins, a tie broken by
/// the payload's hash ([`value_hash`]), and the merged row is the winning
/// payload's first host's row, in host order.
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

        // Any row with a key, or one compared by an observation key (an
        // unmanaged file that shipped no bytes), takes the variant merge.
        let has_variants = group.iter().any(|(_, item)| {
            item.content_variant_key().is_some() || item.observation_key().is_some()
        });

        if has_variants {
            result.extend(merge_with_variants(group, total_hosts, hostnames));
        } else {
            // Same-identity items may differ in their payload (e.g., same
            // package name+arch but different versions).
            struct PayloadCount {
                payload: String,
                hash: ContentHash,
                first: usize,
                usable: bool,
                hosts: Vec<String>,
            }
            let mut payload_counts: Vec<PayloadCount> = Vec::new();
            for (pos, (host_idx, item)) in group.iter().enumerate() {
                let payload = payload_of(item);
                let host = hostnames[*host_idx].clone();
                match payload_counts.iter_mut().find(|p| p.payload == payload) {
                    Some(entry) => entry.hosts.push(host),
                    None => payload_counts.push(PayloadCount {
                        hash: ContentHash::from_content(payload.as_bytes()),
                        payload,
                        first: pos,
                        usable: item.usable_payload(),
                        hosts: vec![host],
                    }),
                }
            }
            // A usable payload first, then the most prevalent; a tie goes
            // to the lower payload hash (spec § 6.8).
            payload_counts.sort_by(|a, b| {
                b.usable
                    .cmp(&a.usable)
                    .then_with(|| b.hosts.len().cmp(&a.hosts.len()))
                    .then_with(|| a.hash.cmp(&b.hash))
            });
            let winner_idx = payload_counts[0].first;
            let mut winner_hosts = payload_counts[0].hosts.clone();
            winner_hosts.sort();
            winner_hosts.dedup();
            let payload_hosts = (winner_hosts != hosts).then_some(winner_hosts);
            let other_payload_counts = payload_counts[1..]
                .iter()
                .map(|p| {
                    let mut hosts = p.hosts.clone();
                    hosts.sort();
                    hosts.dedup();
                    u32::try_from(hosts.len()).unwrap_or(u32::MAX)
                })
                .collect();

            let count = hosts.len() as i32;
            let mut representative = group[winner_idx].1.clone();
            *representative.aggregate_mut() = Some(AggregatePrevalence {
                count,
                total: total_hosts as i32,
                hosts,
                payload_hosts,
                other_payload_counts,
                ..Default::default()
            });
            result.push(representative);
        }
    }

    result.sort_by(|a, b| a.identity_key().cmp(&b.identity_key()));
    result
}

/// An observation's payload as the merge compares it (spec § 6.8, "The
/// payload is what ships"): the row serialized without its decision fields,
/// which are its disposition, its acknowledgement, its prevalence and its
/// variant selection. Two hosts' rows that differ only in those are one
/// payload. The copy is compared and thrown away; the merge writes no
/// disposition.
fn payload_of<T: AggregateMergeable + serde::Serialize>(item: &T) -> String {
    let mut payload = item.clone();
    *payload.aggregate_mut() = None;
    if let Some(disposition) = payload.disposition_mut() {
        *disposition = Disposition::default();
    }
    if let Some(acknowledged) = payload.acknowledged_mut() {
        *acknowledged = false;
    }
    if let Some(selection) = payload.variant_selection_mut() {
        *selection = VariantSelection::default();
    }
    serde_json::to_string(&payload).unwrap_or_default()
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
/// ships no bytes: a symlink, a withheld payload; a cross-tree symlink
/// placeholder) is no vote for any content either, but its row is all
/// there is of it: a link's target, a withheld payload's reason. So such
/// observations group by what spec § 6.2 compares
/// ([`AggregateMergeable::observation_key`]), or by their whole payload
/// ([`payload_of`]) when the type names nothing, and each distinct value
/// is an entry of its own: one host's link target is never reported as
/// another's, whatever order the hosts come in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum VariantKey {
    Captured(String),
    NotCaptured,
    /// The compared value, serialized.
    NoDigest(String),
}

impl VariantKey {
    /// Whether this sub-group carries content a variant can be chosen by.
    fn is_content(&self) -> bool {
        matches!(self, Self::Captured(_))
    }

    /// The hash a tie between two sub-groups breaks by: a content key is
    /// already one; an observation's is its compared value's
    /// ([`value_hash`] of the value is the SHA-256 of this serialization).
    fn tie_hash(&self) -> String {
        match self {
            Self::Captured(key) => key.clone(),
            Self::NotCaptured => String::new(),
            Self::NoDigest(value) => ContentHash::from_content(value.as_bytes())
                .as_str()
                .to_owned(),
        }
    }
}

/// Sub-groups variant-capable items by content hash and assigns variant
/// selection roles.
///
/// - Single sub-group across all hosts: [`VariantSelection::Only`]
/// - Multiple: ranked by prevalence, a tie broken by the lower hash of
///   what is compared (the content hash, or an observation's compared
///   value). The first is [`VariantSelection::Selected`] when it has
///   content, or when no sub-group has content and it is an observation
///   that can win ([`AggregateMergeable::observation_can_win`]); every
///   other sub-group is [`VariantSelection::Alternative`]. A path whose
///   rows carry no payload at all has no selected entry.
///
/// Observations whose content was not captured form their own entry, and
/// observations with no variant key an entry per compared value (see
/// [`VariantKey`]). Both keep the disposition the collector gave them, and
/// rank after every captured variant, so they are never `Selected` over
/// real content. Every host they name still counts toward the path's
/// aggregate host list, so no captured variant reaches `count == total`
/// while a host could not be read.
///
/// Each entry is its first host's row in host order: `group` is sorted by
/// host index, the merge's host order.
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
            None => {
                VariantKey::NoDigest(item.observation_key().unwrap_or_else(|| payload_of(item)))
            }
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
        if let Some(vs) = item.variant_selection_mut() {
            *vs = VariantSelection::Only;
        }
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

    let host_count = |subgroup: &[(usize, &T)]| {
        subgroup
            .iter()
            .map(|(i, _)| *i)
            .collect::<BTreeSet<usize>>()
            .len()
    };
    let mut ranked: Vec<(VariantKey, Vec<(usize, &T)>)> = subgroups.into_iter().collect();
    ranked.sort_by(|(key_a, hosts_a), (key_b, hosts_b)| {
        (!key_a.is_content())
            .cmp(&!key_b.is_content())
            .then_with(|| host_count(hosts_b).cmp(&host_count(hosts_a)))
            .then_with(|| key_a.tie_hash().cmp(&key_b.tie_hash()))
    });

    // Selected goes only to content, or, on a path with none, to an
    // observation that can win it.
    let first_selectable = {
        let (key, subgroup) = &ranked[0];
        key.is_content()
            || (matches!(key, VariantKey::NoDigest(_)) && subgroup[0].1.observation_can_win())
    };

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
            ..Default::default()
        });
        if let Some(vs) = item.variant_selection_mut() {
            *vs = if i == 0 && first_selectable {
                VariantSelection::Selected
            } else {
                VariantSelection::Alternative
            };
        }
        variant_results.push(item);
    }

    variant_results
}

/// Values grouped by equality, each with the indices of the hosts that
/// hold it in host order, ranked as spec § 6.8 ranks payloads: the most
/// hosts first, a tie broken by the lower [`value_hash`]. Each group keeps
/// the first host's own item, the row that stands for it. Panics on a value
/// that does not serialize, which no ranked type can be.
fn rank_values<V: PartialEq + serde::Serialize, I>(
    observed: impl IntoIterator<Item = (usize, V, I)>,
) -> Vec<(V, Vec<usize>, I)> {
    let mut groups: Vec<(V, Vec<usize>, I)> = Vec::new();
    for (host, value, item) in observed {
        match groups.iter_mut().find(|(v, _, _)| *v == value) {
            Some((_, hosts, _)) => hosts.push(host),
            None => groups.push((value, vec![host], item)),
        }
    }
    groups.sort_by_cached_key(|(value, hosts, _)| {
        let hash = value_hash(value).expect(
            "a ranked value is a target unit, a profile name or a file-context value: \
             plain data with string keys, which serde_json always serializes",
        );
        (std::cmp::Reverse(hosts.len()), hash)
    });
    groups
}

/// The [`ValueEntry`] list of ranked groups, naming each group's hosts.
fn value_entries<V: Clone, I>(
    ranked: &[(V, Vec<usize>, I)],
    hostnames: &[String],
) -> Vec<ValueEntry<V>> {
    ranked
        .iter()
        .map(|(value, hosts, _)| ValueEntry {
            value: value.clone(),
            hosts: hosts.iter().map(|&i| hostnames[i].clone()).collect(),
        })
        .collect()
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
pub(crate) fn fcontext_rule_key(rule: &FcontextRule) -> (u8, String, String) {
    match rule {
        FcontextRule::Label {
            spec, file_type, ..
        }
        | FcontextRule::Unlabel {
            spec, file_type, ..
        } => (0, spec.clone(), format!("{file_type:?}")),
        FcontextRule::Equivalence { subject, .. } => (1, subject.clone(), String::new()),
        FcontextRule::Unparsed { raw, .. } => (2, raw.clone(), String::new()),
    }
}

/// Merges `fcontext_rules` across hosts by semantic key rather than string
/// equality, preserving order: hostname order (the order `sections` is
/// given in), then each host's own collected order. Losing that order would
/// silently change which overlapping local expression the target policy
/// resolves to by recency (see `collect_fcontext_rules`).
///
/// One row survives per key, not one per value (spec § 3.1). Two surviving
/// `Label` rows on one `(spec, file_type)` would both render, and under
/// § 3.1 rule 1's `-d`-then-`-a` replay the second would silently
/// overwrite the first in the built image -- the precise failure the
/// shared-key merge exists to surface, re-created through a different
/// door.
///
/// Hosts are compared by the value their rule sets for the key
/// ([`FcontextRule::value`]): never by its disposition or prevalence, so
/// two hosts that set one value and decided differently on it hold one
/// value. The surviving row is the most prevalent value's, a tie broken by
/// the value's hash (spec § 6.8), as its first host recorded it, with that
/// host's disposition; the fleet pass decides it.
///
/// A disagreement on the value does not vanish, it moves into metadata:
/// `values` lists every value with its hosts, in rank order; `count`/`hosts`
/// describe the hosts that hold the surviving value, while
/// `aggregate_count`/`aggregate_hosts` describe every host carrying the key
/// under any value -- set only when a disagreement actually exists, per
/// their own doc comments ("only set for items with content variants").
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

        // An unparsed line's key is its whole text: one value, no
        // prevalence of its own, and the hosts that hold it (spec § 9.2).
        if let FcontextRule::Unparsed { raw, .. } = &entries[0].1 {
            let mut host_idxs: Vec<usize> = entries.iter().map(|(idx, _)| *idx).collect();
            host_idxs.sort_unstable();
            host_idxs.dedup();
            result.push(FcontextRule::Unparsed {
                raw: raw.clone(),
                hosts: Some(host_idxs.iter().map(|&i| hostnames[i].clone()).collect()),
            });
            continue;
        }

        // Universality is evaluated over every host carrying the key under
        // any value.
        let mut key_host_idxs: Vec<usize> = entries.iter().map(|(idx, _)| *idx).collect();
        key_host_idxs.sort_unstable();
        key_host_idxs.dedup();
        let mut key_hosts: Vec<String> = key_host_idxs
            .iter()
            .map(|&i| hostnames[i].clone())
            .collect();
        key_hosts.sort();

        // A host that records the key twice holds the value it records
        // first, as the representative did before.
        let mut seen_hosts = BTreeSet::new();
        let ranked = rank_values(entries.into_iter().filter_map(|(host_idx, rule)| {
            let value = rule.value()?;
            seen_hosts
                .insert(host_idx)
                .then_some((host_idx, value, rule))
        }));
        let values = value_entries(&ranked, hostnames);
        let has_disagreement = ranked.len() > 1;
        let Some((_, rep_idxs, rule)) = ranked.into_iter().next() else {
            continue;
        };
        let mut rule = rule;
        let mut rep_hosts: Vec<String> = rep_idxs.iter().map(|&i| hostnames[i].clone()).collect();
        rep_hosts.sort();

        let prevalence = AggregatePrevalence {
            count: rep_hosts.len() as i32,
            total: total_hosts as i32,
            hosts: rep_hosts,
            aggregate_count: has_disagreement.then_some(key_hosts.len() as i32),
            aggregate_hosts: has_disagreement.then_some(key_hosts),
            ..Default::default()
        };
        match &mut rule {
            FcontextRule::Label {
                aggregate,
                values: rule_values,
                ..
            }
            | FcontextRule::Unlabel {
                aggregate,
                values: rule_values,
                ..
            }
            | FcontextRule::Equivalence {
                aggregate,
                values: rule_values,
                ..
            } => {
                *aggregate = Some(prevalence);
                *rule_values = Some(values);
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

/// Pick the most-prevalent bool value across the sections that know it.
///
/// Counts `true` vs `false` occurrences, skipping a section whose value is
/// `None`. Returns the value with the higher count. Tie-break: `false`
/// wins (conservative default). `None` when no section knows the value.
fn most_prevalent_known_bool<S, F>(sections: &[Option<S>], extractor: F) -> Option<bool>
where
    F: Fn(&S) -> Option<bool>,
{
    let mut true_count: usize = 0;
    let mut false_count: usize = 0;
    for value in sections.iter().flatten().filter_map(extractor) {
        if value {
            true_count += 1;
        } else {
            false_count += 1;
        }
    }
    (true_count + false_count > 0).then_some(true_count > false_count)
}

// ===========================================================================
// Section adapters
// ===========================================================================

use crate::cmdline::kernel_name_eq;
use crate::defaults::leaves::{LeafFacts, leaf_facts};
use crate::types::config::ConfigSection;
use crate::types::containers::ContainerSection;
use crate::types::kernelboot::{
    ArgumentSelection, ArgumentTally, KernelBootSection, merge_argument_orders,
};
use crate::types::network::NetworkSection;
use crate::types::nonrpm::NonRpmSoftwareSection;
use crate::types::rpm::{FileOwnershipEntry, RpmSection};
use crate::types::scheduled::ScheduledTaskSection;
use crate::types::selinux::{
    CilDigest, DisabledModule, FcontextRule, FcontextSource, LocalModule, ModuleInventory,
    ModuleName, ModuleOrigin, ModuleVariant, SelinuxBoolean, SelinuxBooleanConflict, SelinuxModes,
    SelinuxModuleConflict, SelinuxSection, module_is_redacted,
};
use crate::types::storage::StorageSection;
use crate::types::units::{
    AlsoMember, CarriedUnit, DefaultTarget, MemberLinks, UnitFragment, UnitInventoryEntry,
    UnitName, UnitSection, UnitState, UnitStateHosts, UnitSubject, VendorOwner,
};
use crate::types::users::{LocalUserDelivery, UserField, UserGroupSection, UserPasswordChoice};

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

/// Records on each merged package how many hosts installed it with the
/// anaconda installer, read from every host's row, so the
/// `installer_platform` lock does not depend on which host's payload the
/// merge kept (spec § 4.6 step 3).
fn record_anaconda_hosts(merged: &mut [PackageEntry], sections: &[Option<RpmSection>]) {
    let mut on: HashMap<String, BTreeSet<usize>> = HashMap::new();
    for (idx, section) in sections.iter().enumerate() {
        for pkg in section.iter().flat_map(|s| &s.packages_added) {
            if pkg.source_repo == crate::defaults::tables::ANACONDA_SOURCE_REPO {
                on.entry(pkg.identity_key().into_owned())
                    .or_default()
                    .insert(idx);
            }
        }
    }
    for pkg in merged {
        let hosts = on.get(pkg.identity_key().as_ref()).map_or(0, BTreeSet::len);
        if let Some(prevalence) = pkg.aggregate.as_mut() {
            prevalence.anaconda_on = u32::try_from(hosts).unwrap_or(u32::MAX);
        }
    }
}

/// Merge RPM sections from multiple hosts.
///
/// `baseline_host_idx` identifies which sorted host's baseline-bearing fields
/// to use (e.g. `baseline_module_streams`, `baseline_suppressed`).
///
/// Returns `(merged_section, repo_conflicts)` where `repo_conflicts` maps
/// `name.arch` identity keys to the distinct repos with host counts, only
/// for packages installed from 2+ different repos across the aggregate.
pub fn merge_rpm_sections(
    sections: Vec<Option<RpmSection>>,
    total_hosts: usize,
    hostnames: &[String],
    baseline_host_idx: usize,
    class: &ClassPaths,
) -> Option<(RpmSection, BTreeMap<String, Vec<RepoSourceEntry>>)> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let mut packages_added = merge_items(
        collect_items(&sections, |s| &s.packages_added),
        total_hosts,
        hostnames,
        class,
    );
    record_anaconda_hosts(&mut packages_added, &sections);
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
        )
        .into_iter()
        .map(|(idx, key)| (idx, GpgKeyRow(key)))
        .collect(),
        total_hosts,
        hostnames,
        class,
    )
    .into_iter()
    .map(|GpgKeyRow(key)| key)
    .collect();
    // The fleet pass includes every universal item. A key every host left
    // to the base image, a rejected key, a default repo file and an entry
    // no representative repo file names are excluded by the repo ownership
    // pass it runs once over the merged sections.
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

    // --- Explicit facts (spec § 4.4, § 6.3) ---
    // A host with leaf data (`leaf_packages` present) records, for each
    // package it has, whether it is explicit there. A host without records
    // nothing and is left out of every count below.
    let leaf_hosts: Vec<(HashSet<String>, LeafFacts<'_>)> = sections
        .iter()
        .flatten()
        .filter_map(|section| {
            let facts = leaf_facts(section)?;
            let added = section
                .packages_added
                .iter()
                .map(|p| p.identity_key().into_owned())
                .collect();
            Some((added, facts))
        })
        .collect();
    let leaf_authority_hosts = Some(leaf_hosts.len() as u32);
    let leaf_total_hosts = Some(total_hosts as u32);

    // Every package keeps its row. Each records on how many hosts it is
    // explicit, of the hosts with leaf data that have it; a package no
    // such host has records nothing. It is a fleet leaf when it is
    // explicit on every one of them, and an auto package otherwise.
    let mut fleet_leaves: BTreeSet<String> = BTreeSet::new();
    let mut fleet_auto: BTreeSet<String> = BTreeSet::new();
    for pkg in &mut packages_added {
        let id = pkg.identity_key().into_owned();
        let holders = leaf_hosts
            .iter()
            .filter(|(added, _)| added.contains(&id))
            .count();
        let explicit = leaf_hosts
            .iter()
            .filter(|(added, facts)| added.contains(&id) && facts.is_explicit(&id))
            .count();
        if holders > 0
            && let Some(prevalence) = pkg.aggregate.as_mut()
        {
            prevalence.explicit_on = Some(u32::try_from(explicit).unwrap_or(u32::MAX));
        }
        if explicit < holders {
            fleet_auto.insert(id);
        } else {
            fleet_leaves.insert(id);
        }
    }

    let (leaf_packages, auto_packages, leaf_dep_tree) = if leaf_hosts.is_empty() {
        // No host has leaf data: no leaf truth available.
        (
            None,
            None,
            serde_json::Value::Object(serde_json::Map::new()),
        )
    } else {
        // Each fleet leaf's recorded dependencies, joined across every host
        // where it is a tree key. One host's tree is not enough to say what
        // installing the leaf installs: a host where a dependency is itself
        // user-installed leaves it out, since the collector records auto
        // dependencies only.
        let mut joined: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for section in sections
            .iter()
            .flatten()
            .filter(|s| s.leaf_packages.is_some())
        {
            for (leaf, deps) in section.leaf_dep_tree.as_object().into_iter().flatten() {
                if !fleet_leaves.contains(leaf) {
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
        let dep_tree = serde_json::Value::Object(
            joined
                .into_iter()
                .map(|(leaf, deps)| (leaf.to_string(), serde_json::json!(deps)))
                .collect(),
        );
        (
            Some(fleet_leaves.into_iter().collect::<Vec<_>>()),
            Some(fleet_auto.into_iter().collect::<Vec<_>>()),
            dep_tree,
        )
    };

    let versionlock_command_output =
        first_host_option(&sections, hostnames, |s| &s.versionlock_command_output);

    // Baseline-bearing fields: source from the winning baseline host (not first-sorted).
    // This ensures RPM section baseline data is consistent with the top-level
    // baseline selection in the orchestrator.
    let idx = baseline_host_idx;
    let (baseline_module_streams, baseline_suppressed) = (
        baseline_host_option(&sections, idx, |s| &s.baseline_module_streams),
        baseline_host_option(&sections, idx, |s| &s.baseline_suppressed),
    );
    // file_ownership: one entry per package name, holding every path any
    // host's copy of the package owns, in host order. Versions differ
    // between hosts, so one host's list can lack a path another host's
    // version ships, and a reader joining a changed path or a unit file to
    // its owner must find it whichever host recorded it.
    let file_ownership = {
        let mut by_name: BTreeMap<&str, (Vec<String>, HashSet<&str>)> = BTreeMap::new();
        for entry in sections.iter().flatten().flat_map(|s| &s.file_ownership) {
            let (paths, seen) = by_name.entry(entry.package_name.as_str()).or_default();
            for path in &entry.paths {
                if seen.insert(path.as_str()) {
                    paths.push(path.clone());
                }
            }
        }
        by_name
            .into_iter()
            .map(|(name, (paths, _))| FileOwnershipEntry {
                package_name: name.to_owned(),
                paths,
            })
            .collect::<Vec<_>>()
    };

    // ghost_paths: a path any host's packages list as `%ghost`.
    let ghost_paths = sections
        .iter()
        .flatten()
        .flat_map(|s| s.ghost_paths.iter().cloned())
        .collect();

    // Closures for every package, from every host with leaf data that has
    // it. A package the fleet includes installs its dependencies, so
    // without its closure the fleet would read a dependency it excludes
    // as absent from an image that installs it. The closures keep a
    // dependency a host also user-installed, which the leaf tree leaves
    // out.
    //
    // What it certainly installs is what it certainly installs on every
    // such host: a host where another package, or the base image, also
    // provides the capability shows the image need not install it. What it
    // may install is everything either map records on any host, so an
    // absence claim still rests on all of it.
    //
    // With no host recording closures (an older or hand-built snapshot)
    // the fleet records none either, so a reader falls back to the leaf
    // tree as on one host, rather than reading an empty map as "installs
    // nothing".
    let recorded_closures = sections
        .iter()
        .flatten()
        .any(|s| s.leaf_packages.is_some() && s.dep_closures.is_some());
    let (dep_closures, dep_alternatives) = if !recorded_closures {
        (None, None)
    } else {
        let kept: HashSet<String> = packages_added
            .iter()
            .map(|pkg| format!("{}.{}", pkg.name, pkg.arch))
            .collect();
        let mut installs: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        let mut may_install: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        for section in sections
            .iter()
            .flatten()
            .filter(|s| s.leaf_packages.is_some())
        {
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

    // Detect repo-source conflicts: packages installed from different repos
    // across the aggregate. Only tracks conflicts when repos span different tiers
    // (e.g., epel vs baseos). Same-tier differences (e.g., anaconda vs baseos)
    // are not meaningful conflicts.
    let repo_conflicts = {
        use crate::types::repo::repo_tier;

        let mut conflicts: BTreeMap<String, Vec<RepoSourceEntry>> = BTreeMap::new();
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
            metadata_refresh: Default::default(),
            repo_files,
            gpg_keys,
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
            leaf_authority_hosts,
            leaf_total_hosts,
            baseline_suppressed,
            file_ownership,
            installed_groups: None,
            ghost_paths,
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

    // The generic merge never sees a class path that stays withheld: its
    // observations, class rows and ordinary ones alike, go to the class
    // merge, so a payload every host shares cannot be included and content
    // cannot split one path into variants. A carriable path the carve-out
    // merges (spec § 6.9) is merged here with its content and variants,
    // and each host whose read of it failed is an unread copy.
    let mut files = merge_items(
        collect_items(&sections, |s| &s.files),
        total_hosts,
        hostnames,
        class,
    );
    let mut unread: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (idx, section) in sections.iter().enumerate() {
        let Some(section) = section else { continue };
        for row in section.withheld.iter().filter(|w| class.carried(&w.path)) {
            unread
                .entry(class_key(&row.path))
                .or_default()
                .push(hostnames[idx].clone());
        }
    }
    for entry in &mut files {
        if let Some(hosts) = unread.get(&class_key(&entry.path)) {
            count_unread_copies(entry, hosts);
        }
    }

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
        for row in section.withheld.iter().filter(|w| !class.carried(&w.path)) {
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

/// Counts `unread` hosts on a carried path's merged row (spec § 6.1, § 7.1:
/// "A failed read at a carriable path"): each is present at the path, so
/// it joins the path's host list, holds no variant, and is listed in
/// `unread_hosts`. It keeps no row of its own.
fn count_unread_copies(entry: &mut ConfigFileEntry, unread: &[String]) {
    let Some(prevalence) = entry.aggregate.as_mut() else {
        return;
    };
    let mut present = prevalence
        .aggregate_hosts
        .clone()
        .unwrap_or_else(|| prevalence.hosts.clone());
    present.extend(unread.iter().cloned());
    present.sort();
    present.dedup();
    let mut unread = unread.to_vec();
    unread.sort();
    unread.dedup();
    prevalence.aggregate_count = Some(present.len() as i32);
    prevalence.aggregate_hosts = Some(present);
    prevalence.unread_hosts = unread;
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

/// Merge service sections from multiple hosts. `owners` holds each host's
/// vendor unit owners in host order ([`vendor_unit_owners`]), read for a
/// row no host recorded a unit file for; empty when not known.
pub fn merge_service_sections(
    sections: Vec<Option<UnitSection>>,
    owners: &[VendorUnitOwners],
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<UnitSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    let observed = collect_items(&sections, |s| &s.state_changes);
    let mut state_changes = merge_unit_states(&sections, owners, &observed, total_hosts, hostnames);
    for change in &mut state_changes {
        union_lists(change, &observed);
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

/// The order a tie between two unit states breaks in (spec § 6.4):
/// enabled beats anything, for working images, and disabled beats masked,
/// since a mask could break the hosts that only disabled the unit.
fn unit_state_tie_rank(state: UnitState) -> u8 {
    match state {
        UnitState::Enabled => 0,
        UnitState::Disabled => 1,
        UnitState::Masked => 2,
    }
}

/// A host's preset votes (spec § 6.4): its inventory entries for units at
/// their preset ([`UnitInventoryEntry::matches_preset`]) for which it has
/// no state row. The merge counts such a host present on the unit's row
/// and votes its state, and the tallies record it as making no decision
/// (§ 4.4).
pub(super) fn preset_votes(section: &UnitSection) -> impl Iterator<Item = &UnitInventoryEntry> {
    section.inventory.iter().filter(|entry| {
        entry.matches_preset()
            && !section
                .state_changes
                .iter()
                .any(|row| *row.unit().name() == entry.unit)
    })
}

/// Where the package-owned unit files live.
const VENDOR_UNIT_DIR: &str = "/usr/lib/systemd/system";

/// A host's vendor unit files by the package its file ownership data
/// names for each: file name under [`VENDOR_UNIT_DIR`] to package. A
/// file two packages own keeps the first one listed.
pub type VendorUnitOwners = BTreeMap<String, String>;

/// A host's [`VendorUnitOwners`], read from its package section's file
/// ownership data; empty with no package section.
pub fn vendor_unit_owners(rpm: Option<&RpmSection>) -> VendorUnitOwners {
    let mut owners = VendorUnitOwners::new();
    for entry in rpm.iter().flat_map(|rpm| &rpm.file_ownership) {
        for path in &entry.paths {
            if let Some(file) = path
                .strip_prefix(VENDOR_UNIT_DIR)
                .and_then(|rest| rest.strip_prefix('/'))
            {
                owners
                    .entry(file.to_owned())
                    .or_insert_with(|| entry.package_name.clone());
            }
        }
    }
    owners
}

/// The merged row for a state only hosts at their preset hold, when no
/// recorded row's unit can take it (every row is a mask on a name with no
/// unit file): the unit on an [`UnitFragment::Unrecorded`] fragment, in
/// the winning state, with the preset of the first such host in host
/// order. Its owner is the package the first such host's file ownership
/// data names (`owners`, per host in host order) for the unit's own
/// vendor file, or else its template's; none when no such host's data
/// names one. `None` for a name that cannot carry the state (a template,
/// or a storage unit, which is carried only with a known owner).
fn unrecorded_row(
    name: &UnitName,
    winner: UnitState,
    sections: &[Option<UnitSection>],
    owners: &[VendorUnitOwners],
) -> Option<UnitStateChange> {
    let winning: Vec<(usize, &UnitInventoryEntry)> = sections
        .iter()
        .enumerate()
        .filter_map(|(idx, section)| {
            preset_votes(section.as_ref()?)
                .find(|entry| entry.unit == *name && entry.state == winner)
                .map(|entry| (idx, entry))
        })
        .collect();
    let template = name.instance().map(|parts| parts.template());
    let owner = winning.iter().find_map(|(idx, _)| {
        let host = owners.get(*idx)?;
        [Some(name), template.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|file| {
                host.get(file.as_str()).map(|package| VendorOwner {
                    file: file.clone(),
                    owning_package: package.clone(),
                })
            })
    });
    let subject = UnitSubject::new(name.clone(), UnitFragment::Unrecorded { owner }).ok()?;
    let unit = CarriedUnit::try_from(subject).ok()?;
    let preset = winning.first().and_then(|(_, entry)| entry.preset);
    UnitStateChange::new(unit, winner, preset).ok()
}

/// Merge the hosts' unit state rows: one row per unit, carrying the
/// winning state (spec § 6.4).
///
/// A unit's state is a payload with a winner. Every host that has the unit
/// votes with its state: a host with a state row votes with the row's, and
/// a host at its preset, which has no row, with its inventory entry's
/// ([`UnitInventoryEntry::matches_preset`]). A host with neither has no
/// state for the unit to vote with: it does not have the unit, or records
/// it another way (an administrator's storage unit is a mount finding).
/// The most prevalent state wins, a tie broken by [`unit_state_tie_rank`].
/// The row's prevalence counts every voting host, the winning state's
/// hosts in `payload_hosts` when they are fewer, and each other state's
/// host count in `other_payload_counts`, in rank order; the row's
/// `other_states` names each other state with its hosts, in the same
/// order.
///
/// The merged row is the first host's row, in host order, with the winning
/// state. When the winning state comes only from hosts at their preset, it
/// is the first row, in host order, whose unit can take that state
/// ([`UnitStateChange::new`]), given that state with its decision fields
/// fresh. When no row can (every row is a mask on a name with no unit
/// file), the row is the unit on an `Unrecorded` fragment in the winning
/// state ([`unrecorded_row`]): the preset hosts' inventory entries are the
/// evidence for the state, and no host recorded a file. A losing state is
/// never carried in the winner's place. A unit no host has a row for has
/// no merged row.
fn merge_unit_states(
    sections: &[Option<UnitSection>],
    owners: &[VendorUnitOwners],
    observed: &[(usize, UnitStateChange)],
    total_hosts: usize,
    hostnames: &[String],
) -> Vec<UnitStateChange> {
    let mut by_unit: BTreeMap<&str, Vec<(usize, &UnitStateChange)>> = BTreeMap::new();
    for (idx, row) in observed {
        by_unit
            .entry(row.unit().name().as_str())
            .or_default()
            .push((*idx, row));
    }
    let mut merged = Vec::new();
    for (name, mut rows) in by_unit {
        rows.sort_by_key(|(idx, _)| *idx);
        let mut votes: Vec<(UnitState, Vec<String>)> = Vec::new();
        for (idx, section) in sections.iter().enumerate() {
            let state = rows
                .iter()
                .find(|(host, _)| *host == idx)
                .map(|(_, row)| row.current_state())
                .or_else(|| {
                    preset_votes(section.as_ref()?)
                        .find(|entry| entry.unit.as_str() == name)
                        .map(|entry| entry.state)
                });
            let Some(state) = state else {
                continue;
            };
            let host = hostnames[idx].clone();
            match votes.iter_mut().find(|(s, _)| *s == state) {
                Some((_, hosts)) => hosts.push(host),
                None => votes.push((state, vec![host])),
            }
        }
        votes.sort_by(|(a, a_hosts), (b, b_hosts)| {
            b_hosts
                .len()
                .cmp(&a_hosts.len())
                .then_with(|| unit_state_tie_rank(*a).cmp(&unit_state_tie_rank(*b)))
        });
        let Some(((winner, winner_hosts), losers)) = votes.split_first() else {
            continue;
        };
        let winner = *winner;
        let representative = rows
            .iter()
            .find(|(_, row)| row.current_state() == winner)
            .map(|(_, row)| (*row).clone())
            .or_else(|| {
                rows.iter().find_map(|(_, row)| {
                    UnitStateChange::new(row.unit().clone(), winner, row.default_state).ok()
                })
            })
            .or_else(|| {
                let (_, first) = rows.first()?;
                unrecorded_row(first.unit().name(), winner, sections, owners)
            });
        let Some(mut row) = representative else {
            continue;
        };
        let mut hosts: Vec<String> = votes.iter().flat_map(|(_, h)| h.clone()).collect();
        hosts.sort();
        let mut winner_hosts = winner_hosts.clone();
        winner_hosts.sort();
        let other_states = losers
            .iter()
            .map(|(state, h)| {
                let mut hosts = h.clone();
                hosts.sort();
                UnitStateHosts {
                    state: *state,
                    hosts,
                }
            })
            .collect();
        row.set_other_states(other_states)
            .expect("each vote is one state, the winner's apart, with at least one host");
        // Derived from the states, so the counts the winner advisories
        // read and the hosts the view lists cannot disagree.
        let other_payload_counts = row.other_state_counts();
        row.aggregate = Some(AggregatePrevalence {
            count: hosts.len() as i32,
            total: total_hosts as i32,
            payload_hosts: (winner_hosts != hosts).then_some(winner_hosts),
            hosts,
            other_payload_counts,
            ..Default::default()
        });
        merged.push(row);
    }
    merged
}

/// The default target of an aggregate (§ 12; spec § 6.8): the target the
/// most hosts set, compared as the complete host-sourced `TargetUnit`, a
/// tie broken by the target's hash ([`value_hash`]), as its first host
/// recorded it, with its disposition. `values` lists every target with its
/// hosts, in rank order. Its prevalence counts the hosts that set the
/// selected target, and, when hosts set different ones, every host that
/// sets one in `aggregate_count`; the fleet pass decides it from those.
/// `None` when no host sets one.
fn merge_default_target(
    sections: &[Option<UnitSection>],
    total_hosts: usize,
    hostnames: &[String],
) -> Option<DefaultTarget> {
    let ranked = rank_values(sections.iter().enumerate().filter_map(|(idx, section)| {
        let target = section.as_ref()?.default_target.as_ref()?;
        Some((idx, target.target.clone(), target))
    }));
    let values = value_entries(&ranked, hostnames);
    let (_, _, first) = ranked.into_iter().next()?;
    let mut target = first.clone();
    target.aggregate = value_prevalence(&values, total_hosts);
    target.values = Some(values);
    Some(target)
}

/// The prevalence of an item whose payloads are a ranked value list, the
/// selected value first: the hosts that hold the selected value in
/// `count` and `hosts`, and, when hosts hold different values, every
/// host that holds one in `aggregate_count` and `aggregate_hosts`, each
/// list sorted. `None` for an empty list.
fn value_prevalence<V>(
    values: &[ValueEntry<V>],
    total_hosts: usize,
) -> Option<AggregatePrevalence> {
    let first = values.first()?;
    let mut hosts = first.hosts.clone();
    hosts.sort();
    let differs = values.len() > 1;
    let mut every: Vec<String> = values.iter().flat_map(|v| v.hosts.clone()).collect();
    every.sort();
    Some(AggregatePrevalence {
        count: hosts.len() as i32,
        total: total_hosts as i32,
        hosts,
        aggregate_count: differs.then_some(every.len() as i32),
        aggregate_hosts: differs.then_some(every),
        ..Default::default()
    })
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
/// The entry keeps the state the most hosts have. A tie is broken as the
/// state rows break it ([`unit_state_tie_rank`]: enabled, then disabled,
/// then masked), so the inventory and a tied state row agree. The preset
/// is the one the first host with the winning state recorded.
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
            counts.sort_by(|(a, a_n), (b, b_n)| {
                b_n.cmp(a_n)
                    .then_with(|| unit_state_tie_rank(*a).cmp(&unit_state_tie_rank(*b)))
            });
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
        // `/etc/hosts` is ordinary config (spec § 6.7): its drift is a
        // config row's, and no list of every host's added lines is kept.
        hosts_additions: Vec::new(),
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
        credential_refs,
    })
}

/// Give every host's row of one personal crontab the same crontab, so the
/// merge has one payload per user and never picks one host's jobs for the
/// fleet: the text when every host that has the crontab has that text,
/// `hosts_differ` when two texts differ, and otherwise why a host's copy
/// has none. A host's unread or refused crontab is not known to match, so
/// it stops the others' text.
///
/// The texts are compared as the merge gets them. In a redacted scan two
/// crontabs that differ only in a credential hold the same placeholder and
/// are one text, as two configuration files are.
fn settle_crontabs(rows: &mut [(usize, CronJob)]) {
    let mut held: BTreeMap<String, BTreeSet<Crontab>> = BTreeMap::new();
    for (_, job) in rows.iter() {
        if let Some(crontab) = &job.crontab {
            held.entry(job.path.clone())
                .or_default()
                .insert(crontab.clone());
        }
    }
    for (_, job) in rows.iter_mut() {
        let Some(crontabs) = held.get(&job.path).filter(|held| held.len() > 1) else {
            continue;
        };
        let texts = crontabs
            .iter()
            .filter(|c| matches!(c, Crontab::Text(_)))
            .count();
        let differ = Crontab::NotCarried(CrontabProblem::HostsDiffer);
        job.crontab = if texts > 1 || crontabs.contains(&differ) {
            Some(differ)
        } else {
            crontabs
                .iter()
                .find(|c| matches!(c, Crontab::NotCarried(_)))
                .cloned()
        };
    }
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

    let mut host_jobs = collect_items(&sections, |s| &s.cron_jobs);
    settle_crontabs(&mut host_jobs);
    let cron_jobs = merge_items(host_jobs, total_hosts, hostnames, class);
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

    Some(ScheduledTaskSection {
        cron_jobs,
        systemd_timers,
        at_jobs,
    })
}

/// Merge SELinux sections from multiple hosts.
///
/// There is a section whenever there is an input, even when no input has
/// one: its mode facts list every host, each with nothing read, so the
/// aggregate merged again still counts each of them in a module's
/// prevalence, as merging its hosts directly does. Its FIPS state is
/// `None`, so it casts no FIPS vote then. `None` only for no input at all.
pub fn merge_selinux_sections(
    sections: Vec<Option<SelinuxSection>>,
    total_hosts: usize,
    hostnames: &[String],
    class: &ClassPaths,
) -> Option<SelinuxSection> {
    if sections.is_empty() {
        return None;
    }

    let port_labels = merge_items(
        collect_items(&sections, |s| &s.port_labels),
        total_hosts,
        hostnames,
        class,
    );

    let module_inputs: Vec<(Option<&str>, &SelinuxSection)> = sections
        .iter()
        .enumerate()
        .filter_map(|(idx, section)| {
            let section = section.as_ref()?;
            // A single host's modules are its own; an aggregate's name
            // their hosts in their prevalence.
            let host = match section.mode {
                SelinuxModes::Host(_) => Some(hostnames.get(idx).map_or("", String::as_str)),
                SelinuxModes::Fleet { .. } => None,
            };
            Some((host, section))
        })
        .collect();
    let mode = merge_selinux_modes(&sections, hostnames);
    // The mode facts name every host of the fleet, so the modules'
    // prevalence counts hosts with no SELinux section too.
    let (custom_modules, module_conflicts) =
        merge_selinux_modules(&module_inputs, mode.hosts().len());
    let (custom_modules, module_conflicts, module_inventory) =
        withhold_unknown_modules(&module_inputs, custom_modules, module_conflicts);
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

    // A section that did not read FIPS casts no vote.
    let fips_mode = most_prevalent_known_bool(&sections, |s| s.fips_mode);

    Some(SelinuxSection {
        mode,
        custom_modules,
        module_inventory,
        module_conflicts,
        disabled_modules,
        boolean_overrides,
        boolean_conflicts,
        fcontext_rules,
        fcontext_source,
        fips_mode,
        port_labels,
    })
}

/// One CIL text of a module name across the fleet: the hosts holding it,
/// and the text itself when an input carried it.
#[derive(Default)]
struct ModuleCopy {
    hosts: BTreeSet<String>,
    /// The text, from the first input that carried this digest. `None`
    /// when the digest is known only from an input's conflict, which
    /// keeps no text.
    cil: Option<String>,
    /// Redaction changed the text on some input: its flag says so, or
    /// its text holds a placeholder ([`module_is_redacted`]), as in a
    /// snapshot redacted elsewhere and imported with the flag false.
    redacted: bool,
}

/// A fleet's modules, merged by name and CIL digest (spec § 6.3, decision
/// 27), as [`merge_selinux_booleans`] merges booleans.
///
/// Each input is a section and, for a single host, its name; `None` marks
/// an aggregate, whose modules name their hosts in their prevalence. Every
/// input's `custom_modules` and every variant of its `module_conflicts`
/// feed one map of name to digest to hosts. A name with one digest is a
/// module, carried once with its hosts; a name with more is a conflict
/// with every variant, and is not carried. `redacted` holds for a merged
/// module or a variant when [`module_is_redacted`] held on any input, or
/// a conflict's variant on any input was redacted. Since a conflict's
/// variants keep their hosts, `merge(merge(a, b), c)` gives what merging
/// `a`, `b` and `c` directly gives. Both lists are in name order.
///
/// `fleet_hosts` is every host of the fleet, those with no SELinux section
/// included, and is each module's prevalence total: a module on part of
/// the fleet must not read as fleet-wide.
pub fn merge_selinux_modules(
    inputs: &[(Option<&str>, &SelinuxSection)],
    fleet_hosts: usize,
) -> (Vec<LocalModule>, Vec<SelinuxModuleConflict>) {
    let mut by_name: BTreeMap<ModuleName, BTreeMap<CilDigest, ModuleCopy>> = BTreeMap::new();
    for &(host, section) in inputs {
        for module in &section.custom_modules {
            let copy = by_name
                .entry(module.name.clone())
                .or_default()
                .entry(module.digest())
                .or_default();
            match host {
                Some(host) => {
                    copy.hosts.insert(host.to_string());
                }
                None => copy.hosts.extend(
                    module
                        .aggregate
                        .iter()
                        .flat_map(|prevalence| prevalence.hosts.iter().cloned()),
                ),
            }
            copy.cil.get_or_insert_with(|| module.cil.clone());
            copy.redacted |= module_is_redacted(module);
        }
        for conflict in &section.module_conflicts {
            let digests = by_name.entry(conflict.name.clone()).or_default();
            for variant in &conflict.variants {
                let copy = digests.entry(variant.digest.clone()).or_default();
                copy.hosts.extend(variant.hosts.iter().cloned());
                copy.redacted |= variant.redacted;
            }
        }
    }

    let total = fleet_hosts as i32;
    let mut modules = Vec::new();
    let mut conflicts = Vec::new();
    for (name, digests) in by_name {
        let copies: Vec<(CilDigest, ModuleCopy)> = digests.into_iter().collect();
        // One digest whose text an input carried is a module. A lone
        // digest known only from a conflict has no text to carry, so it
        // stays a conflict.
        let copies = match <[(CilDigest, ModuleCopy); 1]>::try_from(copies) {
            Ok(
                [
                    (
                        _,
                        ModuleCopy {
                            hosts,
                            cil: Some(cil),
                            redacted,
                        },
                    ),
                ],
            ) => {
                let hosts: Vec<String> = hosts.into_iter().collect();
                modules.push(LocalModule {
                    name,
                    cil,
                    redacted,
                    aggregate: Some(AggregatePrevalence {
                        count: hosts.len() as i32,
                        total,
                        hosts,
                        ..Default::default()
                    }),
                });
                continue;
            }
            Ok(lone) => Vec::from(lone),
            Err(several) => several,
        };
        conflicts.push(SelinuxModuleConflict {
            name,
            variants: copies
                .into_iter()
                .map(|(digest, copy)| ModuleVariant {
                    digest,
                    hosts: copy.hosts.into_iter().collect(),
                    redacted: copy.redacted,
                })
                .collect(),
        });
    }
    (modules, conflicts)
}

/// The fleet's modules once each input's inventory is weighed: as merged
/// when every input read its inventory in full, and otherwise none.
///
/// A host whose inventory was not read in full ([`ModuleInventory`])
/// records no module, though it may hold any. Its copy of a name another
/// host carries is not known, so carrying that copy could hide a conflict;
/// no custom module and no conflict is carried, and the result names the
/// hosts not read in full and every name withheld. Each input's own
/// withheld names count, so `merge(merge(a, b), c)` withholds what merging
/// `a`, `b` and `c` directly withholds, wherever the host not read in full
/// sits.
fn withhold_unknown_modules(
    inputs: &[(Option<&str>, &SelinuxSection)],
    modules: Vec<LocalModule>,
    conflicts: Vec<SelinuxModuleConflict>,
) -> (
    Vec<LocalModule>,
    Vec<SelinuxModuleConflict>,
    ModuleInventory,
) {
    let mut hosts: BTreeSet<String> = BTreeSet::new();
    let mut withheld: BTreeSet<ModuleName> = BTreeSet::new();
    for &(host, section) in inputs {
        match &section.module_inventory {
            ModuleInventory::Complete => {}
            ModuleInventory::Incomplete => {
                hosts.insert(host.unwrap_or_default().to_string());
            }
            ModuleInventory::FleetIncomplete {
                hosts: fleet,
                withheld: names,
            } => {
                hosts.extend(fleet.iter().cloned());
                withheld.extend(names.iter().cloned());
            }
        }
    }
    if hosts.is_empty() {
        return (modules, conflicts, ModuleInventory::Complete);
    }
    withheld.extend(modules.into_iter().map(|module| module.name));
    withheld.extend(conflicts.into_iter().map(|conflict| conflict.name));
    (
        Vec::new(),
        Vec::new(),
        ModuleInventory::FleetIncomplete {
            hosts: hosts.into_iter().collect(),
            withheld: withheld.into_iter().collect(),
        },
    )
}

/// Every input host's mode facts, by host name. A single host's facts are
/// filed under its name; an aggregate's already name their hosts, so they
/// are kept as they are, and an aggregate merged again keeps every host.
/// A host with no SELinux section is filed with nothing read, so the map
/// names the whole fleet, and still does once merged again.
fn merge_selinux_modes(sections: &[Option<SelinuxSection>], hostnames: &[String]) -> SelinuxModes {
    let mut hosts = BTreeMap::new();
    for (idx, section) in sections.iter().enumerate() {
        let Some(section) = section else {
            let name = hostnames.get(idx).cloned().unwrap_or_default();
            hosts.entry(name).or_default();
            continue;
        };
        match &section.mode {
            SelinuxModes::Host(host) => {
                let name = hostnames.get(idx).cloned().unwrap_or_default();
                hosts.insert(name, host.clone());
            }
            SelinuxModes::Fleet { hosts: fleet } => {
                hosts.extend(
                    fleet
                        .iter()
                        .map(|(name, host)| (name.clone(), host.clone())),
                );
            }
        }
    }
    SelinuxModes::Fleet { hosts }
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

    // The active tuned profile is a payload with a value list (spec
    // § 6.8); a host with none is in no entry.
    let tuned_ranked = rank_values(sections.iter().enumerate().filter_map(|(idx, s)| {
        let profile = &s.as_ref()?.tuned_active;
        (!profile.is_empty()).then(|| (idx, profile.clone(), ()))
    }));
    let tuned_values = (!tuned_ranked.is_empty()).then(|| value_entries(&tuned_ranked, hostnames));
    let tuned_aggregate = tuned_values
        .as_deref()
        .and_then(|values| value_prevalence(values, total_hosts));
    let tuned_active = tuned_ranked
        .into_iter()
        .next()
        .map(|(profile, _, ())| profile)
        .unwrap_or_default();
    let (argument_tallies, argument_order) =
        merge_kernel_arguments(&sections, total_hosts, hostnames);
    // locale/timezone: pass through from first host sorted by hostname (per spec)
    let locale = first_host_option(&sections, hostnames, |s| &s.locale);
    let timezone = first_host_option(&sections, hostnames, |s| &s.timezone);

    Some(KernelBootSection {
        // The fleet pass merges the arguments one by one from each host's
        // command line, which `MergedFacts` records, and writes the
        // carried ones here (spec § 6.6).
        cmdline: String::new(),
        // The sysctl section explains one host's files; an aggregate has
        // no host to explain.
        sysctl: None,
        loaded_modules,
        // The fleet pass decides the profile's disposition from each
        // host's active profile, which `MergedFacts` records.
        tuned_disposition: Disposition::default(),
        tuned_active,
        locale,
        timezone,
        alternatives,
        tuned_values,
        tuned_aggregate,
        argument_tallies,
        argument_order,
    })
}

/// The fleet's kernel argument rows and order from the hosts' rows
/// (kernel argument rows spec § 5.1). The order is the hosts' merged
/// ([`merge_argument_orders`]), and the rows follow each name's first
/// entry in it. A host's value for a name is its row's selection, typed or
/// observed: what its own export would ship. Values group and rank as a
/// payload's do, the most hosts first and a tie broken by the value's
/// hash, and the row's prevalence is the winner's. Each row starts
/// included with the winner selected; the fleet pass decides it.
fn merge_kernel_arguments(
    sections: &[Option<KernelBootSection>],
    total_hosts: usize,
    hostnames: &[String],
) -> (Vec<ArgumentTally>, Vec<String>) {
    let orders: Vec<Vec<String>> = sections
        .iter()
        .flatten()
        .map(|s| s.argument_order.clone())
        .collect();
    let order = merge_argument_orders(&orders);
    let mut names: Vec<&String> = Vec::new();
    for entry in &order {
        if !names.contains(&entry) {
            names.push(entry);
        }
    }
    let tallies = names
        .into_iter()
        .filter_map(|name| {
            let ranked = rank_values(sections.iter().enumerate().filter_map(|(idx, s)| {
                let row = s
                    .as_ref()?
                    .argument_tallies
                    .iter()
                    .find(|t| kernel_name_eq(&t.name, name))?;
                Some((idx, row.selected.value().clone(), ()))
            }));
            let values = value_entries(&ranked, hostnames);
            let winner = values.first()?.value.clone();
            Some(ArgumentTally {
                name: name.clone(),
                disposition: Disposition::included(),
                selected: ArgumentSelection::Observed(winner),
                aggregate: value_prevalence(&values, total_hosts),
                values,
            })
        })
        .collect();
    (tallies, order)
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
        for row in section.withheld.iter().filter(|w| !class.carried(&w.path)) {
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

use crate::types::account_name::AccountName;
use crate::types::ownership::{Detection, OwnershipSection};

/// Merge the hosts' ownership sections (convergence spec § 6.10).
/// `hostnames[i]` names `sections[i]`, as `aggregate_meta` does, and
/// `staged` holds the hosts of each staged path's variants
/// ([`super::ownership::variant_hosts`]).
///
/// - `paths`: each path's owner, group and mode as the hosts holding its
///   winning variant (every host that has it, for a path no row stages)
///   settle them; `tmpfiles_accounts`, each fragment's lines from its
///   winning variant.
/// - `fleet.variants`: for a path with more than one variant, each
///   variant's owner, group and mode, settled the same way over its own
///   holders (decision 59), so a selection of another variant ships its
///   own ([`OwnershipSection::ship_variant`]).
/// - `users` and `groups`: one entry per name, its id pinned under the
///   collision rule.
/// - `acl` and `capabilities`: the union of every host's paths, and every
///   host's gaps, each naming the host it came from (ownership spec § 6
///   item 4).
/// - `fleet`: the tallies of every path and account the hosts did not
///   agree on, from which the ownership advisories are computed.
///
/// `None` when no host recorded ownership.
pub fn merge_ownership_sections(
    sections: &[Option<&OwnershipSection>],
    hostnames: &[String],
    staged: &super::ownership::VariantHosts,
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
    let mut merged = OwnershipSection {
        acl: merge(|s| &s.acl),
        capabilities: merge(|s| &s.capabilities),
        ..Default::default()
    };
    super::ownership::merge_recorded(sections, hostnames, staged, &mut merged);
    Some(merged)
}

/// Merge users/groups sections from multiple hosts.
///
/// Users and groups are `Vec<serde_json::Value>` — deduplicated by the
/// `"name"` field extracted from each JSON object. For users, group
/// membership lists are merged (union). For groups, member lists are
/// merged (union).
///
/// A user's other fields are the first host's only where every host that
/// has the user agrees. Where they disagree on a [`UserField`], the
/// merged entry takes that field's conservative value
/// ([`settle_user_fields`]) and the section records the field in
/// `fleet_fields_differ`, which the fleet notices read.
///
/// A user or group name the merged `ownership` resolves as a directory
/// account is left out (convergence spec § 6.12's exception): a fleet
/// never creates an account any host resolves from a directory.
pub fn merge_usersgroups_sections(
    sections: Vec<Option<UserGroupSection>>,
    _total_hosts: usize,
    _hostnames: &[String],
    ownership: Option<&OwnershipSection>,
) -> Option<UserGroupSection> {
    if sections.iter().all(|s| s.is_none()) {
        return None;
    }

    // A user's supplementary groups are the union across hosts, and each
    // group keeps the first-seen gid, as the user keeps its first-seen
    // `uid` and `gid`. A host whose group has another gid is not
    // reconciled here: the Containerfile refuses a user whose group's gid
    // disagrees with an earlier user's.
    let user_lists: Vec<&Vec<serde_json::Value>> = sections
        .iter()
        .filter_map(|s| s.as_ref().map(|s| &s.users))
        .collect();
    let mut fleet_fields_differ = user_fields_differ(&user_lists);
    let mut users = merge_json_by_name(user_lists, &["supplementary_groups"], &["group_gids"]);
    for user in &mut users {
        let name = user.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if let Some(fields) = fleet_fields_differ.get(name) {
            settle_user_fields(user, fields);
        }
    }
    let groups = merge_json_by_name(
        sections
            .iter()
            .filter_map(|s| s.as_ref().map(|s| &s.groups))
            .collect(),
        &["members"],
        &[],
    );
    let directory_users: BTreeSet<&str> = ownership
        .into_iter()
        .flat_map(OwnershipSection::directory_users)
        .map(AccountName::as_str)
        .collect();
    let directory_groups: BTreeSet<&str> = ownership
        .into_iter()
        .flat_map(OwnershipSection::directory_groups)
        .map(AccountName::as_str)
        .collect();
    let named_in = |names: &BTreeSet<&str>, v: &serde_json::Value| {
        v.get("name")
            .and_then(|n| n.as_str())
            .is_some_and(|n| names.contains(n))
    };
    let users = users
        .into_iter()
        .filter(|u| !named_in(&directory_users, u))
        .collect();
    fleet_fields_differ.retain(|name, _| !directory_users.contains(name.as_str()));
    let groups = groups
        .into_iter()
        .filter(|g| !named_in(&directory_groups, g))
        .collect();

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
        // A fleet carries no system account change: hosts that differ
        // have no one value to carry, so each is scanned on its own.
        system_users: Vec::new(),
        system_groups: Vec::new(),
        fleet_fields_differ,
    })
}

/// The shell a fleet user gets when its hosts' shells differ: no login.
const DIFFERING_SHELL: &str = "/usr/sbin/nologin";

/// The classification that goes with [`DIFFERING_SHELL`], as the
/// collector classifies a nologin shell.
const DIFFERING_CLASSIFICATION: &str = "non-interactive";

/// The directory a fleet user's home goes under when its hosts' homes
/// differ: `useradd`'s default.
const DEFAULT_HOME_ROOT: &str = "/home";

/// Each user name whose hosts disagree on a [`UserField`], with the
/// fields they disagree on. A user only one host has disagrees on
/// nothing, so a single host records none.
fn user_fields_differ(lists: &[&Vec<serde_json::Value>]) -> BTreeMap<String, BTreeSet<UserField>> {
    let mut by_name: BTreeMap<&str, Vec<&serde_json::Value>> = BTreeMap::new();
    for user in lists.iter().flat_map(|list| list.iter()) {
        let name = user.get("name").and_then(|n| n.as_str()).unwrap_or("");
        by_name.entry(name).or_default().push(user);
    }
    by_name
        .into_iter()
        .filter_map(|(name, entries)| {
            let (first, rest) = entries.split_first()?;
            let fields: BTreeSet<UserField> = UserField::ALL
                .into_iter()
                .filter(|&field| {
                    let value = field_value(first, field);
                    rest.iter().any(|other| field_value(other, field) != value)
                })
                .collect();
            (!fields.is_empty()).then(|| (name.to_string(), fields))
        })
        .collect()
}

/// The value `field` compares on one host's entry: each of its keys, a
/// missing key read as what the collector means by leaving it out (no
/// sudo, no keys, otherwise null), and the kept SSH keys in sorted order,
/// since the order of `authorized_keys` lines grants nothing.
fn field_value(user: &serde_json::Value, field: UserField) -> Vec<serde_json::Value> {
    field
        .keys()
        .iter()
        .map(|&key| {
            let missing = match key {
                "has_sudo" => serde_json::Value::Bool(false),
                "ssh_key_count" => serde_json::Value::from(0),
                "ssh_keys" => serde_json::Value::Array(Vec::new()),
                _ => serde_json::Value::Null,
            };
            let mut value = user.get(key).cloned().unwrap_or(missing);
            if let serde_json::Value::Array(items) = &mut value {
                items.sort_by_key(|item| item.to_string());
            }
            value
        })
        .collect()
}

/// Give a merged user entry the conservative value of each field its
/// hosts disagree on, the value that grants least:
///
/// - password: no hash and the choice `none`, so no host's hash ships for
///   every host's user, and no status the hosts did not share;
/// - shell: [`DIFFERING_SHELL`], classified [`DIFFERING_CLASSIFICATION`];
/// - home: `/home/<name>`, where `useradd` would put it;
/// - sudo: `has_sudo` false;
/// - SSH keys: no kept keys and a count of 0.
///
/// The collector's `classification_rationale` describes one host's
/// account, so it is dropped once any field differs.
fn settle_user_fields(user: &mut serde_json::Value, fields: &BTreeSet<UserField>) {
    let Some(entry) = user.as_object_mut() else {
        return;
    };
    let name = entry
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    for field in fields {
        match field {
            UserField::Password => {
                entry.remove("password_hash");
                entry.remove("password_status");
                entry.insert(
                    "password_choice".into(),
                    serde_json::to_value(UserPasswordChoice::None)
                        .expect("a unit variant serializes"),
                );
            }
            UserField::Shell => {
                entry.insert("shell".into(), DIFFERING_SHELL.into());
                entry.insert("classification".into(), DIFFERING_CLASSIFICATION.into());
            }
            UserField::Home => {
                entry.insert("home".into(), format!("{DEFAULT_HOME_ROOT}/{name}").into());
            }
            UserField::Sudo => {
                entry.insert("has_sudo".into(), false.into());
            }
            UserField::SshKeys => {
                entry.remove("ssh_keys");
                entry.insert("ssh_key_count".into(), 0.into());
            }
        }
    }
    if !fields.is_empty() {
        entry.remove("classification_rationale");
    }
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
    use crate::types::ReportAdvisory;

    #[test]
    fn test_package_merge_tracks_repo_conflict() {
        use crate::types::rpm::{PackageEntry, PackageState, RpmSection};

        let host_a_rpm = RpmSection {
            packages_added: vec![PackageEntry {
                name: "nginx".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
            0,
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
                disposition: Disposition::included(),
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
                0,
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
                0,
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
            0,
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
                    disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
            0,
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
                    disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
            0,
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
                    disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
            0,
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
                    disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
            0,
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
                disposition: Disposition::included(),
                ..Default::default()
            }],
            withheld: Vec::new(),
        };
        let host_c_cfg = ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/chrony.conf".into(),
                content: "server ntp2.example.com".into(),
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
                ..Default::default()
            },
            Observed::NotCaptured => ConfigFileEntry {
                path: UNCAPTURED_PATH.into(),
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::ContentNotCaptured,
                        UNCAPTURED_RATIONALE,
                    )),
                },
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
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
            0,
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
        // remote_url is no part of the identity, so these are one entry, and
        // the entry records that the hosts hold different ones.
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
        assert!(agg.hosts_differ(), "the row says that its remotes differ");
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
    fn nonrpm_aggregate_identity_key_composite() {
        use crate::types::nonrpm::NonRpmItem;

        let item = NonRpmItem {
            name: "requests".to_string(),
            path: "/opt/myapp/venv".to_string(),
            method: "python venv".to_string(),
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
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
                disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
                    disposition: Disposition::included(),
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
                }
                results.push(merged.items);
            }
            assert_eq!(results[0], results[1], "host order changes nothing");
        }
    }

    /// A program no package owns is one row for the fleet: the scan records
    /// nothing about it but where it is.
    #[test]
    fn one_program_on_two_hosts_is_one_nonrpm_row() {
        use crate::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        let host = || {
            Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: "opt/app/bin/server".into(),
                    name: "server".into(),
                    method: crate::util::METHOD_ELF_BINARY.into(),
                    confidence: "high".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
        };
        let merged = merge_nonrpm_sections(
            vec![host(), host()],
            2,
            &["host-a".into(), "host-b".into()],
            &crate::aggregate::merge::ClassPaths::default(),
        )
        .unwrap();
        assert_eq!(merged.items.len(), 1);
        assert_eq!(merged.items[0].aggregate.as_ref().unwrap().count, 2);
    }

    #[test]
    fn nonrpm_non_language_items_different_metadata_produce_different_variants() {
        use crate::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};

        // Two hosts have the same path with different content. Packages is
        // empty on both, so only the content tells them apart.
        let host_a = NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/bin/server".into(),
                name: "server".into(),
                method: "binary".into(),
                content: "a".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let host_b = NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/bin/server".into(),
                name: "server".into(),
                method: "binary".into(),
                content: "b".into(),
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
        // produce 2 entries (one per content), not silently collapse to 1.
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

    /// One host's local user `alice`, as the collector writes the entry,
    /// with `edits` applied: a value sets the key, `None` removes it.
    fn alice(edits: &[(&str, Option<serde_json::Value>)]) -> serde_json::Value {
        let mut user = serde_json::json!({
            "name": "alice",
            "uid": 1000,
            "gid": 1000,
            "shell": "/bin/bash",
            "home": "/home/alice",
            "include": true,
            "classification": "interactive",
            "classification_rationale": "shell=bash, home=/home/alice",
            "password_status": "password_set",
            "password_choice": "none",
            "has_sudo": true,
            "has_subuid": false,
            "ssh_key_count": 1,
            "supplementary_groups": [],
            "primary_group": "alice",
            "group_gids": {"alice": 1000},
        });
        let map = user.as_object_mut().expect("an object");
        for (key, value) in edits {
            match value {
                Some(value) => map.insert((*key).to_string(), value.clone()),
                None => map.remove(*key),
            };
        }
        user
    }

    /// The users section of hosts holding these entries, merged in order.
    fn merge_users(hosts: Vec<serde_json::Value>) -> UserGroupSection {
        let names: Vec<String> = (0..hosts.len()).map(|i| format!("host{i}")).collect();
        let sections = hosts
            .into_iter()
            .map(|user| {
                Some(UserGroupSection {
                    users: vec![user],
                    ..Default::default()
                })
            })
            .collect();
        merge_usersgroups_sections(sections, names.len(), &names, None).expect("a merged section")
    }

    /// Each field the users merge compares: hosts that agree keep their
    /// value; hosts that disagree get the value that grants least,
    /// whichever host sorts first, and the field is recorded for the
    /// fleet notice. A user one host has, or a fleet of one, records
    /// nothing.
    #[test]
    fn users_merge_settles_each_field_its_hosts_disagree_on() {
        use crate::types::users::UserField::{self, Home, Password, Shell, SshKeys, Sudo};
        use serde_json::json;
        type Edits = Vec<(&'static str, Option<serde_json::Value>)>;
        const H1: &str = "$6$one$aaaa";
        const H2: &str = "$6$two$bbbb";
        const K1: &str = "ssh-ed25519 AAAAone alice@a";
        const K2: &str = "ssh-ed25519 AAAAtwo alice@b";
        let set = |key: &'static str, value: serde_json::Value| (key, Some(value));
        let hash = |h: &str| -> Edits {
            vec![
                set("password_hash", json!(h)),
                set("password_choice", json!("preserve")),
            ]
        };
        let locked: Edits = vec![set("password_status", json!("locked"))];
        let no_password: Edits = vec![
            set("password_choice", json!("none")),
            ("password_hash", None),
            ("password_status", None),
        ];
        let no_keys: Edits = vec![set("ssh_key_count", json!(0)), ("ssh_keys", None)];
        let cases: Vec<(&str, Vec<Edits>, Vec<UserField>, Edits)> = vec![
            (
                "every field agrees",
                vec![vec![], vec![]],
                vec![],
                vec![
                    set("shell", json!("/bin/bash")),
                    set(
                        "classification_rationale",
                        json!("shell=bash, home=/home/alice"),
                    ),
                ],
            ),
            (
                "one hash on both hosts",
                vec![hash(H1), hash(H1)],
                vec![],
                hash(H1),
            ),
            (
                "locked, then a hash",
                vec![locked.clone(), hash(H1)],
                vec![Password],
                no_password.clone(),
            ),
            (
                "a hash, then locked",
                vec![hash(H1), locked.clone()],
                vec![Password],
                no_password.clone(),
            ),
            (
                "two different hashes",
                vec![hash(H1), hash(H2)],
                vec![Password],
                no_password.clone(),
            ),
            (
                "shell",
                vec![vec![], vec![set("shell", json!("/bin/zsh"))]],
                vec![Shell],
                vec![
                    set("shell", json!("/usr/sbin/nologin")),
                    set("classification", json!("non-interactive")),
                    ("classification_rationale", None),
                ],
            ),
            (
                "home, neither host's the default",
                vec![
                    vec![set("home", json!("/opt/alice"))],
                    vec![set("home", json!("/srv/alice"))],
                ],
                vec![Home],
                vec![set("home", json!("/home/alice"))],
            ),
            (
                "sudo",
                vec![vec![], vec![set("has_sudo", json!(false))]],
                vec![Sudo],
                vec![set("has_sudo", json!(false))],
            ),
            (
                "key count",
                vec![vec![], vec![set("ssh_key_count", json!(2))]],
                vec![SshKeys],
                no_keys.clone(),
            ),
            (
                "kept keys",
                vec![
                    vec![set("ssh_keys", json!([K1]))],
                    vec![set("ssh_keys", json!([K2]))],
                ],
                vec![SshKeys],
                no_keys.clone(),
            ),
            (
                "keys kept on one host only",
                vec![vec![set("ssh_keys", json!([K1]))], vec![]],
                vec![SshKeys],
                no_keys.clone(),
            ),
            (
                "the same kept keys in another order",
                vec![
                    vec![
                        set("ssh_key_count", json!(2)),
                        set("ssh_keys", json!([K1, K2])),
                    ],
                    vec![
                        set("ssh_key_count", json!(2)),
                        set("ssh_keys", json!([K2, K1])),
                    ],
                ],
                vec![],
                vec![set("ssh_keys", json!([K1, K2]))],
            ),
            (
                "no authorized_keys file, and one with no keys",
                vec![
                    vec![("ssh_key_count", None)],
                    vec![set("ssh_key_count", json!(0))],
                ],
                vec![],
                vec![],
            ),
            (
                "several fields at once",
                vec![
                    vec![
                        set("shell", json!("/bin/zsh")),
                        set("has_sudo", json!(false)),
                    ],
                    hash(H1),
                ],
                vec![Password, Shell, Sudo],
                vec![
                    ("password_hash", None),
                    set("shell", json!("/usr/sbin/nologin")),
                    set("has_sudo", json!(false)),
                    set("uid", json!(1000)),
                ],
            ),
            ("a fleet of one", vec![hash(H1)], vec![], hash(H1)),
        ];
        for (case, hosts, differ, expect) in &cases {
            let merged = merge_users(hosts.iter().map(|edits| alice(edits)).collect());
            let recorded: Vec<UserField> = merged
                .fleet_fields_differ
                .get("alice")
                .map(|fields| fields.iter().copied().collect())
                .unwrap_or_default();
            assert_eq!(&recorded, differ, "{case}");
            assert_eq!(merged.users.len(), 1, "{case}");
            for (key, value) in expect {
                assert_eq!(merged.users[0].get(*key), value.as_ref(), "{case}: {key}");
            }
        }

        // A user only one of two hosts has disagrees with no one.
        let names = ["host0".to_string(), "host1".to_string()];
        let only_one = merge_usersgroups_sections(
            vec![
                Some(UserGroupSection {
                    users: vec![alice(&hash(H1))],
                    ..Default::default()
                }),
                Some(UserGroupSection::default()),
            ],
            2,
            &names,
            None,
        )
        .expect("a merged section");
        assert!(only_one.fleet_fields_differ.is_empty());
        assert_eq!(only_one.users[0]["password_hash"], json!(H1));
    }
}
