use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Json;
use inspectah_core::aggregate::advisories::{advisories_by_item, item_advisories};
use inspectah_core::aggregate::merge::AggregateMergeable;
use inspectah_core::aggregate::{ItemKey, RowKind, host_count_zone};
use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::redaction::{URL_CREDENTIAL_MASK, holds_redaction_token};
use inspectah_core::rpm_header::scanned_evr;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::aggregate::{
    AggregatePrevalence, ComparisonNote, PrevalenceZone, ReasonHosts, ValueEntry, VariantDetail,
    VariantSelection, VersionNote, WithheldCause,
};
use inspectah_core::types::config::ConfigWarning;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::finding::{Bucket, bucket};
use inspectah_core::types::kernelboot::{
    ArgumentSelection, ArgumentValue, argument_text, value_writable,
};
use inspectah_core::types::machine_state::OverrideLevel;
use inspectah_core::types::nonrpm::{
    FileType, LanguageMethod, NonRpmEcosystem, NonRpmIdentity, NonRpmItem, PayloadRedaction,
    UnmanagedFile,
};
use inspectah_core::types::redaction::RedactionKind;
use inspectah_core::types::scheduled::{CronJob, Crontab, CrontabProblem};
use inspectah_core::types::selinux::{FcontextFileType, FcontextRule, FcontextValue};
use inspectah_core::types::storage::FstabEntry;
use inspectah_pipeline::classify::{
    TriageBucket, TriageReason, TriageTag, UNRESOLVED_REDACTION_HINT,
};
use inspectah_pipeline::render::compose::compose_content;
use inspectah_refine::aggregate::variant_ops::value_option_hash;
use inspectah_refine::classify::{classify_containers, classify_services, classify_tuned};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{AggregateContext, ContentHash, ItemId};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::handlers::AppState;
use crate::package_rpm::PackageRpm;
use crate::sysctl_view::project_sysctl;
use crate::web_types::{SysctlViewDto, ValueOrigin, ValueUnavailable};

/// A fleet row's override level is read for a fleet's snapshot (spec
/// § 3.2 rule 2): a `machine_state` reason on a member that names the
/// machine is at `warn` whatever the member's own level.
const FLEET: bool = true;

// ---------------------------------------------------------------------------
// DTOs — presentation-layer types for the aggregate view JSON response
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateViewResponse {
    pub generation: u64,
    /// The outcome of the session's last save, as of this view (autosave
    /// spec § 2.3).
    pub autosave: inspectah_refine::autosave::AutosaveState,
    pub can_undo: bool,
    pub can_redo: bool,
    pub containerfile_preview: String,
    pub session_is_sensitive: bool,
    pub summary: AggregateSummary,
    pub sections: Vec<AggregateSection>,
    /// Every slug `POST /api/batch-toggle/{slug}` accepts, with the number
    /// of items its "Exclude all" would exclude, as the single-host view
    /// sends it (`ViewResponse::batch_exclude_targets`).
    pub batch_exclude_targets: BTreeMap<String, usize>,
    /// Each section's rows counted by core's `bucket`, keyed by the
    /// section's `id` (spec § 3.3, § 9.2). Every section in `sections`
    /// has an entry.
    pub stats: BTreeMap<String, AggregateSectionStats>,
    /// The fleet's SELinux file-context rules, read-only (spec § 6.8,
    /// § 9.2): one row per rule key with its values and their hosts, and
    /// one per line the parser could not place.
    pub fcontext_rules: Vec<AggregateFcontextRow>,
    pub repo_groups: Vec<crate::handlers::RepoGroupInfo>,
    /// Each repo file whose hosts hold more than one version, with its
    /// versions and their hosts (spec § 9.2, decision 9): the picker its
    /// repo group's detail shows. Every other repo file is absent.
    pub repo_files: Vec<AggregateRepoFile>,
    pub repo_conflict_count: usize,
    /// The read-only sysctl panel; always `Aggregate` on a fleet.
    pub sysctl: SysctlViewDto,
    /// One row per class path, as `adapter::machine_state_rows` builds it.
    pub machine_state: Vec<crate::web_types::MachineStateRowDto>,
    /// The owed provisioning steps, as the export lists them.
    pub machine_state_steps: Vec<crate::web_types::ProvisioningStepDto>,
    /// The class entries the next export's `x-export-warnings` carries.
    pub machine_state_notices: Vec<inspectah_pipeline::export_warning::ExportWarning>,
    /// As the single-host view sends it, when any host's scan left the
    /// certificate out. Absent when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub default_certificate_left_out: bool,
    /// The accounts whose ids differ across the hosts (spec § 9.2,
    /// "Accounts"), users then groups, each by name. Empty when there is
    /// none; then the view sends no `users_groups` section.
    pub users_groups: Vec<FleetAccountDto>,
    /// Packages the export leaves out as not carried, as the single-host
    /// view sends them (spec § 10, "Not carried"): the same rows, in the
    /// order of the export's `# Not carried` block.
    pub not_carried_packages: Vec<inspectah_refine::projection::NotCarriedRow>,
    /// The `notice` the export's `x-export-warnings` header will carry for
    /// the rows with `owns_enabled_unit`, or `null`, as on a single host.
    pub not_carried_notice: Option<inspectah_pipeline::export_warning::ExportWarning>,
    /// The carried tmpfiles.d lines naming a user or group the image does
    /// not create, as the single-host view sends them. Absent when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tmpfiles_missing_owners: Vec<inspectah_pipeline::render::tmpfiles_accounts::MissingOwner>,
}

/// An account whose ids differ across a fleet's hosts, or that the
/// collision rule left unpinned (spec § 6.10, § 9.2).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetAccountDto {
    pub namespace: inspectah_core::aggregate::notices::AccountNamespace,
    pub name: inspectah_core::types::account_name::AccountName,
    /// The id the image creates it with; `null` when no id was left to
    /// pin it to.
    pub pinned_id: Option<u32>,
    /// Every id other than the pinned one, with the hosts that hold it.
    pub other_ids: Vec<inspectah_core::types::advisory::IdHosts>,
    /// The directories recorded as the account's, sorted.
    pub directories: Vec<String>,
    /// `directory` when the merged ownership resolves it as a directory
    /// account (decision 16), else `local_files`.
    pub source: inspectah_core::types::ownership::AccountSource,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateSummary {
    pub host_count: usize,
    /// Every item whose hosts hold more than one version and that offers a
    /// picker: the items the operator reviews. A value typed or edited
    /// here adds no item.
    pub actionable_variant_items: Vec<ActionableVariantItem>,
    /// How many rows have variants and offer no variant picker, by section
    /// id; a section with none is absent (spec § 3.3: "informational" has
    /// one meaning, a bucket).
    pub variants_without_picker: BTreeMap<String, usize>,
    pub leaf_authority_hosts: Option<u32>,
    pub leaf_total_hosts: Option<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionableVariantItem {
    pub item_id: ItemId,
    pub section_id: String,
    /// The hashes of the versions the hosts hold, sorted. A review mark is
    /// good for exactly these versions.
    pub versions: Vec<String>,
    /// Whether the operator picked or edited this item's version, by the
    /// steps in effect: an undo takes it back.
    pub picked: bool,
}

/// One section's rows by bucket (spec § 3.3): `included + excluded +
/// informational == total`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateSectionStats {
    pub total: usize,
    pub included: usize,
    pub excluded: usize,
    pub informational: usize,
}

impl AggregateSectionStats {
    /// Count `dispositions` by core's `bucket`.
    fn of<'a>(dispositions: impl Iterator<Item = &'a Disposition>) -> Self {
        let mut stats = Self::default();
        for disposition in dispositions {
            stats.total += 1;
            match bucket(disposition) {
                Bucket::Included => stats.included += 1,
                Bucket::Excluded => stats.excluded += 1,
                Bucket::Informational => stats.informational += 1,
            }
        }
        stats
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateSection {
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zones: Option<AggregateZones>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<AggregateItem>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateZones {
    pub consensus: AggregateZoneGroup,
    pub near_consensus: AggregateZoneGroup,
    pub divergent: AggregateZoneGroup,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateZoneGroup {
    pub items: Vec<AggregateItem>,
    pub count: usize,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoSourceEntryDto {
    pub repo: String,
    pub host_count: usize,
}

/// One fleet row (spec § 9.2): its decision, its override level, its
/// carry advisories as wire keys with typed fields, and its host counts.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateItem {
    pub item_id: ItemId,
    /// The row's decision, as the projected snapshot holds it.
    pub disposition: Disposition,
    /// How an include is offered, read for a fleet (spec § 3.2 rule 2).
    pub level: OverrideLevel,
    /// The row's carry advisories: the row kind's own (a unit's, a full
    /// shadow), the fleet winner's (`tied_winner`, `minority_winner`,
    /// `payload_differs`, `content_not_read`) and its path's ownership
    /// ones (spec § 6.13).
    pub advisories: Vec<CarryAdvisory>,
    pub triage: AggregateTriageDto,
    /// The one home for the row's host counts (spec § 9.2).
    pub prevalence: AggregatePrevalenceDto,
    /// Why the hosts may still differ, on a row more than one host has and
    /// no difference is known of. Absent on every other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_note: Option<ComparisonNote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variants: Option<AggregateVariants>,
    /// Why the row offers no choice of its versions: a compose file whose
    /// configuration row decides. Absent on every other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_note: Option<VersionNote>,
    pub source_repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_conflict: Option<Vec<RepoSourceEntryDto>>,
    /// Per-row metadata of the sections that have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_metadata: Option<SectionMetadata>,
    /// The payload the row's variants or values are compared by: the
    /// package lists of a language environment's variants, the metadata
    /// of an unmanaged file's, or the values a fleet's hosts hold for a
    /// row that keeps one value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_payload: Option<VariantPayload>,
    /// A Configuration row's shadow, as the single-host view's config row
    /// carries it, copied from the row's variants: `"repositories"` when
    /// the repo toggle decides the file (an entry of `rpm.repo_files` or
    /// `rpm.gpg_keys` is at its destination), so the row is read-only
    /// inventory and offers no include, variant or edit control, which the
    /// server refuses; `"units"` when a `units.drop_ins` entry
    /// materializes it. Absent on every other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<inspectah_core::types::config::ConfigShadow>,
    /// Why the export does not copy a Containers row's included quadlet
    /// unit, as the single-host quadlet row carries it (containerfile
    /// simplification spec § 7.5). Absent on every other row, and when the
    /// unit is copied or the row is excluded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withheld: Option<inspectah_refine::projection::WithheldView>,
    /// A Packages row's RPM, for a package the export cannot install from a
    /// repo, included or not ([`PackageRpm`]). Absent on every other row.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repoless_annotation: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub repoless_cached: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub uploaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploaded_version: Option<String>,
    /// The version in the fleet's one record of the package, sent with
    /// `uploaded_version` for the row to compare the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scanned_version: Option<String>,
}

impl AggregateItem {
    /// A row with no variants, payload, metadata, repo or shadow. Its
    /// `triage.zone` is always [`row_zone`]'s.
    fn new(
        item_id: ItemId,
        disposition: &Disposition,
        advisories: Vec<CarryAdvisory>,
        triage: AggregateTriageDto,
        copies: HostCopies,
        fp: Option<&AggregatePrevalence>,
        ctx: &AggregateContext,
    ) -> Self {
        let known_to_differ = hosts_known_to_differ(copies, &advisories, fp);
        let triage = AggregateTriageDto {
            zone: row_zone(&item_id, known_to_differ, fp, ctx),
            ..triage
        };
        let comparison_note = match copies {
            HostCopies::MayDiffer(note)
                if !known_to_differ && fp.is_some_and(|fp| fp.count > 1) =>
            {
                Some(note)
            }
            _ => None,
        };
        Self {
            item_id,
            level: disposition.level(FLEET),
            disposition: disposition.clone(),
            advisories,
            triage,
            prevalence: aggregate_prevalence_dto(fp, ctx),
            comparison_note,
            variants: None,
            version_note: None,
            source_repo: String::new(),
            repo_conflict: None,
            section_metadata: None,
            variant_payload: None,
            shadowed_by: None,
            withheld: None,
            repoless_annotation: String::new(),
            repoless_cached: false,
            uploaded: false,
            uploaded_version: None,
            scanned_version: None,
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// What is known of whether a row's hosts hold the same thing, beyond what
/// the merge recorded in the row's own prevalence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostCopies {
    /// The merge compared what the hosts hold, so the row's prevalence
    /// says whether they differ.
    Compared,
    /// The hosts hold different things, and something other than the row's
    /// prevalence says so.
    Differ,
    /// The snapshot does not hold all that would tell the hosts' copies
    /// apart, so a row with no recorded difference carries the note.
    MayDiffer(ComparisonNote),
}

const NOT_FULLY_COMPARED: HostCopies = HostCopies::MayDiffer(ComparisonNote::NotFullyCompared {});
const REDACTED: HostCopies = HostCopies::MayDiffer(ComparisonNote::RedactedValuesMayDiffer {});

/// The path every mount's finding is recorded at.
const FSTAB_PATH: &str = "/etc/fstab";

/// Whether the row's hosts are known to hold more than one version or
/// state of it, or to give its file different owners or modes.
fn hosts_known_to_differ(
    copies: HostCopies,
    advisories: &[CarryAdvisory],
    fp: Option<&AggregatePrevalence>,
) -> bool {
    copies == HostCopies::Differ
        || fp.is_some_and(AggregatePrevalence::hosts_differ)
        || advisories.iter().any(|a| {
            matches!(
                a,
                CarryAdvisory::OwnershipDiffers { .. }
                    | CarryAdvisory::NarrowerModeElsewhere { .. }
            )
        })
}

/// The one rule that places a fleet row in a group: the first group when
/// its hosts are known to differ, whichever version is selected, otherwise
/// the group of its host count. `None` where the page draws no groups: a
/// fleet of two, and the System Tuning rows, which are one list. `fp` is
/// what the scans recorded ([`recorded_prevalence`]); a row with none is
/// known on no host, so it is in the first group, which starts open.
///
/// A package goes by its host count alone, as its triage bucket does.
fn row_zone(
    item_id: &ItemId,
    known_to_differ: bool,
    fp: Option<&AggregatePrevalence>,
    ctx: &AggregateContext,
) -> Option<PrevalenceZone> {
    if !ctx.zones_active {
        return None;
    }
    match item_id {
        ItemId::TunedSelection | ItemId::KernelArgument { .. } => None,
        ItemId::Package { .. } => Some(fp.map_or(PrevalenceZone::Divergent, host_count_zone)),
        _ if known_to_differ => Some(PrevalenceZone::Divergent),
        _ => Some(fp.map_or(PrevalenceZone::Divergent, host_count_zone)),
    }
}

/// What the scans recorded of the item `entries` are the versions of. A
/// version the operator wrote has no prevalence, and every version the
/// hosts hold says whether they differ and how many have the item, so the
/// answer does not depend on which version is selected.
fn recorded_prevalence<'a>(
    entries: impl IntoIterator<Item = &'a Option<AggregatePrevalence>>,
) -> Option<&'a AggregatePrevalence> {
    entries.into_iter().find_map(Option::as_ref)
}

/// The paths redaction replaced or removed a value at, as the snapshot's
/// findings record them. A scan run with `--no-redaction` has none, and a
/// value it kept or only flagged was compared.
struct ReplacedValues(BTreeSet<Destination>);

impl ReplacedValues {
    fn new(snap: &InspectionSnapshot) -> Self {
        let replaced = snap.redactions.iter().filter(|f| match f.kind {
            RedactionKind::Inline | RedactionKind::Removed | RedactionKind::Excluded => true,
            RedactionKind::Flagged | RedactionKind::Kept => false,
        });
        Self(replaced.filter_map(|f| Self::key(&f.path)).collect())
    }

    /// `path` as a destination. A compose file and a personal crontab are
    /// recorded relative to the host's root.
    fn key(path: &str) -> Option<Destination> {
        Destination::new(&format!("/{}", path.trim_start_matches('/'))).ok()
    }

    fn at(&self, path: &str) -> bool {
        Self::key(path).is_some_and(|p| self.0.contains(&p))
    }

    /// The copies of the file at `path`, whose stored text was compared.
    fn text_copies(&self, path: &str) -> HostCopies {
        if self.at(path) {
            REDACTED
        } else {
            HostCopies::Compared
        }
    }

    /// What the configuration rows say of a file another section lists
    /// without its text (a cron file, a NetworkManager connection) and
    /// finds on `on` hosts: whether the hosts that hold the configuration
    /// file differ, or that its text is not known on every one of `on`.
    fn config_copies(
        &self,
        snap: &InspectionSnapshot,
        path: &str,
        on: Option<&AggregatePrevalence>,
    ) -> HostCopies {
        let entry = snap
            .config
            .iter()
            .flat_map(|c| &c.files)
            .find(|f| f.path == path && f.aggregate.is_some());
        match (entry.and_then(|e| e.aggregate.as_ref()), on) {
            (Some(config), _) if config.hosts_differ() => HostCopies::Differ,
            (Some(config), Some(on))
                if config.count == on.count && entry.is_some_and(|e| e.content_captured()) =>
            {
                self.text_copies(path)
            }
            _ => NOT_FULLY_COMPARED,
        }
    }

    /// A mount's. Its findings name `/etc/fstab`, which every mount shares,
    /// so the placeholder in its own fields says which mount held the value.
    fn fstab_copies(&self, entry: &FstabEntry) -> HostCopies {
        let replaced = [&entry.device, &entry.options]
            .into_iter()
            .any(|text| holds_redaction_token(text.bytes()) || text.contains(URL_CREDENTIAL_MASK));
        if replaced {
            self.text_copies(FSTAB_PATH)
        } else {
            HostCopies::Compared
        }
    }

    /// A scheduled task row's: a personal crontab holds its text, or that
    /// the hosts' texts differ, or why it has none; a cron file under
    /// `/etc` is its configuration row's.
    fn cron_copies(&self, snap: &InspectionSnapshot, cron: &CronJob) -> HostCopies {
        match &cron.crontab {
            Some(Crontab::Text(_)) => self.text_copies(&cron.path),
            Some(Crontab::NotCarried(CrontabProblem::HostsDiffer)) => HostCopies::Differ,
            Some(Crontab::NotCarried(_)) => NOT_FULLY_COMPARED,
            None => self.config_copies(snap, &cron.path, cron.aggregate.as_ref()),
        }
    }

    /// A non-RPM item's: a language environment is compared by its
    /// packages, whose versions and manifests can hold a credential, and
    /// any other item by its name, method and version, which two builds of
    /// one program share.
    fn non_rpm_copies(&self, item: &NonRpmItem) -> HostCopies {
        if item.packages.is_empty() {
            return NOT_FULLY_COMPARED;
        }
        let dir = item.path.trim_end_matches('/');
        let mut manifests = item.manifest_files.keys();
        if self.at(&item.path) || manifests.any(|name| self.at(&format!("{dir}/{name}"))) {
            REDACTED
        } else {
            HostCopies::Compared
        }
    }
}

/// An unmanaged file's: one with a digest, or a link with its target, is
/// compared by it. Any other records only why nothing ships.
fn unmanaged_copies(file: &UnmanagedFile) -> HostCopies {
    if file.payload_redaction == PayloadRedaction::Redacted {
        return REDACTED;
    }
    let link = file.file_type == FileType::Symlink && file.payload_redaction.is_unchanged();
    if link || !file.content_hash.is_empty() {
        HostCopies::Compared
    } else {
        NOT_FULLY_COMPARED
    }
}

/// The row's triage: a triage key, not its exclusion reason, which is
/// `disposition.reason` (spec § 9.2).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateTriageDto {
    pub bucket: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<PrevalenceZone>,
}

/// The prevalence contract (spec § 9.2): `count`, the hosts where the
/// item is present, of `total`; how many included it, how many of those
/// by an edit, and how many made no decision; for a package, how many
/// hold it explicitly; and the hosts per exclusion reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregatePrevalenceDto {
    pub count: u32,
    pub total: u32,
    pub included_on: u32,
    pub edited_on: u32,
    pub no_decision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_on: Option<u32>,
    pub reasons: Vec<ReasonHosts>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateVariants {
    pub count: usize,
    /// The selected option's hash; empty when no option is selected (a
    /// fleet item can have no selected variant).
    pub selected: String,
    pub options: Vec<AggregateVariantOption>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateVariantOption {
    pub hash: String,
    /// A value option's display text (spec § 9.2): the target's name for
    /// the default target, the profile's name for the tuned profile. Not
    /// the stored value, which `hash` covers. Absent on a content option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub hosts: Vec<String>,
    pub host_count: usize,
    pub selected: bool,
    /// On a kernel argument value the operator typed, which no host holds
    /// (kernel argument rows spec § 6.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<ValueOrigin>,
    /// On a kernel argument value that cannot be selected, with why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<ValueUnavailable>,
}

/// A row's section-specific metadata, by the kind of row.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SectionMetadata {
    LanguageEnv(LanguagePackageMetadata),
    UnmanagedFile(UnmanagedFileMetadata),
}

/// A row's variant or value payload, by the kind of row.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VariantPayload {
    LanguageEnv(LanguagePackageVariantPayload),
    UnmanagedFile(UnmanagedFileVariantPayload),
    /// A unit's state row (spec § 6.4): the state the fleet keeps, with
    /// its hosts, and each other state with its own hosts.
    UnitState(UnitStatePayload),
    /// A row merged to one representative payload with no picker (spec
    /// § 6.8: a cron job, a flatpak, an SELinux port label) whose hosts
    /// hold more than one: the hosts of the kept payload and the others.
    Payloads(PayloadHosts),
}

/// The hosts of a row merged to one representative payload: those that
/// hold the kept payload, those that hold another, and how many hosts
/// hold each other payload, in the merge's rank order. The merge keeps no
/// host list per other payload, so the other hosts are one list.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadHosts {
    pub kept_hosts: Vec<String>,
    pub other_hosts: Vec<String>,
    pub other_counts: Vec<u32>,
}

/// A fleet unit state row's payload: the winning state and its hosts,
/// and each other state with its hosts, in the merge's rank order.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitStatePayload {
    pub state: inspectah_core::types::units::UnitState,
    pub kept_hosts: Vec<String>,
    pub other_states: Vec<inspectah_core::types::units::UnitStateHosts>,
}

impl PayloadHosts {
    /// The hosts of `fp`'s payloads, when they hold more than one.
    fn differing(fp: Option<&AggregatePrevalence>) -> Option<Self> {
        let fp = fp?;
        let kept = fp.payload_hosts.as_ref()?;
        Some(Self::of(fp, kept))
    }

    /// The hosts of `fp`'s payloads, `kept` holding the kept one.
    fn of(fp: &AggregatePrevalence, kept: &[String]) -> Self {
        Self {
            kept_hosts: kept.to_vec(),
            other_hosts: fp
                .hosts
                .iter()
                .filter(|h| !kept.contains(h))
                .cloned()
                .collect(),
            other_counts: fp.other_payload_counts.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// DTOs — per-section metadata (AggregateItem.section_metadata)
// ---------------------------------------------------------------------------

/// Per-item metadata for language package aggregate rows.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguagePackageMetadata {
    /// Ecosystem identifier (pip, npm, gem).
    pub ecosystem: String,
    /// Confidence level (high, medium, low).
    pub confidence: String,
    /// Number of packages in this environment.
    pub package_count: usize,
    /// Manifest file basis (e.g., "requirements.txt", "package-lock.json").
    /// Deterministic: priority order requirements.txt > package-lock.json >
    /// Gemfile.lock > first key (sorted for stability).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_basis: Option<String>,
    /// Full package list for detail pane rendering.
    pub packages: Vec<LanguagePackageDto>,
}

/// One package of a language environment, with the single-host field
/// names (spec § 9.2).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguagePackageDto {
    pub name: String,
    pub detected_version: String,
    pub pinned: bool,
}

impl LanguagePackageDto {
    fn of(p: &inspectah_core::types::nonrpm::LanguagePackage) -> Self {
        Self {
            name: p.name.clone(),
            detected_version: p.version.clone(),
            pinned: p.pinned,
        }
    }
}

/// Per-item metadata for unmanaged file aggregate rows.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnmanagedFileMetadata {
    /// Detected file type (elf_binary, jar, script, etc.).
    pub file_type: String,
    /// File size in bytes.
    pub size: u64,
    /// True if path is under /var (persistence warning).
    pub under_var: bool,
    /// Provenance detail for the detail pane.
    pub provenance: UnmanagedFileProvenanceDto,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnmanagedFileProvenanceDto {
    pub last_modified: u64,
    pub uid: u32,
    pub gid: u32,
    pub permissions: String,
    pub writable_mount: bool,
    pub mutability: bool,
    pub service_working_dir: bool,
}

// ---------------------------------------------------------------------------
// DTOs — variant payloads (AggregateItem.variant_payload)
// ---------------------------------------------------------------------------

/// Variant payload for language packages — package-list diff inputs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguagePackageVariantPayload {
    /// Per-variant package lists for diff rendering.
    pub variant_packages: Vec<VariantPackageList>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariantPackageList {
    pub content_hash: String,
    pub hosts: Vec<String>,
    pub host_count: usize,
    pub selected: bool,
    pub packages: Vec<LanguagePackageDto>,
}

/// Variant payload for unmanaged files — metadata comparison inputs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnmanagedFileVariantPayload {
    /// Per-variant metadata for comparison rendering: one entry per
    /// selectable variant, each with the digest of the bytes it ships.
    pub variant_metadata: Vec<VariantFileMetadata>,
    /// The observations at the path whose export ships no bytes (a
    /// symlink, a withheld payload), so they have no digest and are no
    /// variant a selection can name. Absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unshipped: Vec<UnshippedFileObservation>,
}

/// An observation of an unmanaged file whose export ships no bytes, with
/// the hosts it was seen on.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnshippedFileObservation {
    /// Detected file type, in wire form (`symlink`, `config`, ...).
    pub file_type: String,
    pub hosts: Vec<String>,
    pub host_count: usize,
    /// The observation the path keeps: on a path where no entry is
    /// offered, the winner, which carries the path's disposition and,
    /// when it is a link and included, ships (spec § 6.2).
    pub selected: bool,
    /// What the entry holds, by the field spec § 6.2 compares it on: a
    /// link's target, why its payload is withheld, or that no input held
    /// its bytes. A catalog message (`link_to`, `payload_withheld`,
    /// `payload_not_in_inputs`).
    pub entry: VariantDetail,
}

/// What an unmanaged entry that is not offered holds, by "What is
/// compared" (spec § 6.2): a key whose bytes no input held, a link by its
/// target, or a payload withheld with its cause.
fn observed_entry(f: &inspectah_core::types::nonrpm::UnmanagedFile) -> VariantDetail {
    use inspectah_core::types::nonrpm::{FileType, PayloadRedaction, UncheckedPayload};
    let cause = match f.payload_redaction {
        PayloadRedaction::LinkTargetCredential => Some(WithheldCause::LinkTargetCredential),
        PayloadRedaction::Withheld(UncheckedPayload::NotUtf8) => Some(WithheldCause::NotUtf8),
        PayloadRedaction::Withheld(UncheckedPayload::TooLarge) => Some(WithheldCause::TooLarge),
        PayloadRedaction::Withheld(UncheckedPayload::ChangedSinceScan) => {
            Some(WithheldCause::ChangedSinceScan)
        }
        PayloadRedaction::Unchanged | PayloadRedaction::Redacted => None,
    };
    match cause {
        Some(cause) => VariantDetail::PayloadWithheld { cause },
        None if f.payload_not_in_inputs() => VariantDetail::PayloadNotInInputs {},
        None if f.file_type == FileType::Symlink => VariantDetail::LinkTo {
            target: f.link_target.clone(),
        },
        None => VariantDetail::PayloadWithheld {
            cause: WithheldCause::NotWritten,
        },
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariantFileMetadata {
    pub content_hash: String,
    pub hosts: Vec<String>,
    pub host_count: usize,
    pub selected: bool,
    pub size: u64,
    pub last_modified: u64,
}

/// A repo file whose hosts hold more than one version (spec § 9.2): its
/// id for the variant ops and the diff, and its versions.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateRepoFile {
    pub item_id: ItemId,
    pub variants: AggregateVariants,
}

// ---------------------------------------------------------------------------
// DTOs — read-only fleet lists
// ---------------------------------------------------------------------------

/// One SELinux file-context row of a fleet (spec § 6.8, § 9.2).
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AggregateFcontextRow {
    /// A `Label`, `Unlabel` or `Equivalence` rule key, which its
    /// `item_id` switches (the override of § 6.8). Boxed: a rule row is
    /// far larger than an unparsed line.
    Rule(Box<AggregateFcontextRule>),
    /// A line the parser could not place: informational and read-only,
    /// with no id, its raw text and the hosts that hold it.
    Unparsed { raw: String, hosts: Vec<String> },
}

/// One file-context rule key across a fleet.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateFcontextRule {
    /// The rule's id, `FcontextRule { key }`, which `SetInclude` names.
    pub item_id: ItemId,
    /// A label or unlabel rule's file spec, or an equivalence's subject.
    pub subject: String,
    /// A label or unlabel rule's file type; absent on an equivalence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_type: Option<FcontextFileType>,
    /// Each value the hosts set for the key, with its hosts, in rank
    /// order, the selected value first.
    pub values: Vec<ValueEntry<FcontextValue>>,
    pub disposition: Disposition,
    pub level: OverrideLevel,
    pub advisories: Vec<CarryAdvisory>,
    pub prevalence: AggregatePrevalenceDto,
}

// ---------------------------------------------------------------------------
// DTOs — aggregate diff endpoint
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct AggregateDiffRequest {
    pub item_id: ItemId,
    pub base: String,
    pub target: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateDiffResponse {
    pub base_hash: String,
    pub target_hash: String,
    pub base_hosts: Vec<String>,
    pub target_hosts: Vec<String>,
    pub hunks: Vec<AggregateDiffHunk>,
    pub stats: AggregateDiffStats,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateDiffHunk {
    pub base_range: AggregateLineRange,
    pub target_range: AggregateLineRange,
    pub changes: Vec<AggregateDiffChange>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateLineRange {
    pub start: usize,
    pub count: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateDiffChange {
    pub kind: String,
    pub content: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateDiffStats {
    pub total_changes: usize,
    pub insertions: usize,
    pub deletions: usize,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

pub async fn aggregate_view(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let session = state.session.lock().unwrap();
    match session.aggregate_context() {
        Some(ctx) => {
            let response = build_aggregate_view_response(&session, ctx);
            Json(serde_json::to_value(&response).unwrap()).into_response()
        }
        None => Json(json!({"error": "not an aggregate session"})).into_response(),
    }
}

pub async fn aggregate_diff(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let req: AggregateDiffRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("invalid request: {e}")})),
            )
                .into_response();
        }
    };

    let session = state.session.lock().unwrap();
    let snap = session.snapshot_projected();

    // Each variant at the path: its key, its content and its hosts. A repo
    // file is a variant kind with the picker configs have (spec § 6.8).
    let hosts_of = |aggregate: &Option<inspectah_core::types::aggregate::AggregatePrevalence>| {
        aggregate
            .as_ref()
            .map(|f| f.hosts.clone())
            .unwrap_or_default()
    };
    let by_content = |content: &str| ContentHash::from_content(content.as_bytes());
    type DiffEntry<'a> = (ContentHash, Option<Cow<'a, str>>, Vec<String>);
    let (noun, path, entries): (&str, &str, Vec<DiffEntry>) = match &req.item_id {
        ItemId::Config { path } => {
            let Some(config) = snap.config.as_ref() else {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"error": "no config section in snapshot"})),
                )
                    .into_response();
            };
            (
                "config",
                path,
                config
                    .files
                    .iter()
                    .filter(|e| e.path == *path)
                    .map(|e| {
                        let text = Cow::Borrowed(e.content.as_str());
                        (by_content(&text), Some(text), hosts_of(&e.aggregate))
                    })
                    .collect(),
            )
        }
        ItemId::RepoFile { path } => (
            "repo file",
            path,
            snap.rpm
                .iter()
                .flat_map(|rpm| &rpm.repo_files)
                .filter(|e| e.path == *path)
                .map(|e| {
                    let text = Cow::Borrowed(e.content.as_str());
                    (by_content(&text), Some(text), hosts_of(&e.aggregate))
                })
                .collect(),
        ),
        // The text the export ships, never the stored one.
        ItemId::Compose { path } => (
            "compose file",
            path,
            snap.containers
                .iter()
                .flat_map(|c| &c.compose_files)
                .filter(|e| e.path == *path)
                .map(|e| {
                    let text = compose_content(&snap, e).map(Cow::Owned);
                    (e.version_key(), text, hosts_of(&e.aggregate))
                })
                .collect(),
        ),
        _ => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"error": "diff is only supported for config, repo file and compose items"})),
            )
                .into_response();
        }
    };

    if entries.is_empty() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": format!("unknown {noun} path: {path}")})),
        )
            .into_response();
    }

    // Find entries matching the requested hashes.
    let find = |hash: &str| entries.iter().find(|(key, ..)| key.as_str() == hash);
    let Some((_, base_content, base_hosts)) = find(&req.base) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": format!("unknown base hash: {}", req.base)})),
        )
            .into_response();
    };
    let Some((_, target_content, target_hosts)) = find(&req.target) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": format!("unknown target hash: {}", req.target)})),
        )
            .into_response();
    };
    let (Some(base_content), Some(target_content)) = (base_content, target_content) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": "a version of this file was recorded without its text"})),
        )
            .into_response();
    };
    let (base_hosts, target_hosts) = (base_hosts.clone(), target_hosts.clone());

    // Compute the diff.
    let diff_result =
        match inspectah_refine::aggregate::diff::compute_diff(base_content, target_content, 3) {
            Ok(r) => r,
            Err(inspectah_refine::aggregate::diff::DiffError::BinaryContent) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"error": "binary content cannot be diffed"})),
                )
                    .into_response();
            }
            Err(inspectah_refine::aggregate::diff::DiffError::InputTooLarge) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"error": "content exceeds size limit for diffing"})),
                )
                    .into_response();
            }
        };

    // Map DiffResult to response DTOs.
    let hunks: Vec<AggregateDiffHunk> = diff_result
        .hunks
        .into_iter()
        .map(|h| AggregateDiffHunk {
            base_range: AggregateLineRange {
                start: h.base_range.start,
                count: h.base_range.count,
            },
            target_range: AggregateLineRange {
                start: h.target_range.start,
                count: h.target_range.count,
            },
            changes: h
                .changes
                .into_iter()
                .map(|c| {
                    use inspectah_refine::aggregate::diff::ChangeKind;
                    AggregateDiffChange {
                        kind: match c.kind {
                            ChangeKind::Equal => "equal".to_string(),
                            ChangeKind::Delete => "delete".to_string(),
                            ChangeKind::Insert => "insert".to_string(),
                        },
                        content: c.content,
                    }
                })
                .collect(),
        })
        .collect();

    let response = AggregateDiffResponse {
        base_hash: req.base,
        target_hash: req.target,
        base_hosts,
        target_hosts,
        hunks,
        stats: AggregateDiffStats {
            total_changes: diff_result.stats.total_changes,
            insertions: diff_result.stats.insertions,
            deletions: diff_result.stats.deletions,
        },
    };

    Json(serde_json::to_value(&response).unwrap()).into_response()
}

// ---------------------------------------------------------------------------
// Response builder
// ---------------------------------------------------------------------------

fn build_aggregate_view_response(
    session: &RefineSession,
    ctx: &AggregateContext,
) -> AggregateViewResponse {
    let view = session.view();
    let snap = session.snapshot_projected();
    let advisories = RowAdvisories::new(session, &snap);
    let users_groups = build_fleet_accounts(&snap);
    let mut sections = build_aggregate_sections_with(session, &snap, ctx, &advisories);
    if !users_groups.is_empty() {
        // Users and Groups holds only the accounts whose ids differ, which
        // are not rows: the section is sent, with no row, so the sidebar
        // lists it only when there is one (spec § 9.3).
        sections.push(AggregateSection {
            id: USERS_GROUPS_SECTION.to_string(),
            display_name: registry_label(USERS_GROUPS_SECTION).to_string(),
            zones: None,
            items: Some(Vec::new()),
        });
    }
    let repo_files = build_repo_files(&snap);
    let machine_state = fleet_machine_state_rows(&snap, ctx, &advisories);
    let to_review = reviewable_items(
        &sections,
        &repo_files,
        &machine_state,
        &session.picked_versions(),
    );
    let summary = build_aggregate_summary(&snap, ctx, &sections, to_review);
    let fcontext_rules = build_fcontext_rows(&snap, ctx);
    let stats = build_stats(&sections, &fcontext_rules);
    let repo_groups = crate::handlers::build_repo_groups(session);
    let repo_conflict_count = ctx.repo_conflicts.len();

    AggregateViewResponse {
        generation: session.generation(),
        autosave: session.autosave_state().clone(),
        can_undo: session.can_undo(),
        can_redo: session.can_redo(),
        containerfile_preview: view.containerfile_preview.clone(),
        session_is_sensitive: session.is_sensitive(),
        summary,
        sections,
        batch_exclude_targets: crate::handlers::batch_exclude_targets(session),
        stats,
        fcontext_rules,
        repo_groups,
        repo_files,
        repo_conflict_count,
        sysctl: project_sysctl(&snap),
        machine_state,
        users_groups,
        machine_state_steps: crate::adapter::machine_state_steps(&snap),
        machine_state_notices: inspectah_pipeline::render::machine_state::export_notices(&snap),
        default_certificate_left_out: ConfigWarning::DefaultCertificateLeftOut
            .is_in(&snap.warnings),
        not_carried_packages: session.decisions().not_carried.clone(),
        not_carried_notice: session.decisions().not_carried_notice.clone(),
        tmpfiles_missing_owners: session.decisions().tmpfiles_missing_owners.clone(),
    }
}

/// The fleet's machine-state rows (spec § 9.2), each level read for a
/// fleet. A row that holds content gains the fleet's fields from the
/// path's config entries: its hosts, unread copies and absent hosts, its
/// prevalence and the fleet's advisories; a `machine_state_varies` row its
/// versions; and a `Locked { machine_identity }` row each host's value.
fn fleet_machine_state_rows(
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
    advisories: &RowAdvisories<'_>,
) -> Vec<crate::web_types::MachineStateRowDto> {
    let mut rows = crate::adapter::machine_state_rows_at(snap, FLEET);
    let fleet_hosts = &ctx.aggregate_meta.hostnames;
    for row in &mut rows {
        let Some(disposition) = row.disposition.as_ref() else {
            continue;
        };
        let entries: Vec<&inspectah_core::types::config::ConfigFileEntry> = snap
            .config
            .iter()
            .flat_map(|c| &c.files)
            .filter(|e| e.path == row.path)
            .collect();
        // The entry the row stands for, as `class_rows` picks it: the
        // included variant, else the first.
        let Some(entry) = entries
            .iter()
            .find(|e| e.disposition.is_included())
            .or_else(|| entries.first())
            .copied()
        else {
            continue;
        };
        let fp = entry.aggregate.as_ref();
        let mut hosts: Vec<String> = fp
            .map(|f| f.aggregate_hosts.clone().unwrap_or_else(|| f.hosts.clone()))
            .unwrap_or_default();
        hosts.sort();
        hosts.dedup();
        row.absent_hosts = Some(
            fleet_hosts
                .iter()
                .filter(|h| !hosts.contains(h))
                .cloned()
                .collect(),
        );
        row.unread_hosts = Some(fp.map(|f| f.unread_hosts.clone()).unwrap_or_default());
        row.hosts = Some(hosts);
        row.prevalence = Some(aggregate_prevalence_dto(fp, ctx));
        // A carry advisory warns about a row that has a decision (spec
        // § 3.4); a locked row has none, and ships no winner.
        row.advisories = Some(if disposition.is_locked() {
            Vec::new()
        } else {
            advisories.row(Vec::new(), RowKind::ConfigFile, entry, Some(&row.path))
        });
        match disposition {
            Disposition::Decided {
                reason: Some(DefaultReason::MachineStateVaries { .. }),
                ..
            } if entries.len() >= 2 => {
                row.variants = Some(build_content_variants(
                    &entries
                        .iter()
                        .map(|e| (&e.content, e.variant_selection, e.aggregate.as_ref()))
                        .collect::<Vec<_>>(),
                ));
            }
            Disposition::Locked {
                reason: inspectah_core::defaults::reasons::LockReason::MachineIdentity { .. },
            } => {
                row.values = Some(
                    entries
                        .iter()
                        .map(|e| crate::web_types::MachineStateValueDto {
                            hosts: e
                                .aggregate
                                .as_ref()
                                .map(|f| f.hosts.clone())
                                .unwrap_or_default(),
                            content: e.content.clone(),
                        })
                        .collect(),
                );
            }
            _ => {}
        }
    }
    rows
}

/// The registry id of Packages, where the page shows the repo files.
const PACKAGES_SECTION: &str = "packages";

/// The registry id of Configuration Files, where the page shows the
/// machine-state files.
const CONFIG_SECTION: &str = "config";

/// The registry id of Users and Groups.
const USERS_GROUPS_SECTION: &str = "users_groups";

/// The fleet's accounts whose ids differ, or that no id was left to pin
/// (spec § 6.10, § 9.2 "Accounts"), read from core's account notices:
/// users, then groups, each by name.
fn build_fleet_accounts(snap: &InspectionSnapshot) -> Vec<FleetAccountDto> {
    use inspectah_core::aggregate::notices::{FleetNotice, account_ids_differ};
    use inspectah_core::types::ownership::AccountSource;
    account_ids_differ(snap)
        .into_iter()
        .filter_map(|notice| {
            let (source, namespace, name, pinned_id, other_ids, directories) = match notice {
                FleetNotice::AccountIdsDiffer {
                    namespace,
                    name,
                    pinned_id,
                    other_ids,
                    directories,
                } => (
                    AccountSource::LocalFiles,
                    namespace,
                    name,
                    pinned_id,
                    other_ids,
                    directories,
                ),
                FleetNotice::DirectoryAccountIdsDiffer {
                    namespace,
                    name,
                    pinned_id,
                    other_ids,
                    directories,
                } => (
                    AccountSource::Directory,
                    namespace,
                    name,
                    pinned_id,
                    other_ids,
                    directories,
                ),
                FleetNotice::UserFieldDiffers { .. }
                | FleetNotice::HostChangesNotCarried { .. } => {
                    return None;
                }
            };
            Some(FleetAccountDto {
                namespace,
                name,
                pinned_id,
                other_ids,
                directories,
                source,
            })
        })
        .collect()
}

/// Each section's rows counted by core's `bucket`, keyed by section id.
/// The section whose stats also count the fleet's file-context rows.
const SELINUX_SECTION: &str = "selinux";

/// Each section's rows by core's `bucket`. The SELinux section also counts
/// its file-context rows, which the view sends beside the section (spec
/// § 9.3): a rule by its disposition, an unparsed line as informational.
fn build_stats(
    sections: &[AggregateSection],
    fcontext_rules: &[AggregateFcontextRow],
) -> BTreeMap<String, AggregateSectionStats> {
    let fcontext: Vec<Disposition> = fcontext_rules
        .iter()
        .map(|row| match row {
            AggregateFcontextRow::Rule(rule) => rule.disposition.clone(),
            AggregateFcontextRow::Unparsed { .. } => Disposition::informational(),
        })
        .collect();
    sections
        .iter()
        .map(|s| {
            let extra = if s.id == SELINUX_SECTION {
                fcontext.as_slice()
            } else {
                &[]
            };
            (
                s.id.clone(),
                AggregateSectionStats::of(
                    section_items(s)
                        .map(|item| &item.disposition)
                        .chain(extra.iter()),
                ),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Summary builder
// ---------------------------------------------------------------------------

fn build_aggregate_summary(
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
    sections: &[AggregateSection],
    actionable_variant_items: Vec<ActionableVariantItem>,
) -> AggregateSummary {
    // Count the rows that have variants and offer no picker, by section: a
    // kind no variant op names, or a row another section decides, whose
    // variant ops the server refuses. This is an item count (how many
    // items have variants), not a variant option count. The banner says
    // how many are in the section on screen and how many elsewhere.
    let variants_without_picker: BTreeMap<String, usize> = sections
        .iter()
        .map(|section| {
            let count = section_items(section)
                .filter(|item| item.variants.is_some() && !offers_variant_picker(item))
                .count();
            (section.id.clone(), count)
        })
        .filter(|(_, count)| *count > 0)
        .collect();

    let (leaf_authority_hosts, leaf_total_hosts) = snap
        .rpm
        .as_ref()
        .map(|r| (r.leaf_authority_hosts, r.leaf_total_hosts))
        .unwrap_or((None, None));

    AggregateSummary {
        host_count: ctx.total_hosts,
        actionable_variant_items,
        variants_without_picker,
        leaf_authority_hosts,
        leaf_total_hosts,
    }
}

/// The items the operator reviews ([`AggregateSummary::actionable_variant_items`]):
/// the section rows that offer a picker, the repo files, and the
/// machine-state files, which the page shows in Configuration Files.
fn reviewable_items(
    sections: &[AggregateSection],
    repo_files: &[AggregateRepoFile],
    machine_state: &[crate::web_types::MachineStateRowDto],
    picked: &std::collections::HashSet<ItemId>,
) -> Vec<ActionableVariantItem> {
    let rows = sections.iter().flat_map(|section| {
        section_items(section)
            .filter(|item| offers_variant_picker(item))
            .filter_map(|item| Some((section.id.as_str(), &item.item_id, item.variants.as_ref()?)))
    });
    let repo_files = repo_files
        .iter()
        .map(|file| (PACKAGES_SECTION, &file.item_id, &file.variants));
    let machine_state = machine_state.iter().filter_map(|row| {
        Some((
            CONFIG_SECTION,
            row.item_id.as_ref()?,
            row.variants.as_ref()?,
        ))
    });
    rows.chain(repo_files)
        .chain(machine_state)
        .filter_map(|(section_id, item_id, variants)| {
            let mut versions: Vec<String> = variants
                .options
                .iter()
                .filter(|o| o.typed.is_none() && o.host_count > 0)
                .map(|o| o.hash.clone())
                .collect();
            versions.sort();
            (versions.len() > 1).then(|| ActionableVariantItem {
                item_id: item_id.clone(),
                section_id: section_id.to_string(),
                versions,
                picked: picked.contains(item_id),
            })
        })
        .collect()
}

/// Whether a row with variants offers the variant picker: its kind is one
/// the variant ops name (a content kind by its path, or one of the value
/// rows, spec § 9.2, kernel argument rows spec § 6.2), it is not locked,
/// and no other section decides it or its version. The section a row is listed in does not decide it
/// (spec § 9.3 item 2).
fn offers_variant_picker(item: &AggregateItem) -> bool {
    item.shadowed_by.is_none()
        && item.version_note.is_none()
        && !item.disposition.is_locked()
        && (matches!(
            item.item_id,
            ItemId::DefaultTarget | ItemId::TunedSelection | ItemId::KernelArgument { .. }
        ) || inspectah_refine::aggregate::variant_ops::item_path(&item.item_id).is_some())
}

/// Iterate over all items in a section regardless of zone/flat layout.
fn section_items(section: &AggregateSection) -> impl Iterator<Item = &AggregateItem> {
    let zone_items = section.zones.iter().flat_map(|z| {
        z.consensus
            .items
            .iter()
            .chain(z.near_consensus.items.iter())
            .chain(z.divergent.items.iter())
    });
    let flat_items = section.items.iter().flat_map(|items| items.iter());
    zone_items.chain(flat_items)
}

// ---------------------------------------------------------------------------
// Row advisories
// ---------------------------------------------------------------------------

/// What every row's carry advisories are read from, computed once per
/// view: the fleet winner's of every item, each unit row's, and the
/// ownership tallies; and the paths a value was replaced at, which a row's
/// comparison note is read from.
struct RowAdvisories<'a> {
    by_item: BTreeMap<ItemKey, Vec<CarryAdvisory>>,
    /// Each unit state row's advisories by unit name, as the decision
    /// projection reads them through `unit_row_advisories`.
    units: HashMap<String, Vec<CarryAdvisory>>,
    ownership: Option<&'a inspectah_core::types::ownership::FleetOwnership>,
    replaced: ReplacedValues,
}

impl<'a> RowAdvisories<'a> {
    fn new(session: &RefineSession, snap: &'a InspectionSnapshot) -> Self {
        Self {
            by_item: advisories_by_item(snap),
            units: session
                .decisions()
                .unit_states
                .iter()
                .map(|u| (u.unit.as_str().to_string(), u.advisories.clone()))
                .collect(),
            ownership: snap.ownership.as_ref().map(|o| &o.fleet),
            replaced: ReplacedValues::new(snap),
        }
    }

    /// A row's advisories: `own`, the row kind's, then the fleet winner's
    /// of the item `row` is a variant of, then the ownership ones of the
    /// file the row stages at `path`.
    fn row<T: AggregateMergeable>(
        &self,
        own: Vec<CarryAdvisory>,
        kind: RowKind,
        row: &T,
        path: Option<&str>,
    ) -> Vec<CarryAdvisory> {
        let item = ItemKey {
            kind,
            key: row.identity_key().into_owned(),
        };
        let mut advisories = own;
        advisories.extend(self.by_item.get(&item).into_iter().flatten().cloned());
        if let (Some(fleet), Some(dest)) =
            (self.ownership, path.and_then(|p| Destination::new(p).ok()))
        {
            advisories.extend(
                fleet
                    .paths
                    .get(&dest)
                    .into_iter()
                    .flat_map(|t| t.advisories()),
            );
        }
        advisories
    }

    /// A unit state row's own advisories (spec § 3.4 rule 4).
    fn unit(&self, unit: &str) -> Vec<CarryAdvisory> {
        self.units.get(unit).cloned().unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Section builders
// ---------------------------------------------------------------------------

/// Whether a row is the one its item's decision is carried on.
fn is_selected(selection: VariantSelection) -> bool {
    matches!(
        selection,
        VariantSelection::Selected | VariantSelection::Only
    )
}

#[cfg(test)]
fn build_aggregate_sections(
    session: &RefineSession,
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
) -> Vec<AggregateSection> {
    build_aggregate_sections_with(session, snap, ctx, &RowAdvisories::new(session, snap))
}

/// The view's sections, each row's advisories read from `advisories`,
/// which the machine-state rows share so the snapshot is walked once.
fn build_aggregate_sections_with(
    session: &RefineSession,
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
    advisories: &RowAdvisories<'_>,
) -> Vec<AggregateSection> {
    let view = session.view();
    let mut sections = Vec::new();

    // --- Decision sections: packages, configs ---
    // Packages
    if let Some(rpm) = &snap.rpm {
        let repos = session.install_repos(snap);
        let items: Vec<AggregateItem> = view
            .packages
            .iter()
            .map(|pkg| {
                let item_id = ItemId::Package {
                    name: pkg.entry.name.clone(),
                    arch: pkg.entry.arch.clone(),
                };
                let fp = pkg.entry.aggregate.as_ref();
                let name_arch_key = format!("{}.{}", pkg.entry.name, pkg.entry.arch);
                let repo_conflict = ctx.repo_conflicts.get(&name_arch_key).map(|entries| {
                    entries
                        .iter()
                        .map(|e| RepoSourceEntryDto {
                            repo: e.repo.clone(),
                            host_count: e.host_count,
                        })
                        .collect()
                });
                let package_rpm = PackageRpm::of(rpm, &repos, &pkg.entry);
                let disposition =
                    crate::adapter::settled_disposition(session, &item_id, &pkg.entry.disposition);
                AggregateItem {
                    source_repo: pkg.entry.source_repo.clone(),
                    repo_conflict,
                    repoless_annotation: package_rpm.repoless_annotation,
                    repoless_cached: package_rpm.repoless_cached,
                    uploaded: package_rpm.uploaded,
                    scanned_version: package_rpm.uploaded_version.as_ref().map(|_| {
                        scanned_evr(&pkg.entry.epoch, &pkg.entry.version, &pkg.entry.release)
                    }),
                    uploaded_version: package_rpm.uploaded_version,
                    ..AggregateItem::new(
                        item_id,
                        &disposition,
                        advisories.row(Vec::new(), RowKind::Package, &pkg.entry, None),
                        build_triage_dto(&pkg.triage),
                        HostCopies::Compared,
                        fp,
                        ctx,
                    )
                }
            })
            .collect();

        sections.push(build_section("packages", &items, ctx));
    }

    // Configs
    if let Some(ref config) = snap.config {
        // Group config entries by path to identify variants.
        let mut entries_by_path: BTreeMap<
            &str,
            Vec<&inspectah_core::types::config::ConfigFileEntry>,
        > = BTreeMap::new();
        for entry in &config.files {
            entries_by_path
                .entry(entry.path.as_str())
                .or_default()
                .push(entry);
        }

        // One row per path, in the order the paths first appear: the
        // path's selected variant, or its first row where no variant is
        // selected (a fleet item can have none). Alternative variants are
        // folded into `variants`.
        let mut representatives: Vec<&inspectah_refine::types::RefinedConfig> = Vec::new();
        let mut index_of: HashMap<&str, usize> = HashMap::new();
        for cfg in &view.config_files {
            match index_of.get(cfg.entry.path.as_str()) {
                Some(&i) => {
                    if is_selected(cfg.entry.variant_selection)
                        && !is_selected(representatives[i].entry.variant_selection)
                    {
                        representatives[i] = cfg;
                    }
                }
                None => {
                    index_of.insert(cfg.entry.path.as_str(), representatives.len());
                    representatives.push(cfg);
                }
            }
        }

        let items: Vec<AggregateItem> = representatives
            .into_iter()
            .filter(|cfg| {
                // Filter out default/unmodified configs to reduce noise.
                // Only show configs that were actually modified by users.
                // A path is kept if ANY variant is user-modified; skipped
                // only when ALL variants are default kinds.
                use inspectah_core::types::config::ConfigFileKind;
                let dominated_by_defaults = entries_by_path
                    .get(cfg.entry.path.as_str())
                    .map(|entries| {
                        entries.iter().all(|e| {
                            matches!(
                                e.kind,
                                ConfigFileKind::RpmOwnedDefault | ConfigFileKind::BaselineMatch
                            )
                        })
                    })
                    .unwrap_or(false);
                !dominated_by_defaults
            })
            .map(|cfg| {
                let item_id = ItemId::Config {
                    path: cfg.entry.path.clone(),
                };
                // Build variant info if this path has multiple entries.
                let path_entries = entries_by_path.get(cfg.entry.path.as_str());
                let of_path = || path_entries.into_iter().flatten();
                let fp = recorded_prevalence(of_path().map(|e| &e.aggregate));
                let captured = of_path()
                    .filter(|e| e.aggregate.is_some())
                    .all(|e| e.content_captured());
                let variants = path_entries
                    .filter(|entries| entries.len() >= 2)
                    .map(|entries| {
                        build_content_variants(
                            &entries
                                .iter()
                                .map(|e| (&e.content, e.variant_selection, e.aggregate.as_ref()))
                                .collect::<Vec<_>>(),
                        )
                    });

                AggregateItem {
                    variants,
                    // Every variant at a repo-owned destination is shadowed
                    // alike (`settle_repo_ownership`), so the row's is any
                    // variant's.
                    shadowed_by: of_path().find_map(|e| e.shadowed_by.clone()),
                    ..AggregateItem::new(
                        item_id,
                        &cfg.entry.disposition,
                        advisories.row(
                            crate::adapter::config_row_advisories(&config.files, &cfg.entry.path),
                            RowKind::ConfigFile,
                            &cfg.entry,
                            Some(&cfg.entry.path),
                        ),
                        build_triage_dto(&cfg.triage),
                        if captured {
                            advisories.replaced.text_copies(&cfg.entry.path)
                        } else {
                            NOT_FULLY_COMPARED
                        },
                        fp,
                        ctx,
                    )
                }
            })
            .collect();

        sections.push(build_section("config", &items, ctx));
    }

    // Services — classified as decision items with triage tags
    {
        let (states, dropins) = classify_services(snap);

        let mut items: Vec<AggregateItem> = states
            .iter()
            .map(|s| {
                let unit = s.entry.unit().name();
                let fp = s.entry.aggregate.as_ref();
                AggregateItem {
                    variant_payload: fp.map(|fp| {
                        VariantPayload::UnitState(UnitStatePayload {
                            state: s.entry.current_state(),
                            kept_hosts: fp.payload_hosts.as_ref().unwrap_or(&fp.hosts).clone(),
                            other_states: s.entry.other_states().to_vec(),
                        })
                    }),
                    ..AggregateItem::new(
                        ItemId::Unit { unit: unit.clone() },
                        &s.entry.disposition,
                        advisories.row(
                            advisories.unit(unit.as_str()),
                            RowKind::UnitState,
                            &s.entry,
                            None,
                        ),
                        build_triage_dto(&s.triage),
                        HostCopies::Compared,
                        fp,
                        ctx,
                    )
                }
            })
            .collect();

        // Drop-in overrides — group by (unit, path) for variant detection
        let mut dropin_groups: BTreeMap<
            (&str, &str),
            Vec<&inspectah_refine::types::RefinedDropIn>,
        > = BTreeMap::new();
        for d in &dropins {
            dropin_groups
                .entry((d.entry.unit.as_str(), d.entry.path.as_str()))
                .or_default()
                .push(d);
        }

        for ((_, path), group) in &dropin_groups {
            let representative = group
                .iter()
                .find(|d| is_selected(d.entry.variant_selection))
                .or_else(|| group.first());
            if let Some(d) = representative {
                let fp = recorded_prevalence(group.iter().map(|d| &d.entry.aggregate));
                let variants = (group.len() >= 2).then(|| {
                    build_content_variants(
                        &group
                            .iter()
                            .map(|d| {
                                (
                                    &d.entry.content,
                                    d.entry.variant_selection,
                                    d.entry.aggregate.as_ref(),
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                items.push(AggregateItem {
                    variants,
                    ..AggregateItem::new(
                        ItemId::DropIn {
                            path: path.to_string(),
                        },
                        &d.entry.disposition,
                        advisories.row(
                            crate::adapter::drop_in_advisories(&d.entry),
                            RowKind::DropIn,
                            &d.entry,
                            Some(path),
                        ),
                        build_triage_dto(&d.triage),
                        advisories.replaced.text_copies(path),
                        fp,
                        ctx,
                    )
                });
            }
        }

        // The default target: one row whichever target each host sets,
        // with each target and its hosts (spec § 6.8, § 9.2).
        if let Some(target) = snap.units.as_ref().and_then(|u| u.default_target.as_ref()) {
            let fp = target.aggregate.as_ref();
            items.push(AggregateItem {
                variants: target.values.as_ref().map(|values| {
                    value_variants(values, &target.target, |t| {
                        t.name().as_unit_name().as_str().to_string()
                    })
                }),
                ..AggregateItem::new(
                    ItemId::DefaultTarget,
                    &target.disposition,
                    item_advisories(snap, &ItemKey::default_target()),
                    default_context_triage(),
                    HostCopies::Compared,
                    fp,
                    ctx,
                )
            });
        }

        if !items.is_empty() {
            sections.push(build_section("units", &items, ctx));
        }
    }

    // Containers — quadlets and flatpaks classified as decision items
    {
        let (quadlets, flatpaks) = classify_containers(snap);

        let mut items: Vec<AggregateItem> = Vec::new();

        // Quadlets: group by path for variant detection (same pattern as drop-ins)
        let mut quadlet_groups: BTreeMap<&str, Vec<&inspectah_refine::types::RefinedQuadlet>> =
            BTreeMap::new();
        for q in &quadlets {
            quadlet_groups
                .entry(q.entry.path.as_str())
                .or_default()
                .push(q);
        }

        for (path, group) in &quadlet_groups {
            let representative = group
                .iter()
                .find(|q| is_selected(q.entry.variant_selection))
                .or_else(|| group.first());
            if let Some(q) = representative {
                let fp = recorded_prevalence(group.iter().map(|q| &q.entry.aggregate));
                let variants = (group.len() >= 2).then(|| {
                    build_content_variants(
                        &group
                            .iter()
                            .map(|q| {
                                (
                                    &q.entry.content,
                                    q.entry.variant_selection,
                                    q.entry.aggregate.as_ref(),
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                // Keyed by the row's own path, as the single-host row is;
                // only an included row offers a unit to withhold.
                let withheld = q
                    .entry
                    .disposition
                    .is_included()
                    .then(|| {
                        session
                            .decisions()
                            .quadlet_withheld
                            .iter()
                            .find(|w| w.path == *path)
                            .map(|w| w.withheld.clone())
                    })
                    .flatten();
                items.push(AggregateItem {
                    variants,
                    withheld,
                    ..AggregateItem::new(
                        ItemId::Quadlet {
                            path: path.to_string(),
                        },
                        &q.entry.disposition,
                        advisories.row(Vec::new(), RowKind::Quadlet, &q.entry, Some(path)),
                        build_triage_dto(&q.triage),
                        advisories.replaced.text_copies(path),
                        fp,
                        ctx,
                    )
                });
            }
        }

        // Flatpaks: standalone decision items with aggregate prevalence from
        // the merge layer's per-entry AggregatePrevalence.
        for f in &flatpaks {
            items.push(AggregateItem {
                variant_payload: payloads(f.entry.aggregate.as_ref()),
                ..AggregateItem::new(
                    ItemId::Flatpak {
                        app_id: f.entry.app_id.clone(),
                        remote: f.entry.remote.clone(),
                        branch: f.entry.branch.clone(),
                    },
                    &f.entry.disposition,
                    advisories.row(Vec::new(), RowKind::Flatpak, &f.entry, None),
                    build_triage_dto(&f.triage),
                    advisories
                        .replaced
                        .text_copies(&format!("flatpak-remote:{}", f.entry.remote)),
                    f.entry.aggregate.as_ref(),
                    ctx,
                )
            });
        }

        items.extend(compose_items(snap, ctx, advisories));

        if !items.is_empty() {
            sections.push(build_section("containers", &items, ctx));
        }
    }

    // Tuned — the active profile, its counts from the merged facts and
    // each profile the hosts hold (spec § 6.8, § 9.2), then one row per
    // kernel argument (kernel argument rows spec § 6.2).
    {
        let kernel = snap.kernel_boot.as_ref();
        let fp = kernel.and_then(|k| k.tuned_aggregate.as_ref());
        let values = kernel.and_then(|k| k.tuned_values.as_ref());
        let mut items: Vec<AggregateItem> = classify_tuned(snap)
            .iter()
            .map(|t| AggregateItem {
                variants: values
                    .map(|values| value_variants(values, &t.active_profile, String::clone)),
                ..AggregateItem::new(
                    ItemId::TunedSelection,
                    &t.disposition,
                    item_advisories(snap, &ItemKey::tuned_profile()),
                    build_triage_dto(&t.triage),
                    HostCopies::Compared,
                    fp,
                    ctx,
                )
            })
            .collect();
        items.extend(kernel_argument_items(snap, ctx));

        // Always present, so the System Tuning section and its sysctl
        // panel are reachable on a fleet with no tuned selection.
        sections.push(build_section("system_tuning", &items, ctx));
    }

    // --- Reference sections ---
    // These sections come from the snapshot, not from RefinedView.
    build_reference_sections(&mut sections, snap, ctx, advisories);

    sections
}

/// The label the groups endpoint gives the registry section `id`
/// (`SectionGroup::member_sections`). Every aggregate section takes its id
/// from the registry, so the fleet sidebar joins the two by id (spec § 9.3
/// item 3); an id outside it, or a registry section with no label (its
/// name is a UI catalog key), is a programming error.
fn registry_label(id: &str) -> &'static str {
    inspectah_pipeline::section_group::SectionGroup::all_in_order()
        .iter()
        .flat_map(|g| g.member_sections())
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("aggregate section {id:?} is not a registry section"))
        .label
        .unwrap_or_else(|| panic!("aggregate section {id:?} has no registry label"))
}

/// Build a `AggregateSection` from items, zone-grouping when `zones_active`.
/// Its display name is the registry's label for `id`.
fn build_section(id: &str, items: &[AggregateItem], ctx: &AggregateContext) -> AggregateSection {
    let display_name = registry_label(id);
    if ctx.zones_active {
        // Group items by zone
        let mut consensus = Vec::new();
        let mut near_consensus = Vec::new();
        let mut divergent = Vec::new();

        for item in items {
            match &item.triage.zone {
                Some(PrevalenceZone::Consensus) => consensus.push(item),
                Some(PrevalenceZone::NearConsensus) => near_consensus.push(item),
                Some(PrevalenceZone::Divergent) => divergent.push(item),
                // The System Tuning rows, which are one list, never drawn
                // with a group's name. Not the last group, which says the
                // hosts are the same.
                None => near_consensus.push(item),
            }
        }
        // The rows that offer a version to choose first, each part in the
        // section's own order.
        divergent.sort_by_key(|item| !(item.variants.is_some() && offers_variant_picker(item)));

        AggregateSection {
            id: id.to_string(),
            display_name: display_name.to_string(),
            zones: Some(AggregateZones {
                consensus: AggregateZoneGroup {
                    count: consensus.len(),
                    items: consensus.into_iter().cloned().collect(),
                },
                near_consensus: AggregateZoneGroup {
                    count: near_consensus.len(),
                    items: near_consensus.into_iter().cloned().collect(),
                },
                divergent: AggregateZoneGroup {
                    count: divergent.len(),
                    items: divergent.into_iter().cloned().collect(),
                },
            }),
            items: None,
        }
    } else {
        // Aggregate-of-2: flat list, no zone grouping
        AggregateSection {
            id: id.to_string(),
            display_name: display_name.to_string(),
            zones: None,
            items: Some(items.to_vec()),
        }
    }
}

// ---------------------------------------------------------------------------
// Read-only fleet lists
// ---------------------------------------------------------------------------

/// Every file-context rule of a fleet, in the snapshot's order.
fn build_fcontext_rows(
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
) -> Vec<AggregateFcontextRow> {
    snap.selinux
        .iter()
        .flat_map(|s| &s.fcontext_rules)
        .map(|rule| {
            let (subject, file_type, disposition, aggregate, values) = match rule {
                FcontextRule::Unparsed { raw, hosts } => {
                    return AggregateFcontextRow::Unparsed {
                        raw: raw.clone(),
                        hosts: hosts.clone().unwrap_or_default(),
                    };
                }
                FcontextRule::Label {
                    spec,
                    file_type,
                    disposition,
                    aggregate,
                    values,
                    ..
                }
                | FcontextRule::Unlabel {
                    spec,
                    file_type,
                    disposition,
                    aggregate,
                    values,
                } => (spec, Some(*file_type), disposition, aggregate, values),
                FcontextRule::Equivalence {
                    subject,
                    disposition,
                    aggregate,
                    values,
                    ..
                } => (subject, None, disposition, aggregate, values),
            };
            let key = rule
                .key()
                .expect("a label, unlabel or equivalence rule has a key");
            AggregateFcontextRow::Rule(Box::new(AggregateFcontextRule {
                item_id: ItemId::FcontextRule { key },
                subject: subject.clone(),
                file_type,
                values: values.clone().unwrap_or_default(),
                level: disposition.level(FLEET),
                disposition: disposition.clone(),
                advisories: item_advisories(snap, &ItemKey::fcontext(rule)),
                prevalence: aggregate_prevalence_dto(aggregate.as_ref(), ctx),
            }))
        })
        .collect()
}

/// One System Tuning row per fleet kernel argument, in tally order
/// (kernel argument rows spec § 6.2): its disposition, its advisories at
/// the selection, the host decision counts the merge wrote into its
/// `aggregate`, and every value its hosts hold as an option written as
/// the argument (§ 4.3), followed by a typed selection, which no host
/// holds. A value no spelling can write is offered as unavailable.
fn kernel_argument_items(snap: &InspectionSnapshot, ctx: &AggregateContext) -> Vec<AggregateItem> {
    snap.kernel_boot
        .iter()
        .flat_map(|k| &k.argument_tallies)
        .map(|tally| {
            let option =
                |value: &ArgumentValue, hosts: &[String], typed: bool| AggregateVariantOption {
                    hash: value_option_hash(value).as_str().to_string(),
                    value: Some(argument_text(&tally.name, value)),
                    hosts: hosts.to_vec(),
                    host_count: hosts.len(),
                    selected: tally.selected.value() == value,
                    typed: typed.then_some(ValueOrigin::TypedValue),
                    unavailable: (!value_writable(&tally.name, value))
                        .then_some(ValueUnavailable::UnwritableKernelArgument),
                };
            let options = tally
                .values
                .iter()
                .map(|v| option(&v.value, &v.hosts, false))
                .chain(match &tally.selected {
                    ArgumentSelection::Typed(value) => Some(option(value, &[], true)),
                    ArgumentSelection::Observed(_) => None,
                })
                .collect();
            let fp = tally.aggregate.as_ref();
            AggregateItem {
                variants: Some(selected_variants(options)),
                ..AggregateItem::new(
                    ItemId::KernelArgument {
                        name: tally.name.clone(),
                    },
                    &tally.disposition,
                    item_advisories(snap, &ItemKey::kernel_argument(&tally.name)),
                    default_context_triage(),
                    HostCopies::Compared,
                    fp,
                    ctx,
                )
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Reference section builders (services, containers, etc.)
// ---------------------------------------------------------------------------

/// The compose files, one row per path with its versions as variants.
/// They are sent in `containers`, where the single host shows them (spec
/// § 9.3 item 3).
fn compose_items(
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
    advisories: &RowAdvisories<'_>,
) -> Vec<AggregateItem> {
    let mut items: Vec<AggregateItem> = Vec::new();
    let Some(ref containers) = snap.containers else {
        return items;
    };
    // Group compose files by path to detect variants.
    let mut compose_groups: BTreeMap<&str, Vec<&inspectah_core::types::containers::ComposeFile>> =
        BTreeMap::new();
    for c in &containers.compose_files {
        compose_groups.entry(c.path.as_str()).or_default().push(c);
    }
    for (path, group) in &compose_groups {
        let representative = group
            .iter()
            .find(|c| is_selected(c.variant_selection))
            .or_else(|| group.first());
        if let Some(c) = representative {
            let fp = c.aggregate.as_ref();
            let variants = (group.len() >= 2).then(|| build_compose_variants(group));
            let decided_in_config =
                inspectah_refine::aggregate::variant_ops::compose_version_decided_in_config(
                    snap, path,
                );
            items.push(AggregateItem {
                variants,
                version_note: decided_in_config
                    .then_some(VersionNote::VersionChosenInConfiguration {}),
                ..AggregateItem::new(
                    ItemId::Compose {
                        path: path.to_string(),
                    },
                    &c.disposition,
                    advisories.row(Vec::new(), RowKind::ComposeFile, *c, Some(path)),
                    default_context_triage(),
                    if group.iter().all(|c| c.raw_content.is_some()) {
                        advisories.replaced.text_copies(path)
                    } else {
                        NOT_FULLY_COMPARED
                    },
                    fp,
                    ctx,
                )
            });
        }
    }
    items
}

fn build_reference_sections(
    sections: &mut Vec<AggregateSection>,
    snap: &InspectionSnapshot,
    ctx: &AggregateContext,
    advisories: &RowAdvisories<'_>,
) {
    // NOTE: Services and containers (quadlets, flatpaks and compose
    // files) are built in build_aggregate_sections().

    // Network
    if let Some(ref net) = snap.network {
        let mut items: Vec<AggregateItem> = Vec::new();
        for conn in &net.connections {
            let fp = conn.aggregate.as_ref();
            items.push(AggregateItem::new(
                ItemId::NMConnection {
                    path: conn.path.clone(),
                },
                &conn.disposition,
                advisories.row(Vec::new(), RowKind::NmConnection, conn, Some(&conn.path)),
                default_context_triage(),
                advisories.replaced.config_copies(snap, &conn.path, fp),
                fp,
                ctx,
            ));
        }
        for zone in &net.firewall_zones {
            let fp = zone.aggregate.as_ref();
            items.push(AggregateItem::new(
                ItemId::FirewallZone {
                    path: zone.path.clone(),
                },
                &zone.disposition,
                advisories.row(Vec::new(), RowKind::FirewallZone, zone, Some(&zone.path)),
                default_context_triage(),
                advisories.replaced.text_copies(&zone.path),
                fp,
                ctx,
            ));
        }
        if !items.is_empty() {
            sections.push(build_section("network", &items, ctx));
        }
    }

    // Storage
    if let Some(ref storage) = snap.storage {
        let items: Vec<AggregateItem> = storage
            .fstab_entries
            .iter()
            .map(|entry| {
                let fp = entry.aggregate.as_ref();
                AggregateItem::new(
                    ItemId::Fstab {
                        mount_point: entry.mount_point.clone(),
                    },
                    &entry.disposition,
                    advisories.row(Vec::new(), RowKind::Fstab, entry, None),
                    default_context_triage(),
                    advisories.replaced.fstab_copies(entry),
                    fp,
                    ctx,
                )
            })
            .collect();
        if !items.is_empty() {
            sections.push(build_section("storage", &items, ctx));
        }
    }

    // Scheduled tasks
    if let Some(ref sched) = snap.scheduled_tasks {
        let items: Vec<AggregateItem> = sched
            .cron_jobs
            .iter()
            .map(|cron| {
                let fp = cron.aggregate.as_ref();
                // The row decides only a personal crontab the export can
                // carry. A cron file under `/etc` is decided on its
                // configuration row, and a crontab whose hosts differ is
                // not carried, so neither offers a switch here.
                let disposition = if cron.has_switch() {
                    cron.disposition.clone()
                } else {
                    Disposition::informational()
                };
                AggregateItem {
                    variant_payload: payloads(fp),
                    ..AggregateItem::new(
                        ItemId::CronJob {
                            path: cron.path.clone(),
                        },
                        &disposition,
                        advisories.row(Vec::new(), RowKind::CronJob, cron, Some(&cron.path)),
                        default_context_triage(),
                        advisories.replaced.cron_copies(snap, cron),
                        fp,
                        ctx,
                    )
                }
            })
            .collect();
        if !items.is_empty() {
            sections.push(build_section("scheduled_tasks", &items, ctx));
        }
    }

    // SELinux port labels. The file-context rules are the view's
    // read-only `fcontext_rules` list, which the section shows, so it is
    // sent when the fleet has either.
    if let Some(ref selinux) = snap.selinux {
        let items: Vec<AggregateItem> = selinux
            .port_labels
            .iter()
            .map(|port| {
                let fp = port.aggregate.as_ref();
                AggregateItem {
                    variant_payload: payloads(fp),
                    ..AggregateItem::new(
                        ItemId::SelinuxPort {
                            protocol_port: inspectah_refine::session::port_label_key(port),
                        },
                        &port.disposition,
                        advisories.row(Vec::new(), RowKind::PortLabel, port, None),
                        default_context_triage(),
                        HostCopies::Compared,
                        fp,
                        ctx,
                    )
                }
            })
            .collect();
        if !items.is_empty() || !selinux.fcontext_rules.is_empty() {
            sections.push(build_section(SELINUX_SECTION, &items, ctx));
        }
    }

    // Kernel & Boot has no item list of its own: sysctl files are decided
    // as Configuration Files, loaded modules are inventory, which carries
    // no decision to aggregate, and the kernel arguments are System Tuning
    // rows (`kernel_argument_items`).

    // Non-RPM Software: one row per merged item, the included entry's or
    // the first. Items are told apart by the identity the merge groups
    // them by (`NonRpmItem::identity`: ecosystem and path, or the name of
    // an item with no path), which is also the row's `ItemId`, never by
    // name alone: two binaries called `tool` under different paths are
    // two items.
    if let Some(ref nonrpm) = snap.non_rpm_software {
        let mut keys: Vec<NonRpmIdentity> = Vec::new();
        for entry in &nonrpm.items {
            let key = entry.identity();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let items: Vec<AggregateItem> = keys
            .into_iter()
            .map(|key| {
                let of_key = || nonrpm.items.iter().filter(|e| e.identity() == key);
                of_key()
                    .find(|e| e.disposition.is_included())
                    .or_else(|| of_key().next())
                    .expect("a key listed is an entry's")
            })
            .map(|entry| {
                let fp = entry.aggregate.as_ref();
                AggregateItem::new(
                    ItemId::NonRpm(entry.identity()),
                    &entry.disposition,
                    advisories.row(Vec::new(), RowKind::NonRpmItem, entry, None),
                    default_context_triage(),
                    advisories.replaced.non_rpm_copies(entry),
                    fp,
                    ctx,
                )
            })
            .collect();
        if !items.is_empty() {
            sections.push(build_section("non_rpm_software", &items, ctx));
        }
    }

    // Language Packages — decision items grouped by ecosystem:path
    {
        let lang_envs = classify_language_envs(snap);
        if !lang_envs.is_empty() {
            // Group entries by identity key (ecosystem:path from ItemId)
            // to detect variants — multiple content variants at the same key.
            let mut lang_by_key: HashMap<String, Vec<usize>> = HashMap::new();
            for (idx, (_, item_id)) in lang_envs.iter().enumerate() {
                let key = lang_env_group_key(item_id);
                lang_by_key.entry(key).or_default().push(idx);
            }

            // One row per environment, as for every other kind with
            // variants: the one that is included, which a selection
            // includes (`apply_select`), or the first of its key.
            let mut keys_seen: Vec<String> = Vec::new();
            let items: Vec<AggregateItem> = lang_envs
                .iter()
                .filter(|(_, item_id)| {
                    let key = lang_env_group_key(item_id);
                    if keys_seen.contains(&key) {
                        return false;
                    }
                    keys_seen.push(key);
                    true
                })
                .map(|(_, item_id)| {
                    let sibs = &lang_by_key[&lang_env_group_key(item_id)];
                    let idx = sibs
                        .iter()
                        .copied()
                        .find(|&i| lang_envs[i].0.disposition.is_included())
                        .unwrap_or(sibs[0]);
                    &lang_envs[idx]
                })
                .map(|(entry, item_id)| {
                    let fp = entry.aggregate.as_ref();

                    // Check if this identity key has multiple content variants.
                    let key = lang_env_group_key(item_id);
                    let (variants, variant_payload) =
                        if let Some(sibs) = lang_by_key.get(&key).filter(|s| s.len() >= 2) {
                            (
                                Some(build_language_package_variants(sibs, &lang_envs)),
                                Some(build_language_package_variant_payload(sibs, &lang_envs)),
                            )
                        } else {
                            (None, None)
                        };

                    AggregateItem {
                        variants,
                        section_metadata: Some(build_language_package_metadata(entry)),
                        variant_payload,
                        ..AggregateItem::new(
                            item_id.clone(),
                            &entry.disposition,
                            advisories.row(Vec::new(), RowKind::NonRpmItem, *entry, None),
                            default_context_triage(),
                            advisories.replaced.non_rpm_copies(entry),
                            fp,
                            ctx,
                        )
                    }
                })
                .collect();

            if !items.is_empty() {
                sections.push(build_section("language_packages", &items, ctx));
            }
        }
    }

    // Unmanaged Files — decision items with aggregate prevalence
    if let Some(ref unmanaged) = snap.unmanaged_files {
        // Group by path to detect variants (same path, different content
        // hash), in the order the paths first appear.
        let mut unmanaged_by_path: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut paths: Vec<&str> = Vec::new();
        for (idx, f) in unmanaged.items.iter().enumerate() {
            let entries = unmanaged_by_path.entry(f.path.as_str()).or_default();
            if entries.is_empty() {
                paths.push(f.path.as_str());
            }
            entries.push(idx);
        }

        // One row per path, as for every other kind with variants: the
        // path's selected entry, or its first where none is selected. Each
        // entry is a variant or an observation of that one row, and its
        // disposition is the path's (spec § 6.2).
        let items: Vec<AggregateItem> = paths
            .iter()
            .map(|path| {
                let entries = &unmanaged_by_path[path];
                let idx = entries
                    .iter()
                    .copied()
                    .find(|&i| is_selected(unmanaged.items[i].variant_selection))
                    .unwrap_or(entries[0]);
                &unmanaged.items[idx]
            })
            .map(|f| {
                let fp = f.aggregate.as_ref();

                let (variants, variant_payload) = match unmanaged_by_path
                    .get(f.path.as_str())
                    .filter(|s| s.len() >= 2)
                {
                    Some(sibs) => (
                        build_unmanaged_file_variants(sibs, &unmanaged.items),
                        Some(build_unmanaged_file_variant_payload(sibs, &unmanaged.items)),
                    ),
                    None => (None, None),
                };

                AggregateItem {
                    variants,
                    section_metadata: Some(build_unmanaged_file_metadata(snap, f)),
                    variant_payload,
                    ..AggregateItem::new(
                        ItemId::UnmanagedFile {
                            path: f.path.clone(),
                        },
                        &f.disposition,
                        advisories.row(Vec::new(), RowKind::UnmanagedFile, f, Some(&f.path)),
                        default_context_triage(),
                        unmanaged_copies(f),
                        fp,
                        ctx,
                    )
                }
            })
            .collect();

        if !items.is_empty() {
            sections.push(build_section("unmanaged_files", &items, ctx));
        }
    }

    // NOTE: users_groups is DEFERRED — not included in aggregate view
    // NOTE: version_changes comes from rpm section diffs, not a standalone section
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Classifies non-RPM items as language package environments for the
/// aggregate view. Groups by ecosystem + path (matching the aggregate
/// merge identity key).
fn classify_language_envs(
    snap: &InspectionSnapshot,
) -> Vec<(&inspectah_core::types::nonrpm::NonRpmItem, ItemId)> {
    let nrs = match &snap.non_rpm_software {
        Some(n) => n,
        None => return Vec::new(),
    };

    nrs.items
        .iter()
        .filter_map(|item| {
            let item_id = ItemId::LanguageEnv {
                ecosystem: item.language_ecosystem()?.to_string(),
                path: item.path.clone(),
            };
            Some((item, item_id))
        })
        .collect()
}

/// Extract the grouping key from a language environment `ItemId`.
/// Must match the identity key used by the merge layer.
fn lang_env_group_key(item_id: &ItemId) -> String {
    match item_id {
        ItemId::LanguageEnv { ecosystem, path } => format!("{ecosystem}:{path}"),
        other => format!("{other:?}"),
    }
}

/// Section metadata for a language package aggregate item: ecosystem,
/// confidence, package count, manifest basis, and the full package list
/// for the detail pane.
fn build_language_package_metadata(
    item: &inspectah_core::types::nonrpm::NonRpmItem,
) -> SectionMetadata {
    // Deterministic manifest_basis: priority order for well-known names,
    // then sorted-key fallback for HashMap stability, then method-based
    // fallback for detection methods like "pip dist-info" that may not
    // populate manifest_files.
    let manifest_basis = ["requirements.txt", "package-lock.json", "Gemfile.lock"]
        .iter()
        .find(|k| item.manifest_files.contains_key(**k))
        .map(|k| k.to_string())
        .or_else(|| {
            let mut keys: Vec<&String> = item.manifest_files.keys().collect();
            keys.sort();
            keys.first().map(|k| k.to_string())
        })
        .or_else(|| {
            (item.language_method() == Some(LanguageMethod::PipDistInfo))
                .then(|| "dist-info".to_string())
        });

    SectionMetadata::LanguageEnv(LanguagePackageMetadata {
        ecosystem: NonRpmEcosystem::of_method(&item.method)
            .as_str()
            .to_string(),
        confidence: item.confidence.clone(),
        package_count: item.packages.len(),
        manifest_basis,
        packages: item.packages.iter().map(LanguagePackageDto::of).collect(),
    })
}

/// Section metadata for an unmanaged file aggregate item: file type,
/// size, under_var flag, and full provenance signals for the detail pane.
fn build_unmanaged_file_metadata(
    snap: &InspectionSnapshot,
    f: &inspectah_core::types::nonrpm::UnmanagedFile,
) -> SectionMetadata {
    let file_type_wire = unmanaged_file_type_wire(f);
    let (uid, gid, permissions) = crate::adapter::unmanaged_file_ownership(snap, &f.path);
    SectionMetadata::UnmanagedFile(UnmanagedFileMetadata {
        file_type: file_type_wire,
        size: f.size,
        under_var: f.under_var,
        provenance: UnmanagedFileProvenanceDto {
            last_modified: f.provenance.last_modified,
            uid,
            gid,
            permissions,
            writable_mount: f.provenance.writable_mount,
            mutability: f.provenance.mutable,
            service_working_dir: f.provenance.service_working_dir,
        },
    })
}

/// The hash a version of a language environment is chosen by: the merge's
/// own variant key, which refine compares a choice with.
fn lang_package_content_hash(entry: &NonRpmItem) -> String {
    entry
        .content_variant_key()
        .map(Cow::into_owned)
        .unwrap_or_default()
}

/// Build `AggregateVariants` for language package items that share an identity
/// key (ecosystem:path) but have different package lists.
fn build_language_package_variants(
    sibling_indices: &[usize],
    lang_envs: &[(&inspectah_core::types::nonrpm::NonRpmItem, ItemId)],
) -> AggregateVariants {
    let options: Vec<AggregateVariantOption> = sibling_indices
        .iter()
        .map(|&idx| {
            let (entry, _) = &lang_envs[idx];
            let hash = lang_package_content_hash(entry);
            let fp = entry.aggregate.as_ref();
            AggregateVariantOption {
                hash,
                value: None,
                hosts: fp.map(|f| f.hosts.clone()).unwrap_or_default(),
                host_count: fp.map(|f| f.count.max(0) as usize).unwrap_or(0),
                selected: entry.disposition.is_included(),
                typed: None,
                unavailable: None,
            }
        })
        .collect();

    let selected_hash = options
        .iter()
        .find(|o| o.selected)
        .map(|o| o.hash.clone())
        .unwrap_or_default();

    AggregateVariants {
        count: options.len(),
        selected: selected_hash,
        options,
    }
}

/// Build the package-list payload for language package items that share
/// an identity key but have divergent package lists.
fn build_language_package_variant_payload(
    sibling_indices: &[usize],
    lang_envs: &[(&inspectah_core::types::nonrpm::NonRpmItem, ItemId)],
) -> VariantPayload {
    let variant_packages: Vec<VariantPackageList> = sibling_indices
        .iter()
        .map(|&idx| {
            let (entry, _) = &lang_envs[idx];
            let content_hash = lang_package_content_hash(entry);
            let fp = entry.aggregate.as_ref();
            VariantPackageList {
                content_hash,
                hosts: fp.map(|f| f.hosts.clone()).unwrap_or_default(),
                host_count: fp.map(|f| f.count.max(0) as usize).unwrap_or(0),
                selected: entry.disposition.is_included(),
                packages: entry.packages.iter().map(LanguagePackageDto::of).collect(),
            }
        })
        .collect();

    VariantPayload::LanguageEnv(LanguagePackageVariantPayload { variant_packages })
}

/// Wire form of an unmanaged file's detected type (`elf_binary`, not
/// `ElfBinary`).
fn unmanaged_file_type_wire(f: &inspectah_core::types::nonrpm::UnmanagedFile) -> String {
    serde_json::to_value(&f.file_type)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "other".to_string())
}

/// Build `AggregateVariants` for unmanaged files that share a path but have
/// different content hashes: one option per offered row
/// (`UnmanagedFile::is_offered`, spec § 6.2). Every other row is listed in
/// the variant payload instead
/// ([`UnmanagedFileVariantPayload::unshipped`]). `None` when fewer than two
/// options remain, since then there is no choice to offer.
fn build_unmanaged_file_variants(
    sibling_indices: &[usize],
    items: &[inspectah_core::types::nonrpm::UnmanagedFile],
) -> Option<AggregateVariants> {
    let options: Vec<AggregateVariantOption> = sibling_indices
        .iter()
        .filter(|&&idx| items[idx].is_offered())
        .map(|&idx| {
            let f = &items[idx];
            let fp = f.aggregate.as_ref();
            AggregateVariantOption {
                hash: f.content_hash.clone(),
                value: None,
                hosts: fp.map(|a| a.hosts.clone()).unwrap_or_default(),
                host_count: fp.map(|a| a.count.max(0) as usize).unwrap_or(0),
                selected: is_selected(f.variant_selection),
                typed: None,
                unavailable: None,
            }
        })
        .collect();

    if options.len() < 2 {
        return None;
    }

    let selected_hash = options
        .iter()
        .find(|o| o.selected)
        .map(|o| o.hash.clone())
        .unwrap_or_default();

    Some(AggregateVariants {
        count: options.len(),
        selected: selected_hash,
        options,
    })
}

/// Build the metadata payload for unmanaged files that share a path but
/// have divergent content.
fn build_unmanaged_file_variant_payload(
    sibling_indices: &[usize],
    items: &[inspectah_core::types::nonrpm::UnmanagedFile],
) -> VariantPayload {
    let (selectable, unshipped): (Vec<usize>, Vec<usize>) = sibling_indices
        .iter()
        .partition(|&&idx| items[idx].is_offered());
    let variant_metadata: Vec<VariantFileMetadata> = selectable
        .iter()
        .map(|&idx| {
            let f = &items[idx];
            let fp = f.aggregate.as_ref();
            VariantFileMetadata {
                content_hash: f.content_hash.clone(),
                hosts: fp.map(|a| a.hosts.clone()).unwrap_or_default(),
                host_count: fp.map(|a| a.count.max(0) as usize).unwrap_or(0),
                selected: is_selected(f.variant_selection),
                size: f.size,
                last_modified: f.provenance.last_modified,
            }
        })
        .collect();

    let unshipped = unshipped
        .iter()
        .map(|&idx| {
            let f = &items[idx];
            let fp = f.aggregate.as_ref();
            UnshippedFileObservation {
                file_type: unmanaged_file_type_wire(f),
                hosts: fp.map(|a| a.hosts.clone()).unwrap_or_default(),
                host_count: fp.map(|a| a.count.max(0) as usize).unwrap_or(0),
                selected: is_selected(f.variant_selection),
                entry: observed_entry(f),
            }
        })
        .collect();

    VariantPayload::UnmanagedFile(UnmanagedFileVariantPayload {
        variant_metadata,
        unshipped,
    })
}

/// A row's triage, its zone left to [`AggregateItem::new`].
fn build_triage_dto(tag: &TriageTag) -> AggregateTriageDto {
    AggregateTriageDto {
        bucket: triage_bucket_to_string(tag.bucket()),
        reason: triage_reason_to_string(&tag.primary_reason),
        zone: None,
    }
}

fn default_context_triage() -> AggregateTriageDto {
    AggregateTriageDto {
        bucket: "site".to_string(),
        reason: "context_item".to_string(),
        zone: None,
    }
}

/// A row's prevalence contract, read from the merged facts on its row
/// (spec § 9.2). `count` is the hosts where the item is present: every
/// content variant together, which a variant row keeps in
/// `aggregate_count`. A row with no prevalence counts no host of the
/// fleet's.
fn aggregate_prevalence_dto(
    fp: Option<&AggregatePrevalence>,
    ctx: &AggregateContext,
) -> AggregatePrevalenceDto {
    let count_of = |n: i32| u32::try_from(n.max(0)).unwrap_or(u32::MAX);
    match fp {
        Some(f) => AggregatePrevalenceDto {
            count: count_of(f.aggregate_count.unwrap_or(f.count)),
            total: count_of(f.total),
            included_on: f.included_on,
            edited_on: f.edited_on,
            no_decision: f.no_decision,
            explicit_on: f.explicit_on,
            reasons: f.reasons.clone(),
        },
        None => AggregatePrevalenceDto {
            count: 0,
            total: u32::try_from(ctx.total_hosts).unwrap_or(u32::MAX),
            included_on: 0,
            edited_on: 0,
            no_decision: 0,
            explicit_on: None,
            reasons: Vec::new(),
        },
    }
}

fn triage_bucket_to_string(bucket: TriageBucket) -> String {
    match bucket {
        TriageBucket::Baseline => "baseline".to_string(),
        TriageBucket::Site => "site".to_string(),
        TriageBucket::Investigate => "investigate".to_string(),
    }
}

fn triage_reason_to_string(reason: &TriageReason) -> String {
    match reason {
        TriageReason::PackageBaselineMatch => "package_baseline_match".to_string(),
        TriageReason::PackageUserAdded => "package_user_added".to_string(),
        TriageReason::PackageVersionChanged => "package_version_changed".to_string(),
        TriageReason::PackageLocalInstall => "package_local_install".to_string(),
        TriageReason::PackageNoRepoSource => "package_no_repo_source".to_string(),
        TriageReason::PackageSourceRepoUnknown => "package_source_repo_unknown".to_string(),
        TriageReason::PackageDnfUnavailable => "package_dnf_unavailable".to_string(),
        TriageReason::PackageConfigCaptured => "package_config_captured".to_string(),
        TriageReason::ConfigDefault => "config_default".to_string(),
        TriageReason::ConfigBaselineMatch => "config_baseline_match".to_string(),
        TriageReason::ConfigModified => "config_modified".to_string(),
        TriageReason::ConfigUnowned => "config_unowned".to_string(),
        TriageReason::ConfigOrphaned => "config_orphaned".to_string(),
        TriageReason::SensitivePath => "sensitive_path".to_string(),
        TriageReason::PackagePlatformPlumbing => "package_platform_plumbing".to_string(),
        TriageReason::PackageInstallerDefault => "package_installer_default".to_string(),
        TriageReason::PackageInstallerPromotedService => {
            "package_installer_promoted_service".to_string()
        }
        TriageReason::PackageInstallerPromotedConfig => {
            "package_installer_promoted_config".to_string()
        }
        TriageReason::PackageInstallerAmbiguous => "package_installer_ambiguous".to_string(),
        TriageReason::PackageInstallerEvidenceUnavailable => {
            "package_installer_evidence_unavailable".to_string()
        }
        TriageReason::UnresolvedRedactionHint => UNRESOLVED_REDACTION_HINT.to_string(),
        // All remaining reasons get a snake_case string from the variant name
        other => format!("{:?}", other).to_lowercase(),
    }
}

/// Build `AggregateVariants` for rows whose variants have content (config
/// files, quadlet units, service drop-ins). Each tuple is (content,
/// variant_selection, aggregate). `selected` is empty when no variant is
/// selected: a fleet item can have none.
fn build_content_variants(
    entries: &[(&String, VariantSelection, Option<&AggregatePrevalence>)],
) -> AggregateVariants {
    let options: Vec<AggregateVariantOption> = entries
        .iter()
        .map(|(content, vs, fp)| AggregateVariantOption {
            hash: ContentHash::from_content(content.as_bytes())
                .as_str()
                .to_string(),
            value: None,
            hosts: fp.map(|f| f.hosts.clone()).unwrap_or_default(),
            host_count: fp.map(|f| f.count.max(0) as usize).unwrap_or(0),
            selected: is_selected(*vs),
            typed: None,
            unavailable: None,
        })
        .collect();
    selected_variants(options)
}

/// Build `AggregateVariants` for compose files, each option keyed as the
/// merge and `SelectVariant` key it (`ComposeFile::version_key`).
fn build_compose_variants(
    entries: &[&inspectah_core::types::containers::ComposeFile],
) -> AggregateVariants {
    let options: Vec<AggregateVariantOption> = entries
        .iter()
        .map(|c| AggregateVariantOption {
            hash: c.version_key().as_str().to_string(),
            value: None,
            hosts: c
                .aggregate
                .as_ref()
                .map(|f| f.hosts.clone())
                .unwrap_or_default(),
            host_count: c
                .aggregate
                .as_ref()
                .map(|f| f.count.max(0) as usize)
                .unwrap_or(0),
            selected: is_selected(c.variant_selection),
            typed: None,
            unavailable: None,
        })
        .collect();
    selected_variants(options)
}

/// The payload hosts of a row with no picker, when they hold more than
/// one payload.
fn payloads(fp: Option<&AggregatePrevalence>) -> Option<VariantPayload> {
    PayloadHosts::differing(fp).map(VariantPayload::Payloads)
}

/// Each repo file path whose hosts hold more than one version, with its
/// versions, in the order the paths first appear (spec § 9.2).
fn build_repo_files(snap: &InspectionSnapshot) -> Vec<AggregateRepoFile> {
    let Some(rpm) = snap.rpm.as_ref() else {
        return Vec::new();
    };
    let mut by_path: Vec<(&str, Vec<&inspectah_core::types::rpm::RepoFile>)> = Vec::new();
    for file in &rpm.repo_files {
        match by_path.iter_mut().find(|(p, _)| *p == file.path) {
            Some((_, files)) => files.push(file),
            None => by_path.push((file.path.as_str(), vec![file])),
        }
    }
    by_path
        .into_iter()
        .filter(|(_, files)| files.len() >= 2)
        .map(|(path, files)| AggregateRepoFile {
            item_id: ItemId::RepoFile {
                path: path.to_string(),
            },
            variants: build_content_variants(
                &files
                    .iter()
                    .map(|f| (&f.content, f.variant_selection, f.aggregate.as_ref()))
                    .collect::<Vec<_>>(),
            ),
        })
        .collect()
}

/// The variants of `options`, `selected` naming the selected option's hash,
/// or empty when none is selected.
/// The options of a value row (spec § 9.2): one per value the hosts hold,
/// in the merge's rank order, each keyed by the hash of its stored value
/// (`value_option_hash`, the key `SelectVariant` checks) and shown by
/// `display`. The selected option is the one equal to `selected`, the
/// value the snapshot holds in `default_target.target` or `tuned_active`.
fn value_variants<T: PartialEq + Serialize>(
    values: &[ValueEntry<T>],
    selected: &T,
    display: impl Fn(&T) -> String,
) -> AggregateVariants {
    selected_variants(
        values
            .iter()
            .map(|v| AggregateVariantOption {
                hash: value_option_hash(&v.value).as_str().to_string(),
                value: Some(display(&v.value)),
                host_count: v.hosts.len(),
                hosts: v.hosts.clone(),
                selected: v.value == *selected,
                typed: None,
                unavailable: None,
            })
            .collect(),
    )
}

fn selected_variants(options: Vec<AggregateVariantOption>) -> AggregateVariants {
    AggregateVariants {
        count: options.len(),
        selected: options
            .iter()
            .find(|o| o.selected)
            .map(|o| o.hash.clone())
            .unwrap_or_default(),
        options,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::Disposition;
    use std::collections::{BTreeMap, HashMap};

    /// A row offers the variant picker by its own kind and shadow, never by
    /// the section it is listed in: a compose file, listed in its own
    /// section, offers one; a cron job, which no variant op names, and a
    /// Configuration row the repo toggle decides do not.
    #[test]
    fn variant_picker_follows_the_row_not_its_section() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".into(),
                host_count: 2,
                hostnames: vec!["host-a".into(), "host-b".into()],
                merged_at: "2026-01-01T00:00:00Z".into(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 2,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };
        let row = |item_id: ItemId| {
            AggregateItem::new(
                item_id,
                &Disposition::included(),
                Vec::new(),
                default_context_triage(),
                HostCopies::Compared,
                None,
                &ctx,
            )
        };
        assert!(offers_variant_picker(&row(ItemId::Compose {
            path: "/srv/app/compose.yaml".into()
        })));
        assert!(!offers_variant_picker(&row(ItemId::CronJob {
            path: "/etc/cron.d/backup".into()
        })));
        let mut repo_file = row(ItemId::Config {
            path: "/etc/yum.repos.d/custom.repo".into(),
        });
        repo_file.shadowed_by = Some(inspectah_core::types::config::ConfigShadow::Repositories);
        assert!(!offers_variant_picker(&repo_file));
    }

    /// Aggregate handlers must read the stored `include` value from snapshot entries,
    /// NOT recompute it from prevalence.  This test builds an NMConnection with
    /// `include: true` but non-universal prevalence (2 of 5 hosts).  The deleted
    /// `aggregate_include_default` function would have returned `false` for this
    /// prevalence — if the handler still recomputes, this test catches it.
    #[test]
    fn aggregate_handlers_use_stored_include_not_recomputed() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::network::{NMConnection, NetworkSection};

        // Build a snapshot with one NMConnection: include=true, prevalence=2/5.
        let conn = NMConnection {
            path: "/etc/NetworkManager/test.nmconnection".to_string(),
            disposition: Disposition::included(), // stored value — should pass through
            aggregate: Some(AggregatePrevalence {
                count: 2,
                total: 5,
                hosts: vec!["host-a".into(), "host-b".into()],
                aggregate_count: None,
                aggregate_hosts: None,
                payload_hosts: None,
                ..Default::default()
            }),
            ..Default::default()
        };

        let snap = InspectionSnapshot {
            schema_version: 1,
            network: Some(NetworkSection {
                connections: vec![conn],
                ..Default::default()
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test-aggregate".to_string(),
                host_count: 5,
                hostnames: vec![
                    "host-a".into(),
                    "host-b".into(),
                    "host-c".into(),
                    "host-d".into(),
                    "host-e".into(),
                ],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 5,
            zones_active: false, // flat list mode for simpler assertion
            repo_conflicts: BTreeMap::new(),
        };

        let mut sections = Vec::new();
        let session = RefineSession::new(snap.clone());
        let advisories = RowAdvisories::new(&session, &snap);
        build_reference_sections(&mut sections, &snap, &ctx, &advisories);

        // Find the network section.
        let net_section = sections
            .iter()
            .find(|s| s.id == "network")
            .expect("network section must exist");

        // Get the first item — our NMConnection (flat list when zones_active=false).
        let items = net_section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");
        assert_eq!(items.len(), 1);

        // The critical assertion: include must be true (stored value),
        // not false (which aggregate_include_default would have returned for 2/5).
        assert!(
            items[0].disposition.is_included(),
            "aggregate handler must use stored include value (true), \
             not recompute from prevalence (which would be false for 2/5 hosts)"
        );
    }

    #[test]
    fn aggregate_flatpak_prevalence_plumbed() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::containers::{ContainerSection, FlatpakApp};
        use inspectah_refine::session::RefineSession;

        let app = FlatpakApp {
            app_id: "org.gnome.Calculator".into(),
            origin: "flathub".into(),
            branch: "stable".into(),
            disposition: Disposition::included(),
            remote: "flathub".into(),
            aggregate: Some(AggregatePrevalence {
                count: 2,
                total: 3,
                hosts: vec!["host-a".into(), "host-b".into()],
                ..Default::default()
            }),
            ..Default::default()
        };

        let snap = InspectionSnapshot {
            schema_version: 1,
            containers: Some(ContainerSection {
                flatpak_apps: vec![app],
                ..Default::default()
            }),
            ..Default::default()
        };

        let session = RefineSession::new(snap.clone());

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test-aggregate".to_string(),
                host_count: 3,
                hostnames: vec!["host-a".into(), "host-b".into(), "host-c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let sections = build_aggregate_sections(&session, &snap, &ctx);

        let container_section = sections
            .iter()
            .find(|s| s.id == "containers")
            .expect("containers section must exist");

        let items = container_section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");

        let flatpak_item = items
            .iter()
            .find(|i| matches!(&i.item_id, ItemId::Flatpak { app_id, .. } if app_id == "org.gnome.Calculator"))
            .expect("flatpak item must exist");

        assert_eq!(
            flatpak_item.prevalence.count, 2,
            "flatpak prevalence count must come from aggregate data, not be zero"
        );
        assert_eq!(flatpak_item.prevalence.total, 3);
    }

    /// Both file-context row kinds refuse a field the server never sends.
    #[test]
    fn fcontext_rows_refuse_unknown_fields() {
        let unparsed = json!({"kind": "unparsed", "raw": "/srv(/.*)? foo", "hosts": ["a"]});
        assert!(serde_json::from_value::<AggregateFcontextRow>(unparsed.clone()).is_ok());
        let mut extra = unparsed;
        extra["item_id"] = json!({"kind": "TunedSelection"});
        assert!(serde_json::from_value::<AggregateFcontextRow>(extra).is_err());

        let rule = json!({
            "kind": "rule",
            "item_id": {"kind": "FcontextRule", "key": {"key": {"kind": "path", "spec": "/srv(/.*)?", "file_type": "all"}}},
            "subject": "/srv(/.*)?", "values": [],
            "disposition": {"kind": "decided", "include": true, "edited": false},
            "level": "plain", "advisories": [],
            "prevalence": {"count": 1, "total": 1, "included_on": 1, "edited_on": 0,
                           "no_decision": 0, "reasons": []}
        });
        assert!(serde_json::from_value::<AggregateFcontextRow>(rule.clone()).is_ok());
        let mut extra = rule;
        extra["raw"] = json!("x");
        assert!(serde_json::from_value::<AggregateFcontextRow>(extra).is_err());
    }

    #[test]
    fn aggregate_language_packages_section_emitted() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "myapp-venv".to_string(),
                    path: "/opt/myapp/venv".to_string(),
                    method: "python venv".to_string(),
                    confidence: "high".to_string(),
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let lang_section = sections.iter().find(|s| s.id == "language_packages");

        assert!(
            lang_section.is_some(),
            "language_packages section should be present"
        );
    }

    #[test]
    fn aggregate_language_packages_prevalence_plumbed() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        // 3/3 hosts — universal, include: true
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "myapp-venv".to_string(),
                    path: "/opt/myapp/venv".to_string(),
                    method: "python venv".to_string(),
                    confidence: "high".to_string(),
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "language_packages")
            .expect("language_packages section must exist");
        let items = section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");
        assert_eq!(items[0].prevalence.count, 3);
        assert_eq!(items[0].prevalence.total, 3);
        assert!(
            items[0].disposition.is_included(),
            "100% prevalence should preserve stored include=true"
        );
    }

    #[test]
    fn aggregate_language_packages_partial_prevalence() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        // 1/3 hosts — divergent, include: false (stored value)
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "stale-venv".to_string(),
                    path: "/opt/stale/venv".to_string(),
                    method: "python venv".to_string(),
                    confidence: "high".to_string(),
                    disposition: Disposition::excluded(),
                    aggregate: Some(AggregatePrevalence {
                        count: 1,
                        total: 3,
                        hosts: vec!["a".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "language_packages")
            .expect("language_packages section must exist");
        let items = section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");
        assert_eq!(items[0].prevalence.count, 1);
        assert_eq!(items[0].prevalence.total, 3);
        assert!(
            !items[0].disposition.is_included(),
            "partial prevalence should preserve stored include=false"
        );
    }

    #[test]
    fn aggregate_language_packages_filters_non_lang_methods() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        // A binary-detection item should NOT appear in language_packages
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "custom-binary".to_string(),
                    path: "/usr/local/bin/custom".to_string(),
                    method: "binary".to_string(),
                    confidence: "medium".to_string(),
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let lang_section = sections.iter().find(|s| s.id == "language_packages");

        assert!(
            lang_section.is_none(),
            "binary-detection items should not produce a language_packages section"
        );
    }

    #[test]
    fn aggregate_unmanaged_files_section_emitted() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            unmanaged_files: Some(UnmanagedFileSection {
                withheld: Vec::new(),
                items: vec![UnmanagedFile {
                    path: "/opt/splunk/bin/splunkd".to_string(),
                    size: 52_000_000,
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 2,
                        total: 3,
                        hosts: vec!["a".into(), "b".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                usr_entries: Vec::new(),
                total_size: 52_000_000,
                total_count: 1,
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            zones_active: true,
            total_hosts: 3,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "unmanaged_files")
            .expect("unmanaged_files section should be present");
        assert_eq!(
            section_items(section).count(),
            1,
            "one row for the one unmanaged file, wherever its zone puts it"
        );
    }

    #[test]
    fn aggregate_unmanaged_files_100_pct_includes() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            unmanaged_files: Some(UnmanagedFileSection {
                withheld: Vec::new(),
                items: vec![UnmanagedFile {
                    path: "/opt/app/server".to_string(),
                    size: 10_000,
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 2,
                        total: 2,
                        hosts: vec!["a".into(), "b".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                usr_entries: Vec::new(),
                total_size: 10_000,
                total_count: 1,
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            zones_active: true,
            total_hosts: 2,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "unmanaged_files")
            .expect("unmanaged_files section should exist");

        let items: Vec<&AggregateItem> = section_items(section).collect();
        assert_eq!(items.len(), 1, "one row for the one unmanaged file");
        assert!(
            items[0].disposition.is_included(),
            "100% prevalence should be included"
        );
    }

    #[test]
    fn aggregate_unmanaged_files_partial_excludes() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            unmanaged_files: Some(UnmanagedFileSection {
                withheld: Vec::new(),
                items: vec![UnmanagedFile {
                    path: "/opt/app/server".to_string(),
                    size: 10_000,
                    disposition: Disposition::excluded(),
                    aggregate: Some(AggregatePrevalence {
                        count: 1,
                        total: 3,
                        hosts: vec!["a".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                usr_entries: Vec::new(),
                total_size: 10_000,
                total_count: 1,
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            zones_active: true,
            total_hosts: 3,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "unmanaged_files")
            .expect("unmanaged_files section should exist");

        let items: Vec<&AggregateItem> = section_items(section).collect();
        assert_eq!(items.len(), 1, "one row for the one unmanaged file");
        assert!(
            !items[0].disposition.is_included(),
            "partial prevalence should be excluded"
        );
    }

    #[test]
    fn language_packages_section_metadata_populated() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        let mut manifest_files = std::collections::BTreeMap::new();
        manifest_files.insert("requirements.txt".to_string(), String::new());

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "myapp-venv".to_string(),
                    path: "/opt/myapp/venv".to_string(),
                    method: "python venv".to_string(),
                    confidence: "high".to_string(),
                    disposition: Disposition::included(),
                    packages: vec![
                        LanguagePackage {
                            name: "flask".to_string(),
                            version: "2.3.0".to_string(),
                            pinned: false,
                        },
                        LanguagePackage {
                            name: "requests".to_string(),
                            version: "2.31.0".to_string(),
                            pinned: false,
                        },
                    ],
                    manifest_files,
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "language_packages")
            .expect("language_packages section must exist");
        let items = section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");

        let meta = serde_json::to_value(
            items[0]
                .section_metadata
                .as_ref()
                .expect("section_metadata should be populated for language packages"),
        )
        .expect("metadata serializes");

        assert_eq!(meta["ecosystem"], "pip");
        assert_eq!(meta["confidence"], "high");
        assert_eq!(meta["package_count"], 2);
        assert_eq!(meta["manifest_basis"], "requirements.txt");

        let packages = meta["packages"]
            .as_array()
            .expect("packages should be array");
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0]["name"], "flask");
        assert_eq!(packages[0]["detected_version"], "2.3.0");
    }

    #[test]
    fn unmanaged_files_section_metadata_populated() {
        use inspectah_core::accounts::account_ref;
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::nonrpm::{
            FileType, ProvenanceSignals, UnmanagedFile, UnmanagedFileSection,
        };
        use inspectah_core::types::ownership::{Mode, Ownership, OwnershipSection, PathRecord};
        use inspectah_refine::session::RefineSession;

        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            unmanaged_files: Some(UnmanagedFileSection {
                items: vec![UnmanagedFile {
                    path: "/var/lib/splunk/data".to_string(),
                    size: 52_000_000,
                    file_type: FileType::ElfBinary,
                    under_var: true,
                    provenance: ProvenanceSignals {
                        file_type: FileType::ElfBinary,
                        last_modified: 1700000000,
                        mutable: true,
                        writable_mount: true,
                        service_working_dir: false,
                    },
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ownership: Some(OwnershipSection {
                paths: BTreeMap::from([(
                    Destination::new("/var/lib/splunk/data").expect("valid path"),
                    PathRecord::File {
                        host: Ownership::Recorded {
                            owner: account_ref(1001, Some("splunk".into())),
                            group: account_ref(1001, Some("splunk".into())),
                            mode: Mode::new(0o755).expect("valid mode"),
                        },
                        clamp: None,
                    },
                )]),
                ..Default::default()
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: true,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "unmanaged_files")
            .expect("unmanaged_files section must exist");

        let items: Vec<&AggregateItem> = section_items(section).collect();
        assert_eq!(items.len(), 1, "one row for the one unmanaged file");

        let meta = serde_json::to_value(
            items[0]
                .section_metadata
                .as_ref()
                .expect("section_metadata should be populated for unmanaged files"),
        )
        .expect("metadata serializes");

        assert_eq!(meta["file_type"], "elf_binary");
        assert_eq!(meta["size"], 52_000_000);
        assert_eq!(meta["under_var"], true);

        let prov = &meta["provenance"];
        assert_eq!(prov["last_modified"], 1700000000_u64);
        assert_eq!(prov["uid"], 1001);
        assert_eq!(prov["gid"], 1001);
        assert_eq!(prov["permissions"], "0755");
        assert_eq!(prov["writable_mount"], true);
        assert_eq!(prov["mutability"], true);
        assert_eq!(prov["service_working_dir"], false);
    }

    #[test]
    fn non_metadata_sections_have_no_section_metadata() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        // A binary-detection item goes to the nonrpm section, not language_packages
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "custom-tool".to_string(),
                    path: "/opt/tool".to_string(),
                    method: "binary-detection".to_string(),
                    confidence: "medium".to_string(),
                    disposition: Disposition::included(),
                    aggregate: Some(AggregatePrevalence {
                        count: 2,
                        total: 2,
                        hosts: vec!["a".into(), "b".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 2,
                hostnames: vec!["a".into(), "b".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 2,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let nonrpm_section = sections
            .iter()
            .find(|s| s.id == "non_rpm_software")
            .expect("nonrpm section must exist");
        let items = nonrpm_section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");

        assert!(
            items[0].section_metadata.is_none(),
            "non-RPM software section should not have section_metadata"
        );
        assert!(
            items[0].variant_payload.is_none(),
            "non-RPM software section should not have variant_payload"
        );
    }

    #[test]
    fn language_package_variant_payload_populated() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        // Two hosts with the same pip:/opt/app/venv but different package lists.
        // The merge layer produces two NonRpmItem entries with the same
        // identity key but different content — simulated here directly.
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![
                    NonRpmItem {
                        name: "app-venv".to_string(),
                        path: "/opt/app/venv".to_string(),
                        method: "python venv".to_string(),
                        confidence: "high".to_string(),
                        disposition: Disposition::included(),
                        packages: vec![
                            LanguagePackage {
                                name: "flask".to_string(),
                                version: "2.3.0".to_string(),
                                pinned: false,
                            },
                            LanguagePackage {
                                name: "requests".to_string(),
                                version: "2.31.0".to_string(),
                                pinned: false,
                            },
                        ],
                        aggregate: Some(AggregatePrevalence {
                            count: 2,
                            total: 3,
                            hosts: vec!["host-a".into(), "host-b".into()],
                            aggregate_count: Some(3),
                            aggregate_hosts: Some(vec![
                                "host-a".into(),
                                "host-b".into(),
                                "host-c".into(),
                            ]),
                            payload_hosts: None,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    NonRpmItem {
                        name: "app-venv".to_string(),
                        path: "/opt/app/venv".to_string(),
                        method: "python venv".to_string(),
                        confidence: "high".to_string(),
                        disposition: Disposition::included(),
                        packages: vec![
                            LanguagePackage {
                                name: "flask".to_string(),
                                version: "2.2.5".to_string(),
                                pinned: false,
                            },
                            LanguagePackage {
                                name: "requests".to_string(),
                                version: "2.28.0".to_string(),
                                pinned: false,
                            },
                        ],
                        aggregate: Some(AggregatePrevalence {
                            count: 1,
                            total: 3,
                            hosts: vec!["host-c".into()],
                            aggregate_count: Some(3),
                            aggregate_hosts: Some(vec![
                                "host-a".into(),
                                "host-b".into(),
                                "host-c".into(),
                            ]),
                            payload_hosts: None,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                ],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["host-a".into(), "host-b".into(), "host-c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let lang_section = sections
            .iter()
            .find(|s| s.id == "language_packages")
            .expect("language_packages section must exist");

        let items = lang_section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");

        // Both items should have variant_payload populated.
        for item in items {
            assert!(
                item.variant_payload.is_some(),
                "variant_payload should be populated for divergent language package items"
            );
            assert!(
                item.variants.is_some(),
                "variants should be populated for divergent language package items"
            );
        }

        // Verify the payload structure: variant_packages with 2 entries.
        let Some(VariantPayload::LanguageEnv(payload)) = items[0].variant_payload.clone() else {
            panic!("variant_payload should be a language environment payload");
        };
        assert_eq!(
            payload.variant_packages.len(),
            2,
            "should have 2 variant package lists"
        );

        // Each variant should have a distinct content_hash.
        let hashes: Vec<&str> = payload
            .variant_packages
            .iter()
            .map(|v| v.content_hash.as_str())
            .collect();
        assert_ne!(
            hashes[0], hashes[1],
            "variant package lists with different packages must have different content hashes"
        );

        // Verify host counts are plumbed through.
        assert_eq!(payload.variant_packages[0].host_count, 2);
        assert_eq!(payload.variant_packages[1].host_count, 1);
        assert_eq!(payload.variant_packages[0].packages.len(), 2);
        assert_eq!(payload.variant_packages[1].packages.len(), 2);
    }

    #[test]
    fn language_package_no_variant_payload_when_single() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        // Single entry — no variants, variant_payload should be None.
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "app-venv".to_string(),
                    path: "/opt/app/venv".to_string(),
                    method: "python venv".to_string(),
                    confidence: "high".to_string(),
                    disposition: Disposition::included(),
                    packages: vec![LanguagePackage {
                        name: "flask".to_string(),
                        version: "2.3.0".to_string(),
                        pinned: false,
                    }],
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let lang_section = sections
            .iter()
            .find(|s| s.id == "language_packages")
            .expect("language_packages section must exist");
        let items = lang_section.items.as_ref().expect("flat items list");

        assert!(
            items[0].variant_payload.is_none(),
            "single language package should not have variant_payload"
        );
        assert!(
            items[0].variants.is_none(),
            "single language package should not have variants"
        );
    }

    #[test]
    fn unmanaged_file_variant_payload_populated() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        // Two hosts with /opt/app/server at the same path but different content.
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            unmanaged_files: Some(UnmanagedFileSection {
                withheld: Vec::new(),
                items: vec![
                    UnmanagedFile {
                        path: "/opt/app/server".to_string(),
                        size: 1_000_000,
                        disposition: Disposition::included(),
                        content_hash: "aaa111".to_string(),
                        aggregate: Some(AggregatePrevalence {
                            count: 2,
                            total: 3,
                            hosts: vec!["host-a".into(), "host-b".into()],
                            aggregate_count: Some(3),
                            aggregate_hosts: Some(vec![
                                "host-a".into(),
                                "host-b".into(),
                                "host-c".into(),
                            ]),
                            payload_hosts: None,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    UnmanagedFile {
                        path: "/opt/app/server".to_string(),
                        size: 1_200_000,
                        disposition: Disposition::included(),
                        content_hash: "bbb222".to_string(),
                        aggregate: Some(AggregatePrevalence {
                            count: 1,
                            total: 3,
                            hosts: vec!["host-c".into()],
                            aggregate_count: Some(3),
                            aggregate_hosts: Some(vec![
                                "host-a".into(),
                                "host-b".into(),
                                "host-c".into(),
                            ]),
                            payload_hosts: None,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                ],
                usr_entries: Vec::new(),
                total_size: 2_200_000,
                total_count: 2,
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["host-a".into(), "host-b".into(), "host-c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let unmanaged_section = sections
            .iter()
            .find(|s| s.id == "unmanaged_files")
            .expect("unmanaged_files section must exist");

        let items = unmanaged_section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");

        // Both items should have variant_payload populated.
        for item in items {
            assert!(
                item.variant_payload.is_some(),
                "variant_payload should be populated for divergent unmanaged file items"
            );
            assert!(
                item.variants.is_some(),
                "variants should be populated for divergent unmanaged file items"
            );
        }

        // Verify the payload structure: variant_metadata with 2 entries.
        let Some(VariantPayload::UnmanagedFile(payload)) = items[0].variant_payload.clone() else {
            panic!("variant_payload should be an unmanaged file payload");
        };
        assert_eq!(
            payload.variant_metadata.len(),
            2,
            "should have 2 variant metadata entries"
        );

        // Check distinct content hashes.
        assert_eq!(payload.variant_metadata[0].content_hash, "aaa111");
        assert_eq!(payload.variant_metadata[1].content_hash, "bbb222");

        // Check size and last_modified are carried through.
        assert_eq!(payload.variant_metadata[0].size, 1_000_000);
        assert_eq!(payload.variant_metadata[1].size, 1_200_000);

        // Check host counts.
        assert_eq!(payload.variant_metadata[0].host_count, 2);
        assert_eq!(payload.variant_metadata[1].host_count, 1);
    }

    /// A row that is not offered, a withheld Latin-1 file with no digest or
    /// a keyed file whose bytes no input held (spec § 6.2), is not a
    /// variant, and refine refuses a selection naming it. The view offers
    /// only the variants a `SelectVariant` can name, and lists the other
    /// row's hosts apart from them; with one offered variant left, it
    /// offers no choice at all.
    #[test]
    fn unmanaged_variants_offer_only_selections_refine_accepts() {
        use inspectah_core::aggregate::merge::{ClassPaths, merge_unmanaged_file_sections};
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{
            FileType, PayloadRedaction, UncheckedPayload, UnmanagedFile, UnmanagedFileSection,
        };
        use inspectah_refine::types::{ContentHash, RefineError, RefinementOp};

        const PATH: &str = "/opt/app/service.conf";
        let shipped = |content: &str| UnmanagedFile {
            path: PATH.to_string(),
            file_type: FileType::Config,
            disposition: Disposition::included(),
            content_hash: ContentHash::from_content(content.as_bytes())
                .as_str()
                .to_string(),
            ..Default::default()
        };
        let withheld = UnmanagedFile {
            path: PATH.to_string(),
            file_type: FileType::Config,
            disposition: Disposition::included(),
            payload_redaction: PayloadRedaction::Withheld(UncheckedPayload::NotUtf8),
            ..Default::default()
        };

        let not_held = UnmanagedFile {
            bytes_held: Some(false),
            ..shipped("a=9\n")
        };

        // (rows by host, how many selectable variants the view offers)
        let mut cases = Vec::new();
        for other in [withheld, not_held] {
            cases.push((vec![shipped("a=1\n"), other.clone()], 0));
            cases.push((vec![shipped("a=1\n"), other, shipped("a=2\n")], 2));
        }
        for (rows, offered) in cases {
            let unoffered = rows[1].content_hash.clone();
            let hostnames: Vec<String> = ["host-a", "host-b", "host-c"][..rows.len()]
                .iter()
                .map(|h| h.to_string())
                .collect();
            let sections = rows
                .into_iter()
                .map(|item| {
                    Some(UnmanagedFileSection {
                        items: vec![item],
                        total_count: 1,
                        ..Default::default()
                    })
                })
                .collect();
            let merged = merge_unmanaged_file_sections(
                sections,
                hostnames.len(),
                &hostnames,
                &ClassPaths::default(),
            )
            .unwrap();
            let snap = InspectionSnapshot {
                schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
                unmanaged_files: Some(merged),
                ..Default::default()
            };
            let ctx = AggregateContext {
                aggregate_meta: AggregateSnapshotMeta {
                    label: "test".to_string(),
                    host_count: hostnames.len(),
                    hostnames: hostnames.clone(),
                    merged_at: "2026-01-01T00:00:00Z".to_string(),
                    baseline_provisional: false,
                    section_host_counts: BTreeMap::new(),
                    hosts: Vec::new(),
                },
                zones: HashMap::new(),
                total_hosts: hostnames.len(),
                zones_active: false,
                repo_conflicts: BTreeMap::new(),
            };

            let session = RefineSession::new(snap.clone());
            let sections = build_aggregate_sections(&session, &snap, &ctx);
            let items = sections
                .iter()
                .find(|s| s.id == "unmanaged_files")
                .and_then(|s| s.items.clone())
                .expect("unmanaged_files flat items");
            assert_eq!(
                items.len(),
                1,
                "one row per path, every entry its variant or observation"
            );

            for item in &items {
                let options = item.variants.as_ref().map(|v| v.options.as_slice());
                assert_eq!(options.map_or(0, <[_]>::len), offered, "{offered} offered");
                for option in options.unwrap_or_default() {
                    let target = ContentHash::new(option.hash.clone())
                        .unwrap_or_else(|e| panic!("offered hash {:?}: {e}", option.hash));
                    let mut session = RefineSession::new(snap.clone());
                    session
                        .apply(RefinementOp::SelectVariant {
                            item_id: item.item_id.clone(),
                            target,
                            acknowledged: false,
                        })
                        .unwrap_or_else(|e| {
                            panic!("refine refuses offered {:?}: {e}", option.hash)
                        });
                }

                let Some(VariantPayload::UnmanagedFile(payload)) = item.variant_payload.clone()
                else {
                    panic!("an unmanaged file payload");
                };
                assert_eq!(payload.variant_metadata.len(), hostnames.len() - 1);
                assert!(
                    payload
                        .variant_metadata
                        .iter()
                        .all(|v| !v.content_hash.is_empty())
                );
                let [unshipped] = payload.unshipped.as_slice() else {
                    panic!("one unshipped observation: {:?}", payload.unshipped.len());
                };
                assert_eq!(unshipped.hosts, ["host-b"]);
                assert_eq!(unshipped.host_count, 1);
                assert_eq!(unshipped.file_type, "config");
            }
            if !unoffered.is_empty() {
                let refused = RefineSession::new(snap.clone()).apply(RefinementOp::SelectVariant {
                    item_id: items[0].item_id.clone(),
                    target: ContentHash::new(unoffered).unwrap(),
                    acknowledged: false,
                });
                assert!(
                    matches!(refused, Err(RefineError::UnknownTarget(_))),
                    "a key no input held is not an option: {refused:?}"
                );
            }
        }
    }

    #[test]
    fn unmanaged_file_no_variant_payload_when_single() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        // Single file — no variants.
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            unmanaged_files: Some(UnmanagedFileSection {
                withheld: Vec::new(),
                items: vec![UnmanagedFile {
                    path: "/opt/app/server".to_string(),
                    size: 1_000_000,
                    disposition: Disposition::included(),
                    content_hash: "aaa111".to_string(),
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                usr_entries: Vec::new(),
                total_size: 1_000_000,
                total_count: 1,
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let unmanaged_section = sections
            .iter()
            .find(|s| s.id == "unmanaged_files")
            .expect("unmanaged_files section must exist");
        let items = unmanaged_section.items.as_ref().expect("flat items list");

        assert!(
            items[0].variant_payload.is_none(),
            "single unmanaged file should not have variant_payload"
        );
        assert!(
            items[0].variants.is_none(),
            "single unmanaged file should not have variants"
        );
    }

    #[test]
    fn pip_dist_info_manifest_basis_synthesized() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};
        use inspectah_refine::session::RefineSession;

        // pip dist-info entry with NO manifest_files — manifest_basis
        // should fall back to "dist-info" from the method name.
        let snap = InspectionSnapshot {
            schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "system-pip".to_string(),
                    path: "/usr/lib/python3.9/site-packages".to_string(),
                    method: "pip dist-info".to_string(),
                    confidence: "medium".to_string(),
                    disposition: Disposition::included(),
                    packages: vec![LanguagePackage {
                        name: "setuptools".to_string(),
                        version: "53.0.0".to_string(),
                        pinned: false,
                    }],
                    manifest_files: std::collections::BTreeMap::new(),
                    aggregate: Some(AggregatePrevalence {
                        count: 3,
                        total: 3,
                        hosts: vec!["a".into(), "b".into(), "c".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env_files: vec![],
            }),
            ..Default::default()
        };

        let ctx = AggregateContext {
            aggregate_meta: AggregateSnapshotMeta {
                label: "test".to_string(),
                host_count: 3,
                hostnames: vec!["a".into(), "b".into(), "c".into()],
                merged_at: "2026-01-01T00:00:00Z".to_string(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            },
            zones: HashMap::new(),
            total_hosts: 3,
            zones_active: false,
            repo_conflicts: BTreeMap::new(),
        };

        let session = RefineSession::new(snap.clone());
        let sections = build_aggregate_sections(&session, &snap, &ctx);
        let section = sections
            .iter()
            .find(|s| s.id == "language_packages")
            .expect("language_packages section must exist");
        let items = section
            .items
            .as_ref()
            .expect("zones_active=false produces flat items list");

        let meta = serde_json::to_value(
            items[0]
                .section_metadata
                .as_ref()
                .expect("section_metadata should be populated"),
        )
        .expect("metadata serializes");

        assert_eq!(
            meta["manifest_basis"], "dist-info",
            "pip dist-info items with empty manifest_files should get manifest_basis='dist-info'"
        );
    }
}
