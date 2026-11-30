//! `decide_fleet`: a fleet's defaults.

use std::collections::HashSet;

use inspectah_core::aggregate::facts::{RowKind, RowVisitorMut, visit_rows_mut};
use inspectah_core::aggregate::merge::AggregateMergeable;
use inspectah_core::aggregate::{MergedFacts, MergedRows};
use inspectah_core::defaults::rules::{apply_runtime_updater_default, fleet_include};
use inspectah_core::repo_ownership::settle_repo_ownership;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::VariantSelection;
use inspectah_core::types::kernelboot::is_stock_tuned_profile;
use inspectah_core::types::selinux::FcontextRule;

/// Decide a fleet's defaults on the merge's facts, and return the
/// aggregate snapshot. This is the merge's one conversion to an
/// [`InspectionSnapshot`] (spec § 4.2): the aggregate command writes and
/// renders exactly what it returns.
///
/// It applies the merge's decisions as they stood before the merge stopped
/// deciding, unchanged and in their order: a row not on every host is
/// excluded and every other merged row included (a decided row keeps its
/// reason; a locked or informational one is left as it is); a runtime
/// updater is excluded; a package in the leaf intersection is included; a
/// default target or SELinux file-context rule not set alike on every host
/// is excluded; the active tuned profile is included only when it is not a
/// stock profile and every host has it; then repo ownership is settled
/// over the merged sections.
///
/// Neither [`MergedFacts`] nor the rows it gives up
/// ([`MergedFacts::rows`], [`MergedFacts::into_rows`]) can be written or
/// rendered, and nothing converts them to a snapshot:
///
/// ```compile_fail
/// fn write(facts: &inspectah_core::aggregate::MergedFacts) {
///     let _ = serde_json::to_string(facts);
/// }
/// ```
///
/// ```compile_fail
/// fn render(facts: &inspectah_core::aggregate::MergedFacts, dir: &std::path::Path) {
///     let ctx = inspectah_core::traits::renderer::RenderContext { target: None };
///     let _ = inspectah_pipeline::render::render_all(facts, &ctx, dir);
/// }
/// ```
///
/// ```compile_fail
/// fn write(facts: &inspectah_core::aggregate::MergedFacts) {
///     let _ = serde_json::to_string(facts.rows());
/// }
/// ```
///
/// ```compile_fail
/// fn render(facts: &inspectah_core::aggregate::MergedFacts, dir: &std::path::Path) {
///     let ctx = inspectah_core::traits::renderer::RenderContext { target: None };
///     let _ = inspectah_pipeline::render::render_all(facts.rows(), &ctx, dir);
/// }
/// ```
///
/// ```compile_fail
/// fn write(facts: inspectah_core::aggregate::MergedFacts) {
///     let _ = serde_json::to_string(&facts.into_rows());
/// }
/// ```
///
/// ```compile_fail
/// fn convert(
///     facts: inspectah_core::aggregate::MergedFacts,
/// ) -> inspectah_core::snapshot::InspectionSnapshot {
///     facts.into_rows().into()
/// }
/// ```
pub fn decide_fleet(facts: MergedFacts) -> InspectionSnapshot {
    let tuned_on_every_host = |winner: &str| {
        facts
            .host_tuned_profiles()
            .iter()
            .all(|(_, profile)| profile == winner)
    };
    let tuned_include = facts.rows().kernel_boot.as_ref().is_some_and(|k| {
        !k.tuned_active.is_empty()
            && !is_stock_tuned_profile(&k.tuned_active)
            && tuned_on_every_host(&k.tuned_active)
    });

    let mut snapshot = snapshot_of(facts.into_rows());
    visit_rows_mut(&mut snapshot, &mut NarrowNonUniversal);
    exclude_runtime_updaters(&mut snapshot);
    include_leaf_intersection(&mut snapshot);
    exclude_non_universal_default_target(&mut snapshot);
    narrow_fcontext_rules(&mut snapshot);
    if let Some(kernel_boot) = snapshot.kernel_boot.as_mut() {
        kernel_boot.tuned_disposition = Disposition::from_bool(tuned_include);
    }
    // Repo ownership does not survive the merge on its own: repo files and
    // keys pick their representatives independently, and the config merge
    // clones one host's entry per content variant without reconciling its
    // shadow. Settled once over the decided sections.
    settle_repo_ownership(&mut snapshot);
    snapshot
}

/// The aggregate snapshot's fields, moved from the merged rows. Built here
/// and nowhere else, then decided before it is returned. The struct
/// literal names every field, so a field added to the snapshot does not
/// compile here until it is carried.
fn snapshot_of(rows: MergedRows) -> InspectionSnapshot {
    let MergedRows {
        schema_version,
        meta,
        os_release,
        system_type,
        rpm,
        config,
        units,
        network,
        storage,
        scheduled_tasks,
        containers,
        non_rpm_software,
        unmanaged_files,
        kernel_boot,
        selinux,
        users_groups,
        ownership,
        preflight,
        warnings,
        redactions,
        redaction_hints,
        redaction_state,
        completeness,
        target_image,
        baseline,
        sensitive_snapshot,
        preserved_credentials,
        preserved_ssh_keys,
        subscription,
        preserved_subscription,
        redaction_skipped,
        aggregate_meta,
        rpm_repo_conflicts,
    } = rows;
    InspectionSnapshot {
        schema_version,
        meta,
        os_release,
        system_type,
        rpm,
        config,
        units,
        network,
        storage,
        scheduled_tasks,
        containers,
        non_rpm_software,
        unmanaged_files,
        kernel_boot,
        selinux,
        users_groups,
        ownership,
        preflight,
        warnings,
        redactions,
        redaction_hints,
        redaction_state,
        completeness,
        target_image,
        baseline,
        sensitive_snapshot,
        preserved_credentials,
        preserved_ssh_keys,
        subscription,
        preserved_subscription,
        redaction_skipped,
        aggregate_meta,
        rpm_repo_conflicts,
    }
}

/// Every merged row of the generic merge is included, then excluded when
/// it is not on every host (`count < total`).
///
/// A repo file keeps the default it had while the merge kept one
/// representative per path: the path is on every host when every host has
/// some version of it (`aggregate_count`), and then its selected variant
/// is included and every alternative excluded.
struct NarrowNonUniversal;

impl RowVisitorMut for NarrowNonUniversal {
    fn rows<T: AggregateMergeable>(&mut self, kind: RowKind, rows: &mut [T]) {
        for row in rows {
            let Some(universal) = row.aggregate_mut().as_ref().map(|p| {
                let present = match kind {
                    RowKind::RepoFile => p.aggregate_count.unwrap_or(p.count),
                    _ => p.count,
                };
                present >= p.total
            }) else {
                continue;
            };
            let alternative = kind == RowKind::RepoFile
                && row
                    .variant_selection_mut()
                    .is_some_and(|vs| *vs == VariantSelection::Alternative);
            if let Some(disposition) = row.disposition_mut() {
                *disposition = fleet_include(disposition, universal && !alternative);
            }
        }
    }
}

/// A merged runtime updater row is excluded with its reason, whatever the
/// hosts decided: every host excluded it, and narrowing included it.
fn exclude_runtime_updaters(snapshot: &mut InspectionSnapshot) {
    for change in snapshot
        .units
        .iter_mut()
        .flat_map(|u| u.state_changes.iter_mut())
    {
        apply_runtime_updater_default(change);
    }
}

/// A package that is a leaf on every authoritative host is included,
/// whatever narrowing decided: a host with no leaf data still counts
/// toward `total`, so such a package can be in the intersection with
/// `count < total`. A package outside the intersection keeps narrowing's
/// answer.
fn include_leaf_intersection(snapshot: &mut InspectionSnapshot) {
    let Some(rpm) = snapshot.rpm.as_mut() else {
        return;
    };
    let Some(leaves) = rpm.leaf_packages.as_ref() else {
        return;
    };
    let leaves: HashSet<&str> = leaves.iter().map(String::as_str).collect();
    for pkg in &mut rpm.packages_added {
        if leaves.contains(format!("{}.{}", pkg.name, pkg.arch).as_str()) {
            pkg.disposition = Disposition::included();
        }
    }
}

/// A default target that not every host sets is excluded: a host that sets
/// another target, or none, disagrees. One every host sets keeps its
/// disposition. A host agrees when its target has the selected one's name,
/// whatever its unit file: the merge keeps each complete target as its own
/// value (`values`), and this rule reads names, as it did before.
fn exclude_non_universal_default_target(snapshot: &mut InspectionSnapshot) {
    let Some(target) = snapshot
        .units
        .as_mut()
        .and_then(|u| u.default_target.as_mut())
    else {
        return;
    };
    let Some(total) = target.aggregate.as_ref().map(|p| p.total) else {
        return;
    };
    let agreeing: usize = match &target.values {
        Some(values) => values
            .iter()
            .filter(|v| v.value.name() == target.target.name())
            .map(|v| v.hosts.len())
            .sum(),
        None => target.aggregate.as_ref().map_or(0, |p| p.count as usize),
    };
    if (agreeing as i32) < total {
        target.disposition = fleet_include(&target.disposition, false);
    }
}

/// A file-context rule is included only when every host carries its key
/// with the same content (`count` counts the hosts with the surviving
/// rule's exact content). An included rule renders as an active
/// `semanage fcontext -a`, so a contested one would impose one host's
/// label on hosts that disagree.
fn narrow_fcontext_rules(snapshot: &mut InspectionSnapshot) {
    for rule in snapshot
        .selinux
        .iter_mut()
        .flat_map(|s| s.fcontext_rules.iter_mut())
    {
        match rule {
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
                if let Some(p) = aggregate {
                    *disposition = fleet_include(disposition, p.count >= p.total);
                }
            }
            FcontextRule::Unparsed { .. } => {}
        }
    }
}
