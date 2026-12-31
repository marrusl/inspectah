pub mod advisories;
pub mod facts;
pub mod merge;
pub mod notices;
pub mod ownership;
pub mod validate;

pub use facts::{
    Contribution, Contributions, HostContribution, ItemKey, MergedFacts, MergedRows, RowKind,
};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::baseline::{ResolutionStrategy, TargetImageIdentity};
use crate::snapshot::{HOSTNAME_OVERRIDE_SOURCE, InspectionSnapshot, SCHEMA_VERSION};
use crate::types::aggregate::{
    AggregatePrevalence, AggregateSnapshotMeta, HostBaseline, HostNameSource, HostRecord,
    PrevalenceZone,
};
use crate::types::completeness::{Completeness, InspectorId};
use crate::types::redaction::RedactionState;
use crate::types::selinux::FLEET_MODULES_WITHHELD_CODE;

use self::merge::{
    VendorUnitOwners, merge_config_sections, merge_container_sections, merge_kernelboot_sections,
    merge_network_sections, merge_nonrpm_sections, merge_ownership_sections, merge_rpm_sections,
    merge_scheduled_sections, merge_selinux_sections, merge_service_sections,
    merge_storage_sections, merge_unmanaged_file_sections, merge_usersgroups_sections,
    vendor_unit_owners,
};
use self::validate::{
    AggregateValidationError, AggregateWarning, HostIdentity, InputWarning, host_labels,
};

/// The zone of an item: `Divergent` when its hosts hold more than one
/// version or state of it, however many hosts have it, otherwise the zone
/// of its host count ([`host_count_zone`]).
pub fn classify_zone(prevalence: &AggregatePrevalence) -> PrevalenceZone {
    if prevalence.hosts_differ() {
        PrevalenceZone::Divergent
    } else {
        host_count_zone(prevalence)
    }
}

/// The zone of a host count alone, whatever the hosts hold.
///
/// - **Consensus**: Item appears on all hosts (count == total)
/// - **NearConsensus**: Item appears on at least half the hosts (count * 2 >= total)
/// - **Divergent**: Item appears on fewer than half the hosts (count * 2 < total)
pub fn host_count_zone(prevalence: &AggregatePrevalence) -> PrevalenceZone {
    if prevalence.count == prevalence.total {
        PrevalenceZone::Consensus
    } else if prevalence.count * 2 >= prevalence.total {
        PrevalenceZone::NearConsensus
    } else {
        PrevalenceZone::Divergent
    }
}

/// One metadata record per host, in canonical host order (spec § 6.11):
/// the host's label, how its name was obtained, the rest of its `meta`
/// and the release and digest of the base it was checked against.
fn host_records(
    identities: &[HostIdentity],
    labels: &[String],
    snapshots: &[InspectionSnapshot],
) -> Vec<HostRecord> {
    identities
        .iter()
        .zip(labels)
        .zip(snapshots)
        .map(|((identity, label), snap)| {
            let name_source = match identity {
                HostIdentity::Unnamed { .. } => HostNameSource::Unnamed,
                HostIdentity::Named(_)
                    if snap.meta.get("hostname_source").and_then(|v| v.as_str())
                        == Some(HOSTNAME_OVERRIDE_SOURCE) =>
                {
                    HostNameSource::Override
                }
                HostIdentity::Named(_) => HostNameSource::Detected,
            };
            HostRecord {
                name: label.clone(),
                name_source,
                meta: snap
                    .meta
                    .iter()
                    .filter(|(key, _)| key.as_str() != "hostname")
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
                baseline: HostBaseline::of(&snap.baseline),
            }
        })
        .collect()
}

/// The packages beyond its recorded leaves that pull each package in on
/// one host, by `name.arch`, with those pullers: what only pipeline
/// computes, the closures of the host's carried unit owners. The merge
/// names them beside the leaves in every host's `installed_with`
/// contribution to the package, from every host that carries it, whether
/// it is explicit there or not.
pub type HostPullers<'a> = &'a dyn Fn(&InspectionSnapshot) -> HashMap<String, BTreeSet<String>>;

/// [`merge_snapshots_with`] with no puller beyond each host's leaves: an
/// `installed_with` row names its leaf parents only.
/// `inspectah_pipeline::defaults::merge_fleet`, which the aggregate
/// command runs, also names the carried unit owners.
pub fn merge_snapshots(
    snapshots: Vec<InspectionSnapshot>,
    label: Option<&str>,
    target_image_override: Option<&str>,
) -> Result<(MergedFacts, Vec<AggregateWarning>), Vec<AggregateValidationError>> {
    merge_snapshots_with(snapshots, label, target_image_override, &|_| HashMap::new())
}

/// Merge multiple host snapshots into the facts of one fleet.
///
/// Validates inputs first — returns hard errors if validation fails.
/// On success, returns the merged facts and any non-fatal warnings. The
/// merge records what each host has and decided and decides no default:
/// `inspectah_pipeline::defaults::decide_fleet` turns the facts into the
/// aggregate snapshot.
///
/// - `label`: Optional label for the aggregate (defaults to `"aggregate"`).
/// - `target_image_override`: If provided, overrides auto-detected target image with `CliOverride` strategy.
/// - `pullers`: each host's pullers beyond its leaves ([`HostPullers`]).
pub fn merge_snapshots_with(
    snapshots: Vec<InspectionSnapshot>,
    label: Option<&str>,
    target_image_override: Option<&str>,
    pullers: HostPullers<'_>,
) -> Result<(MergedFacts, Vec<AggregateWarning>), Vec<AggregateValidationError>> {
    let mut validation = validate::validate_snapshots(&snapshots);
    // The override is compared, and used, as the scan normalizes
    // `--base-image`. One that does not normalize matches no input and
    // is refused as not scanned against.
    let target_image_override = target_image_override.map(|raw| {
        crate::baseline::normalize_image_ref(raw)
            .map(|r| r.as_str().to_string())
            .unwrap_or_else(|_| raw.to_string())
    });
    if let Some(target) = &target_image_override {
        validation
            .errors
            .extend(validate::validate_target_override(&snapshots, target));
    }
    if !validation.errors.is_empty() {
        return Err(validation.errors);
    }
    // Validation names the most common target; the fleet takes the
    // override when one is given.
    if let Some(target) = &target_image_override {
        for warning in &mut validation.warnings {
            if let AggregateWarning::BaselineConflict { selected, .. } = warning {
                selected.clone_from(target);
            }
        }
    }

    let total = snapshots.len();

    // CANONICAL HOST ORDERING: sort snapshots by host identity FIRST
    // (named hosts by hostname, then unnamed ones by scan time and
    // content digest), then derive the hostnames vec. All downstream code
    // uses index into this sorted vec as host_idx. This is the SINGLE
    // source of truth for host ordering. Validation has refused duplicate
    // identities, and host_labels numbers the unnamed ones, so every
    // label is distinct.
    let mut indexed: Vec<(HostIdentity, InspectionSnapshot)> = snapshots
        .into_iter()
        .map(|s| (HostIdentity::of(&s), s))
        .collect();
    indexed.sort_by(|(a, _), (b, _)| a.cmp(b));
    let (identities, sorted_snapshots): (Vec<HostIdentity>, Vec<InspectionSnapshot>) =
        indexed.into_iter().unzip();
    let hostnames = host_labels(&identities);

    let section_host_counts = compute_section_host_counts(&sorted_snapshots);

    // Snapshot-level field merging
    let (target_image, baseline_provisional) =
        select_target_image(&sorted_snapshots, target_image_override.as_deref());
    let baseline_host_idx = select_baseline_input(&sorted_snapshots, &target_image.image_ref);
    let baseline = sorted_snapshots[baseline_host_idx].baseline.clone();
    let completeness = merge_completeness(&sorted_snapshots);

    let aggregate_meta = AggregateSnapshotMeta {
        label: label.unwrap_or("aggregate").to_string(),
        host_count: total,
        hostnames: hostnames.clone(),
        merged_at: crate::util::now_rfc3339_utc(),
        baseline_provisional,
        section_host_counts,
        hosts: host_records(&identities, &hostnames, &sorted_snapshots),
    };

    // The machine-state class wins over every section: the paths that
    // are a class row on any host are settled before anything merges.
    let class = merge::ClassPaths::from_hosts(&sorted_snapshots);

    // Extract section Option vecs for adapters (consumed by value)
    let rpm_sections: Vec<Option<_>> = sorted_snapshots.iter().map(|s| s.rpm.clone()).collect();
    let config_sections: Vec<Option<_>> =
        sorted_snapshots.iter().map(|s| s.config.clone()).collect();
    let service_sections: Vec<Option<_>> =
        sorted_snapshots.iter().map(|s| s.units.clone()).collect();
    let network_sections: Vec<Option<_>> =
        sorted_snapshots.iter().map(|s| s.network.clone()).collect();
    let storage_sections: Vec<Option<_>> =
        sorted_snapshots.iter().map(|s| s.storage.clone()).collect();
    let scheduled_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.scheduled_tasks.clone())
        .collect();
    let container_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.containers.clone())
        .collect();
    let nonrpm_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.non_rpm_software.clone())
        .collect();
    let unmanaged_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.unmanaged_files.clone())
        .collect();
    let kernelboot_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.kernel_boot.clone())
        .collect();
    let selinux_sections: Vec<Option<_>> =
        sorted_snapshots.iter().map(|s| s.selinux.clone()).collect();
    let usergroup_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.users_groups.clone())
        .collect();

    let mut merged = InspectionSnapshot::compared_with(target_image, baseline);
    merged.schema_version = SCHEMA_VERSION;
    merged.aggregate_meta = Some(aggregate_meta);
    merged.completeness = completeness;
    // Redaction state is per-host; aggregate merges don't carry it.
    merged.redaction_state = None;
    merged.sensitive_snapshot = sorted_snapshots.iter().any(|s| s.sensitive_snapshot);
    merged.preserved_credentials = sorted_snapshots.iter().any(|s| s.preserved_credentials);
    merged.preserved_ssh_keys = sorted_snapshots.iter().any(|s| s.preserved_ssh_keys);
    merged.redaction_skipped = sorted_snapshots.iter().any(|s| s.is_unredacted());

    // Subscription merge: OR the boolean, pick winner by latest typed expiry
    merged.preserved_subscription = sorted_snapshots.iter().any(|s| s.preserved_subscription);

    let subscription_candidates: Vec<_> = sorted_snapshots
        .iter()
        .filter(|s| s.subscription.is_some() && !s.subscription.as_ref().unwrap().incomplete)
        .collect();

    if !subscription_candidates.is_empty() {
        // Helper: extract hostname for tiebreak (prefer section field, fall back to meta)
        let hostname_of = |snap: &InspectionSnapshot| -> String {
            snap.subscription
                .as_ref()
                .and_then(|s| s.source_hostname.as_deref())
                .or_else(|| snap.meta.get("hostname").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string()
        };

        let winner = subscription_candidates
            .iter()
            .max_by(|a, b| {
                let ea = a.subscription.as_ref().and_then(|s| s.earliest_expiry);
                let eb = b.subscription.as_ref().and_then(|s| s.earliest_expiry);
                match (ea, eb) {
                    (Some(a_exp), Some(b_exp)) => {
                        // Typed comparison + hostname tiebreak: lexicographically
                        // first (smallest) hostname wins for deterministic ordering.
                        // Reversed comparison makes smallest appear "greater" to max_by.
                        a_exp
                            .cmp(&b_exp)
                            .then_with(|| hostname_of(b).cmp(&hostname_of(a)))
                    }
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    // hostname tiebreak: lexicographically first (smallest) hostname wins
                    (None, None) => hostname_of(b).cmp(&hostname_of(a)),
                }
            })
            .unwrap();
        merged.subscription = winner.subscription.clone();
    }

    // os_release from first host (already sorted by hostname)
    merged.os_release = sorted_snapshots.first().and_then(|s| s.os_release.clone());

    // system_type: use first host (all should match per validation)
    merged.system_type = sorted_snapshots
        .first()
        .map(|s| s.system_type.clone())
        .unwrap_or_default();

    // meta: each host's keys live in its own record
    // (`aggregate_meta.hosts`); the fleet's map holds only its stamp.
    merged.meta = std::collections::BTreeMap::from([(
        "aggregate_source".into(),
        serde_json::Value::String("aggregate".into()),
    )]);

    // warnings: union all, dedup by (inspector, message)
    let mut merged_warnings: Vec<crate::types::warnings::Warning> = Vec::new();
    for snap in &sorted_snapshots {
        for w in &snap.warnings {
            let already = merged_warnings
                .iter()
                .any(|existing| existing.inspector == w.inspector && existing.message == w.message);
            if !already {
                merged_warnings.push(w.clone());
            }
        }
    }
    merged.warnings = merged_warnings;

    // redactions: union all, dedup by PartialEq
    let mut merged_redactions: Vec<crate::types::redaction::RedactionFinding> = Vec::new();
    for snap in &sorted_snapshots {
        for r in &snap.redactions {
            if !merged_redactions.iter().any(|existing| existing == r) {
                merged_redactions.push(r.clone());
            }
        }
    }
    merged.redactions = merged_redactions;

    // secrets_in_place: union all, equal rows once. Which host a row is
    // from is not kept, as for redactions.
    let mut listed = HashSet::new();
    let in_place = sorted_snapshots.iter().flat_map(|s| &s.secrets_in_place);
    merged.secrets_in_place = in_place
        .filter(|row| listed.insert(*row))
        .cloned()
        .collect();

    // redaction_hints: union all, dedup by PartialEq
    let mut merged_hints: Vec<crate::types::redaction::RedactionHint> = Vec::new();
    for snap in &sorted_snapshots {
        for h in &snap.redaction_hints {
            if !merged_hints.iter().any(|existing| existing == h) {
                merged_hints.push(h.clone());
            }
        }
    }
    merged.redaction_hints = merged_hints;

    // Merge each section via adapters
    let rpm_merge_result =
        merge_rpm_sections(rpm_sections, total, &hostnames, baseline_host_idx, &class);
    if let Some((rpm_section, repo_conflicts)) = rpm_merge_result {
        merged.rpm = Some(rpm_section);
        merged.rpm_repo_conflicts = repo_conflicts;
    }
    merged.config = merge_config_sections(config_sections, total, &hostnames, &class);
    let unit_owners: Vec<VendorUnitOwners> = sorted_snapshots
        .iter()
        .map(|s| vendor_unit_owners(s.rpm.as_ref()))
        .collect();
    merged.units =
        merge_service_sections(service_sections, &unit_owners, total, &hostnames, &class);
    merged.network = merge_network_sections(network_sections, total, &hostnames, &class);
    merged.storage = merge_storage_sections(storage_sections, total, &hostnames, &class);
    merged.scheduled_tasks =
        merge_scheduled_sections(scheduled_sections, total, &hostnames, &class);
    merged.containers = merge_container_sections(container_sections, total, &hostnames, &class);
    merged.non_rpm_software = merge_nonrpm_sections(nonrpm_sections, total, &hostnames, &class);
    merged.unmanaged_files =
        merge_unmanaged_file_sections(unmanaged_sections, total, &hostnames, &class);
    merged.kernel_boot = merge_kernelboot_sections(kernelboot_sections, total, &hostnames, &class);
    merged.selinux = merge_selinux_sections(selinux_sections, total, &hostnames, &class);
    // One warning for the fleet's withheld modules: an input aggregate's
    // copy names fewer hosts or modules than this merge's.
    merged
        .warnings
        .retain(|w| w.code() != Some(FLEET_MODULES_WITHHELD_CODE));
    merged.warnings.extend(
        merged
            .selinux
            .as_ref()
            .and_then(|s| s.module_inventory.fleet_warning()),
    );
    let ownership_sections: Vec<Option<_>> = sorted_snapshots
        .iter()
        .map(|s| s.ownership.as_ref())
        .collect();
    let staged = ownership::variant_hosts(&merged);
    merged.ownership = merge_ownership_sections(&ownership_sections, &hostnames, &staged);
    // After ownership: the users list leaves out what it resolves as a
    // directory account.
    merged.users_groups = merge_usersgroups_sections(
        usergroup_sections,
        total,
        &hostnames,
        merged.ownership.as_ref(),
    );

    let contributions = facts::record_contributions(&sorted_snapshots, &hostnames, &class, pullers);
    facts::write_tallies(&mut merged, &contributions);

    let mut warnings = validation.warnings;
    warnings.extend(
        redaction_state_differs(&sorted_snapshots, &hostnames).map(AggregateWarning::Inputs),
    );

    Ok((
        MergedFacts::new(merged, &sorted_snapshots, &hostnames, contributions),
        warnings,
    ))
}

/// The warning that some inputs were scanned with redaction off and some
/// with it on (spec § 6.2), naming the hosts in each state in host order.
/// A host whose state is unknown or unrecorded is in neither list.
fn redaction_state_differs(
    hosts: &[InspectionSnapshot],
    hostnames: &[String],
) -> Option<InputWarning> {
    let (mut raw_hosts, mut redacted_hosts) = (Vec::new(), Vec::new());
    for (host, name) in hosts.iter().zip(hostnames) {
        match &host.redaction_state {
            Some(RedactionState::Raw) => raw_hosts.push(name.clone()),
            Some(
                RedactionState::FullyRedacted { .. }
                | RedactionState::PartiallyRedacted { .. }
                | RedactionState::SensitiveRetained { .. },
            ) => redacted_hosts.push(name.clone()),
            Some(RedactionState::Unknown) | None => {}
        }
    }
    (!raw_hosts.is_empty() && !redacted_hosts.is_empty()).then_some(
        InputWarning::RedactionStateDiffers {
            raw_hosts,
            redacted_hosts,
        },
    )
}

type SectionChecker = (&'static str, fn(&InspectionSnapshot) -> bool);

/// Count how many hosts have each section present.
///
/// A section in which nothing was read is not counted. Two kinds can be
/// stored that way and say so from their own data, each with its own
/// `any_read`:
/// - SELinux ([`SelinuxSection::any_read`](crate::types::selinux::SelinuxSection::any_read)):
///   an aggregate of hosts with no SELinux data keeps one only to name
///   them, and a host whose reads all failed has one too.
/// - Kernel and boot ([`KernelBootSection::any_read`](crate::types::kernelboot::KernelBootSection::any_read)):
///   the collector keeps the section when its primary reads all fail.
///
/// Every other section is counted when present. rpm, storage and
/// users_groups store no section without a successful primary read.
/// units, network, containers, scheduled_tasks, non_rpm_software, config
/// and unmanaged_files can keep an empty section after failed reads, but
/// that section holds the same data as a host with nothing of that kind:
/// the units section a failed `systemctl list-unit-files` leaves is the
/// one a successful listing of no unit leaves. Both are counted.
fn compute_section_host_counts(snapshots: &[InspectionSnapshot]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();

    let section_checkers: &[SectionChecker] = &[
        ("rpm", |s| s.rpm.is_some()),
        ("config", |s| s.config.is_some()),
        ("units", |s| s.units.is_some()),
        ("network", |s| s.network.is_some()),
        ("storage", |s| s.storage.is_some()),
        ("scheduled_tasks", |s| s.scheduled_tasks.is_some()),
        ("containers", |s| s.containers.is_some()),
        ("non_rpm_software", |s| s.non_rpm_software.is_some()),
        ("unmanaged_files", |s| s.unmanaged_files.is_some()),
        ("kernel_boot", |s| {
            s.kernel_boot.as_ref().is_some_and(|s| s.any_read())
        }),
        ("selinux", |s| {
            s.selinux.as_ref().is_some_and(|s| s.any_read())
        }),
        ("users_groups", |s| s.users_groups.is_some()),
    ];

    for (name, checker) in section_checkers {
        let count = snapshots.iter().filter(|s| checker(s)).count();
        if count > 0 {
            counts.insert((*name).to_string(), count);
        }
    }

    counts
}

/// Select the target image for the merged snapshot.
///
/// If `target_image_override` is provided, use it with `CliOverride` strategy.
/// Otherwise, find the most-common `target_image` across inputs.
/// Ties broken by lexicographic `image_ref`.
///
/// Returns `(selected_target_image, baseline_provisional)`.
/// `baseline_provisional` is true when the baseline was auto-selected
/// from conflicting inputs (i.e., not all hosts agreed and no override).
fn select_target_image(
    snapshots: &[InspectionSnapshot],
    target_image_override: Option<&str>,
) -> (TargetImageIdentity, bool) {
    // Explicit override takes precedence
    if let Some(override_ref) = target_image_override {
        return (
            TargetImageIdentity {
                image_ref: override_ref.to_string(),
                strategy: ResolutionStrategy::CliOverride,
            },
            false, // explicit override is not provisional
        );
    }

    // Collect target images with counts
    let mut image_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for snap in snapshots {
        *image_counts
            .entry(&snap.target_image.image_ref)
            .or_insert(0) += 1;
    }

    // Find max count, break ties by lexicographic order
    let mut candidates: Vec<(&str, usize)> = image_counts.into_iter().collect();
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let baseline_provisional = candidates.len() > 1;

    // The first snapshot with the most common target, for its strategy.
    // Validation refused an empty fleet, so there is one.
    let selected = candidates.first().map(|(image_ref, _)| *image_ref);
    let target = snapshots
        .iter()
        .map(|s| &s.target_image)
        .find(|t| Some(t.image_ref.as_str()) == selected)
        .expect("validation refuses an empty fleet");
    (target.clone(), baseline_provisional)
}

/// The one input a fleet takes its base facts from: among the inputs whose
/// target reference is `target`, the newest `extracted_at`, a tie to the
/// lower host (inputs are in canonical host order). Both the aggregate's
/// `baseline` and the RPM baseline fields come from this index, so they
/// describe the same base. With a floating tag such as `:latest`, hosts
/// scanned on different days read different bases, and the newest is the
/// one a build would pull.
///
/// An `extracted_at` that does not parse as RFC 3339 sorts before every
/// one that does.
///
/// `target` is one an input was scanned against: the most common one, or
/// an override that `validate_target_override` has held to one.
fn select_baseline_input(inputs: &[InspectionSnapshot], target: &str) -> usize {
    inputs
        .iter()
        .enumerate()
        .filter(|(_, snap)| snap.target_image.image_ref == target)
        .map(|(idx, snap)| {
            let extracted = time::OffsetDateTime::parse(
                &snap.baseline.extracted_at,
                &time::format_description::well_known::Rfc3339,
            )
            .ok();
            (extracted, std::cmp::Reverse(idx))
        })
        .max()
        .map(|(_, std::cmp::Reverse(idx))| idx)
        .expect("validation refuses a target no input was scanned against")
}

/// Merge completeness across all snapshots.
///
/// - All Complete -> Complete
/// - Any Incomplete -> Incomplete (union failed + degraded sections)
/// - Any Partial (none Incomplete) -> Partial (union degraded sections)
fn merge_completeness(snapshots: &[InspectionSnapshot]) -> Completeness {
    let mut has_incomplete = false;
    let mut has_partial = false;
    let mut all_failed: Vec<InspectorId> = Vec::new();
    let mut all_degraded: Vec<InspectorId> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();

    for snap in snapshots {
        match &snap.completeness {
            Completeness::Complete => {}
            Completeness::Partial {
                degraded_sections,
                reason,
            } => {
                has_partial = true;
                for id in degraded_sections {
                    if !all_degraded.contains(id) {
                        all_degraded.push(*id);
                    }
                }
                if !reason.is_empty() && !reasons.contains(reason) {
                    reasons.push(reason.clone());
                }
            }
            Completeness::Incomplete {
                failed_sections,
                degraded_sections,
                reason,
            } => {
                has_incomplete = true;
                for id in failed_sections {
                    if !all_failed.contains(id) {
                        all_failed.push(*id);
                    }
                }
                for id in degraded_sections {
                    if !all_degraded.contains(id) {
                        all_degraded.push(*id);
                    }
                }
                if !reason.is_empty() && !reasons.contains(reason) {
                    reasons.push(reason.clone());
                }
            }
        }
    }

    if has_incomplete {
        let host_count = snapshots
            .iter()
            .filter(|s| matches!(s.completeness, Completeness::Incomplete { .. }))
            .count();
        let merged_reason = format!("{} host(s) incomplete: {}", host_count, reasons.join("; "));
        Completeness::Incomplete {
            failed_sections: all_failed,
            degraded_sections: all_degraded,
            reason: merged_reason,
        }
    } else if has_partial {
        let host_count = snapshots
            .iter()
            .filter(|s| matches!(s.completeness, Completeness::Partial { .. }))
            .count();
        let merged_reason = format!("{} host(s) partial: {}", host_count, reasons.join("; "));
        Completeness::Partial {
            degraded_sections: all_degraded,
            reason: merged_reason,
        }
    } else {
        Completeness::Complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_section_host_counts_empty() {
        let snaps = vec![InspectionSnapshot::new(), InspectionSnapshot::new()];
        let counts = compute_section_host_counts(&snaps);
        assert!(counts.is_empty());
    }

    #[test]
    fn test_compute_section_host_counts_mixed() {
        let mut s1 = InspectionSnapshot::new();
        s1.rpm = Some(crate::types::rpm::RpmSection::default());
        s1.config = Some(crate::types::config::ConfigSection::default());

        let mut s2 = InspectionSnapshot::new();
        s2.rpm = Some(crate::types::rpm::RpmSection::default());
        s2.units = Some(crate::types::units::UnitSection::default());

        let counts = compute_section_host_counts(&[s1, s2]);
        assert_eq!(counts.get("rpm"), Some(&2));
        assert_eq!(counts.get("config"), Some(&1));
        assert_eq!(counts.get("units"), Some(&1));
        assert!(!counts.contains_key("services"));
    }

    /// An input whose section holds nothing read is not a host with the
    /// section: an aggregate of hosts with no SELinux data, which keeps a
    /// section only to name them, and a kernel-boot section whose primary
    /// reads all failed.
    #[test]
    fn section_host_counts_skip_a_section_that_read_nothing() {
        use crate::types::kernelboot::KernelBootSection;
        use crate::types::selinux::SelinuxSection;
        type Fill = fn(&mut InspectionSnapshot, bool);
        let cases: &[(&str, Fill)] = &[
            ("selinux", |s, read| {
                s.selinux = Some(SelinuxSection {
                    fips_mode: read.then_some(false),
                    ..Default::default()
                });
            }),
            ("kernel_boot", |s, read| {
                s.kernel_boot = Some(KernelBootSection {
                    timezone: read.then(|| "UTC".to_string()),
                    ..Default::default()
                });
            }),
        ];
        for (name, fill) in cases {
            let mut unread = InspectionSnapshot::new();
            fill(&mut unread, false);
            let mut read = InspectionSnapshot::new();
            fill(&mut read, true);
            let counts = compute_section_host_counts(&[unread.clone(), read]);
            assert_eq!(counts.get(*name), Some(&1), "{name}");
            let counts = compute_section_host_counts(&[unread]);
            assert!(!counts.contains_key(*name), "{name}: {counts:?}");
        }
    }

    /// A host whose `systemctl list-unit-files` succeeded but listed no
    /// unit stores an empty units section, and has the section.
    #[test]
    fn section_host_counts_count_an_empty_units_read() {
        let mut host = InspectionSnapshot::new();
        host.units = Some(crate::types::units::UnitSection::default());
        let counts = compute_section_host_counts(&[host]);
        assert_eq!(counts.get("units"), Some(&1), "{counts:?}");
    }

    #[test]
    fn test_select_target_image_cli_override() {
        let snaps = vec![InspectionSnapshot::new()];
        let (ti, provisional) = select_target_image(&snaps, Some("registry.example.com/rhel:9.4"));
        assert!(!provisional);
        assert_eq!(ti.image_ref, "registry.example.com/rhel:9.4");
        assert_eq!(ti.strategy, ResolutionStrategy::CliOverride);
    }

    #[test]
    fn test_select_target_image_most_common() {
        let mut s1 = InspectionSnapshot::new();
        s1.target_image = TargetImageIdentity {
            image_ref: "quay.io/rhel:9.4".into(),
            strategy: ResolutionStrategy::OsRelease,
        };
        let mut s2 = InspectionSnapshot::new();
        s2.target_image = TargetImageIdentity {
            image_ref: "quay.io/rhel:9.4".into(),
            strategy: ResolutionStrategy::OsRelease,
        };
        let mut s3 = InspectionSnapshot::new();
        s3.target_image = TargetImageIdentity {
            image_ref: "quay.io/rhel:9.3".into(),
            strategy: ResolutionStrategy::OsRelease,
        };

        let (ti, provisional) = select_target_image(&[s1, s2, s3], None);
        assert!(provisional);
        assert_eq!(ti.image_ref, "quay.io/rhel:9.4");
    }

    #[test]
    fn test_select_target_image_tie_break_lexicographic() {
        let mut s1 = InspectionSnapshot::new();
        s1.target_image = TargetImageIdentity {
            image_ref: "b-image:1".into(),
            strategy: ResolutionStrategy::OsRelease,
        };
        let mut s2 = InspectionSnapshot::new();
        s2.target_image = TargetImageIdentity {
            image_ref: "a-image:1".into(),
            strategy: ResolutionStrategy::OsRelease,
        };

        let (ti, provisional) = select_target_image(&[s1, s2], None);
        assert!(provisional);
        // Equal counts, lexicographic winner is "a-image:1"
        assert_eq!(ti.image_ref, "a-image:1");
    }

    /// A snapshot aimed at `target` whose base was extracted at `extracted_at`.
    fn aimed(target: &str, extracted_at: &str) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.target_image = TargetImageIdentity {
            image_ref: target.into(),
            strategy: ResolutionStrategy::OsRelease,
        };
        snap.baseline = crate::baseline::BaselineData {
            image_digest: "sha256:abc".into(),
            packages: std::collections::BTreeMap::new(),
            extracted_at: extracted_at.into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap
    }

    /// One table case: inputs as (target, extracted at), and the index
    /// expected to be chosen.
    type BaselineInputCase<'a> = (&'a [(&'a str, &'a str)], usize);

    /// Which input is chosen, table-driven.
    #[test]
    fn test_select_baseline_input() {
        const T: &str = "quay.io/rhel:9.4";
        const OTHER: &str = "quay.io/rhel:9.3";
        let cases: [BaselineInputCase; 5] = [
            (&[(T, "2026-01-01T00:00:00Z")], 0),
            // An input aimed at another target is never chosen.
            (
                &[(OTHER, "2026-01-05T00:00:00Z"), (T, "2026-01-01T00:00:00Z")],
                1,
            ),
            (
                &[(T, "2026-01-01T00:00:00Z"), (T, "2026-01-02T00:00:00Z")],
                1,
            ),
            // A tie goes to the lower host.
            (
                &[(T, "2026-01-02T00:00:00Z"), (T, "2026-01-02T00:00:00Z")],
                0,
            ),
            // An unreadable date loses to any readable one.
            (&[(T, "not a date"), (T, "2026-01-01T00:00:00Z")], 1),
        ];
        for (inputs, expected) in cases {
            let snaps: Vec<_> = inputs.iter().map(|(t, at)| aimed(t, at)).collect();
            assert_eq!(select_baseline_input(&snaps, T), expected, "{inputs:?}");
        }
    }

    #[test]
    fn test_merge_completeness_all_complete() {
        let s1 = InspectionSnapshot::new();
        let s2 = InspectionSnapshot::new();
        let result = merge_completeness(&[s1, s2]);
        assert_eq!(result, Completeness::Complete);
    }

    #[test]
    fn test_merge_completeness_with_partial() {
        let mut s1 = InspectionSnapshot::new();
        s1.completeness = Completeness::Partial {
            degraded_sections: vec![InspectorId::Rpm],
            reason: "rpm timeout".into(),
        };
        let s2 = InspectionSnapshot::new();
        let result = merge_completeness(&[s1, s2]);
        match result {
            Completeness::Partial {
                degraded_sections,
                reason,
            } => {
                assert!(degraded_sections.contains(&InspectorId::Rpm));
                assert!(reason.contains("1 host(s) partial"));
            }
            other => panic!("expected Partial, got {:?}", other),
        }
    }

    #[test]
    fn test_merge_completeness_incomplete_wins() {
        let mut s1 = InspectionSnapshot::new();
        s1.completeness = Completeness::Partial {
            degraded_sections: vec![InspectorId::Config],
            reason: "config degraded".into(),
        };
        let mut s2 = InspectionSnapshot::new();
        s2.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Rpm],
            degraded_sections: vec![InspectorId::Network],
            reason: "rpm failed".into(),
        };
        let result = merge_completeness(&[s1, s2]);
        match result {
            Completeness::Incomplete {
                failed_sections,
                degraded_sections,
                reason,
            } => {
                assert!(failed_sections.contains(&InspectorId::Rpm));
                // Union of all degraded across all inputs
                assert!(degraded_sections.contains(&InspectorId::Config));
                assert!(degraded_sections.contains(&InspectorId::Network));
                assert!(reason.contains("1 host(s) incomplete"));
            }
            other => panic!("expected Incomplete, got {:?}", other),
        }
    }

    #[test]
    fn test_merge_completeness_dedup_inspector_ids() {
        let mut s1 = InspectionSnapshot::new();
        s1.completeness = Completeness::Partial {
            degraded_sections: vec![InspectorId::Rpm, InspectorId::Config],
            reason: "some reason".into(),
        };
        let mut s2 = InspectionSnapshot::new();
        s2.completeness = Completeness::Partial {
            degraded_sections: vec![InspectorId::Rpm],
            reason: "some reason".into(),
        };
        let result = merge_completeness(&[s1, s2]);
        match result {
            Completeness::Partial {
                degraded_sections, ..
            } => {
                // Rpm should appear only once
                assert_eq!(
                    degraded_sections
                        .iter()
                        .filter(|id| **id == InspectorId::Rpm)
                        .count(),
                    1
                );
                assert_eq!(degraded_sections.len(), 2);
            }
            other => panic!("expected Partial, got {:?}", other),
        }
    }

    /// Build a minimal snapshot that passes aggregate validation.
    /// Has os_release set (required to avoid EmptySnapshot error).
    fn valid_snap(hostname: &str) -> InspectionSnapshot {
        let mut s = InspectionSnapshot::new();
        s.meta
            .insert("hostname".into(), serde_json::json!(hostname));
        s.os_release = Some(crate::types::os::OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
        s
    }

    /// T31, aggregate half: the merge takes the union of each host's
    /// detected paths and every host's gaps, each gap naming its host as
    /// `aggregate_meta` does. A host whose `getfacl` is absent keeps the
    /// paths the other host found.
    #[test]
    fn t31_detection_merges_paths_and_names_each_gap_host() {
        use crate::types::ownership::{Detection, DetectionGap, OwnershipSection};
        let gap = |root: &str, host: Option<&str>| DetectionGap {
            root: root.into(),
            reason: "getfacl is not installed".into(),
            host: host.map(str::to_string),
        };
        let mut found = valid_snap("web-01");
        found.ownership = Some(OwnershipSection {
            acl: Detection {
                paths: ["/etc/app/shared.conf".to_string()].into(),
                gaps: Vec::new(),
            },
            capabilities: Detection {
                paths: ["/usr/local/bin/probe".to_string()].into(),
                gaps: Vec::new(),
            },
            ..Default::default()
        });
        let mut degraded = valid_snap("web-02");
        degraded.ownership = Some(OwnershipSection {
            acl: Detection {
                paths: Default::default(),
                gaps: ["/etc", "/opt", "/usr/local"]
                    .into_iter()
                    .map(|root| gap(root, None))
                    .collect(),
            },
            ..Default::default()
        });

        let (merged, _) = crate::own_base::merge_snapshots(vec![degraded, found], None, None)
            .expect("merge should succeed");
        let merged = merged.rows().clone();

        let section = merged.ownership.expect("ownership section");
        assert_eq!(
            section.acl,
            Detection {
                paths: ["/etc/app/shared.conf".to_string()].into(),
                gaps: vec![
                    gap("/etc", Some("web-02")),
                    gap("/opt", Some("web-02")),
                    gap("/usr/local", Some("web-02")),
                ],
            }
        );
        assert_eq!(
            section.capabilities.paths,
            ["/usr/local/bin/probe".to_string()].into()
        );
        assert!(section.capabilities.gaps.is_empty());
        // The paths, users and groups are the convergence spec's to merge.
        assert!(section.paths.is_empty());
        assert!(section.users.is_empty());
        assert!(section.groups.is_empty());
    }

    /// No host recorded ownership: the aggregate has none either.
    #[test]
    fn detection_merge_without_ownership_is_none() {
        let (merged, _) =
            crate::own_base::merge_snapshots(vec![valid_snap("a"), valid_snap("b")], None, None)
                .expect("merge should succeed");
        let merged = merged.rows().clone();
        assert_eq!(merged.ownership, None);
    }

    /// Unnamed snapshots aggregate under distinct labels that no real
    /// hostname can take, ordered after the named hosts by scan time, so
    /// `host_idx` stays one index per input.
    #[test]
    fn test_merge_orders_unnamed_hosts_after_named() {
        let unnamed = |ts: &str| {
            let mut s = valid_snap("");
            s.meta.remove("hostname");
            s.meta.insert("timestamp".into(), serde_json::json!(ts));
            s
        };
        let snapshots = vec![
            unnamed("2026-11-19T10:05:00+00:00"),
            valid_snap("web-02"),
            unnamed("2026-11-19T10:00:00+00:00"),
            valid_snap("web-01"),
        ];

        let (merged, _) =
            crate::own_base::merge_snapshots(snapshots, None, None).expect("merge should succeed");
        let merged = merged.rows().clone();
        let meta = merged.aggregate_meta.expect("aggregate meta");
        assert_eq!(
            meta.hostnames,
            vec![
                "web-01",
                "web-02",
                "<unnamed 1, scanned 2026-11-19T10:00:00+00:00>",
                "<unnamed 2, scanned 2026-11-19T10:05:00+00:00>",
            ],
        );
        assert_eq!(meta.host_count, 4);
    }

    /// An unnamed snapshot with the given packages and scan timestamp.
    fn unnamed_with_packages(ts: &str, packages: &[&str]) -> InspectionSnapshot {
        let mut s = valid_snap("");
        s.meta.remove("hostname");
        s.meta.insert("timestamp".into(), serde_json::json!(ts));
        s.rpm = Some(crate::types::rpm::RpmSection {
            packages_added: packages
                .iter()
                .map(|name| crate::types::rpm::PackageEntry {
                    name: (*name).into(),
                    arch: "x86_64".into(),
                    disposition: crate::types::Disposition::included(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        s
    }

    /// The hosts and prevalence the merge recorded for one package.
    fn package_hosts(merged: &super::MergedRows, name: &str) -> (Vec<String>, i32, i32) {
        let pkg = merged
            .rpm
            .as_ref()
            .expect("rpm section")
            .packages_added
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("package {name} in the merge"));
        let agg = pkg.aggregate.as_ref().expect("aggregate prevalence");
        (agg.hosts.clone(), agg.count, agg.total)
    }

    /// Two unnamed hosts scanned at the same instant are two hosts, with
    /// distinct labels, and the merge does not depend on input order: the
    /// same content gets the same label, and a host-specific package is
    /// attributed to it, whichever way round the inputs come.
    #[test]
    fn test_merge_unnamed_hosts_with_tied_timestamps() {
        const T: &str = "2026-11-19T10:00:00+00:00";
        let a = || unnamed_with_packages(T, &["bash", "httpd"]);
        let b = || unnamed_with_packages(T, &["bash", "nginx"]);

        let mut results = Vec::new();
        for inputs in [vec![a(), b()], vec![b(), a()]] {
            let (merged, _) =
                crate::own_base::merge_snapshots(inputs, None, None).expect("merge should succeed");
            let merged = merged.rows().clone();
            let hostnames = merged
                .aggregate_meta
                .as_ref()
                .expect("meta")
                .hostnames
                .clone();
            assert_eq!(
                hostnames,
                vec![
                    format!("<unnamed 1, scanned {T}>"),
                    format!("<unnamed 2, scanned {T}>")
                ],
            );
            let (bash_hosts, bash_count, bash_total) = package_hosts(&merged, "bash");
            assert_eq!((bash_count, bash_total), (2, 2), "bash is on both hosts");
            assert_eq!(bash_hosts, hostnames);
            let (httpd_hosts, httpd_count, _) = package_hosts(&merged, "httpd");
            let (nginx_hosts, nginx_count, _) = package_hosts(&merged, "nginx");
            assert_eq!((httpd_count, nginx_count), (1, 1));
            assert_ne!(httpd_hosts, nginx_hosts);
            results.push((httpd_hosts, nginx_hosts));
        }
        assert_eq!(
            results[0], results[1],
            "attribution follows content, not input order"
        );
    }

    /// A recorded hostname that spells an unnamed host's label would merge
    /// as the same host: the merge counts hosts by label, so a package on
    /// both would read 1/2. Validation refuses the reserved name instead,
    /// before any merging.
    #[test]
    fn test_merge_refuses_a_hostname_in_the_unnamed_label_namespace() {
        const T: &str = "2026-11-19T10:00:00+00:00";
        let named_as = |hostname: &str| {
            let mut s = unnamed_with_packages(T, &["bash"]);
            s.meta
                .insert("hostname".into(), serde_json::json!(hostname));
            s
        };
        let untimed_unnamed = || {
            let mut s = unnamed_with_packages(T, &["bash", "httpd"]);
            s.meta.remove("timestamp");
            s
        };
        let cases = [
            (
                "a label with a timestamp",
                named_as(&format!("<unnamed 1, scanned {T}>")),
                unnamed_with_packages(T, &["bash", "httpd"]),
            ),
            (
                "a label with no timestamp",
                named_as("<unnamed 1>"),
                untimed_unnamed(),
            ),
            (
                "the bare placeholder",
                named_as("<unnamed>"),
                untimed_unnamed(),
            ),
        ];
        for (case, named, unnamed) in cases {
            let hostname = named.meta["hostname"].as_str().unwrap().to_string();
            for inputs in [vec![named.clone(), unnamed.clone()], vec![unnamed, named]] {
                let errors = crate::own_base::merge_snapshots(inputs, None, None)
                    .err()
                    .unwrap_or_else(|| panic!("case: {case}: the merge is refused"));
                assert_eq!(
                    errors,
                    vec![AggregateValidationError::ReservedHostname {
                        hostname: hostname.clone()
                    }],
                    "case: {case}"
                );
            }
        }
    }

    #[test]
    fn test_merge_stamps_aggregate_source_in_meta() {
        let s1 = valid_snap("host-a");
        let s2 = valid_snap("host-b");

        let (merged, _warnings) = crate::own_base::merge_snapshots(vec![s1, s2], None, None)
            .expect("merge should succeed");
        let merged = merged.rows().clone();
        assert_eq!(
            merged.meta.get("aggregate_source"),
            Some(&serde_json::json!("aggregate")),
        );
    }

    /// Each host keeps its own metadata record, in host order: its name,
    /// how the name was obtained and the rest of its `meta` as the scan
    /// wrote it. No host's keys reach the fleet's own `meta` (spec § 6.11).
    #[test]
    fn one_metadata_record_per_host() {
        use crate::types::aggregate::{HostNameSource, HostRecord};

        let host = |name: &str, ts: &str, extra: (&str, &str)| {
            let mut s = valid_snap(name);
            s.meta
                .insert("hostname_source".into(), serde_json::json!("/etc/hostname"));
            s.meta.insert("timestamp".into(), serde_json::json!(ts));
            s.meta.insert(extra.0.into(), serde_json::json!(extra.1));
            s
        };
        let mut unnamed = valid_snap("");
        unnamed.meta.remove("hostname");
        unnamed
            .meta
            .insert("hostname_source".into(), serde_json::json!("none"));
        unnamed.meta.insert(
            "timestamp".into(),
            serde_json::json!("2026-11-19T10:00:00+00:00"),
        );
        let snapshots = vec![
            host("web-02", "2026-11-19T09:02:00+00:00", ("env", "staging")),
            unnamed,
            host(
                "web-01",
                "2026-11-19T09:01:00+00:00",
                ("scan_tool", "inspectah"),
            ),
        ];

        let (merged, _) =
            crate::own_base::merge_snapshots(snapshots, None, None).expect("merge should succeed");
        let merged = merged.rows().clone();
        let meta = merged.aggregate_meta.expect("aggregate meta");

        let record = |name: &str, source: HostNameSource, keys: &[(&str, &str)]| HostRecord {
            name: name.into(),
            name_source: source,
            meta: keys
                .iter()
                .map(|(k, v)| ((*k).to_string(), serde_json::json!(v)))
                .collect(),
            baseline: HostBaseline {
                version_id: Some("9.4".into()),
                image_digest: format!("sha256:{}", "0".repeat(64)),
            },
        };
        assert_eq!(
            meta.hosts,
            vec![
                record(
                    "web-01",
                    HostNameSource::Detected,
                    &[
                        ("hostname_source", "/etc/hostname"),
                        ("timestamp", "2026-11-19T09:01:00+00:00"),
                        ("scan_tool", "inspectah"),
                    ],
                ),
                record(
                    "web-02",
                    HostNameSource::Detected,
                    &[
                        ("hostname_source", "/etc/hostname"),
                        ("timestamp", "2026-11-19T09:02:00+00:00"),
                        ("env", "staging"),
                    ],
                ),
                record(
                    "<unnamed 1, scanned 2026-11-19T10:00:00+00:00>",
                    HostNameSource::Unnamed,
                    &[
                        ("hostname_source", "none"),
                        ("timestamp", "2026-11-19T10:00:00+00:00"),
                    ],
                ),
            ],
        );
        let names: Vec<_> = meta.hosts.iter().map(|h| h.name.clone()).collect();
        assert_eq!(names, meta.hostnames, "one record per host, in host order");
        // The union is gone: the fleet's own `meta` holds only its stamp.
        assert_eq!(
            merged.meta.keys().collect::<Vec<_>>(),
            vec!["aggregate_source"],
        );
    }

    /// A host whose name came from the override is marked as such, and
    /// only that host: the others still read as detected.
    #[test]
    fn overridden_name_marked_on_its_host_only() {
        use crate::types::aggregate::HostNameSource;

        let mut declared = valid_snap("web-02");
        declared.meta.insert(
            "hostname_source".into(),
            serde_json::json!(crate::snapshot::HOSTNAME_OVERRIDE_SOURCE),
        );
        let snapshots = vec![valid_snap("web-03"), declared, valid_snap("web-01")];

        let (merged, _) =
            crate::own_base::merge_snapshots(snapshots, None, None).expect("merge should succeed");
        let merged = merged.rows().clone();
        let meta = merged.aggregate_meta.expect("aggregate meta");
        let sources: Vec<_> = meta
            .hosts
            .iter()
            .map(|h| (h.name.as_str(), h.name_source))
            .collect();
        assert_eq!(
            sources,
            vec![
                ("web-01", HostNameSource::Detected),
                ("web-02", HostNameSource::Override),
                ("web-03", HostNameSource::Detected),
            ],
        );
        assert_eq!(
            meta.hosts[1].meta.get("hostname_source"),
            Some(&serde_json::json!("INSPECTAH_HOSTNAME")),
            "the host's own source is kept as the scan wrote it",
        );
        assert!(!merged.meta.contains_key("hostname_source"));
    }

    #[test]
    fn test_merge_carries_system_type() {
        use crate::types::os::SystemType;

        let mut s1 = valid_snap("host-a");
        s1.system_type = SystemType::PackageMode;
        let mut s2 = valid_snap("host-b");
        s2.system_type = SystemType::PackageMode;

        let (merged, _) = crate::own_base::merge_snapshots(vec![s1, s2], None, None)
            .expect("merge should succeed");
        let merged = merged.rows().clone();
        assert_eq!(merged.system_type, SystemType::PackageMode);
    }

    #[test]
    fn test_merge_unions_warnings_with_dedup() {
        use crate::types::warnings::Warning;

        let mut s1 = valid_snap("host-a");
        s1.warnings = vec![
            Warning {
                inspector: "rpm".into(),
                message: "3 packages from unreachable repos".into(),
                ..Default::default()
            },
            Warning {
                inspector: "config".into(),
                message: "large config detected".into(),
                ..Default::default()
            },
        ];

        let mut s2 = valid_snap("host-b");
        s2.warnings = vec![
            // Duplicate of s1's first warning
            Warning {
                inspector: "rpm".into(),
                message: "3 packages from unreachable repos".into(),
                ..Default::default()
            },
            // Unique warning
            Warning {
                inspector: "network".into(),
                message: "no DNS configured".into(),
                ..Default::default()
            },
        ];

        let (merged, _) = crate::own_base::merge_snapshots(vec![s1, s2], None, None)
            .expect("merge should succeed");
        let merged = merged.rows().clone();
        // 2 from s1 + 1 unique from s2 = 3 (the duplicate is dropped)
        assert_eq!(merged.warnings.len(), 3);
        assert!(
            merged
                .warnings
                .iter()
                .any(|w| w.inspector == "network" && w.message == "no DNS configured")
        );
    }

    /// A fleet with a host whose SELinux module inventory was not read in
    /// full carries no custom module, and one warning names that host and
    /// the modules withheld. Merged again, the fleet keeps one such
    /// warning, for the whole fleet, not one per merge.
    #[test]
    fn an_incomplete_module_inventory_warns_once_for_the_fleet() {
        use crate::types::selinux::{
            FLEET_MODULES_WITHHELD_CODE, LocalModule, ModuleInventory, ModuleName, SelinuxSection,
        };
        use crate::types::warnings::Warning;
        let module = |name: &str| LocalModule {
            name: ModuleName::try_from(name.to_string()).expect("a module name"),
            cil: format!("(type {name}_t)\n"),
            redacted: false,
            aggregate: None,
        };
        let mut a = valid_snap("host-a");
        a.selinux = Some(SelinuxSection {
            module_inventory: ModuleInventory::Incomplete,
            ..Default::default()
        });
        let mut b = valid_snap("host-b");
        b.selinux = Some(SelinuxSection {
            custom_modules: vec![module("myapp")],
            ..Default::default()
        });
        let mut c = valid_snap("host-c");
        c.selinux = Some(SelinuxSection {
            custom_modules: vec![module("other")],
            ..Default::default()
        });
        let coded = |warnings: &[Warning]| -> Vec<String> {
            warnings
                .iter()
                .filter(|w| w.code() == Some(FLEET_MODULES_WITHHELD_CODE))
                .map(|w| w.message.clone())
                .collect()
        };

        let (ab, _) =
            crate::own_base::merge_snapshots(vec![a, b], None, None).expect("merge should succeed");
        let ab = ab.rows().clone();
        let selinux = ab.selinux.clone().expect("a section");
        assert!(selinux.custom_modules.is_empty());
        let messages = coded(&ab.warnings);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages[0].contains("(host-a)") && messages[0].ends_with("not carried: myapp"),
            "{messages:?}"
        );

        // The aggregate as an input: its section and warnings.
        let mut fleet = valid_snap("fleet-ab");
        fleet.selinux = Some(selinux);
        fleet.warnings = ab.warnings.clone();
        let (abc, _) = crate::own_base::merge_snapshots(vec![fleet, c], None, None)
            .expect("merge should succeed");
        let messages = coded(&abc.rows().warnings);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages[0].contains("(host-a)") && messages[0].ends_with("not carried: myapp, other"),
            "{messages:?}"
        );
    }

    /// What raw hosts left in place merges beside what the others
    /// redacted, a row two hosts share once, and neither list takes a row
    /// of the other.
    #[test]
    fn a_fleet_keeps_what_was_left_in_place_apart_from_what_was_redacted() {
        use crate::types::nonrpm::UncheckedPayload;
        use crate::types::redaction::{
            Confidence, DetectionMethod, InPlaceBasis, RedactionFinding, RedactionKind,
            SecretInPlace,
        };

        let row = |line, basis| SecretInPlace {
            path: "/etc/app.conf".into(),
            line,
            pattern: "password".into(),
            basis,
            detection_method: DetectionMethod::Pattern,
            confidence: Some(Confidence::High),
        };
        let shared = row(Some(3), InPlaceBasis::Matched);
        let moved = row(Some(4), InPlaceBasis::Matched);
        let unchecked = row(
            None,
            InPlaceBasis::NotChecked {
                why: UncheckedPayload::TooLarge,
            },
        );
        let mut raw_a = valid_snap("host-a");
        raw_a.redaction_state = Some(RedactionState::Raw);
        raw_a.secrets_in_place = vec![shared.clone(), unchecked.clone()];
        let mut raw_b = valid_snap("host-b");
        raw_b.redaction_state = Some(RedactionState::Raw);
        raw_b.secrets_in_place = vec![shared.clone(), moved.clone()];
        let mut redacted = valid_snap("host-c");
        redacted.redactions = vec![RedactionFinding {
            path: "/etc/app.conf".into(),
            source: "pattern".into(),
            kind: RedactionKind::Inline,
            pattern: "password".into(),
            remediation: String::new(),
            line: Some(3),
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: Some(Confidence::High),
            finding_kind: None,
        }];
        let findings = redacted.redactions.clone();

        let (merged, _) =
            crate::own_base::merge_snapshots(vec![raw_a, raw_b, redacted], None, None)
                .expect("merge should succeed");
        let merged = merged.rows();
        assert_eq!(merged.secrets_in_place, [shared, unchecked, moved]);
        assert_eq!(merged.redactions, findings);
        assert!(merged.redaction_skipped);
    }

    #[test]
    fn test_merge_unions_redactions() {
        use crate::types::redaction::{
            DetectionMethod, RedactionFinding, RedactionHint, RedactionKind,
        };

        let mut s1 = valid_snap("host-a");
        s1.redactions = vec![RedactionFinding {
            path: "/etc/shadow".into(),
            source: "file".into(),
            kind: RedactionKind::Excluded,
            pattern: "shadow_hash".into(),
            remediation: "regenerate".into(),
            line: None,
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: None,
            finding_kind: None,
        }];
        s1.redaction_hints = vec![RedactionHint {
            path: "/etc/shadow".into(),
            reason: "password hashes".into(),
            ..Default::default()
        }];

        let mut s2 = valid_snap("host-b");
        s2.redactions = vec![
            // Duplicate
            RedactionFinding {
                path: "/etc/shadow".into(),
                source: "file".into(),
                kind: RedactionKind::Excluded,
                pattern: "shadow_hash".into(),
                remediation: "regenerate".into(),
                line: None,
                replacement: None,
                detection_method: DetectionMethod::Pattern,
                confidence: None,
                finding_kind: None,
            },
            // Unique
            RedactionFinding {
                path: "/etc/ssh/ssh_host_rsa_key".into(),
                source: "file".into(),
                kind: RedactionKind::Flagged,
                pattern: "private_key".into(),
                remediation: "rotate key".into(),
                line: None,
                replacement: None,
                detection_method: DetectionMethod::PathBased,
                confidence: None,
                finding_kind: None,
            },
        ];
        s2.redaction_hints = vec![
            // Duplicate
            RedactionHint {
                path: "/etc/shadow".into(),
                reason: "password hashes".into(),
                ..Default::default()
            },
            // Unique
            RedactionHint {
                path: "/etc/ssh/ssh_host_rsa_key".into(),
                reason: "private key".into(),
                ..Default::default()
            },
        ];

        let (merged, _) = crate::own_base::merge_snapshots(vec![s1, s2], None, None)
            .expect("merge should succeed");
        let merged = merged.rows().clone();
        // Redactions: 1 from s1 + 1 unique from s2 = 2
        assert_eq!(merged.redactions.len(), 2);
        assert!(
            merged
                .redactions
                .iter()
                .any(|r| r.path == "/etc/ssh/ssh_host_rsa_key")
        );
        // Hints: 1 from s1 + 1 unique from s2 = 2
        assert_eq!(merged.redaction_hints.len(), 2);
        assert!(
            merged
                .redaction_hints
                .iter()
                .any(|h| h.path == "/etc/ssh/ssh_host_rsa_key")
        );
    }

    #[test]
    fn test_aggregate_merge_subscription_picks_latest_expiry() {
        use crate::types::subscription::{SubscriptionFile, SubscriptionSection};

        let early = time::OffsetDateTime::from_unix_timestamp(1_719_792_000).unwrap(); // 2024-07-01
        let late = time::OffsetDateTime::from_unix_timestamp(1_725_148_800).unwrap(); // 2024-09-01

        let mut snap1 = valid_snap("host-a");
        snap1.preserved_subscription = true;
        snap1.sensitive_snapshot = true;
        snap1.subscription = Some(SubscriptionSection {
            entitlement_certs: vec![SubscriptionFile {
                path: "/etc/pki/entitlement/111.pem".into(),
                content: "cert-a".into(),
                size_bytes: 6,
                cert_expiry: Some(early),
            }],
            earliest_expiry: Some(early),
            source_hostname: Some("host-a".into()),
            ..Default::default()
        });

        let mut snap2 = valid_snap("host-b");
        snap2.preserved_subscription = true;
        snap2.sensitive_snapshot = true;
        snap2.subscription = Some(SubscriptionSection {
            entitlement_certs: vec![SubscriptionFile {
                path: "/etc/pki/entitlement/222.pem".into(),
                content: "cert-b".into(),
                size_bytes: 6,
                cert_expiry: Some(late),
            }],
            earliest_expiry: Some(late),
            source_hostname: Some("host-b".into()),
            ..Default::default()
        });

        let (merged, _warnings) =
            crate::own_base::merge_snapshots(vec![snap1, snap2], None, None).unwrap();
        let merged = merged.rows().clone();
        assert!(merged.preserved_subscription);
        assert!(merged.sensitive_snapshot);
        let sub = merged.subscription.unwrap();
        // Should pick host-b (later expiry) — typed comparison, not string
        assert_eq!(sub.earliest_expiry, Some(late));
        assert_eq!(sub.source_hostname.as_deref(), Some("host-b"));
    }

    #[test]
    fn test_aggregate_merge_subscription_hostname_tiebreak() {
        use crate::types::subscription::{SubscriptionFile, SubscriptionSection};

        let same_time = time::OffsetDateTime::from_unix_timestamp(1_719_792_000).unwrap();

        let mut snap1 = valid_snap("host-beta");
        snap1.preserved_subscription = true;
        snap1.sensitive_snapshot = true;
        snap1.subscription = Some(SubscriptionSection {
            earliest_expiry: Some(same_time),
            source_hostname: Some("host-beta".into()),
            entitlement_certs: vec![SubscriptionFile {
                path: "111.pem".into(),
                content: "c".into(),
                size_bytes: 1,
                cert_expiry: Some(same_time),
            }],
            ..Default::default()
        });

        let mut snap2 = valid_snap("host-alpha");
        snap2.preserved_subscription = true;
        snap2.sensitive_snapshot = true;
        snap2.subscription = Some(SubscriptionSection {
            earliest_expiry: Some(same_time),
            source_hostname: Some("host-alpha".into()),
            entitlement_certs: vec![SubscriptionFile {
                path: "222.pem".into(),
                content: "c".into(),
                size_bytes: 1,
                cert_expiry: Some(same_time),
            }],
            ..Default::default()
        });

        let (merged, _) = crate::own_base::merge_snapshots(vec![snap1, snap2], None, None).unwrap();
        let merged = merged.rows().clone();
        let sub = merged.subscription.unwrap();
        // Alphabetical tiebreak — host-alpha wins
        assert_eq!(sub.source_hostname.as_deref(), Some("host-alpha"));
    }

    #[test]
    fn test_aggregate_merge_subscription_mixed_presence() {
        use crate::types::subscription::{SubscriptionFile, SubscriptionSection};

        let snap1 = valid_snap("host-a");
        // No subscription

        let mut snap2 = valid_snap("host-b");
        snap2.preserved_subscription = true;
        snap2.sensitive_snapshot = true;
        snap2.subscription = Some(SubscriptionSection {
            entitlement_certs: vec![SubscriptionFile {
                path: "cert".into(),
                content: "c".into(),
                size_bytes: 1,
                cert_expiry: None,
            }],
            ..Default::default()
        });

        let (merged, _) = crate::own_base::merge_snapshots(vec![snap1, snap2], None, None).unwrap();
        let merged = merged.rows().clone();
        assert!(merged.preserved_subscription);
        assert!(merged.subscription.is_some());
    }

    #[test]
    fn merge_derives_redaction_skipped_from_raw_state() {
        use crate::types::redaction::RedactionState;

        let mut snap1 = valid_snap("host-a");
        snap1.sensitive_snapshot = true;
        snap1.redaction_state = Some(RedactionState::Raw);

        let snap2 = valid_snap("host-b");

        let (merged, _) = crate::own_base::merge_snapshots(vec![snap1, snap2], None, None).unwrap();
        let merged = merged.rows().clone();
        assert!(merged.redaction_skipped);
        assert!(merged.sensitive_snapshot);
        // redaction_state is dropped for merged snapshots
        assert!(merged.redaction_state.is_none());
    }

    #[test]
    fn a_raw_aggregate_stays_raw_when_merged_again() {
        let mut fleet = valid_snap("host-a");
        fleet.redaction_skipped = true;

        let (merged, _) =
            crate::own_base::merge_snapshots(vec![fleet, valid_snap("host-b")], None, None)
                .unwrap();
        assert!(merged.rows().redaction_skipped);
    }

    #[test]
    fn merge_no_redaction_skipped_when_all_redacted() {
        let snap1 = valid_snap("host-a");
        let snap2 = valid_snap("host-b");

        let (merged, _) = crate::own_base::merge_snapshots(vec![snap1, snap2], None, None).unwrap();
        let merged = merged.rows().clone();
        assert!(!merged.redaction_skipped);
    }
}
