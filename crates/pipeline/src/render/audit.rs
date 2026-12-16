//! Audit report renderer — produces audit-report.md summarizing changes,
//! risks, and recommendations.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::aggregate::{
    AggregateSnapshotMeta, HostBaseline, TargetAgreement, VariantSelection,
};
use inspectah_core::types::completeness::Completeness;
use inspectah_core::types::config::ConfigFileKind;
use inspectah_core::types::selinux::{FcontextSource, HostSelinuxMode, SelinuxMode};
use inspectah_core::types::sysctl::{
    RuntimeObservation, SysctlDir, SysctlExplanation, SysctlLineRef, SysctlOutcome, SysctlSetting,
    UnknownInput, VendorReplacement,
};
use inspectah_core::types::users::{LocalUserDelivery, UserGroupDecision};
use inspectah_core::types::verified_upload::VerifiedUploads;

use super::advisory::{FileCarriage, catalog_label, reason_sentence, unit_advisories};
use super::baseline_fmt;
use super::md_literal::{md_code, md_code_cell, md_fenced_block};
use super::not_carried::{NotCarriedPackage, not_carried_packages};
use super::selinux;
use super::sysctl_report::{
    AGGREGATE_LINE, AS_WRITTEN_GLOB_ASSIGN_LINE, AS_WRITTEN_GLOB_EXCLUDE_LINE, AS_WRITTEN_LABEL,
    AS_WRITTEN_UNPARSED_LINE, AsWritten, CarriageState, DRIFT_INTRO, DRIFT_LABEL, DRIFT_LINE,
    FILE_NOT_WRITTEN, LINK_NOTE, NOT_CARRIED_ADVISORY_LINE, NOT_CARRIED_ADVISORY_VIA_LINE,
    NOT_CARRIED_EXCLUDED_LINE, NOT_CARRIED_EXCLUDED_VIA_LINE, NOT_CARRIED_LABEL,
    NOT_CARRIED_NO_CONFIG_ENTRY_LINE, NOT_CARRIED_REFUSED_LINE, NOT_CARRIED_REFUSED_VIA_LINE,
    NOT_CARRIED_RUNTIME_DIR_LINE, NOT_CARRIED_USR_LOCAL_LIB_LINE, NotCarried, OUTSIDE_LINK_LINE,
    REDACTED_FILE_LINE, REDACTED_RUNTIME_LINE, RUNTIME_NOT_EXPOSED, RUNTIME_SAME, SysctlReport,
    TRUST_LINE, TUNED_ACTIVE_LINE, UNAVAILABLE_LINE, UNAVAILABLE_TAIL, UNKNOWN_INTRO,
    VENDOR_CARRIED_LINE, VENDOR_LABEL, VENDOR_NO_CONFIG_ENTRY_LINE, VENDOR_NOT_CARRIED_LINE,
    VENDOR_VERB_DISABLES, VENDOR_VERB_REPLACES, VendorLine, fill, line_link_target, sysctl_report,
};
use super::users::{PRESERVED_HASH_NOTICE, preserved_hash_in_image};
use crate::section_group::SectionGroup;

/// Advisory entry for the Advisories section within a group.
#[derive(Debug, Clone)]
struct Advisory {
    /// The advisory's catalog label.
    label: String,
    path_or_pattern: String,
    rationale: String,
}

/// What the audit line of a unit file advisory adds when the image
/// carries the file.
const FILE_CARRIED: &str = "The image carries this file.";

/// What it adds when the row is excluded.
const FILE_EXCLUDED: &str = "The image does not carry this file: it is excluded.";

/// What it adds when the row is included and the export still does not
/// write the file.
const FILE_WITHHELD: &str = "The image does not carry this file: the export withholds it, \
     and the Containerfile's FIXME line says why.";

/// The Reason cell of a row with no reason.
const NO_REASON: &str = "-";

/// Finds packages that appear in multiple groups.
/// Returns a map from package name to the list of group names containing it.
fn find_package_overlaps(
    groups: &[inspectah_core::types::rpm::InstalledGroup],
) -> std::collections::BTreeMap<String, Vec<String>> {
    use std::collections::{BTreeMap, HashMap};

    // Map package name -> list of groups containing it
    let mut pkg_to_groups: HashMap<&str, Vec<&str>> = HashMap::new();

    for group in groups {
        for member in &group.members {
            pkg_to_groups
                .entry(member.as_str())
                .or_default()
                .push(group.name.as_str());
        }
        for optional in &group.optional_installed {
            pkg_to_groups
                .entry(optional.as_str())
                .or_default()
                .push(group.name.as_str());
        }
    }

    // Filter to only packages that appear in 2+ groups, sorted by package name
    let mut overlaps = BTreeMap::new();
    for (pkg, groups_list) in pkg_to_groups {
        if groups_list.len() >= 2 {
            let mut sorted_groups: Vec<String> =
                groups_list.iter().map(|s| s.to_string()).collect();
            sorted_groups.sort();
            overlaps.insert(pkg.to_string(), sorted_groups);
        }
    }

    overlaps
}

/// Collect advisories for a given group from the snapshot, each with its
/// catalog label.
fn collect_group_advisories(
    snap: &InspectionSnapshot,
    group: SectionGroup,
    uploads: &VerifiedUploads,
) -> Vec<Advisory> {
    let mut advisories = Vec::new();

    match group {
        SectionGroup::Storage => {
            // Unbacked /var advisory
            if let Some(storage) = &snap.storage
                && let Some(ref unbacked) = storage.unbacked_var_advisory
                && let inspectah_core::types::Disposition::Informational {
                    advisory:
                        Some(inspectah_core::types::ReportAdvisory {
                            advisory_type,
                            rationale,
                        }),
                } = &unbacked.disposition
            {
                for path in &unbacked.paths {
                    advisories.push(Advisory {
                        label: catalog_label(advisory_type),
                        path_or_pattern: path.clone(),
                        rationale: rationale.clone(),
                    });
                }
            }
        }
        SectionGroup::SystemConfig => {
            // Config entries carry their advisory on the disposition, so the
            // include-filtered tables in this group drop them alongside the
            // entries the user excluded deliberately.
            for advisory in super::advisory::config_advisories(snap) {
                advisories.push(Advisory {
                    label: catalog_label(advisory.advisory_type),
                    path_or_pattern: advisory.path.to_string(),
                    rationale: advisory.rationale.to_string(),
                });
            }
        }
        SectionGroup::Services => {
            // Every unit advisory, stored or computed. A full shadow is a
            // file row, so its line says whether the image carries it.
            for advisory in unit_advisories(snap, uploads, &md_code) {
                let rationale = match advisory.file {
                    Some(FileCarriage::Carried) => format!("{} {FILE_CARRIED}", advisory.text),
                    Some(FileCarriage::Excluded) => format!("{} {FILE_EXCLUDED}", advisory.text),
                    Some(FileCarriage::Withheld) => format!("{} {FILE_WITHHELD}", advisory.text),
                    None => advisory.text,
                };
                advisories.push(Advisory {
                    label: advisory.label,
                    path_or_pattern: advisory.subject,
                    rationale,
                });
            }
        }
        _ => {}
    }

    advisories
}

/// A base version for a table cell: the `VERSION_ID`, or a word for none.
fn version_cell(version_id: Option<&str>) -> String {
    version_id.map_or_else(|| "not recorded".into(), md_code_cell)
}

/// The hosts whose packages were checked against a base other than the
/// fleet's (spec § 6.4, proposal K): with a floating tag, hosts scanned on
/// different days read different minors or digests, and the fleet keeps
/// only the newest. A host that read no base is not listed; it was checked
/// against none.
fn render_other_base_hosts(
    snap: &InspectionSnapshot,
    meta: &AggregateSnapshotMeta,
    lines: &mut Vec<String>,
) {
    let Some(fleet_base) = snap.baseline.as_ref().map(HostBaseline::of) else {
        return;
    };
    let others: Vec<(&str, &HostBaseline)> = meta
        .hosts
        .iter()
        .filter_map(|host| Some((host.name.as_str(), host.baseline.as_ref()?)))
        .filter(|(_, base)| **base != fleet_base)
        .collect();
    if others.is_empty() {
        return;
    }
    lines.push(String::new());
    lines.push("### Hosts Checked Against Another Base".into());
    lines.push(String::new());
    lines.push(format!(
        "The fleet's base is version {} at {}, from the newest extraction. \
         These hosts were scanned against a different base:",
        fleet_base
            .version_id
            .as_deref()
            .map_or_else(|| "not recorded".into(), md_code),
        md_code(&fleet_base.image_digest),
    ));
    lines.push(String::new());
    lines.push("| Host | Base version | Base digest |".into());
    lines.push("|------|--------------|-------------|".into());
    for (name, base) in others {
        lines.push(format!(
            "| {} | {} | {} |",
            md_code_cell(name),
            version_cell(base.version_id.as_deref()),
            md_code_cell(&base.image_digest),
        ));
    }
}

/// Render the audit report markdown from a snapshot.
///
/// `uploads` are the uploads the export proved, which decide what installs
/// from one; the scan and the fleet merge pass an empty map.
pub fn render_audit(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> String {
    let mut lines = Vec::new();

    lines.push("# Audit Report".into());
    lines.push(String::new());

    // Aggregate summary section
    if let Some(meta) = &snap.aggregate_meta {
        lines.push("## Aggregate Summary".into());
        lines.push(String::new());

        lines.push(format!("- **Label:** {}", meta.label));
        lines.push(format!("- **Host count:** {}", meta.host_count));
        lines.push(format!(
            "- **Aggregate baseline:** {}",
            TargetAgreement::of(
                meta.baseline_provisional,
                snap.target_image.as_ref().map(|t| &t.strategy)
            )
            .audit_label()
        ));

        if !meta.hostnames.is_empty() {
            lines.push(String::new());
            lines.push("### Hosts".into());
            lines.push(String::new());
            for hostname in &meta.hostnames {
                lines.push(format!("- {}", md_code(hostname)));
            }
        }

        render_other_base_hosts(snap, meta, &mut lines);

        if !meta.section_host_counts.is_empty() {
            lines.push(String::new());
            lines.push("### Section Coverage".into());
            lines.push(String::new());
            lines.push("| Section | Hosts |".into());
            lines.push("|---------|-------|".into());
            for (section, count) in &meta.section_host_counts {
                lines.push(format!("| {} | {} |", section, count));
            }
        }

        // Count unique paths with variant conflicts across all sections.
        // A path like /etc/foo.conf may have both a Selected and an Alternative
        // entry — that's 1 conflicted path, not 2 entries.
        let mut conflict_paths: std::collections::HashSet<&str> = std::collections::HashSet::new();

        if let Some(config) = &snap.config {
            for f in &config.files {
                if f.variant_selection == VariantSelection::Selected
                    || f.variant_selection == VariantSelection::Alternative
                {
                    conflict_paths.insert(&f.path);
                }
            }
        }

        if let Some(services) = &snap.units {
            for d in &services.drop_ins {
                if d.variant_selection == VariantSelection::Selected
                    || d.variant_selection == VariantSelection::Alternative
                {
                    conflict_paths.insert(&d.path);
                }
            }
        }

        if let Some(containers) = &snap.containers {
            for q in &containers.quadlet_units {
                if q.variant_selection == VariantSelection::Selected
                    || q.variant_selection == VariantSelection::Alternative
                {
                    conflict_paths.insert(&q.path);
                }
            }
            for c in &containers.compose_files {
                if c.variant_selection == VariantSelection::Selected
                    || c.variant_selection == VariantSelection::Alternative
                {
                    conflict_paths.insert(&c.path);
                }
            }
        }

        let conflict_count = conflict_paths.len();

        if conflict_count > 0 {
            lines.push(String::new());
            lines.push(format!(
                "**Variant conflicts:** {} path(s) with multiple content versions across the aggregate",
                conflict_count
            ));
        }

        lines.push(String::new());
    }

    // Incomplete sections warning — distinguish failed (no data) from degraded (partial data)
    let (failed_ids, degraded_ids) = match &snap.completeness {
        Completeness::Complete => (vec![], vec![]),
        Completeness::Partial {
            degraded_sections, ..
        } => (vec![], degraded_sections.clone()),
        Completeness::Incomplete {
            failed_sections,
            degraded_sections,
            ..
        } => (failed_sections.clone(), degraded_sections.clone()),
    };
    let completeness_reason = match &snap.completeness {
        Completeness::Partial { reason, .. } | Completeness::Incomplete { reason, .. } => {
            reason.as_str()
        }
        Completeness::Complete => "",
    };
    if !failed_ids.is_empty() || !degraded_ids.is_empty() {
        lines.push("## Incomplete Sections".into());
        lines.push(String::new());

        if !failed_ids.is_empty() {
            lines.push("### Failed (no data collected)".into());
            lines.push(String::new());
            for id in &failed_ids {
                lines.push(format!("- `{:?}`", id).to_lowercase());
            }
            lines.push(String::new());
        }

        if !degraded_ids.is_empty() {
            lines.push("### Degraded (partial data collected)".into());
            lines.push(String::new());
            for id in &degraded_ids {
                lines.push(format!("- `{:?}`", id).to_lowercase());
            }
            lines.push(String::new());
        }

        let reason = completeness_reason;
        if !reason.is_empty() {
            lines.push(format!("**Reason:** {reason}"));
            lines.push(String::new());
        }

        lines.push(
            "Artifacts generated from this snapshot may be missing data from these sections."
                .into(),
        );
        lines.push(String::new());
    }

    // Baseline comparison section
    let baseline_lines = baseline_fmt::baseline_section_lines(snap);
    if !baseline_lines.is_empty() {
        lines.extend(baseline_lines);
    }

    // OS info
    if let Some(os) = &snap.os_release {
        let name = if os.pretty_name.is_empty() {
            &os.name
        } else {
            &os.pretty_name
        };
        lines.push(format!("**Source system:** {}", md_code(name)));
        lines.push(String::new());
    }

    // Grouped sections
    for group in SectionGroup::all_in_order() {
        let mut group_lines = Vec::new();

        // Collect section content for this group
        match group {
            SectionGroup::Packages => {
                if let Some(rpm) = &snap.rpm {
                    group_lines.push("### Packages".into());
                    group_lines.push(String::new());
                    render_packages_section(
                        rpm,
                        &super::repoless::InstallRepos::of(snap, uploads),
                        &not_carried_packages(snap, uploads),
                        &mut group_lines,
                    );
                }
            }
            SectionGroup::SystemConfig => {
                render_system_config_sections(snap, uploads, &mut group_lines);
            }
            SectionGroup::Services => {
                render_services_sections(snap, uploads, &mut group_lines);
            }
            SectionGroup::Identity => {
                render_identity_section(snap, uploads, &mut group_lines);
            }
            SectionGroup::Network => {
                render_network_section(snap, &mut group_lines);
            }
            SectionGroup::Storage => {
                render_storage_section(snap, uploads, &mut group_lines);
            }
            SectionGroup::Software => {
                render_software_sections(snap, &mut group_lines);
            }
            SectionGroup::Secrets => {
                render_secrets_section(snap, &mut group_lines);
            }
        }

        // Collect advisories for this group
        let advisories = collect_group_advisories(snap, *group, uploads);

        // Only emit group if it has content or advisories
        if !group_lines.is_empty() || !advisories.is_empty() {
            lines.push(format!("## {}", group.label()));
            lines.push(String::new());

            // Section content
            lines.extend(group_lines);

            // Advisories subsection
            if !advisories.is_empty() {
                lines.push("### Advisories".into());
                lines.push(String::new());
                for advisory in advisories {
                    lines.push(format!(
                        "- ℹ **{}:** {}. {}",
                        advisory.label,
                        md_code(&advisory.path_or_pattern),
                        advisory.rationale
                    ));
                }
                lines.push(String::new());
            }
        }
    }

    // Carried file ownership: every row the ownership plan reports.
    lines.extend(
        super::ownership_notice::OwnershipNotice::from_snapshot(snap, uploads).markdown_lines(),
    );

    // A fleet's ownership advisories, accounts whose ids differ, and the
    // hosts' changes the image does not carry (convergence spec § 10).
    lines.extend(super::fleet_notices::audit_lines(snap));

    // Provisioning steps owed for the machine-state files left out.
    lines.extend(super::machine_state::provisioning_markdown(snap));

    // Redactions
    if !snap.redactions.is_empty() {
        lines.push("## Redactions".into());
        lines.push(String::new());
        lines.push(format!(
            "{} item(s) redacted. See `secrets-review.md` for details.",
            snap.redactions.len()
        ));
        lines.push(String::new());
    }

    // Warnings
    if !snap.warnings.is_empty() {
        lines.push("## Warnings".into());
        lines.push(String::new());
        for w in &snap.warnings {
            if !w.message.is_empty() {
                lines.push(format!("- {}", md_code(&w.message)));
            }
        }
        lines.push(String::new());
    }

    lines.join("\n")
}

/// Render the Packages section content (not including the section heading).
/// `not_carried` is the [`not_carried_packages`] list for the same
/// snapshot.
fn render_packages_section(
    rpm: &inspectah_core::types::rpm::RpmSection,
    repos: &super::repoless::InstallRepos,
    not_carried: &[NotCarriedPackage],
    lines: &mut Vec<String>,
) {
    let included: usize = rpm
        .packages_added
        .iter()
        .filter(|p| p.disposition.is_included())
        .count();
    if included > 0 {
        // A Reason column only when a listed package has a reason.
        let has_reasons = rpm.packages_added.iter().any(|p| {
            p.disposition.is_included() && reason_sentence(&p.disposition, &md_code_cell).is_some()
        });
        lines.push(format!("### Added Packages ({included})"));
        lines.push(String::new());
        if has_reasons {
            lines.push("| Name | Version | Release | Arch | Repo | Reason |".into());
            lines.push("|------|---------|---------|------|------|--------|".into());
        } else {
            lines.push("| Name | Version | Release | Arch | Repo |".into());
            lines.push("|------|---------|---------|------|------|".into());
        }
        for p in &rpm.packages_added {
            if !p.disposition.is_included() {
                continue;
            }
            let mut row = format!(
                "| {} | {} | {} | {} | {} |",
                md_code_cell(&p.name),
                md_code_cell(&p.version),
                md_code_cell(&p.release),
                md_code_cell(&p.arch),
                md_code_cell(&p.source_repo)
            );
            if has_reasons {
                let reason = reason_sentence(&p.disposition, &md_code_cell).unwrap_or_default();
                row.push_str(&format!(" {reason} |"));
            }
            lines.push(row);
        }
        lines.push(String::new());
    }

    // Every package the image leaves out by its decision, excluded or
    // locked, with the reason for that default (§ 10 "Every default's
    // reason").
    let left_out: Vec<_> = rpm
        .packages_added
        .iter()
        .filter(|p| !p.disposition.is_included())
        .collect();
    if !left_out.is_empty() {
        lines.push(format!("### Packages Left Out ({})", left_out.len()));
        lines.push(String::new());
        lines.push("| Name | Version | Release | Arch | Reason |".into());
        lines.push("|------|---------|---------|------|--------|".into());
        for p in left_out {
            let reason = reason_sentence(&p.disposition, &md_code_cell)
                .unwrap_or_else(|| NO_REASON.to_string());
            lines.push(format!(
                "| {} | {} | {} | {} | {reason} |",
                md_code_cell(&p.name),
                md_code_cell(&p.version),
                md_code_cell(&p.release),
                md_code_cell(&p.arch)
            ));
        }
        lines.push(String::new());
    }

    // Packages the image leaves out because nothing it installs needs them,
    // in the list's order. Enabled Units is the bare unit list, or `-`;
    // Source Repo is `-` when none is recorded.
    if !not_carried.is_empty() {
        lines.push(format!("### Not carried ({})", not_carried.len()));
        lines.push(String::new());
        lines.push("| Package | Source Repo | Enabled Units | Reason |".into());
        lines.push("|---------|-------------|---------------|--------|".into());
        for p in not_carried {
            let units = if p.enabled_units.is_empty() {
                "-".to_string()
            } else {
                p.enabled_units.join(", ")
            };
            // Unit names are `UnitName`s, ASCII by construction, so the
            // list needs no escaping.
            let repo = if p.source_repo.is_empty() {
                "-".to_string()
            } else {
                md_code_cell(&p.source_repo)
            };
            lines.push(format!(
                "| {} | {repo} | {units} | {} |",
                md_code_cell(&p.display_name()),
                p.reason(),
            ));
        }
        lines.push(String::new());
    }

    // Repo-enabling packages: the sections the scan proved serve each one,
    // and whether this export still carries a definition for any of them.
    // A "no" is the § 3.3 demotion — the package renders repo-less and
    // wants an upload or a re-included repo.
    let repo_enabling: Vec<_> = rpm
        .packages_added
        .iter()
        .filter(|p| p.disposition.is_included() && !p.repo_enabling_from.is_empty())
        .collect();
    if !repo_enabling.is_empty() {
        lines.push(format!(
            "### Repo-enabling Packages ({})",
            repo_enabling.len()
        ));
        lines.push(String::new());
        lines.push("| Package | Serving Repos | Carried by Export |".into());
        lines.push("|---------|---------------|-------------------|".into());
        for p in &repo_enabling {
            let serving = p
                .repo_enabling_from
                .iter()
                .map(|id| md_code_cell(id.as_str()))
                .collect::<Vec<_>>()
                .join(", ");
            let carried = match super::repo_enabling::repo_enabling_export(rpm, repos, p) {
                super::repo_enabling::RepoEnablingExport::Served => "yes",
                _ => "no",
            };
            lines.push(format!(
                "| {} | {} | {} |",
                md_code_cell(&p.name),
                serving,
                carried
            ));
        }
        lines.push(String::new());
    }

    // GPG keys the scan left to the base image, once per path.
    let base_shipped: std::collections::BTreeMap<&str, String> = rpm
        .gpg_keys
        .iter()
        .filter(|k| !k.disposition.is_included())
        .filter_map(|k| Some((k.path.as_str(), k.base_image_ships_reason()?)))
        .collect();
    if !base_shipped.is_empty() {
        lines.push(format!("### GPG Keys Not Copied ({})", base_shipped.len()));
        lines.push(String::new());
        lines.push("| Key | Reason |".into());
        lines.push("|-----|--------|".into());
        for (path, reason) in &base_shipped {
            lines.push(format!("| {} | {reason} |", md_code_cell(path)));
        }
        lines.push(String::new());
    }

    // Group overlap annotations
    if let Some(ref groups) = rpm.installed_groups {
        let overlaps = find_package_overlaps(groups);
        if !overlaps.is_empty() {
            for (pkg_name, group_names) in overlaps {
                let group_list = group_names
                    .iter()
                    .map(|g| md_code(g))
                    .collect::<Vec<_>>()
                    .join(" and ");
                lines.push(format!(
                        "**Note:** {} appears in both {}. DNF handles this correctly, no action needed.",
                        md_code(&pkg_name), group_list
                    ));
            }
            lines.push(String::new());
        }
    }

    // Version changes
    if !rpm.version_changes.is_empty() {
        lines.push(format!(
            "### Version Changes ({})",
            rpm.version_changes.len()
        ));
        lines.push(String::new());
        lines.push("| Package | Host Version | Base Version | Direction |".into());
        lines.push("|---------|--------------|--------------|-----------|".into());
        for vc in &rpm.version_changes {
            let dir = serde_json::to_string(&vc.direction)
                .unwrap_or_default()
                .trim_matches('"')
                .to_string();
            lines.push(format!(
                "| {} | {} | {} | {} |",
                md_code_cell(&vc.name),
                md_code_cell(&vc.host_version),
                md_code_cell(&vc.base_version),
                dir
            ));
        }
        lines.push(String::new());
    }

    // Module streams
    let non_baseline: Vec<_> = rpm
        .module_streams
        .iter()
        .filter(|ms| ms.disposition.is_included() && !ms.baseline_match)
        .collect();
    if !non_baseline.is_empty() {
        lines.push(format!("### Module Streams ({})", non_baseline.len()));
        lines.push(String::new());
        for ms in &non_baseline {
            lines.push(format!(
                "- {}",
                md_code(&format!("{}:{}", ms.module_name, ms.stream))
            ));
        }
        lines.push(String::new());
    }
}

/// Render System Configuration sections (config, kernel_boot, selinux).
fn render_system_config_sections(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    lines: &mut Vec<String>,
) {
    // Config files
    if let Some(config) = &snap.config
        && !config.files.is_empty()
    {
        lines.push("### Configuration Files".into());
        lines.push(String::new());

        let modified: usize = config
            .files
            .iter()
            .filter(|f| f.disposition.is_included() && f.kind == ConfigFileKind::RpmOwnedModified)
            .count();
        let unowned: usize = config
            .files
            .iter()
            .filter(|f| f.disposition.is_included() && f.kind == ConfigFileKind::Unowned)
            .count();

        if modified > 0 {
            lines.push(format!("#### Modified RPM-Owned Files ({modified})"));
            lines.push(String::new());
            for f in &config.files {
                if !f.disposition.is_included() || f.kind != ConfigFileKind::RpmOwnedModified {
                    continue;
                }
                lines.push(format!("**{}**", md_code(&f.path)));
                lines.push(String::new());
                if let Some(reason) = reason_sentence(&f.disposition, &md_code) {
                    lines.push(reason);
                    lines.push(String::new());
                }
                if let Some(ref diff) = f.diff_against_rpm
                    && !diff.is_empty()
                {
                    lines.extend(md_fenced_block("diff", diff));
                    lines.push(String::new());
                }
            }
        }

        if unowned > 0 {
            lines.push(format!("#### Unowned Config Files ({unowned})"));
            lines.push(String::new());
            for f in &config.files {
                if !f.disposition.is_included() || f.kind != ConfigFileKind::Unowned {
                    continue;
                }
                let category = serde_json::to_string(&f.category)
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_string();
                match reason_sentence(&f.disposition, &md_code) {
                    Some(reason) => {
                        lines.push(format!("- {} ({category}): {reason}", md_code(&f.path)));
                    }
                    None => lines.push(format!("- {} ({})", md_code(&f.path), category)),
                }
            }
            lines.push(String::new());
        }

        // Every config file the image leaves out by its decision, excluded
        // or locked, with the reason for that default (§ 10 "Every
        // default's reason"). Informational rows are not decisions: an
        // advisory is listed under Advisories, and a shadowed row's file
        // is decided on its owner's row.
        let left_out: Vec<_> = config
            .files
            .iter()
            .filter(|f| !f.disposition.is_included() && !f.disposition.is_informational())
            .collect();
        if !left_out.is_empty() {
            lines.push(format!("#### Config Files Left Out ({})", left_out.len()));
            lines.push(String::new());
            for f in left_out {
                match reason_sentence(&f.disposition, &md_code) {
                    Some(reason) => lines.push(format!("- {}: {reason}", md_code(&f.path))),
                    None => lines.push(format!("- {}", md_code(&f.path))),
                }
            }
            lines.push(String::new());
        }
    }

    // Machine state: every class row, carriable and withheld, and every
    // withheld unmanaged file, whether or not any file is carried.
    let no_config_heading = snap.config.as_ref().is_none_or(|c| c.files.is_empty());
    let machine_state = super::machine_state::audit_table(snap);
    let tmpfiles_accounts = super::tmpfiles_accounts::audit_lines(snap, uploads);
    if no_config_heading && !(machine_state.is_empty() && tmpfiles_accounts.is_empty()) {
        lines.push("### Configuration Files".into());
        lines.push(String::new());
    }
    lines.extend(machine_state);
    // Carried tmpfiles.d lines naming an account the image lacks.
    lines.extend(tmpfiles_accounts);

    // Kernel & Boot: always present, because the sysctl explanation says
    // why it is missing when it is.
    lines.push("### Kernel & Boot".into());
    lines.push(String::new());
    if let Some(kb) = &snap.kernel_boot
        && !kb.cmdline.is_empty()
    {
        lines.push("#### Kernel Command Line".into());
        lines.push(String::new());
        lines.push(md_code(&kb.cmdline));
        lines.push(String::new());
    }
    if let Some(kb) = &snap.kernel_boot
        && !kb.tuned_active.is_empty()
    {
        lines.push("#### Tuned Profile".into());
        lines.push(String::new());
        lines.push(format!(
            "{}: {}",
            md_code(&kb.tuned_active),
            decision_text(&kb.tuned_disposition, &md_code)
        ));
        lines.push(String::new());
    }
    // The locale, as the Containerfile writes it.
    if let Some(outcome) = inspectah_core::locale::locale_outcome(snap) {
        lines.push("#### Locale".into());
        lines.push(String::new());
        lines.extend(locale_rows(&outcome));
        lines.push(String::new());
    }
    // The timezone, as the Containerfile sets it.
    if let Some(outcome) = inspectah_core::timezone::timezone_outcome(snap) {
        use inspectah_core::timezone::TimezoneOutcome;
        lines.push("#### Timezone".into());
        lines.push(String::new());
        lines.push(match &outcome {
            TimezoneOutcome::Link(zone) => md_code(zone),
            TimezoneOutcome::Refused(zone) => format!(
                "- **Timezone not carried:** {}; it is not a plain zone name, so the \
                 Containerfile does not set /etc/localtime",
                md_code(zone)
            ),
        });
        lines.push(String::new());
    }
    render_sysctl_section(snap, lines);

    // SELinux
    let mode_rows = selinux_mode_rows(snap);
    let has_content = snap.selinux.as_ref().is_some_and(|sel| {
        !sel.custom_modules.is_empty()
            || !sel.disabled_modules.is_empty()
            || !sel.boolean_overrides.is_empty()
            || !sel.boolean_conflicts.is_empty()
            || !sel.fcontext_rules.is_empty()
    });
    let policy_rows: Vec<String> = selinux::policy_run(snap)
        .audit_rows
        .iter()
        .map(selinux_policy_row)
        .collect();
    let shown = has_content || !mode_rows.is_empty() || !policy_rows.is_empty();
    if !shown {
        return;
    }
    lines.push("### Security & Access Control".into());
    lines.push(String::new());
    lines.extend(mode_rows);
    if let Some(sel) = &snap.selinux {
        if !sel.custom_modules.is_empty() {
            lines.push(format!(
                "- **Custom modules:** {}",
                sel.custom_modules.len()
            ));
        }
        if !sel.disabled_modules.is_empty() {
            lines.push(format!(
                "- **Modules disabled with semodule -d:** {}",
                sel.disabled_modules.len()
            ));
        }
        let persistent_booleans = sel.boolean_overrides.len();
        if persistent_booleans > 0 {
            lines.push(format!(
                "- **Booleans set persistently:** {persistent_booleans}"
            ));
        }
        if !sel.boolean_conflicts.is_empty() {
            lines.push(format!(
                "- **Booleans set differently across hosts (not carried):** {}",
                sel.boolean_conflicts.len()
            ));
        }
        // § 4: decision-bearing rules only. This will not match the
        // Containerfile's own count and must not be made to: the audit
        // lists dispositions, so it counts the excluded rules too, while
        // the Containerfile introduces the block it actually carries.
        // Neither counts an `Unparsed` line, which nothing decided.
        let decisions = sel
            .fcontext_rules
            .iter()
            .filter(|r| selinux::is_decision_bearing(r))
            .count();
        if decisions > 0 {
            lines.push(format!("- **File context rules:** {decisions}"));
        }
        if !sel.fcontext_rules.is_empty() {
            lines.push(format!(
                "- **File context source:** {}",
                fcontext_source_text(sel.fcontext_source)
            ));
        }
        if sel.fips_mode == Some(true) {
            lines.push("- **FIPS mode:** enabled".into());
        }
    }
    lines.extend(policy_rows);
    lines.push(String::new());
    render_fcontext_rules(snap, lines);
}

/// The audit rows for the locale: the settings the Containerfile writes,
/// each one it refuses as not carried with the reason, or the base locale
/// it removes.
fn locale_rows(outcome: &inspectah_core::locale::LocaleOutcome) -> Vec<String> {
    use inspectah_core::locale::LocaleOutcome;
    let mut rows = Vec::new();
    match outcome {
        LocaleOutcome::Write { written, refused } => {
            if !written.is_empty() {
                rows.push(
                    written
                        .assignments()
                        .map(|a| md_code(&a))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            rows.extend(refused.assignments().map(|a| {
                format!(
                    "- **Locale setting not carried:** {}; its value is not a plain locale \
                     name, so the Containerfile does not write it",
                    md_code(&a)
                )
            }));
        }
        LocaleOutcome::Clear { base } => rows.push(format!(
            "- **Base locale removed:** {}; the host sets no locale, so the Containerfile \
             empties /etc/locale.conf",
            base.assignments()
                .map(|a| md_code(&a))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
    rows
}

/// `; on <hosts>` naming a fleet's hosts, or nothing for a single host.
fn hosts_suffix(hosts: &[String]) -> String {
    if hosts.is_empty() {
        String::new()
    } else {
        format!("; on {}", md_code(&hosts.join(", ")))
    }
}

/// One audit row for a setting the policy `RUN` leaves out, or a base fact
/// it does not act on (SELinux mode and policy spec § 7.2, § 7.4).
fn selinux_policy_row(row: &selinux::SelinuxRow) -> String {
    use selinux::SelinuxRow;
    match row {
        SelinuxRow::BaseHoldsBoolean { name, value } => format!(
            "- **Boolean the base already sets:** {}; not written",
            md_code(&format!("{name}={}", if *value { "on" } else { "off" }))
        ),
        SelinuxRow::BaseHoldsEquivalence {
            subject,
            labeled_like,
        } => format!(
            "- **Equivalence the base already has:** {}; not written",
            md_code(&format!("{subject} = {labeled_like}"))
        ),
        SelinuxRow::BaseHoldsPort {
            protocol,
            port,
            label_type,
        } => format!(
            "- **Port label the base already has:** {}; not written",
            md_code(&format!("{protocol} {port} {label_type}"))
        ),
        SelinuxRow::EquivalenceHazard {
            subject,
            labeled_like,
            base_target,
        } => format!(
            "- **Equivalence not added:** {}; this base maps {} to {}, and adding it would \
             replace that mapping without an error",
            md_code(&format!("{subject} = {labeled_like}")),
            md_code(subject),
            md_code(base_target)
        ),
        SelinuxRow::LabelRuleHazard {
            spec,
            subject,
            labeled_like,
        } => format!(
            "- **File context rule not added:** {}; this image labels {} like {}, so the rule \
             would never apply; write it for the same path under {}",
            md_code(spec),
            md_code(subject),
            md_code(labeled_like),
            md_code(labeled_like)
        ),
        SelinuxRow::BaseLabelRules { count } => format!(
            "- **Base file context rules:** this base has {count} local label rule(s) of its \
             own; where one and a carried rule match the same path, which wins was not planned"
        ),
        SelinuxRow::BaseHoldsModule { name } => format!(
            "- **SELinux module the base already has:** {}; not written",
            md_code(name)
        ),
        SelinuxRow::ModuleBaseHoldsOther { name } => format!(
            "- **SELinux module not carried:** {}; this base has its own module of that name, \
             which semodule -i would replace without an error",
            md_code(name)
        ),
        SelinuxRow::ModuleBaseTurnedOff { name } => format!(
            "- **SELinux module not carried:** {}; this base turned its own module of that name \
             off, so semodule -i would install it turned off",
            md_code(name)
        ),
        SelinuxRow::ModuleRedacted { name } => format!(
            "- **SELinux module not carried:** {}; redaction changed its text, and {} on the \
             host writes it",
            md_code(name),
            md_code(&format!("semodule -c -E {name}"))
        ),
        SelinuxRow::ModuleConflict { name, hosts } => {
            let groups: Vec<String> = hosts
                .iter()
                .map(|group| md_code(&group.join(", ")))
                .collect();
            format!(
                "- **SELinux module not carried:** {}; the hosts hold different versions, one \
                 per group: {}",
                md_code(name),
                groups.join("; ")
            )
        }
        SelinuxRow::ModulePermissiveEffects { name, types, hosts } => format!(
            "- **SELinux module makes domains permissive:** {} also makes {} permissive{}",
            md_code(name),
            md_code(&types.join(", ")),
            hosts_suffix(hosts)
        ),
        SelinuxRow::ModulePermissiveUnresolved { name, hosts } => format!(
            "- **SELinux module with nested typepermissive:** {}; which domains it makes \
             permissive was not worked out, so read it{}",
            md_code(name),
            hosts_suffix(hosts)
        ),
        SelinuxRow::PermissiveDomain { domain, hosts } => format!(
            "- **Permissive domain:** {} ran permissive on {}; the image makes it permissive on \
             every host",
            md_code(domain),
            md_code(&hosts.join(", "))
        ),
    }
}

/// The audit report's SELinux mode rows (SELinux mode and policy spec
/// § 7.4): the mode the hosts boot with, how it was set and the image's
/// mode; a host whose running mode differs from its boot mode; the hosts
/// not read; in a fleet, the hosts by boot mode; another policy type; a
/// left-out `autorelabel`; a base with no `SELINUX=` line and the base's
/// own SELinux kernel arguments. Empty when the snapshot has no SELinux
/// section and nothing about the image's mode needs saying.
fn selinux_mode_rows(snap: &InspectionSnapshot) -> Vec<String> {
    let image = selinux::image_mode(snap);
    // The base's own SELinux kernel arguments stay in the image and decide
    // its mode over the config the `sed` sets.
    let base_args = selinux::base_kernel_args_decide(snap);
    // A base whose config names no mode gets no `sed`, so the image's mode
    // is whatever the base boots: the row says what the hosts call for.
    let image_text = match (image.word(), selinux::base_configured(snap)) {
        (None, _) => "the image keeps the base's mode".to_string(),
        (Some(word), selinux::BaseConfigured::NotSet) => {
            format!("the hosts call for {word}, and the image's mode is not set")
        }
        (Some(word), selinux::BaseConfigured::Mode(_)) if base_args => format!(
            "the image's config sets {word}, and this base's kernel arguments can override it"
        ),
        (Some(word), selinux::BaseConfigured::Mode(_)) => format!("the image boots {word}"),
    };
    let hosts: Vec<(Option<&str>, &HostSelinuxMode)> = snap
        .selinux
        .as_ref()
        .map(|sel| sel.mode.hosts())
        .unwrap_or_default();
    let fleet = hosts.iter().any(|(name, _)| name.is_some());
    let mut rows = Vec::new();

    if let Some(sel) = snap.selinux.as_ref().filter(|sel| sel.mode.any_read()) {
        let how = match hosts.as_slice() {
            [(None, host)] => format!(", set by {}", mode_source(host)),
            _ => String::new(),
        };
        rows.push(format!(
            "- **Mode:** {}{how}; {image_text}",
            sel.mode.booted_summary()
        ));
    }
    for (name, host) in &hosts {
        let (Some(booted), Some(running)) = (host.booted(), host.running) else {
            continue;
        };
        if booted != running {
            let label = name.map_or("Running mode".to_string(), |n| {
                format!("Running mode on {}", md_code(n))
            });
            // The image follows the boot mode only where the base's config
            // names a mode for the `sed` to set, no base kernel argument
            // overrides it, and the image boots this host's mode;
            // otherwise, as for a mixed fleet's enforcing host in a
            // permissive image, the row says what the Mode row says about
            // the image.
            let image_follows = match (image.word(), selinux::base_configured(snap)) {
                (Some(word), selinux::BaseConfigured::Mode(_))
                    if word == booted.word() && !base_args =>
                {
                    ", and the image follows the boot mode".to_string()
                }
                _ => format!("; {image_text}"),
            };
            rows.push(format!(
                "- **{label}:** {} at scan time; the host boots {}{image_follows}",
                running.word(),
                booted.word()
            ));
        }
    }
    let unread: Vec<String> = hosts
        .iter()
        .filter(|(_, host)| host.booted().is_none())
        .map(|(name, _)| name.map(md_code).unwrap_or_default())
        .collect();
    // No host records at all (no SELinux section, or a fleet listing no
    // host) still says why a base configured disabled is corrected.
    let correction_unexplained = hosts.is_empty() && image != selinux::ImageMode::KeepBase;
    if (!unread.is_empty() && (snap.selinux.is_some() || image != selinux::ImageMode::KeepBase))
        || correction_unexplained
    {
        let names = unread
            .iter()
            .filter(|n| !n.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let outcome = if unread.len() < hosts.len() {
            "the hosts whose mode was read decide the image's mode".to_string()
        } else if image == selinux::ImageMode::KeepBase {
            image_text.clone()
        } else {
            format!("this base is configured disabled, so {image_text}")
        };
        let names = if names.is_empty() {
            String::new()
        } else {
            format!("{names}; ")
        };
        rows.push(format!("- **Mode not read:** {names}{outcome}"));
    }
    if fleet {
        for mode in [
            SelinuxMode::Enforcing,
            SelinuxMode::Permissive,
            SelinuxMode::Disabled,
        ] {
            let names: Vec<String> = hosts
                .iter()
                .filter(|(_, host)| host.booted() == Some(mode))
                .filter_map(|(name, _)| name.map(md_code))
                .collect();
            if !names.is_empty() {
                rows.push(format!(
                    "- **Hosts that booted {}:** {}",
                    mode.word(),
                    names.join(", ")
                ));
            }
        }
    }
    if let Some(base) = &snap.baseline {
        let base_type = base.selinux.policy_type.as_deref();
        for (name, host_type) in selinux::other_policy_types(&hosts, base_type) {
            let who = name.map_or("the source host".to_string(), md_code);
            rows.push(format!(
                "- **Policy type:** {} on {who}, {} in this base; the settings are written \
                 for the base's policy",
                md_code(host_type),
                md_code(base_type.unwrap_or_default())
            ));
        }
    }
    let autorelabel = snap.kernel_boot.as_ref().is_some_and(|kb| {
        super::safety::kernel_args(&kb.cmdline)
            .iter()
            .any(|arg| arg.name() == AUTORELABEL)
    });
    if autorelabel {
        rows.push(format!(
            "- **Kernel argument left out:** {} relabels and reboots on every boot, so \
             kargs.d does not carry it",
            md_code(AUTORELABEL)
        ));
    }
    if let Some(word) = image.word()
        && selinux::base_configured(snap) == selinux::BaseConfigured::NotSet
    {
        rows.push(format!(
            "- **Base mode not set:** this base's /etc/selinux/config sets no SELINUX= mode; \
             the hosts call for {word}"
        ));
    }
    if let Some(base) = snap
        .baseline
        .as_ref()
        .filter(|b| !b.selinux.kernel_args.is_empty())
    {
        let args: Vec<String> = base
            .selinux
            .kernel_args
            .iter()
            .map(|a| md_code(a))
            .collect();
        rows.push(format!(
            "- **Base kernel arguments:** {} in this base's kargs.d decide the mode on every \
             host the image installs, whatever /etc/selinux/config says",
            args.join(", ")
        ));
    }
    rows
}

/// The kernel parameter that relabels at boot, which kargs.d never
/// carries.
const AUTORELABEL: &str = "autorelabel";

/// What decided one host's boot mode, in the order `booted()` reads it.
fn mode_source(host: &HostSelinuxMode) -> String {
    let flag = |on: bool| u8::from(on);
    match (host.kernel_selinux, host.configured, host.kernel_enforcing) {
        (Some(false), _, _) => "selinux=0 on the kernel command line".into(),
        (_, Some(SelinuxMode::Disabled), _) => "/etc/selinux/config".into(),
        (_, Some(_), Some(on)) => {
            format!("enforcing={} on the kernel command line", flag(on))
        }
        (_, Some(_), None) => "/etc/selinux/config".into(),
        (_, None, _) => "the running mode; /etc/selinux/config names none".into(),
    }
}

/// A row's decision for a report line: `included.` or `excluded.`, then
/// its default's catalog reason when it has one (convergence spec § 10),
/// its values through `escape`.
fn decision_text(disposition: &Disposition, escape: super::advisory::Escape<'_>) -> String {
    let decision = if disposition.is_included() {
        "included."
    } else {
        "excluded."
    };
    match reason_sentence(disposition, escape) {
        Some(reason) => format!("{decision} {reason}"),
        None => decision.to_string(),
    }
}

/// The `#### Sysctl` block (spec § 5.5): the aggregate line, the
/// unavailable line, or the explanation's items 1 to 6. The copy is
/// `sysctl_report`'s; every interpolated value is a literal code span,
/// and table cells escape `|`.
fn render_sysctl_section(snap: &InspectionSnapshot, lines: &mut Vec<String>) {
    lines.push("#### Sysctl".into());
    lines.push(String::new());
    let report = match sysctl_report(snap) {
        SysctlReport::Aggregate => {
            lines.push(AGGREGATE_LINE.into());
            lines.push(String::new());
            // Each sysctl file's decision, with the catalog reason its
            // default recorded (§ 10).
            let rows = super::sysctl_report::fleet_sysctl_rows(snap);
            for row in &rows {
                lines.push(format!(
                    "- {}: {}",
                    md_code(&row.path),
                    decision_text(&row.disposition, &md_code)
                ));
            }
            if !rows.is_empty() {
                lines.push(String::new());
            }
            return;
        }
        SysctlReport::Unavailable { reason } => {
            let lead = fill(UNAVAILABLE_LINE, &[("reason", &md_code(&reason))]);
            lines.push(format!("{lead} {UNAVAILABLE_TAIL}"));
            lines.push(String::new());
            return;
        }
        SysctlReport::Host(report) => report,
    };

    // Each item's lines are paragraphs of their own, so each starts a
    // line in every Markdown reader.
    let mut paragraph = |text: String| {
        lines.push(text);
        lines.push(String::new());
    };
    let label = |text: &str| format!("**{text}**");
    paragraph(TRUST_LINE.into());

    match &report.explanation {
        SysctlExplanation::Resolved(settings) => {
            if !settings.is_empty() {
                let mut table = vec![
                    "| Key | File value | Runtime value | Source |".to_string(),
                    "|-----|------------|---------------|--------|".to_string(),
                ];
                table.extend(settings.iter().map(|setting| sysctl_row(snap, setting)));
                paragraph(table.join("\n"));
            }
            if !report.drift.is_empty() {
                paragraph(label(DRIFT_LABEL));
                let intro = match &report.tuned_active {
                    Some(profile) => format!(
                        "{DRIFT_INTRO} {}",
                        fill(TUNED_ACTIVE_LINE, &[("profile", &md_code(profile))])
                    ),
                    None => DRIFT_INTRO.to_string(),
                };
                paragraph(intro);
                for drift in &report.drift {
                    paragraph(fill(
                        DRIFT_LINE,
                        &[
                            ("key", &md_code(drift.key.as_str())),
                            ("runtime", &md_code(&drift.runtime)),
                            ("file_value", &md_code(&drift.file_value)),
                            ("source", &md_code(&line_ref_text(&drift.from))),
                        ],
                    ));
                }
            }
        }
        SysctlExplanation::Unknown(inputs) => {
            paragraph(UNKNOWN_INTRO.into());
            for input in inputs {
                paragraph(match input {
                    UnknownInput::OutsideLink { file, target } => fill(
                        OUTSIDE_LINK_LINE,
                        &[
                            ("path", &md_code(&file.path())),
                            ("target", &md_code(target)),
                        ],
                    ),
                    UnknownInput::RedactedFile { file } => {
                        fill(REDACTED_FILE_LINE, &[("path", &md_code(&file.path()))])
                    }
                    UnknownInput::WithheldFile { file } => fill(
                        super::sysctl_report::WITHHELD_FILE_LINE,
                        &[("path", &md_code(&file.path()))],
                    ),
                    UnknownInput::RedactedRuntime { key } => {
                        fill(REDACTED_RUNTIME_LINE, &[("key", &md_code(key.as_str()))])
                    }
                });
            }
        }
    }

    if !report.vendor_replacements.is_empty() {
        paragraph(label(VENDOR_LABEL));
        for line in &report.vendor_replacements {
            paragraph(vendor_line_text(line));
        }
    }

    if !report.not_carried.is_empty() {
        paragraph(label(NOT_CARRIED_LABEL));
        for file in &report.not_carried {
            paragraph(not_carried_text(file));
        }
    }

    if !report.as_written.is_empty() {
        paragraph(label(AS_WRITTEN_LABEL));
        for line in &report.as_written {
            paragraph(match line {
                AsWritten::GlobAssign { at, pattern, value } => fill(
                    AS_WRITTEN_GLOB_ASSIGN_LINE,
                    &[
                        ("at", &md_code(&line_ref_text(at))),
                        ("pattern", &md_code(pattern)),
                        ("value", &md_code(value)),
                    ],
                ),
                AsWritten::GlobExclude { at, pattern } => fill(
                    AS_WRITTEN_GLOB_EXCLUDE_LINE,
                    &[
                        ("at", &md_code(&line_ref_text(at))),
                        ("pattern", &md_code(pattern)),
                    ],
                ),
                AsWritten::Unparsed { at, text } => fill(
                    AS_WRITTEN_UNPARSED_LINE,
                    &[
                        ("at", &md_code(&line_ref_text(at))),
                        ("text", &md_code(text)),
                    ],
                ),
            });
        }
    }
}

/// `<path>:<line>` of a sysctl line.
fn line_ref_text(at: &SysctlLineRef) -> String {
    format!("{}/{}:{}", at.dir.path(), at.name, at.line_no)
}

/// One row of the sysctl table: key, file value, runtime value, source.
fn sysctl_row(snap: &InspectionSnapshot, setting: &SysctlSetting) -> String {
    let (file_value, runtime, from) = match &setting.outcome {
        SysctlOutcome::Writes {
            value,
            from,
            runtime,
        } => (
            md_code_cell(value),
            match runtime {
                RuntimeObservation::Matches => RUNTIME_SAME.to_string(),
                RuntimeObservation::NotExposed => RUNTIME_NOT_EXPOSED.to_string(),
                RuntimeObservation::Differs { runtime } => md_code_cell(runtime),
            },
            from,
        ),
        SysctlOutcome::Cancelled { by, runtime } => (
            FILE_NOT_WRITTEN.to_string(),
            runtime
                .as_deref()
                .map_or_else(|| RUNTIME_NOT_EXPOSED.to_string(), md_code_cell),
            by,
        ),
    };
    let mut source = md_code_cell(&line_ref_text(from));
    if let Some(target) = line_link_target(snap, from) {
        source.push(' ');
        source.push_str(&fill(LINK_NOTE, &[("target", &md_code_cell(&target))]));
    }
    format!(
        "| {} | {file_value} | {runtime} | {source} |",
        md_code_cell(setting.key.as_str())
    )
}

/// Item 4: an `/etc` file that replaces or masks a vendor file, worded
/// by how it reaches the image.
fn vendor_line_text(line: &VendorLine) -> String {
    let (verb, name) = match &line.action {
        VendorReplacement::Shadows { name } => (VENDOR_VERB_REPLACES, name),
        VendorReplacement::Masks { name } => (VENDOR_VERB_DISABLES, name),
    };
    let template = match line.carriage {
        CarriageState::Carried { .. } => VENDOR_CARRIED_LINE,
        CarriageState::Excluded { .. }
        | CarriageState::Advisory { .. }
        | CarriageState::Refused { .. } => VENDOR_NOT_CARRIED_LINE,
        CarriageState::NoConfigEntry => VENDOR_NO_CONFIG_ENTRY_LINE,
    };
    fill(
        template,
        &[
            (
                "admin",
                &md_code(&format!("{}/{name}", SysctlDir::Etc.path())),
            ),
            ("verb", verb),
            (
                "vendor",
                &md_code(&format!("{}/{name}", SysctlDir::UsrLib.path())),
            ),
        ],
    )
}

/// Item 5: a file the image does not get, with the reason.
fn not_carried_text(file: &NotCarried) -> String {
    let mut reason = None;
    let (template, path, config_path) = match file {
        NotCarried::RuntimeDir { path } => (NOT_CARRIED_RUNTIME_DIR_LINE, path, None),
        NotCarried::UsrLocalLib { path } => (NOT_CARRIED_USR_LOCAL_LIB_LINE, path, None),
        NotCarried::Etc { path, carriage } => match carriage {
            CarriageState::Refused {
                config_path,
                reason: refusal,
            } => {
                reason = Some(refusal.to_string());
                if config_path == path {
                    (NOT_CARRIED_REFUSED_LINE, path, None)
                } else {
                    (NOT_CARRIED_REFUSED_VIA_LINE, path, Some(config_path))
                }
            }
            CarriageState::Excluded { config_path } if config_path == path => {
                (NOT_CARRIED_EXCLUDED_LINE, path, None)
            }
            CarriageState::Excluded { config_path } => {
                (NOT_CARRIED_EXCLUDED_VIA_LINE, path, Some(config_path))
            }
            CarriageState::Advisory { config_path } if config_path == path => {
                (NOT_CARRIED_ADVISORY_LINE, path, None)
            }
            CarriageState::Advisory { config_path } => {
                (NOT_CARRIED_ADVISORY_VIA_LINE, path, Some(config_path))
            }
            // `NotCarried::Etc` never holds `Carried`; the model leaves a
            // carried file out of the list.
            CarriageState::NoConfigEntry | CarriageState::Carried { .. } => {
                (NOT_CARRIED_NO_CONFIG_ENTRY_LINE, path, None)
            }
        },
    };
    let path = md_code(path);
    let config_path = config_path.map(|config_path| md_code(config_path));
    let mut values = vec![("path", path.as_str())];
    if let Some(config_path) = &config_path {
        values.push(("config_path", config_path.as_str()));
    }
    // The refusal is the exporter's own fixed text, not host text.
    if let Some(reason) = &reason {
        values.push(("reason", reason.as_str()));
    }
    fill(template, &values)
}

/// Where the collected rule order came from, and what that costs the reader.
fn fcontext_source_text(source: FcontextSource) -> &'static str {
    match source {
        FcontextSource::PolicyStore => "policy store, in insertion order",
        FcontextSource::SemanageList => {
            "semanage listing, sorted by expression rather than insertion order; where two \
             expressions overlap, the intended winner has to be last"
        }
    }
}

/// § 4's fcontext section: every collected rule and every equivalence the
/// renderer added, each with what the Containerfile's SELinux block does
/// about it.
///
/// The commands are quoted whole rather than summarized. A summary of a
/// guarded command is a claim about behaviour the guard may not perform, and
/// the gap between what the build does and what this report says it does is
/// the only defect this section can have.
fn render_fcontext_rules(snap: &InspectionSnapshot, lines: &mut Vec<String>) {
    let rows = selinux::fcontext_summaries(snap);
    if rows.is_empty() {
        return;
    }

    lines.push("#### File Context Rules".into());
    lines.push(String::new());
    lines.push(
        "What the Containerfile's SELinux `RUN` does with each rule: the command it writes, \
         or why it writes none."
            .into(),
    );
    lines.push(String::new());

    for row in &rows {
        lines.push(format!(
            "**{}** ({})",
            md_code(&selinux::summary_label(&row.rule)),
            selinux::summary_disposition(row)
        ));
        lines.push(String::new());
        if let Some(command) = selinux::summary_command(row) {
            lines.extend(md_fenced_block("sh", command));
            lines.push(String::new());
        }
    }
}

/// What the image does about one state-change row, for the audit's
/// "In the image" column: the command the plan writes, or why it writes
/// none. The row's own state change is what the host did; this says
/// whether the Containerfile repeats it.
fn image_outcome(
    plan: &super::unit_plan::UnitPlan,
    sc: &inspectah_core::types::units::UnitStateChange,
) -> String {
    use super::unit_plan::{DeclinedMarker, declined_line};
    let name = sc.unit().name();
    if !sc.disposition.is_included() {
        return "not carried, excluded".into();
    }
    if let Some(unit) = plan.planned.iter().find(|u| u.name() == name) {
        return format!("`systemctl {}`", unit.action());
    }
    match plan
        .declined
        .iter()
        .find(|(declined, _, _)| declined == name)
        .map(|(declined, action, reason)| declined_line(declined, *action, reason).marker)
    {
        Some(DeclinedMarker::Omitted) => "not carried, see its `# Omitted:` line".into(),
        Some(DeclinedMarker::Fixme) => "not carried, see its `# FIXME:` line".into(),
        Some(DeclinedMarker::Advisory) => "not carried, see its `# Advisory:` line".into(),
        None => "not carried".into(),
    }
}

/// Render Services sections (services, scheduled_tasks).
fn render_services_sections(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    lines: &mut Vec<String>,
) {
    // Unit State Changes
    if let Some(services) = &snap.units
        && !services.state_changes.is_empty()
    {
        lines.push("### Unit State Changes".into());
        lines.push(String::new());
        let plan =
            super::unit_plan::plan_units(snap, &super::configtree::staged_writes(snap), uploads);
        // A Reason column only when a row has a reason.
        let has_reasons = services
            .state_changes
            .iter()
            .any(|sc| reason_sentence(&sc.disposition, &md_code_cell).is_some());
        if has_reasons {
            lines.push("| Unit | Current | Default | Host change | In the image | Reason |".into());
            lines.push("|------|---------|---------|-------------|--------------|--------|".into());
        } else {
            lines.push("| Unit | Current | Default | Host change | In the image |".into());
            lines.push("|------|---------|---------|-------------|--------------|".into());
        }
        for sc in &services.state_changes {
            let state_str = match sc.current_state() {
                inspectah_core::types::units::UnitState::Enabled => "enabled",
                inspectah_core::types::units::UnitState::Disabled => "disabled",
                inspectah_core::types::units::UnitState::Masked => "masked",
            };
            let default_str = match sc.default_state {
                Some(inspectah_core::types::units::PresetDefault::Enable) => "enable",
                Some(inspectah_core::types::units::PresetDefault::Disable) => "disable",
                None => "unknown",
            };
            let action_str = match sc.implied_action() {
                inspectah_core::types::units::UnitAction::Enable => "enable",
                inspectah_core::types::units::UnitAction::Disable => "disable",
                inspectah_core::types::units::UnitAction::Mask => "mask",
            };
            let mut row = format!(
                "| {} | {} | {} | {} | {} |",
                sc.unit().name().as_str(),
                state_str,
                default_str,
                action_str,
                image_outcome(&plan, sc)
            );
            if has_reasons {
                let reason = reason_sentence(&sc.disposition, &md_code_cell).unwrap_or_default();
                row.push_str(&format!(" {reason} |"));
            }
            lines.push(row);
        }
        lines.push(String::new());
    }

    // Scheduled Tasks
    if let Some(st) = &snap.scheduled_tasks {
        let cron_count = st.cron_jobs.len();
        let timer_count = st.systemd_timers.len() + st.generated_timer_units.len();
        let at_count = st.at_jobs.len();

        if cron_count > 0 || timer_count > 0 || at_count > 0 {
            lines.push("### Scheduled Tasks".into());
            lines.push(String::new());
            lines.push(format!("- **Cron jobs:** {cron_count}"));
            lines.push(format!("- **Systemd timers:** {timer_count}"));
            lines.push(format!("- **At jobs:** {at_count}"));

            let reboot_count = st
                .generated_timer_units
                .iter()
                .filter(|g| g.cron_expr == "@reboot")
                .count();
            if reboot_count > 0 {
                lines.push(String::new());
                lines.push(format!(
                    "**Warning:** {} `@reboot` cron job(s) detected. These cannot be converted \
                     to systemd timers and require manual handling \
                     (boot-triggered oneshot service).",
                    reboot_count
                ));
            }
            lines.push(String::new());
        }
    }

    render_quadlets_not_copied(snap, lines);
}

/// The included quadlet rows whose unit the export does not copy, each
/// with the stager's reason, from the [`staged_writes`] withheld list
/// refine reads, at the image path `COPY quadlet/` would give the unit.
///
/// [`staged_writes`]: super::configtree::staged_writes
fn render_quadlets_not_copied(snap: &InspectionSnapshot, lines: &mut Vec<String>) {
    use super::configtree::{StagedFileKind, quadlet_destination, staged_writes};
    let staged = staged_writes(snap);
    let rows: Vec<String> = snap
        .containers
        .iter()
        .flat_map(|c| &c.quadlet_units)
        .filter(|unit| unit.disposition.is_included())
        .filter_map(|unit| {
            let dest = quadlet_destination(unit)?;
            let (_, _, why) = staged
                .withheld
                .iter()
                .find(|(at, kind, _)| *kind == StagedFileKind::QuadletUnit && *at == dest)?;
            Some(format!(
                "- {}: {}",
                md_code(&unit.path),
                why.describe_with(&dest, &md_code)
            ))
        })
        .collect();
    if rows.is_empty() {
        return;
    }
    lines.push("### Containers".into());
    lines.push(String::new());
    lines.push(format!("#### Quadlet Units Not Copied ({})", rows.len()));
    lines.push(String::new());
    lines.extend(rows);
    lines.push(String::new());
}

/// Render Identity section (users_groups).
fn render_identity_section(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    lines: &mut Vec<String>,
) {
    if let Some(ug) = &snap.users_groups {
        // The uid shown is the one the creation lines write: a fleet's
        // selected id (convergence spec § 6.10).
        let delivery = super::users::DirectoryNames::of(snap);
        let included: Vec<(UserGroupDecision, Option<u64>)> = ug
            .users
            .iter()
            .filter_map(|v| {
                serde_json::from_value::<UserGroupDecision>(v.clone())
                    .ok()
                    .map(|u| (u, delivery.delivered_ids(v).0))
            })
            .filter(|(u, _)| u.disposition.is_included())
            .collect();

        if !included.is_empty() {
            lines.push(format!("### Users & Groups ({})", included.len()));
            lines.push(String::new());
            lines.push("| Name | UID | Shell | Classification | Sudo | SSH Keys |".into());
            lines.push("|------|-----|-------|----------------|------|----------|".into());
            for (u, uid) in &included {
                let sudo = if u.has_sudo.unwrap_or(false) {
                    "yes"
                } else {
                    "no"
                };
                let ssh = match u.ssh_key_count.unwrap_or(0) {
                    0 => "none".to_string(),
                    1 => "1 key".to_string(),
                    n => format!("{n} keys"),
                };
                lines.push(format!(
                    "| {} | {} | {} | {} | {} | {} |",
                    md_code_cell(&u.name),
                    super::users::id_text(*uid),
                    md_code_cell(&u.shell),
                    u.classification,
                    sudo,
                    ssh
                ));
            }
            lines.push(String::new());
            lines.push(match ug.local_user_delivery {
                LocalUserDelivery::Provisioning => {
                    "Local user delivery: Provisioning. The kickstart and blueprint \
                     fragments create every local user the base image does not already \
                     have; the Containerfile creates none."
                        .into()
                }
                LocalUserDelivery::Image => {
                    "Local user delivery: Image. The kickstart and blueprint fragments \
                     create every local user the base image does not already have. The \
                     Containerfile also creates each local user the base image lacks, \
                     unless a package in the image creates it. This is for testing, not \
                     recommended for production."
                        .into()
                }
            });
            lines.push(String::new());
        }
        if preserved_hash_in_image(snap) {
            lines.push(format!("**Warning:** {PRESERVED_HASH_NOTICE}"));
            lines.push(String::new());
        }
        lines.extend(account_change_rows(snap, uploads));
    }
}

/// The account changes outside the users table, each carried or not,
/// in the catalog's words.
fn account_change_rows(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Vec<String> {
    let changes = super::system_accounts::account_changes(snap, uploads);
    if changes.is_empty() {
        return Vec::new();
    }
    let mut rows = vec!["### Account changes".to_string(), String::new()];
    for change in &changes {
        let wire = serde_json::to_value(change)
            .ok()
            .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
            .unwrap_or_default();
        rows.push(format!(
            "- **{}:** {}",
            inspectah_core::catalog::label(&wire).unwrap_or_default(),
            inspectah_core::catalog::sentence_with(change, &md_code)
        ));
    }
    rows.push(String::new());
    rows
}

/// Render Storage section.
/// Render Network section — inventory-only items (non-toggleable, never in
/// Containerfile). Includes the ifcfg deprecation note when applicable.
fn render_network_section(snap: &InspectionSnapshot, lines: &mut Vec<String>) {
    let network = match &snap.network {
        Some(n) => n,
        None => return,
    };

    let has_content = !network.connections.is_empty()
        || !network.firewall_zones.is_empty()
        || !network.firewall_direct_rules.is_empty()
        || !network.static_routes.is_empty()
        || !network.hosts_additions.is_empty()
        || !network.proxy.is_empty();

    if !has_content {
        return;
    }

    lines.push("### Inventory".into());
    lines.push(String::new());

    // Contextual note: ifcfg deprecation when source uses legacy network-scripts
    if network.has_ifcfg_connections() {
        let target_is_el9_plus = snap
            .os_release
            .as_ref()
            .map(|os| {
                let major: u32 = os
                    .version_id
                    .split('.')
                    .next()
                    .unwrap_or("0")
                    .parse()
                    .unwrap_or(0);
                major >= 8 && (os.id == "rhel" || os.id == "centos")
            })
            .unwrap_or(false);
        if target_is_el9_plus {
            lines.push(format!(
                "> {}",
                inspectah_core::types::network::IFCFG_DEPRECATION_NOTE
            ));
            lines.push(String::new());
        }
    }

    if !network.connections.is_empty() {
        lines.push(format!(
            "#### NM Connections ({})",
            network.connections.len()
        ));
        lines.push(String::new());
        lines.push("| Name | Type | Method | Path |".into());
        lines.push("|------|------|--------|------|".into());
        for conn in &network.connections {
            lines.push(format!(
                "| {} | {} | {} | {} |",
                md_code_cell(&conn.name),
                md_code_cell(&conn.conn_type),
                md_code_cell(&conn.method),
                md_code_cell(&conn.path)
            ));
        }
        lines.push(String::new());
    }

    if !network.firewall_zones.is_empty() {
        lines.push(format!(
            "#### Firewall Zones ({})",
            network.firewall_zones.len()
        ));
        lines.push(String::new());
        for zone in &network.firewall_zones {
            lines.push(format!(
                "- **{}** (services: {}, ports: {}, rich rules: {})",
                md_code(&zone.name),
                zone.services.len(),
                zone.ports.len(),
                zone.rich_rules.len()
            ));
        }
        lines.push(String::new());
    }

    if !network.firewall_direct_rules.is_empty() {
        lines.push(format!(
            "#### Firewall Direct Rules ({})",
            network.firewall_direct_rules.len()
        ));
        lines.push(String::new());
        for rule in &network.firewall_direct_rules {
            lines.push(format!(
                "- {} {} chain={} table={}",
                md_code(&rule.args),
                md_code(&rule.ipv),
                md_code(&rule.chain),
                md_code(&rule.table)
            ));
        }
        lines.push(String::new());
    }

    if !network.static_routes.is_empty() {
        lines.push(format!(
            "#### Static Routes ({})",
            network.static_routes.len()
        ));
        lines.push(String::new());
        for route in &network.static_routes {
            lines.push(format!("- {}", md_code(&route.path)));
        }
        lines.push(String::new());
    }

    if !network.hosts_additions.is_empty() {
        lines.push(format!(
            "#### /etc/hosts Additions ({})",
            network.hosts_additions.len()
        ));
        lines.push(String::new());
        for entry in &network.hosts_additions {
            lines.push(format!("- {}", md_code(entry)));
        }
        lines.push(String::new());
    }

    if !network.proxy.is_empty() {
        lines.push(format!("#### Proxy Settings ({})", network.proxy.len()));
        lines.push(String::new());
        for proxy in &network.proxy {
            lines.push(format!(
                "- {}: {}",
                md_code(&proxy.source),
                md_code(&proxy.line)
            ));
        }
        lines.push(String::new());
    }
}

fn render_storage_section(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    lines: &mut Vec<String>,
) {
    if let Some(storage) = &snap.storage {
        let var_dir_rows = var_dir_outcome_rows(snap, uploads);
        let has_content = !storage.fstab_entries.is_empty()
            || !storage.lvm_info.is_empty()
            || !storage.credential_refs.is_empty()
            || !var_dir_rows.is_empty();

        if has_content {
            lines.push("### Storage".into());
            lines.push(String::new());

            if !storage.fstab_entries.is_empty() {
                lines.push(format!(
                    "#### Fstab Entries ({})",
                    storage.fstab_entries.len()
                ));
                lines.push(String::new());
                lines.push("| Device | Mount Point | Type | Options |".into());
                lines.push("|--------|-------------|------|---------|".into());
                for entry in &storage.fstab_entries {
                    lines.push(format!(
                        "| {} | {} | {} | {} |",
                        md_code_cell(&entry.device),
                        md_code_cell(&entry.mount_point),
                        md_code_cell(&entry.fstype),
                        md_code_cell(&entry.options)
                    ));
                }
                lines.push(String::new());
            }

            if !storage.lvm_info.is_empty() {
                lines.push(format!("#### LVM Volumes ({})", storage.lvm_info.len()));
                lines.push(String::new());
                lines.push("| LV Name | VG Name | Size |".into());
                lines.push("|---------|---------|------|".into());
                for lv in &storage.lvm_info {
                    lines.push(format!(
                        "| {} | {} | {} |",
                        md_code_cell(&lv.lv_name),
                        md_code_cell(&lv.vg_name),
                        md_code_cell(&lv.lv_size)
                    ));
                }
                lines.push(String::new());
            }

            if !storage.credential_refs.is_empty() {
                lines.push(format!(
                    "#### Credential References ({})",
                    storage.credential_refs.len()
                ));
                lines.push(String::new());
                for cr in &storage.credential_refs {
                    lines.push(format!(
                        "- {} references {} (source: {})",
                        md_code(&cr.mount_point),
                        md_code(&cr.credential_path),
                        cr.source
                    ));
                }
                lines.push(String::new());
            }

            if !var_dir_rows.is_empty() {
                lines.push(format!("#### /var Directories ({})", var_dir_rows.len()));
                lines.push(String::new());
                // Two /var lists reach the operator and they answer
                // different questions. Say which this one is, so the
                // difference is visible rather than inferred.
                lines.push(
                    "As the export resolves them. The Storage advisory lists them as found \
                     on the host."
                        .into(),
                );
                lines.push(String::new());
                lines.push("| Directory | Source verdict | Export outcome |".into());
                lines.push("|-----------|----------------|----------------|".into());
                lines.extend(var_dir_rows);
                lines.push(String::new());
            }
        }
    }
}

/// One row per provisioned or unresolved `/var` directory, giving the
/// source host's verdict beside what the export does about it. A
/// `Carried` directory needs no action and gets no row, nor does one
/// `migrated-var.conf` leaves to the build.
fn var_dir_outcome_rows(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Vec<String> {
    use super::var_dirs::{EffectiveBacking, effective_var_backing, left_out_of_var_provisioning};
    use inspectah_core::types::storage::{VarDirBacking, declaring_unit_label};

    effective_var_backing(snap, uploads)
        .into_iter()
        .filter(|o| !left_out_of_var_provisioning(&o.path))
        .filter_map(|o| {
            let verdict = match &o.source {
                None | Some(VarDirBacking::Unbacked) => "unbacked on host".to_string(),
                Some(VarDirBacking::Tmpfiles { conf, .. }) => {
                    format!("created on host by {}", md_code_cell(conf))
                }
                Some(
                    VarDirBacking::StateDirectory { declared_by }
                    | VarDirBacking::CacheDirectory { declared_by }
                    | VarDirBacking::LogsDirectory { declared_by },
                ) => format!(
                    "created on host by {}",
                    md_code_cell(&declaring_unit_label(declared_by))
                ),
                Some(VarDirBacking::RpmOwned { package }) => {
                    format!("created on host by {}", md_code_cell(package))
                }
            };
            let outcome = match &o.outcome {
                EffectiveBacking::Carried => return None,
                EffectiveBacking::Provision { lost: None } => "provisioned".to_string(),
                EffectiveBacking::Provision { lost: Some(_) } => {
                    "not carried, provisioned".to_string()
                }
                EffectiveBacking::Unresolved { reason, .. } => {
                    format!("unresolved: {}", reason.reason_text())
                }
            };
            Some(format!(
                "| {} | {verdict} | {outcome} |",
                md_code_cell(&o.path)
            ))
        })
        .collect()
}

/// Render Software sections (non_rpm_software, unmanaged_files).
fn render_software_sections(snap: &InspectionSnapshot, lines: &mut Vec<String>) {
    if let Some(nrs) = &snap.non_rpm_software {
        let item_count = nrs.items.len();
        let env_count = nrs.env_files.len();

        if item_count > 0 || env_count > 0 {
            lines.push("### Non-RPM Software".into());
            lines.push(String::new());

            if item_count > 0 {
                let mut by_method: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                for item in &nrs.items {
                    *by_method
                        .entry(if item.method.is_empty() {
                            "unknown".to_string()
                        } else {
                            item.method.clone()
                        })
                        .or_insert(0) += 1;
                }
                let mut methods: Vec<_> = by_method.into_iter().collect();
                // Highest count first, then by method name: the map's
                // iteration order is random, so equal counts need a tie
                // break or the report differs from run to run.
                methods.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                lines.push(format!("#### Items ({item_count})"));
                lines.push(String::new());
                for (method, count) in &methods {
                    lines.push(format!("- {method}: {count}"));
                }
                lines.push(String::new());
            }

            if env_count > 0 {
                lines.push(format!(
                    "**Warning:** {env_count} `.env` file(s) detected. These are high-probability \
                     secret carriers and require operator review before inclusion."
                ));
                lines.push(String::new());
            }
        }
    }

    let var_srv = super::unmanaged::included_var_srv_paths(snap);
    if !var_srv.is_empty() {
        lines.push("### Unmanaged Files under /srv".into());
        lines.push(String::new());
        lines.push(format!(
            "{} included file(s) under `/srv` have no `COPY` line in the Containerfile. \
             On bootc images `/srv` is a symlink to `/var/srv`, so this content is \
             machine-local data that belongs to the `/var` lifecycle, not image content: \
             a `COPY` would land in `/var/srv` once, on first boot, and no later image \
             update would change it. Carry it with your `/var` strategy, restoring it into \
             `/var/srv` after deployment or giving it its own mount. The files are in the \
             export under `unmanaged/srv/`.",
            var_srv.len()
        ));
        lines.push(String::new());
        lines.extend(var_srv.iter().map(|p| format!("- {}", md_code(p))));
        lines.push(String::new());
    }
}

/// Render Secrets section (secrets, subscription).
fn render_secrets_section(_snap: &InspectionSnapshot, _lines: &mut Vec<String>) {
    // Currently empty - placeholder for future content
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::baseline::{BaselineData, ResolutionStrategy, TargetImageIdentity};
    use inspectah_core::types::rpm::{
        PackageEntry, PackageState, RpmSection, VersionChange, VersionChangeDirection,
    };
    use inspectah_core::types::{Disposition, ReportAdvisory};
    use std::collections::HashMap;

    fn test_target_image() -> TargetImageIdentity {
        TargetImageIdentity {
            image_ref: "quay.io/centos-bootc/centos-bootc:stream9".into(),
            strategy: ResolutionStrategy::OsRelease,
        }
    }

    fn test_baseline() -> BaselineData {
        BaselineData {
            image_digest: "sha256:abc123def456".into(),
            packages: HashMap::new(),
            extracted_at: "2026-05-18T14:32:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        }
    }

    /// The Non-RPM Software tally lists equal counts by method name, so
    /// the same items render identically whatever their order and however
    /// the counting map iterates.
    #[test]
    fn non_rpm_tally_breaks_count_ties_by_method() {
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        let item = |method: &str| NonRpmItem {
            method: method.into(),
            ..Default::default()
        };
        let methods = ["readelf (go)", "pip", "gem system", "git repo", "pip"];
        let render = |order: &[&str]| {
            render_audit(
                &InspectionSnapshot {
                    non_rpm_software: Some(NonRpmSoftwareSection {
                        items: order.iter().map(|m| item(m)).collect(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &Default::default(),
            )
        };
        let forward = render(&methods);
        let mut reversed = methods;
        reversed.reverse();
        for _ in 0..8 {
            assert_eq!(render(&reversed), forward);
        }
        let tally = forward
            .split("#### Items (5)\n\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\n").next())
            .expect("an Items tally");
        assert_eq!(
            tally.trim_end(),
            "- pip: 2\n- gem system: 1\n- git repo: 1\n- readelf (go): 1"
        );
    }

    /// A failed `rpm -Va` is listed once under Warnings, in the collector's
    /// words, which say what may be missing and what to do.
    #[test]
    fn a_failed_rpm_va_is_listed_under_warnings() {
        use inspectah_core::types::rpm::{RPM_VA_FAILED_WARNING, rpm_va_failed_warning};
        let snap = InspectionSnapshot {
            warnings: vec![rpm_va_failed_warning()],
            ..Default::default()
        };
        let md = render_audit(&snap, &Default::default());
        let warnings = md.split("## Warnings").nth(1).expect("a Warnings section");
        assert_eq!(warnings.matches(RPM_VA_FAILED_WARNING).count(), 1, "{md}");
        assert_eq!(md.matches(RPM_VA_FAILED_WARNING).count(), 1, "{md}");
    }

    /// Config-borne advisories are the only advisory source the report has
    /// to dig out of a disposition. Every table in the System Configuration
    /// group filters on `is_included()`, which is false for an advisory, so
    /// without a collector arm the modernization and cross-tree symlink
    /// detectors produce findings that reach no reader.
    #[test]
    fn config_advisories_reach_the_system_configuration_group() {
        use inspectah_core::types::AdvisoryType;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};

        const SYSVINIT_RATIONALE: &str = "sysvinit script — port to a systemd unit";
        const SYMLINK_RATIONALE: &str = "symlink crosses into read-only /usr";

        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                ConfigFileEntry {
                    path: "/etc/init.d/legacy-app".into(),
                    disposition: Disposition::Informational {
                        advisory: Some(ReportAdvisory::new(
                            AdvisoryType::Modernization,
                            SYSVINIT_RATIONALE,
                        )),
                    },
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: "/etc/alternatives/java".into(),
                    disposition: Disposition::Informational {
                        advisory: Some(ReportAdvisory::new(
                            AdvisoryType::CrossTreeSymlink,
                            SYMLINK_RATIONALE,
                        )),
                    },
                    ..Default::default()
                },
            ],
        });

        let md = render_audit(&snap, &Default::default());

        // Scope to the group: an `### Advisories` subsection elsewhere in
        // the report would satisfy a bare contains().
        let after_heading = md
            .split_once("## System Configuration")
            .map(|(_, rest)| rest)
            .expect("System Configuration group must render");
        let group = after_heading.split("\n## ").next().unwrap_or(after_heading);
        let advisories = group
            .split_once("### Advisories")
            .map(|(_, rest)| rest)
            .expect("System Configuration group must render an Advisories subsection");

        for (path, rationale) in [
            ("/etc/init.d/legacy-app", SYSVINIT_RATIONALE),
            ("/etc/alternatives/java", SYMLINK_RATIONALE),
        ] {
            assert!(
                advisories.contains(path),
                "advisory for {path} must render in the group: {group}"
            );
            assert!(
                advisories.contains(rationale),
                "advisory for {path} must carry its rationale: {group}"
            );
        }
    }

    #[test]
    fn audit_includes_baseline_section() {
        let mut snap = InspectionSnapshot::new();
        snap.target_image = Some(test_target_image());
        snap.baseline = Some(test_baseline());
        snap.rpm = Some(RpmSection {
            version_changes: vec![VersionChange {
                name: "glibc".into(),
                direction: VersionChangeDirection::Upgrade,
                ..Default::default()
            }],
            ..Default::default()
        });
        let md = render_audit(&snap, &Default::default());
        assert!(
            md.contains("## Baseline comparison"),
            "audit must have baseline section"
        );
        assert!(md.contains("centos-bootc:stream9"));
        assert!(md.contains("os-release (auto-detected)"));
    }

    #[test]
    fn audit_baseline_absent_when_no_target() {
        let snap = InspectionSnapshot::new();
        let md = render_audit(&snap, &Default::default());
        assert!(!md.contains("Baseline comparison"));
    }

    fn test_snapshot() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap
    }

    /// The § 4 row: each repo-enabling package, the sections the scan
    /// proved serve it, and whether the export still carries one.
    #[test]
    fn audit_reports_whether_the_export_still_serves_each_repo_enabling_package() {
        use inspectah_core::types::repo::RepoId;
        use inspectah_core::types::rpm::RepoFile;

        let repo_file = |included: bool| RepoFile {
            path: "/etc/yum.repos.d/epel.repo".into(),
            content: "[epel]\nbaseurl=https://example.invalid/epel\nenabled=1\n".into(),
            is_default_repo: false,
            disposition: Disposition::from_bool(included),
            aggregate: None,
            gpgkey_references: Default::default(),
            shipped_by_base: None,
            verified_base_owner: None,
            redaction_changed: Default::default(),
            rejected: None,
            variant_selection: Default::default(),
        };
        let snapshot_with = |included: bool| {
            let mut snap = InspectionSnapshot::new();
            snap.rpm = Some(RpmSection {
                packages_added: vec![PackageEntry {
                    name: "epel-release".into(),
                    state: PackageState::Added,
                    source_repo: "@commandline".into(),
                    disposition: Disposition::included(),
                    repo_enabling_from: vec![RepoId::new("epel")],
                    ..Default::default()
                }],
                repo_files: vec![repo_file(included)],
                ..Default::default()
            });
            snap
        };

        for (included, carried) in [(true, "yes"), (false, "no")] {
            let md = render_audit(&snapshot_with(included), &Default::default());
            assert!(
                md.contains("### Repo-enabling Packages (1)"),
                "carried={carried}:\n{md}"
            );
            assert!(
                md.contains(&format!("| `epel-release` | `epel` | {carried} |")),
                "carried={carried}:\n{md}"
            );
        }

        // No row at all when nothing is repo-enabling.
        assert!(
            !render_audit(&test_snapshot(), &Default::default()).contains("Repo-enabling Packages"),
            "an ordinary package gets no row"
        );
    }

    #[test]
    fn test_audit_report_renders() {
        let snap = test_snapshot();
        let md = render_audit(&snap, &Default::default());
        assert!(md.contains("# Audit Report"));
    }

    #[test]
    fn test_audit_report_packages() {
        let snap = test_snapshot();
        let md = render_audit(&snap, &Default::default());
        assert!(md.contains("## Packages"));
        assert!(md.contains("httpd"));
    }

    #[test]
    fn test_audit_report_empty_snapshot() {
        let snap = InspectionSnapshot::new();
        let md = render_audit(&snap, &Default::default());
        assert!(md.contains("# Audit Report"));
    }

    #[test]
    fn test_audit_report_partial_completeness() {
        use inspectah_core::types::completeness::{Completeness, InspectorId};
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config, InspectorId::Units],
            degraded_sections: vec![],
            reason: "timeout during inspection".into(),
        };
        let md = render_audit(&snap, &Default::default());
        assert!(
            md.contains("## Incomplete Sections"),
            "must contain Incomplete Sections heading"
        );
        assert!(md.contains("config"), "must list config section");
        assert!(md.contains("- `units`"), "must list units section");
        assert!(
            md.contains("timeout during inspection"),
            "must include the reason"
        );
    }

    #[test]
    fn test_audit_report_full_completeness_no_section() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Complete;
        let md = render_audit(&snap, &Default::default());
        assert!(
            !md.contains("Incomplete Sections"),
            "complete status must not produce Incomplete Sections"
        );
    }

    #[test]
    fn test_audit_renders_version_changes_table_when_populated() {
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection {
                version_changes: vec![VersionChange {
                    name: "bash".into(),
                    arch: "x86_64".into(),
                    host_version: "5.2.26-4.el9".into(),
                    base_version: "5.2.26-3.el9".into(),
                    host_epoch: String::new(),
                    base_epoch: String::new(),
                    direction: VersionChangeDirection::Downgrade,
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let report = render_audit(&snap, &Default::default());
        assert!(report.contains("Version Changes"));
        assert!(report.contains("bash"));
    }

    #[test]
    fn test_audit_omits_version_changes_table_when_empty() {
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection::default()),
            ..Default::default()
        };
        let report = render_audit(&snap, &Default::default());
        assert!(!report.contains("Version Changes"));
    }

    #[test]
    fn test_audit_aggregate_summary_section() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use std::collections::BTreeMap;

        let snap = InspectionSnapshot {
            aggregate_meta: Some(AggregateSnapshotMeta {
                label: "web-servers".into(),
                host_count: 3,
                hostnames: vec!["host1".into(), "host2".into(), "host3".into()],
                merged_at: "2026-05-20T12:00:00Z".into(),
                baseline_provisional: true,
                section_host_counts: BTreeMap::from([
                    ("config".into(), 3usize),
                    ("rpm".into(), 3),
                    ("units".into(), 2),
                ]),
                hosts: Vec::new(),
            }),
            ..Default::default()
        };

        let report = render_audit(&snap, &Default::default());

        assert!(report.contains("## Aggregate Summary"));
        assert!(report.contains("**Label:** web-servers"));
        assert!(report.contains("**Host count:** 3"));
        assert!(
            report
                .contains("**Aggregate baseline:** Provisional (multiple target images detected)")
        );
        assert!(report.contains("### Hosts"));
        assert!(report.contains("- `host1`"));
        assert!(report.contains("- `host2`"));
        assert!(report.contains("- `host3`"));
        assert!(report.contains("### Section Coverage"));
        assert!(report.contains("| config | 3 |"));
        assert!(report.contains("| rpm | 3 |"));
        assert!(report.contains("| units | 2 |"));
    }

    /// The aggregate baseline line says how the target was chosen: an
    /// operator's choice never reads as the hosts agreeing.
    #[test]
    fn the_aggregate_baseline_line_says_how_the_target_was_chosen() {
        use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        let cases = [
            (
                false,
                ResolutionStrategy::OsRelease,
                "Unanimous (all hosts match)",
            ),
            (
                true,
                ResolutionStrategy::OsRelease,
                "Provisional (multiple target images detected)",
            ),
            (
                false,
                ResolutionStrategy::CliOverride,
                "Chosen by the operator (--target-image or --base-image)",
            ),
        ];
        for (provisional, strategy, expected) in cases {
            let snap = InspectionSnapshot {
                target_image: Some(TargetImageIdentity {
                    image_ref: "registry.redhat.io/rhel9/rhel-bootc:latest".into(),
                    strategy: strategy.clone(),
                }),
                aggregate_meta: Some(AggregateSnapshotMeta {
                    label: "fleet".into(),
                    host_count: 2,
                    hostnames: vec!["a".into(), "b".into()],
                    merged_at: "2026-12-16T00:00:00Z".into(),
                    baseline_provisional: provisional,
                    section_host_counts: Default::default(),
                    hosts: Vec::new(),
                }),
                ..Default::default()
            };
            let report = render_audit(&snap, &Default::default());
            assert!(
                report.contains(&format!("- **Aggregate baseline:** {expected}\n")),
                "{strategy:?}, provisional {provisional}:\n{report}"
            );
        }
    }

    #[test]
    fn test_audit_aggregate_variant_conflicts() {
        use inspectah_core::types::aggregate::{AggregateSnapshotMeta, VariantSelection};
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};
        use std::collections::BTreeMap;

        let mut snap = InspectionSnapshot {
            aggregate_meta: Some(AggregateSnapshotMeta {
                label: "test-aggregate".into(),
                host_count: 2,
                hostnames: vec!["host1".into(), "host2".into()],
                merged_at: "2026-05-20T12:00:00Z".into(),
                baseline_provisional: false,
                section_host_counts: BTreeMap::new(),
                hosts: Vec::new(),
            }),
            ..Default::default()
        };

        // Add config file with variant conflict
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                ConfigFileEntry {
                    path: "/etc/app.conf".into(),
                    variant_selection: VariantSelection::Selected,
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: "/etc/other.conf".into(),
                    variant_selection: VariantSelection::Only,
                    ..Default::default()
                },
            ],
        });

        // Add service drop-in with variant conflict
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                path: "/etc/systemd/system/foo.service.d/override.conf".into(),
                variant_selection: VariantSelection::Alternative,
                ..Default::default()
            }],
            ..Default::default()
        });

        let report = render_audit(&snap, &Default::default());

        assert!(report.contains("**Aggregate baseline:** Unanimous (all hosts match)"));
        assert!(report.contains("**Variant conflicts:** 2 path(s)"));
    }

    #[test]
    fn test_audit_no_aggregate_summary_for_single_host() {
        let snap = InspectionSnapshot::default();
        let report = render_audit(&snap, &Default::default());
        assert!(!report.contains("Aggregate Summary"));
    }

    /// The Containerfile drops `COPY` for `/srv` findings, so the audit
    /// report has to say where they went; an `/opt` finding gets no note.
    #[test]
    fn test_audit_notes_srv_findings_route_to_var() {
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};

        let snap = InspectionSnapshot {
            unmanaged_files: Some(UnmanagedFileSection {
                items: vec![
                    UnmanagedFile {
                        path: "/srv/www/index.html".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                    UnmanagedFile {
                        path: "/srv/www/excluded.html".into(),
                        disposition: Disposition::excluded(),
                        ..Default::default()
                    },
                    UnmanagedFile {
                        path: "/opt/app/server".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let md = render_audit(&snap, &Default::default());
        assert!(md.contains("### Unmanaged Files under /srv"), "{md}");
        assert!(md.contains("1 included file(s) under `/srv`"), "{md}");
        assert!(md.contains("symlink to `/var/srv`"), "{md}");
        assert!(md.contains("- `/srv/www/index.html`"), "{md}");
        assert!(!md.contains("excluded.html"), "{md}");
        let srv = md
            .split("### Unmanaged Files under /srv")
            .nth(1)
            .and_then(|rest| rest.split("\n## ").next())
            .expect("the /srv subsection");
        assert!(!srv.contains("/opt/app/server"), "{md}");

        let opt_only = InspectionSnapshot {
            unmanaged_files: Some(UnmanagedFileSection {
                items: vec![UnmanagedFile {
                    path: "/opt/app/server".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!render_audit(&opt_only, &Default::default()).contains("under /srv"));
    }

    #[test]
    fn test_audit_users_groups_section() {
        use inspectah_core::types::users::UserGroupSection;

        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "alice",
                "uid": 1000,
                "gid": 1000,
                "shell": "/bin/bash",
                "home": "/home/alice",
                "disposition": {"kind": "decided", "include": true, "edited": false},
                "classification": "interactive",
                "password_choice": "preserve",
                "has_sudo": true,
                "ssh_key_count": 2
            })],
            ..Default::default()
        });

        let md = render_audit(&snap, &Default::default());
        assert!(
            md.contains("## Users & Groups"),
            "must contain Users & Groups heading"
        );
        assert!(md.contains("alice"), "must contain user name");
        assert!(md.contains("| 1000 |"), "must contain UID");
        assert!(md.contains("| yes |"), "sudo=true must render as yes");
        assert!(
            md.contains("2 keys"),
            "ssh_key_count=2 must render as '2 keys'"
        );
    }

    #[test]
    fn test_audit_users_groups_excludes_password_hash() {
        use inspectah_core::types::users::UserGroupSection;

        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "bob",
                "uid": 1001,
                "gid": 1001,
                "shell": "/bin/bash",
                "home": "/home/bob",
                "disposition": {"kind": "decided", "include": true, "edited": false},
                "classification": "interactive",
                "password_choice": "preserve",
                "password_hash": "$6$rounds=656000$secret$hash",
                "ssh_keys": ["ssh-ed25519 AAAA_SECRET_KEY_CONTENT"]
            })],
            ..Default::default()
        });

        let md = render_audit(&snap, &Default::default());
        // User name must appear
        assert!(md.contains("bob"), "user name must appear");
        // Sensitive fields must NOT appear
        assert!(
            !md.contains("$6$rounds"),
            "password_hash value must NOT appear in audit"
        );
        assert!(
            !md.contains("AAAA_SECRET_KEY_CONTENT"),
            "ssh_keys content must NOT appear in audit"
        );
    }

    /// The users section states the delivery switch under both values.
    #[test]
    fn test_audit_users_groups_states_the_delivery() {
        use inspectah_core::types::users::UserGroupSection;

        for (delivery, expected) in [
            (
                LocalUserDelivery::Provisioning,
                "Local user delivery: Provisioning. The kickstart and blueprint fragments \
                 create every local user the base image does not already have; the \
                 Containerfile creates none.",
            ),
            (
                LocalUserDelivery::Image,
                "Local user delivery: Image. The kickstart and blueprint fragments create \
                 every local user the base image does not already have. The Containerfile \
                 also creates each local user the base image lacks, unless a package in \
                 the image creates it.",
            ),
        ] {
            let mut snap = InspectionSnapshot::new();
            snap.users_groups = Some(UserGroupSection {
                local_user_delivery: delivery,
                users: vec![serde_json::json!({
                    "name": "alice", "uid": 1000, "gid": 1000,
                    "shell": "/bin/bash", "home": "/home/alice",
                    "classification": "interactive",
                    "password_choice": "none"
                })],
                ..Default::default()
            });
            let md = render_audit(&snap, &Default::default());
            assert!(md.contains(expected), "{delivery:?}: {md}");
            assert_eq!(
                md.contains("not recommended for production"),
                delivery == LocalUserDelivery::Image,
                "{md}"
            );
        }
    }

    #[test]
    fn test_audit_users_groups_skipped_when_none() {
        let snap = InspectionSnapshot::new();
        let md = render_audit(&snap, &Default::default());
        assert!(
            !md.contains("Users & Groups"),
            "must not render Users & Groups when users_groups is None"
        );
    }

    #[test]
    fn test_audit_users_groups_skipped_when_all_excluded() {
        use inspectah_core::types::users::UserGroupSection;

        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "excluded_user",
                "uid": 9999,
                "gid": 9999,
                "shell": "/sbin/nologin",
                "home": "/dev/null",
                "disposition": {"kind": "decided", "include": false, "edited": false},
                "classification": "system",
                "password_choice": "none"
            })],
            ..Default::default()
        });

        let md = render_audit(&snap, &Default::default());
        assert!(
            !md.contains("Users & Groups"),
            "must not render Users & Groups when all users are excluded"
        );
    }

    #[test]
    fn test_audit_package_overlap_annotations() {
        use inspectah_core::types::rpm::InstalledGroup;

        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            installed_groups: Some(vec![
                InstalledGroup {
                    name: "Web Server".into(),
                    members: vec!["httpd".into(), "mod_ssl".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
                InstalledGroup {
                    name: "Development Tools".into(),
                    members: vec!["gcc".into(), "httpd".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
                InstalledGroup {
                    name: "Base".into(),
                    members: vec!["bash".into()],
                    optional_installed: vec!["httpd".into()],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
            ]),
            ..Default::default()
        });

        let md = render_audit(&snap, &Default::default());

        // httpd appears in all three groups (Web Server members, Development Tools members, Base optional)
        assert!(
            md.contains("`httpd` appears in both"),
            "must annotate httpd overlap"
        );
        assert!(
            md.contains("`Base`")
                && md.contains("`Development Tools`")
                && md.contains("`Web Server`"),
            "must list all groups containing httpd"
        );
        assert!(
            md.contains("DNF handles this correctly, no action needed"),
            "must include reassurance message"
        );

        // mod_ssl and gcc only appear in one group each — no overlap
        assert!(
            !md.contains("`mod_ssl` appears in both"),
            "must not annotate mod_ssl (no overlap)"
        );
        assert!(
            !md.contains("`gcc` appears in both"),
            "must not annotate gcc (no overlap)"
        );
    }

    #[test]
    fn test_audit_no_overlap_annotations_when_no_overlaps() {
        use inspectah_core::types::rpm::InstalledGroup;

        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            installed_groups: Some(vec![
                InstalledGroup {
                    name: "Web Server".into(),
                    members: vec!["httpd".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
                InstalledGroup {
                    name: "Development Tools".into(),
                    members: vec!["gcc".into()],
                    optional_installed: vec![],
                    membership: inspectah_core::types::rpm::GroupMembership::Verified {
                        missing: vec![],
                    },
                },
            ]),
            ..Default::default()
        });

        let md = render_audit(&snap, &Default::default());

        // No overlaps — no annotations
        assert!(
            !md.contains("appears in both"),
            "must not show overlap annotations when no overlaps exist"
        );
    }

    #[test]
    fn test_grouped_audit_report_with_advisories() {
        use inspectah_core::types::finding::{AdvisoryType, ShadowType};
        use inspectah_core::types::rpm::InstalledGroup;
        use inspectah_core::types::storage::{StorageSection, UnbackedVarAdvisory};
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};

        let mut snap = InspectionSnapshot::new();

        // Packages section
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            installed_groups: Some(vec![InstalledGroup {
                name: "Web Server".into(),
                members: vec!["httpd".into()],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });

        // Storage section with unbacked /var advisory
        snap.storage = Some(StorageSection {
            unbacked_var_advisory: Some(UnbackedVarAdvisory {
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::UnbackedVarDir,
                        "No tmpfiles.d backing for ephemeral directories",
                    )),
                },
                paths: vec!["/var/lib/foo".into(), "/var/cache/bar".into()],
            }),
            ..Default::default()
        });

        // Services section with FullShadow drop-in
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
                disposition: Disposition::included(),
                shadow_type: Some(ShadowType::FullShadow),
                ..Default::default()
            }],
            ..Default::default()
        });

        let md = render_audit(&snap, &Default::default());

        // Group headings must be h2
        assert!(
            md.contains("## Packages"),
            "must have Packages group heading"
        );
        assert!(md.contains("## Storage"), "must have Storage group heading");
        assert!(
            md.contains("## Services & Scheduling"),
            "must have Services group heading"
        );

        // Section headings within groups must be h3
        assert!(
            md.contains("### Packages"),
            "must have Packages section heading"
        );

        // Advisories section within groups
        assert!(
            md.contains("### Advisories"),
            "must have Advisories subsection"
        );

        // Unbacked /var advisory entries
        assert!(
            md.contains(
                "- ℹ **Unbacked /var directory:** `/var/lib/foo`. No tmpfiles.d backing for ephemeral directories"
            ),
            "must show unbacked /var advisory for /var/lib/foo"
        );
        assert!(
            md.contains(
                "- ℹ **Unbacked /var directory:** `/var/cache/bar`. No tmpfiles.d backing for ephemeral directories"
            ),
            "must show unbacked /var advisory for /var/cache/bar"
        );

        // FullShadow service advisory
        assert!(
            md.contains(&format!(
                "- ℹ **Full shadow:** `/etc/systemd/system/httpd.service.d/override.conf`. {} The image carries this file.",
                inspectah_core::catalog::sentence(
                    &inspectah_core::types::advisory::CarryAdvisory::FullShadow
                )
            )),
            "must show the FullShadow advisory with its label and sentence"
        );

        insta::assert_snapshot!(md);
    }

    // --- Not carried table -------------------------------------------------

    /// A host with one leaf and five auto packages nothing it needs:
    /// `cronie` owns two enabled units, `firewalld` one, and both arches of
    /// `glibc` are unneeded, so each prints as `name.arch`. Dispositions are
    /// as collected; the not-carried list stays empty until they are set.
    fn not_carried_host() -> InspectionSnapshot {
        use inspectah_core::types::rpm::FileOwnershipEntry;
        use inspectah_core::types::units::{UnitInventoryEntry, UnitSection, UnitState};
        let auto = |name: &str, arch: &str, repo: &str| PackageEntry {
            name: name.into(),
            arch: arch.into(),
            state: PackageState::Added,
            source_repo: repo.into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let owns = |package: &str, units: &[&str]| FileOwnershipEntry {
            package_name: package.into(),
            paths: units
                .iter()
                .map(|unit| format!("/usr/lib/systemd/system/{unit}"))
                .collect(),
        };
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                auto("httpd", "x86_64", "appstream"),
                auto("apr", "x86_64", "appstream"),
                auto("dracut-config-rescue", "x86_64", "baseos"),
                auto("firewalld", "noarch", "baseos"),
                auto("cronie", "x86_64", "baseos"),
                auto("glibc", "x86_64", "baseos"),
                auto("glibc", "i686", "baseos"),
            ],
            leaf_packages: Some(vec!["httpd.x86_64".into()]),
            auto_packages: Some(
                [
                    "apr.x86_64",
                    "dracut-config-rescue.x86_64",
                    "firewalld.noarch",
                    "cronie.x86_64",
                    "glibc.x86_64",
                    "glibc.i686",
                ]
                .iter()
                .map(|id| (*id).to_string())
                .collect(),
            ),
            leaf_dep_tree: serde_json::json!({ "httpd.x86_64": ["apr.x86_64"] }),
            file_ownership: vec![
                owns("firewalld", &["firewalld.service"]),
                owns("cronie", &["crond.service", "crond-backup.timer"]),
            ],
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            inventory: vec![
                UnitInventoryEntry {
                    unit: "firewalld.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "crond.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
                UnitInventoryEntry {
                    unit: "crond-backup.timer"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                },
            ],
            ..Default::default()
        });
        snap
    }

    fn scanned_not_carried_host() -> InspectionSnapshot {
        let mut snap = not_carried_host();
        super::super::not_carried::exclude_the_auto_class(&mut snap);
        snap
    }

    /// The unit owners of `not_carried_host`, which the scan carries.
    const HOST_UNIT_OWNERS: [&str; 2] = ["cronie.x86_64", "firewalld.noarch"];

    /// The scanned host after an operator excluded both unit owners, so
    /// every not-carried kind is listed.
    fn owners_excluded_host() -> InspectionSnapshot {
        let mut snap = scanned_not_carried_host();
        for pkg in &mut snap
            .rpm
            .as_mut()
            .expect("fixture has an rpm section")
            .packages_added
        {
            if HOST_UNIT_OWNERS.contains(&format!("{}.{}", pkg.name, pkg.arch).as_str()) {
                pkg.disposition = Disposition::excluded();
            }
        }
        snap
    }

    /// The `### Not carried` table: its heading through the line before the
    /// next blank line after the table. Empty when the report has no heading.
    fn not_carried_table(md: &str) -> Vec<&str> {
        md.lines()
            .skip_while(|l| !l.starts_with("### Not carried"))
            .enumerate()
            .take_while(|(i, l)| *i < 2 || !l.is_empty())
            .map(|(_, l)| l)
            .collect()
    }

    #[test]
    fn not_carried_table_lists_each_package_in_display_order() {
        use super::super::not_carried::NOT_CARRIED_REASON;
        let md = render_audit(&owners_excluded_host(), &Default::default());
        let row = |name: &str, units: &str| {
            format!("| `{name}` | `baseos` | {units} | {NOT_CARRIED_REASON} |")
        };
        assert_eq!(
            not_carried_table(&md),
            [
                "### Not carried (5)".to_string(),
                String::new(),
                "| Package | Source Repo | Enabled Units | Reason |".into(),
                "|---------|-------------|---------------|--------|".into(),
                row("cronie", "crond-backup.timer, crond.service"),
                row("firewalld", "firewalld.service"),
                row("dracut-config-rescue", "-"),
                row("glibc.i686", "-"),
                row("glibc.x86_64", "-"),
            ],
            "unit owners first, the unit list bare or `-`, display names, the shared reason:\n{md}"
        );

        let packages = md.find("## Packages").expect("Packages group");
        let table = md.find("### Not carried").expect("table is rendered");
        let next_group = md[packages + 1..]
            .find("\n## ")
            .map_or(md.len(), |i| packages + 1 + i);
        assert!(
            packages < table && table < next_group,
            "the table sits in the Packages group:\n{md}"
        );
    }

    /// The Not carried table prints a package's name and source repo as
    /// literal text, hidden characters escaped.
    #[test]
    fn not_carried_table_escapes_hidden_characters() {
        let mut snap = owners_excluded_host();
        let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
        let pkg = rpm
            .packages_added
            .iter_mut()
            .find(|p| p.name == "dracut-config-rescue")
            .expect("fixture lists the package");
        pkg.name = "dracut\u{202e}rescue".into();
        pkg.source_repo = "base\u{200b}os".into();
        let auto = rpm.auto_packages.as_mut().expect("fixture has leaf data");
        auto.retain(|id| id != "dracut-config-rescue.x86_64");
        auto.push("dracut\u{202e}rescue.x86_64".into());

        let md = render_audit(&snap, &Default::default());
        let table = not_carried_table(&md);
        assert!(
            table.contains(
                &format!(
                    "| `dracut\\u{{202e}}rescue` | `base\\u{{200b}}os` | - | {} |",
                    super::super::not_carried::NOT_CARRIED_REASON
                )
                .as_str()
            ),
            "{md}"
        );
        assert!(!md.contains(['\u{202e}', '\u{200b}']), "{md}");
    }

    #[test]
    fn not_carried_table_is_absent_without_a_list() {
        let cases: Vec<(&str, InspectionSnapshot)> = vec![
            (
                "dispositions as collected leave the list empty",
                not_carried_host(),
            ),
            ("no leaf data, so no classification", {
                let mut snap = not_carried_host();
                let rpm = snap.rpm.as_mut().expect("fixture has an rpm section");
                rpm.leaf_packages = None;
                rpm.auto_packages = None;
                super::super::not_carried::exclude_the_auto_class(&mut snap);
                snap
            }),
        ];
        for (why, snap) in cases {
            let md = render_audit(&snap, &Default::default());
            assert!(!md.contains("Not carried"), "{why}:\n{md}");
        }
    }

    #[test]
    fn added_packages_no_longer_count_not_carried_packages_on_the_scan_path() {
        let collected = render_audit(&not_carried_host(), &Default::default());
        assert!(
            collected.contains("### Added Packages (7)"),
            "as collected, every package counts:\n{collected}"
        );

        let md = render_audit(&scanned_not_carried_host(), &Default::default());
        assert!(md.contains("### Added Packages (4)"), "{md}");
        let added: Vec<&str> = md
            .lines()
            .skip_while(|l| !l.starts_with("### Added Packages"))
            .skip(1)
            .take_while(|l| !l.starts_with("###"))
            .collect();
        for (name, carried) in [
            ("cronie", true),
            ("firewalld", true),
            ("dracut-config-rescue", false),
            ("glibc", false),
        ] {
            assert_eq!(
                added
                    .iter()
                    .any(|l| l.starts_with(&format!("| `{name}` |"))),
                carried,
                "{name}: a unit owner is an added package, the rest are not:\n{md}"
            );
        }
    }

    /// Refine's leaf default keeps leaves as decided and excludes every
    /// auto package but the unit owners. Set by hand here, it renders the
    /// same table as the scan defaults; the check against refine's export
    /// lives in the CLI crate.
    #[test]
    fn not_carried_table_matches_under_leaf_default_dispositions() {
        let mut leaf_default = not_carried_host();
        let rpm = leaf_default
            .rpm
            .as_mut()
            .expect("fixture has an rpm section");
        let leaves = rpm.leaf_packages.clone().expect("fixture has leaf data");
        for pkg in &mut rpm.packages_added {
            let id = format!("{}.{}", pkg.name, pkg.arch);
            if !leaves.contains(&id) && !HOST_UNIT_OWNERS.contains(&id.as_str()) {
                pkg.disposition = Disposition::excluded();
            }
        }

        let scan = render_audit(&scanned_not_carried_host(), &Default::default());
        let refine_like = render_audit(&leaf_default, &Default::default());
        assert!(!not_carried_table(&scan).is_empty(), "{scan}");
        assert_eq!(not_carried_table(&refine_like), not_carried_table(&scan));
    }

    /// The ownership notice (spec § 5.8) on the audit report, the HTML
    /// report and the export warnings, over one hand-built host holding
    /// every kind of row.
    mod ownership_notice {
        use super::render_audit;
        use crate::render::md_literal::md_code;
        use crate::render::ownership::OwnershipPlan;
        use crate::render::ownership_notice::export_warnings;
        use inspectah_core::snapshot::InspectionSnapshot;
        use inspectah_core::traits::renderer::RenderContext;
        use inspectah_core::types::Disposition;
        use inspectah_core::types::account_name::AccountName;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        use inspectah_core::types::ownership::{
            AccountRef, AccountSource, ClampReason, DetectionGap, GroupLookup, HostGroup, HostUser,
            Mode, ModeClamp, Ownership, OwnershipSection, PathRecord, UserLookup,
        };
        use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
        use serde_json::json;

        /// The four after-deployment items' labels, and a phrase from each.
        const AFTER_DEPLOYMENT: [(&str, &str); 4] = [
            ("/etc files.", "is the default every later image updates"),
            ("/etc directories.", "stop following the image on any host"),
            ("/var directories.", "is reverted at the next boot"),
            (
                "/opt and /usr/local.",
                "the image is the only place to change them",
            ),
        ];

        fn name(s: &str) -> AccountName {
            AccountName::parse(s).expect("valid name")
        }

        fn named(s: &str, id: u32) -> AccountRef {
            AccountRef::Named { name: name(s), id }
        }

        fn root() -> AccountRef {
            named("root", 0)
        }

        fn recorded(owner: AccountRef, group: AccountRef, bits: u16) -> Ownership {
            Ownership::Recorded {
                owner,
                group,
                mode: Mode::new(bits).expect("mode"),
            }
        }

        /// A local user as the users inspector records one.
        fn local(user: &str, uid: u32, home: &str) -> serde_json::Value {
            json!({
                "name": user, "uid": uid, "gid": uid, "home": home, "shell": "/bin/bash",
                "primary_group": user, "group_gids": {user: uid},
                "supplementary_groups": [], "disposition": "included"
            })
        }

        struct Host {
            snap: InspectionSnapshot,
        }

        impl Host {
            fn new() -> Self {
                Self {
                    snap: InspectionSnapshot {
                        config: Some(ConfigSection::default()),
                        unmanaged_files: Some(UnmanagedFileSection::default()),
                        ownership: Some(OwnershipSection::default()),
                        users_groups: Some(UserGroupSection::default()),
                        ..Default::default()
                    },
                }
            }

            fn section(&mut self) -> &mut OwnershipSection {
                self.snap.ownership.as_mut().expect("section")
            }

            fn config(mut self, path: &str, host: Ownership, clamp: Option<u16>) -> Self {
                self.snap
                    .config
                    .as_mut()
                    .expect("config")
                    .files
                    .push(ConfigFileEntry {
                        path: path.into(),
                        content: "x = 1\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                let clamp = clamp.map(|bits| ModeClamp {
                    mode: Mode::new(bits).expect("mode"),
                    reason: ClampReason::WorldWritableUnderEtc,
                });
                self.section().paths.insert(
                    Destination::new(path).expect("path"),
                    PathRecord::File { host, clamp },
                );
                self
            }

            fn unmanaged(mut self, path: &str, host: Ownership) -> Self {
                self.snap
                    .unmanaged_files
                    .as_mut()
                    .expect("unmanaged")
                    .items
                    .push(UnmanagedFile {
                        path: path.into(),
                        file_type: FileType::DataFile,
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                self.section().paths.insert(
                    Destination::new(path).expect("path"),
                    PathRecord::File { host, clamp: None },
                );
                self
            }

            fn user(
                mut self,
                user: &str,
                uid: u32,
                primary: AccountRef,
                source: AccountSource,
                declared_by: Option<String>,
            ) -> Self {
                self.section().users.insert(
                    name(user),
                    UserLookup::Found(HostUser {
                        uid,
                        primary_group: primary,
                        home: format!("/var/lib/{user}"),
                        source,
                        declared_by,
                    }),
                );
                self
            }

            fn group(
                mut self,
                group: &str,
                gid: u32,
                source: AccountSource,
                declared_by: Option<String>,
            ) -> Self {
                self.section().groups.insert(
                    name(group),
                    GroupLookup::Found(HostGroup {
                        gid,
                        source,
                        declared_by,
                    }),
                );
                self
            }

            fn local_user(mut self, user: &str, uid: u32, home: &str) -> Self {
                self.snap
                    .users_groups
                    .as_mut()
                    .expect("users")
                    .users
                    .push(local(user, uid, home));
                self.user(user, uid, named(user, uid), AccountSource::LocalFiles, None)
                    .group(user, uid, AccountSource::LocalFiles, None)
            }
        }

        /// One host holding every kind of row the notice reports.
        fn every_case() -> Host {
            let appsvc = named("appsvc", 985);
            let mut host = Host::new()
                // A fallback: an owner the host has no name for.
                .unmanaged(
                    "/opt/app/orphan",
                    recorded(
                        AccountRef::Unnamed {
                            id: 4242,
                            host_name: None,
                        },
                        root(),
                        0o640,
                    ),
                )
                // A declared account: `named`, which nothing creates.
                .config(
                    "/etc/named.conf",
                    recorded(root(), named("named", 25), 0o640),
                    None,
                )
                .group("named", 25, AccountSource::LocalFiles, None)
                // A system user whose package file no package in the snapshot
                // ships, and its group declared by a file whose name the build
                // cannot write: nothing creates either, so both are declared.
                .config(
                    "/etc/appsvc.conf",
                    recorded(appsvc.clone(), appsvc.clone(), 0o600),
                    None,
                )
                .user(
                    "appsvc",
                    985,
                    appsvc.clone(),
                    AccountSource::LocalFiles,
                    Some("appsvc.conf".into()),
                )
                .group(
                    "appsvc",
                    985,
                    AccountSource::LocalFiles,
                    Some("x;y.conf".into()),
                )
                // A provisioned local user owning a file, and a setuid one.
                .local_user("appuser", 1001, "/home/appuser")
                .unmanaged(
                    "/opt/tools/report.sh",
                    recorded(named("appuser", 1001), named("appuser", 1001), 0o755),
                )
                .unmanaged(
                    "/opt/tools/su",
                    recorded(named("appuser", 1001), named("appuser", 1001), 0o4755),
                )
                // A directory account.
                .user("ldapsvc", 50001, root(), AccountSource::Directory, None)
                .unmanaged(
                    "/opt/ldap/data",
                    recorded(named("ldapsvc", 50001), root(), 0o640),
                )
                // A local user provisioning refuses (its home has a space).
                .local_user("baduser", 1002, "/home/bad user")
                .unmanaged(
                    "/opt/bad/file",
                    recorded(named("baduser", 1002), named("baduser", 1002), 0o640),
                )
                // A system user whose primary group has no name.
                .user(
                    "svc2",
                    986,
                    AccountRef::Unnamed {
                        id: 7777,
                        host_name: None,
                    },
                    AccountSource::LocalFiles,
                    None,
                )
                .unmanaged(
                    "/opt/svc2/file",
                    recorded(named("svc2", 986), root(), 0o640),
                )
                // setuid: root-owned carried, system-owned carried, dropped on a
                // world-writable mode.
                .unmanaged("/opt/bin/appsu", recorded(appsvc.clone(), appsvc, 0o4750))
                .unmanaged("/opt/bin/rootsu", recorded(root(), root(), 0o4755))
                .unmanaged("/opt/bin/ws", recorded(root(), root(), 0o4777))
                // World-writable: clamped under /etc, carried elsewhere.
                .config(
                    "/etc/foo.conf",
                    recorded(root(), root(), 0o666),
                    Some(0o664),
                )
                .unmanaged("/opt/foo", recorded(root(), root(), 0o666));
            let section = host.section();
            section.acl.paths.insert("/etc/acl.conf".into());
            section.acl.gaps.push(DetectionGap {
                root: "/opt".into(),
                reason: "getfacl: not found".into(),
                host: None,
            });
            section
                .capabilities
                .paths
                .insert("/usr/local/bin/ping".into());
            host
        }

        /// § 5.8's items, each by a phrase its row holds in the audit
        /// report.
        #[test]
        fn notice_rows_cover_every_item() {
            let md = render_audit(&every_case().snap, &Default::default());
            let cases: &[(&str, &str)] = &[
                (
                    "fallback",
                    "- `/opt/app/orphan` (file): host owner 4242, no name, group `root` (0), mode `0640`; owner falls back to root: the host has no name for id 4242; the image gets `root:root 0640`",
                ),
                (
                    "declared group",
                    "- group `named`, gid 25: nothing creates it, so it is declared in `sysusers/00-named.conf`",
                ),
                (
                    "declared user",
                    "- user `appsvc`, uid 985, primary group `appsvc`: nothing creates it, so it is declared in `sysusers/00-appsvc.conf`",
                ),
                (
                    "declared group sharing its user's file",
                    "- group `appsvc`, gid 985: nothing creates it, so it is declared in `sysusers/00-appsvc.conf`",
                ),
                (
                    "provisioning account with uid and gid",
                    "- user `appuser`, uid 1001, primary group `appuser`, gid 1001: provisioning must create it at these ids",
                ),
                (
                    "directory account",
                    "- user `ldapsvc`, uid 50001: a directory service serves it; files are owned by number",
                ),
                (
                    "not delivered with gap",
                    "- user `baduser`: refused for provisioning: the home directory is not a plain absolute path; paths falling back to root for it: `/opt/bad/file`",
                ),
                (
                    "uncreatable",
                    "- user `svc2`: its primary group has no name the export may write",
                ),
                (
                    "setuid carried",
                    "- `/opt/bin/rootsu` carried setuid as `root:root 4755`",
                ),
                (
                    "setuid carried, numeric, with the warning",
                    "- `/opt/tools/su` carried setuid as `1001:1001 4755`, host uid:gid `1001:1001`, recorded at scan as `appuser:appuser`. Warning: This file is setuid or setgid and owned by a number. The bit only does what the host intended if provisioning creates the account at that uid and gid; otherwise it runs as whoever holds that number. Confirm the fixed-id check (R11) on your install path.",
                ),
                (
                    "setuid dropped",
                    "- `/opt/bin/ws`: setuid dropped (host owner `root` (0), group `root` (0), mode `4777`): the mode is group- or world-writable",
                ),
                (
                    "clamped",
                    "- `/etc/foo.conf`: host mode `0666` narrowed to `0664` under /etc",
                ),
                (
                    "world-writable carried",
                    "- `/opt/foo`: carried world-writable at `0666`",
                ),
                ("ACL path", "- ACL: `/etc/acl.conf`"),
                (
                    "capability path",
                    "- file capability: `/usr/local/bin/ping`",
                ),
                (
                    "ACL gap",
                    "- the ACL check could not run on `/opt`: `getfacl: not found`",
                ),
            ];
            for (case, row) in cases {
                assert!(md.contains(row), "{case}: missing {row:?}\n{md}");
            }
            assert!(md.contains("## Carried File Ownership"), "{md}");
            // `Image` users and `preserve` hashes, on the other delivery.
            let mut image = every_case();
            let users = image.snap.users_groups.as_mut().expect("users");
            users.local_user_delivery = LocalUserDelivery::Image;
            users.users[0]["password_choice"] = json!("preserve");
            users.users[0]["password_hash"] = json!("$6$salt$hash");
            let md = render_audit(&image.snap, &Default::default());
            for row in [
                "- Local user delivery is Image: local users are in the image, which is not recommended for production.",
                "- Password hashes kept with Preserve are in an image layer, where anyone who can pull the image can read them.",
            ] {
                assert!(md.contains(row), "image: missing {row:?}\n{md}");
            }
        }

        /// § 5.5: carried setuid and setgid files are listed setuid-root
        /// first, whatever their path order.
        #[test]
        fn setuid_listing_order() {
            let md = render_audit(&every_case().snap, &Default::default());
            let section = md
                .split("### setuid and setgid Files")
                .nth(1)
                .expect("the setuid listing");
            let at = |p: &str| section.find(p).unwrap_or_else(|| panic!("{p}: {section}"));
            assert!(
                at("`/opt/bin/rootsu` carried") < at("`/opt/bin/appsu` carried"),
                "{section}"
            );
            assert!(
                at("`/opt/bin/rootsu` carried") < at("`/opt/tools/su` carried"),
                "{section}"
            );
        }

        /// T19: the audit report, the HTML report and the export warnings
        /// each say once how ownership behaves after deployment, all four
        /// items.
        #[test]
        fn t19_after_deployment_text() {
            let snap = every_case().snap;
            let md = render_audit(&snap, &Default::default());
            // The autoescape writes `/` as `&#x2f;`.
            let html = crate::render::report::render_report(&snap, &RenderContext { target: None })
                .replace("&#x2f;", "/");
            let warnings: Vec<String> =
                export_warnings(&OwnershipPlan::from_snapshot(&snap, &Default::default()))
                    .iter()
                    .map(|w| w.text().to_string())
                    .collect();
            let warnings = warnings.join("\n");
            for (surface, text) in [
                ("audit", &md),
                ("html", &html),
                ("export warnings", &warnings),
            ] {
                for (label, phrase) in AFTER_DEPLOYMENT {
                    assert_eq!(text.matches(label).count(), 1, "{surface}: {label}\n{text}");
                    assert_eq!(
                        text.matches(phrase).count(),
                        1,
                        "{surface}: {phrase}\n{text}"
                    );
                }
                assert_eq!(
                    text.matches("So a wrong owner or a fallback is fixed in the")
                        .count(),
                    1,
                    "{surface}\n{text}"
                );
            }
            // A plan with nothing to report says nothing on any surface.
            let quiet = Host::new()
                .config("/etc/plain.conf", recorded(root(), root(), 0o644), None)
                .snap;
            assert!(!render_audit(&quiet, &Default::default()).contains("/etc directories."));
            assert!(
                export_warnings(&OwnershipPlan::from_snapshot(&quiet, &Default::default()))
                    .is_empty()
            );
        }

        /// § 5.8: host text is escaped on every report surface, and only
        /// counts reach the Containerfile.
        #[test]
        fn host_text_escaped() {
            const HOST_NAME: &str = "j<d&e\nx@ad";
            const SYSUSERS: &str = "s<y&\nu.conf";
            const PATH: &str = "/opt/a<b&c";
            const ACL_PATH: &str = "/etc/acl<&\nfile";
            let mut host = Host::new()
                .unmanaged(
                    "/opt/sssd/file",
                    recorded(
                        AccountRef::Unnamed {
                            id: 70001,
                            host_name: Some(HOST_NAME.into()),
                        },
                        root(),
                        0o640,
                    ),
                )
                .unmanaged(PATH, recorded(root(), root(), 0o644))
                .config(
                    "/etc/svc.conf",
                    recorded(root(), named("svcgrp", 990), 0o640),
                    None,
                )
                .group(
                    "svcgrp",
                    990,
                    AccountSource::LocalFiles,
                    Some(SYSUSERS.into()),
                );
            host.section().acl.paths.insert(ACL_PATH.into());
            let snap = host.snap;

            let md = render_audit(&snap, &Default::default());
            for value in [HOST_NAME, PATH, ACL_PATH] {
                assert!(
                    md.contains(&md_code(value)),
                    "audit: {value:?} not in code\n{md}"
                );
            }
            assert!(!md.contains("j<d&e\n"), "{md}");

            let html = crate::render::report::render_report(&snap, &RenderContext { target: None });
            let section = html
                .split("Carried File Ownership")
                .nth(1)
                .expect("the HTML ownership section");
            for raw in ["j<d", "s<y&", "acl<&", "/opt/a<b"] {
                assert!(!section.contains(raw), "html: {raw:?} unescaped\n{section}");
            }
            for escaped in [
                "j&lt;d&amp;e\\u{a}x@ad",
                "acl&lt;&amp;\\u{a}file",
                "a&lt;b&amp;c",
            ] {
                assert!(
                    section.contains(escaped),
                    "html: {escaped:?} missing\n{section}"
                );
            }

            let containerfile =
                crate::render::containerfile::render_containerfile(&snap, None, None);
            let counts: Vec<&str> = containerfile
                .lines()
                .filter(|l| l.starts_with("# Carried file ownership:"))
                .collect();
            assert_eq!(counts.len(), 1, "{containerfile}");
            for value in ["j<d", "x@ad", "a<b&", "acl<&", "acl.conf"] {
                assert!(!counts[0].contains(value), "{value}: {}", counts[0]);
            }
            // The refused path keeps § 5.3's own FIXME; the other host text
            // never reaches the Containerfile.
            for value in ["j<d", "x@ad", "s<y&", "u.conf", "acl<&"] {
                assert!(!containerfile.contains(value), "{value}:\n{containerfile}");
            }
        }

        /// T11: a tmpfiles.d line naming a local user provisioning creates
        /// gets no tmpfiles notice, and the user is a required-accounts
        /// row; under `Image` the users block creates it, and there is
        /// neither.
        #[test]
        fn t11_no_tmpfiles_notice_for_delivered_user() {
            let fragment = |mut host: Host| {
                host.snap
                    .config
                    .as_mut()
                    .expect("config")
                    .files
                    .push(ConfigFileEntry {
                        path: "/etc/tmpfiles.d/app.conf".into(),
                        content: "d /var/lib/app 0750 appuser appuser -\n".into(),
                        disposition: Disposition::included(),
                        ..Default::default()
                    });
                host.section().paths.insert(
                    Destination::new("/etc/tmpfiles.d/app.conf").expect("path"),
                    PathRecord::File {
                        host: recorded(root(), root(), 0o644),
                        clamp: None,
                    },
                );
                host
            };
            let provisioning = fragment(Host::new().local_user("appuser", 1001, "/home/appuser"));
            let md = render_audit(&provisioning.snap, &Default::default());
            assert!(
                !md.contains("tmpfiles.d Lines Naming Accounts the Image Lacks"),
                "{md}"
            );
            assert!(!md.contains("tmpfiles.d Lines Whose Account"), "{md}");
            assert!(
                md.contains("- user `appuser`, uid 1001, primary group `appuser`, gid 1001: provisioning must create it at these ids"),
                "{md}"
            );
            assert!(
                crate::render::tmpfiles_accounts::missing_owners(
                    &provisioning.snap,
                    &Default::default()
                )
                .is_empty()
            );

            let mut image = fragment(Host::new().local_user("appuser", 1001, "/home/appuser"));
            image
                .snap
                .users_groups
                .as_mut()
                .expect("users")
                .local_user_delivery = LocalUserDelivery::Image;
            let md = render_audit(&image.snap, &Default::default());
            assert!(!md.contains("tmpfiles.d Lines Naming Accounts"), "{md}");
            assert!(!md.contains("provisioning must create it"), "{md}");
            assert!(
                crate::render::tmpfiles_accounts::missing_owners(&image.snap, &Default::default())
                    .is_empty()
            );
        }

        /// § 5.5: a setuid file under a numeric subject is listed with the
        /// host's full `uid:gid` and the names the scan recorded, also
        /// when only one subject is numeric.
        #[test]
        fn numeric_special_listing_shows_full_ids() {
            let host = Host::new()
                .user("ldapsvc", 50001, root(), AccountSource::Directory, None)
                .unmanaged(
                    "/opt/ldap/su",
                    recorded(named("ldapsvc", 50001), root(), 0o4755),
                )
                .local_user("appuser", 1001, "/home/appuser")
                .group("named", 25, AccountSource::LocalFiles, None)
                .unmanaged(
                    "/opt/tools/su",
                    recorded(named("appuser", 1001), named("named", 25), 0o4750),
                );
            let md = render_audit(&host.snap, &Default::default());
            for row in [
                "- `/opt/ldap/su` carried setuid as `50001:root 4755`, host uid:gid `50001:0`, \
                 recorded at scan as `ldapsvc:root`.",
                "- `/opt/tools/su` carried setuid as `1001:named 4750`, host uid:gid `1001:25`, \
                 recorded at scan as `appuser:named`.",
            ] {
                assert!(md.contains(row), "missing {row:?}\n{md}");
            }
        }

        /// The notice is built from the plan alone: a plan keeps the host
        /// owner, group and mode its rows quote, whatever snapshot is
        /// at hand when it renders.
        #[test]
        fn notice_reads_the_plan_alone() {
            let snap = every_case().snap;
            let plan = OwnershipPlan::from_snapshot(&snap, &Default::default());
            let md = crate::render::ownership_notice::OwnershipNotice::of(&plan)
                .markdown_lines()
                .join("\n");
            assert!(
                md.contains(
                    "- `/opt/app/orphan` (file): host owner 4242, no name, group `root` (0), \
                     mode `0640`"
                ),
                "{md}"
            );
            assert!(
                md.contains("- `/opt/bin/ws`: setuid dropped (host owner `root` (0)"),
                "{md}"
            );
        }

        /// A tmpfiles.d account whose availability the scan could not
        /// establish is not said to be missing: the line may be skipped.
        /// One the host did not know is missing for certain.
        #[test]
        fn unknown_tmpfiles_accounts_get_conditional_wording() {
            let mut host = Host::new();
            host.snap
                .config
                .as_mut()
                .expect("config")
                .files
                .push(ConfigFileEntry {
                    path: "/etc/tmpfiles.d/app.conf".into(),
                    content: "d /run/a 0750 unrecorded - -\nd /run/b 0750 ghost - -\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            host.section().paths.insert(
                Destination::new("/etc/tmpfiles.d/app.conf").expect("path"),
                PathRecord::File {
                    host: recorded(root(), root(), 0o644),
                    clamp: None,
                },
            );
            host.section()
                .users
                .insert(name("ghost"), UserLookup::NotFound);
            let md = render_audit(&host.snap, &Default::default());
            let unknown = "- line in `/etc/tmpfiles.d/app.conf` for `/run/a`: the line may be \
                           skipped at boot if the image does not provide user `unrecorded`: \
                           the scan recorded nothing for the account";
            let missing = "- line in `/etc/tmpfiles.d/app.conf` for `/run/b`: the image does \
                           not get user `ghost`: the host did not know the account `ghost`";
            assert!(md.contains(unknown), "{md}");
            assert!(md.contains(missing), "{md}");
            assert!(!md.contains("does not get user `unrecorded`"), "{md}");
        }

        /// The Containerfile names no tmpfiles.d path or account: only the
        /// plan's counts line, and no Ownership section that holds no `RUN`.
        #[test]
        fn containerfile_carries_counts_only() {
            let mut host = Host::new();
            host.snap
                .config
                .as_mut()
                .expect("config")
                .files
                .push(ConfigFileEntry {
                    path: "/etc/tmpfiles.d/app.conf".into(),
                    content: "d /run/b 0750 ghost - -\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                });
            host.section().paths.insert(
                Destination::new("/etc/tmpfiles.d/app.conf").expect("path"),
                PathRecord::File {
                    host: recorded(root(), root(), 0o644),
                    clamp: None,
                },
            );
            host.section()
                .users
                .insert(name("ghost"), UserLookup::NotFound);
            let containerfile =
                crate::render::containerfile::render_containerfile(&host.snap, None, None);
            assert!(!containerfile.contains("ghost"), "{containerfile}");
            assert!(!containerfile.contains("/run/b"), "{containerfile}");
            assert_eq!(
                containerfile
                    .lines()
                    .filter(|l| l.starts_with("# Carried file ownership: "))
                    .count(),
                1,
                "{containerfile}"
            );
            assert!(
                !containerfile.contains("# === Ownership ==="),
                "{containerfile}"
            );
        }
    }
}
