//! HTML report renderer — produces a self-contained PatternFly HTML report
//! using minijinja templates.
//!
//! The base template (`templates/report/base.html`) provides the structural
//! shell and includes the section templates alongside it in
//! `templates/report/`. Those sections have all landed; this line previously
//! said they were "added incrementally in T5-T12", which outlived the work
//! and was later read as meaning they were still outstanding.

use inspectah_core::catalog;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::completeness::{Completeness, InspectorId};
use inspectah_core::types::scheduled::CronJob;
use inspectah_core::types::sysctl::{
    RuntimeObservation, SysctlDir, SysctlExplanation, SysctlLineRef, SysctlOutcome, UnknownInput,
    VendorReplacement,
};
use inspectah_core::types::users::{LocalUserDelivery, UserGroupDecision};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::{Disposition, ReportAdvisory};
use minijinja::{Environment, Output, State, Value, context, escape_formatter};

use super::advisory::{catalog_label, config_advisories, no_escape, reason_sentence};
use super::crontabs::missing_account_note;
use super::md_literal::{literal_text, multiline_text};
use super::report_data::{SectionState, build_filter_data, script_safe_json, section_state};
use super::selinux;
use super::sysctl_report::{
    AGGREGATE_LINE, AS_WRITTEN_GLOB_ASSIGN_LINE, AS_WRITTEN_GLOB_EXCLUDE_LINE, AS_WRITTEN_LABEL,
    AS_WRITTEN_UNPARSED_LINE, AsWritten, CarriageState, DRIFT_INTRO, DRIFT_LABEL, DRIFT_LINE,
    FILE_NOT_WRITTEN, LINK_NOTE, NOT_CARRIED_ADVISORY_LINE, NOT_CARRIED_ADVISORY_VIA_LINE,
    NOT_CARRIED_EXCLUDED_LINE, NOT_CARRIED_EXCLUDED_VIA_LINE, NOT_CARRIED_LABEL,
    NOT_CARRIED_NO_CONFIG_ENTRY_LINE, NOT_CARRIED_REFUSED_LINE, NOT_CARRIED_REFUSED_VIA_LINE,
    NOT_CARRIED_RUNTIME_DIR_LINE, NOT_CARRIED_USR_LOCAL_LIB_LINE, NotCarried, OUTSIDE_LINK_LINE,
    REDACTED_FILE_LINE, REDACTED_RUNTIME_LINE, RUNTIME_NOT_EXPOSED, RUNTIME_SAME, SysctlHostReport,
    SysctlReport, TRUST_LINE, TUNED_ACTIVE_LINE, UNAVAILABLE_LINE, UNAVAILABLE_TAIL, UNKNOWN_INTRO,
    VENDOR_CARRIED_LINE, VENDOR_LABEL, VENDOR_NO_CONFIG_ENTRY_LINE, VENDOR_NOT_CARRIED_LINE,
    VENDOR_VERB_DISABLES, VENDOR_VERB_REPLACES, line_link_target, sysctl_report,
};
use super::users::{
    ContainerfileUserPlan, KEPT_KEYS_NOTICE, PRESERVED_HASH_NOTICE, credentials_in_image,
};

const PF_CSS: &str = include_str!("../../assets/patternfly.min.css");
const REPORT_CSS: &str = include_str!("../../assets/report.css");
const REPORT_JS: &str = include_str!("../../assets/report.js");

// Embed all report templates at compile time so the binary is self-contained.
const TEMPLATES: &[(&str, &str)] = &[
    (
        "report/base.html",
        include_str!("../../templates/report/base.html"),
    ),
    (
        "report/baseline.html",
        include_str!("../../templates/report/baseline.html"),
    ),
    (
        "report/completeness.html",
        include_str!("../../templates/report/completeness.html"),
    ),
    (
        "report/config.html",
        include_str!("../../templates/report/config.html"),
    ),
    (
        "report/aggregate-summary.html",
        include_str!("../../templates/report/aggregate-summary.html"),
    ),
    (
        "report/header.html",
        include_str!("../../templates/report/header.html"),
    ),
    (
        "report/incomplete.html",
        include_str!("../../templates/report/incomplete.html"),
    ),
    (
        "report/kernel.html",
        include_str!("../../templates/report/kernel.html"),
    ),
    (
        "report/network.html",
        include_str!("../../templates/report/network.html"),
    ),
    (
        "report/nonrpm.html",
        include_str!("../../templates/report/nonrpm.html"),
    ),
    (
        "report/packages.html",
        include_str!("../../templates/report/packages.html"),
    ),
    (
        "report/redactions.html",
        include_str!("../../templates/report/redactions.html"),
    ),
    (
        "report/scheduled.html",
        include_str!("../../templates/report/scheduled.html"),
    ),
    (
        "report/section.html",
        include_str!("../../templates/report/section.html"),
    ),
    (
        "report/security.html",
        include_str!("../../templates/report/security.html"),
    ),
    (
        "report/units.html",
        include_str!("../../templates/report/units.html"),
    ),
    (
        "report/sensitivity.html",
        include_str!("../../templates/report/sensitivity.html"),
    ),
    (
        "report/source-info.html",
        include_str!("../../templates/report/source-info.html"),
    ),
    (
        "report/storage.html",
        include_str!("../../templates/report/storage.html"),
    ),
    (
        "report/summary-cards.html",
        include_str!("../../templates/report/summary-cards.html"),
    ),
    (
        "report/toc.html",
        include_str!("../../templates/report/toc.html"),
    ),
    (
        "report/users.html",
        include_str!("../../templates/report/users.html"),
    ),
    (
        "report/ownership.html",
        include_str!("../../templates/report/ownership.html"),
    ),
    (
        "report/warnings.html",
        include_str!("../../templates/report/warnings.html"),
    ),
    (
        "report/group.html",
        include_str!("../../templates/report/group.html"),
    ),
];

/// Print a template value: a string not marked safe has its hidden
/// characters written in `\u{...}` form ([`multiline_text`]) before the
/// HTML autoescape, and every other value goes to the autoescape as it is.
///
/// HTML escaping leaves bidi overrides, isolates and zero-width
/// characters alone, so a package name, path or warning holding one would
/// display in its cell differently from what the scan recorded. Doing it
/// here covers every `{{ ... }}` in every template, host values and
/// attributes alike, without each template site having to remember a
/// filter. A newline is kept: outside `<pre>` it displays as a space, and
/// the `<pre>` blocks need their lines. A safe string is left alone: those
/// are the embedded CSS and script, and the filter data, which
/// `script_safe_json` escapes losslessly so the filter still matches the
/// raw values.
fn display_formatter(
    out: &mut Output,
    state: &State,
    value: &Value,
) -> Result<(), minijinja::Error> {
    match value.as_str() {
        Some(text) if !value.is_safe() => {
            escape_formatter(out, state, &Value::from(multiline_text(text)))
        }
        _ => escape_formatter(out, state, value),
    }
}

/// Render a self-contained PatternFly HTML report from the snapshot.
pub fn render_report(snap: &InspectionSnapshot, _context: &RenderContext) -> String {
    let mut env = Environment::new();
    env.set_formatter(display_formatter);
    for &(name, source) in TEMPLATES {
        env.add_template_owned(name.to_string(), source.to_string())
            .expect("embedded template must parse");
    }

    let os_name = snap
        .os_release
        .as_ref()
        .map(|o| {
            if o.pretty_name.is_empty() {
                o.name.clone()
            } else {
                o.pretty_name.clone()
            }
        })
        .unwrap_or_else(|| "Unknown System".into());

    // A fleet is named by its label: its hosts' names are each host's
    // own record (spec § 6.11) and the aggregate summary lists them.
    let hostname = match &snap.aggregate_meta {
        Some(fleet) => fleet.label.as_str(),
        None => snap
            .meta
            .get("hostname")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown"),
    };

    let filter_data = build_filter_data(snap);
    let filter_json = serde_json::to_string(&filter_data).unwrap_or_default();
    let safe_json = script_safe_json(&filter_json);

    // Warning count for header badge
    let warning_count = snap.warnings.len();

    // Completeness data for banner
    let (failed_sections, degraded_sections, completeness_reason) = {
        fn inspector_display(id: &InspectorId) -> (&'static str, &'static str) {
            match id {
                InspectorId::Rpm => ("Packages", "packages"),
                InspectorId::Config => ("Configuration Files", "config-files"),
                InspectorId::Units => ("Unit State Changes", "units"),
                InspectorId::Storage => ("Storage", "storage"),
                InspectorId::ScheduledTasks => ("Scheduled Tasks", "scheduled-tasks"),
                InspectorId::KernelBoot => ("Kernel & Boot", "kernel-boot"),
                InspectorId::Selinux => ("Security & Access Control", "security"),
                InspectorId::NonRpmSoftware => ("Non-RPM Software", "nonrpm"),
                InspectorId::UsersGroups => ("Users & Groups", "users-groups"),
                InspectorId::Containers => ("Containers", "containers"),
                InspectorId::Network => ("Network", "network"),
                InspectorId::Subscription => ("Subscription", "subscription"),
                InspectorId::Hardware => ("Hardware", "hardware"),
                InspectorId::Ostree => ("OSTree", "ostree"),
                InspectorId::OsRelease => ("OS Release", "os-release"),
            }
        }

        fn to_section_values(ids: &[InspectorId]) -> Vec<Value> {
            ids.iter()
                .map(|id| {
                    let (name, html_id) = inspector_display(id);
                    Value::from_serialize(serde_json::json!({
                        "name": name, "id": html_id
                    }))
                })
                .collect()
        }

        match &snap.completeness {
            Completeness::Complete => (vec![], vec![], String::new()),
            Completeness::Partial {
                degraded_sections: ds,
                reason,
            } => (vec![], to_section_values(ds), reason.clone()),
            Completeness::Incomplete {
                failed_sections: fs,
                degraded_sections: ds,
                reason,
            } => (to_section_values(fs), to_section_values(ds), reason.clone()),
        }
    };

    // What stands for the redactions where only a count shows. Where
    // redaction was skipped, a zero would read as a clean result.
    let finding_counts = super::findings::FindingCounts::of(snap);
    let in_place = super::findings::InPlaceCounts::of(snap);
    let redacted_shown = finding_counts.summary().map(|_| finding_counts.badge());
    let redactions_shown = match (in_place, redacted_shown) {
        (None, _) => finding_counts.badge(),
        (Some(in_place), redacted) => {
            let shown: Vec<String> = redacted.into_iter().chain(in_place.badge()).collect();
            if shown.is_empty() {
                "skipped".into()
            } else {
                shown.join(", ")
            }
        }
    };
    // "items" follows a plain number only.
    let redactions_is_number = redactions_shown.parse::<usize>().is_ok();
    let redactions_state = if snap.is_unredacted() {
        "degraded"
    } else {
        "normal"
    };

    // ── Summary cards and TOC entries ─────────────────────────────
    let (summary_cards, toc_entries) = {
        /// Map InspectorId to (display_name, html_id).
        fn inspector_display(id: InspectorId) -> (&'static str, &'static str) {
            match id {
                InspectorId::Rpm => ("Packages", "packages"),
                InspectorId::Config => ("Configuration Files", "config-files"),
                InspectorId::Units => ("Unit State Changes", "units"),
                InspectorId::Storage => ("Storage", "storage"),
                InspectorId::ScheduledTasks => ("Scheduled Tasks", "scheduled-tasks"),
                InspectorId::KernelBoot => ("Kernel & Boot", "kernel-boot"),
                InspectorId::Selinux => ("Security & Access Control", "security"),
                InspectorId::NonRpmSoftware => ("Non-RPM Software", "nonrpm"),
                InspectorId::UsersGroups => ("Users & Groups", "users-groups"),
                InspectorId::Containers => ("Containers", "containers"),
                InspectorId::Network => ("Network", "network"),
                InspectorId::Subscription => ("Subscription", "subscription"),
                InspectorId::Hardware => ("Hardware", "hardware"),
                InspectorId::Ostree => ("OSTree", "ostree"),
                InspectorId::OsRelease => ("OS Release", "os-release"),
            }
        }

        /// Count items in a section. Returns `Some(count)` if the section data
        /// is present, `None` if absent.
        fn section_count(id: InspectorId, snap: &InspectionSnapshot) -> Option<usize> {
            match id {
                InspectorId::Rpm => snap.rpm.as_ref().map(|r| r.packages_added.len()),
                InspectorId::Config => snap.config.as_ref().map(|c| c.files.len()),
                InspectorId::Units => snap.units.as_ref().map(|s| s.state_changes.len()),
                InspectorId::Storage => snap.storage.as_ref().map(|s| s.fstab_entries.len()),
                InspectorId::KernelBoot => snap
                    .kernel_boot
                    .as_ref()
                    .map(|_| resolved_sysctl_count(&sysctl_report(snap))),
                InspectorId::ScheduledTasks => snap
                    .scheduled_tasks
                    .as_ref()
                    .map(|s| s.cron_jobs.len() + s.systemd_timers.len() + s.at_jobs.len()),
                InspectorId::NonRpmSoftware => {
                    snap.non_rpm_software.as_ref().map(|n| n.items.len())
                }
                InspectorId::UsersGroups => snap.users_groups.as_ref().map(|u| u.users.len()),
                // A section that holds nothing read only names a fleet's
                // hosts: it counts as no section.
                InspectorId::Selinux => snap.selinux.as_ref().filter(|s| s.any_read()).map(|_| 1),
                // Redactions and warnings are not Option — always present as Vec
                _ => None,
            }
        }

        fn state_str(s: SectionState) -> &'static str {
            match s {
                SectionState::Normal => "normal",
                SectionState::Degraded => "degraded",
                SectionState::Failed => "failed",
            }
        }

        // Summary cards — original flat order
        let always_rendered = [
            InspectorId::Rpm,
            InspectorId::Config,
            InspectorId::Units,
            InspectorId::Storage,
            InspectorId::KernelBoot,
            InspectorId::Selinux,
            InspectorId::ScheduledTasks,
            InspectorId::NonRpmSoftware,
            InspectorId::UsersGroups,
        ];

        let mut cards: Vec<Value> = Vec::new();
        for &id in &always_rendered {
            let (title, html_id) = inspector_display(id);
            let state = section_state(id, &snap.completeness);
            let count = if state == SectionState::Failed {
                "n/a".to_string()
            } else {
                section_count(id, snap).unwrap_or(0).to_string()
            };
            let entry = serde_json::json!({
                "title": title,
                "count": count,
                "state": state_str(state),
                "id": html_id,
            });
            cards.push(Value::from_serialize(&entry));
        }
        // Redactions card
        {
            cards.push(Value::from_serialize(serde_json::json!({
                "title": "Redactions",
                "count": redactions_shown,
                "state": redactions_state,
                "id": "redactions",
            })));
        }

        // TOC entries — grouped order with group labels
        let grouped_sections: &[(InspectorId, &str, bool)] = &[
            // (inspector, group_label, new_group)
            (InspectorId::Rpm, "Packages", true),
            (InspectorId::Config, "System Configuration", true),
            (InspectorId::KernelBoot, "System Configuration", false),
            (InspectorId::Selinux, "System Configuration", false),
            (InspectorId::Units, "Services & Scheduling", true),
            (InspectorId::ScheduledTasks, "Services & Scheduling", false),
            (InspectorId::UsersGroups, "Users & Identity", true),
            (InspectorId::Storage, "Storage", true),
            (InspectorId::NonRpmSoftware, "Software & Files", true),
        ];

        let mut toc: Vec<Value> = Vec::new();
        for &(id, group_label, new_group) in grouped_sections {
            let (title, html_id) = inspector_display(id);
            let state = section_state(id, &snap.completeness);
            let count = if state == SectionState::Failed {
                "n/a".to_string()
            } else {
                section_count(id, snap).unwrap_or(0).to_string()
            };
            toc.push(Value::from_serialize(serde_json::json!({
                "title": title,
                "count": count,
                "state": state_str(state),
                "id": html_id,
                "group_label": group_label,
                "new_group": new_group,
            })));
        }
        // Redactions (Secrets & Subscription group)
        toc.push(Value::from_serialize(serde_json::json!({
            "title": "Redactions",
            "count": redactions_shown,
            "state": redactions_state,
            "id": "redactions",
            "group_label": "Secrets & Subscription",
            "new_group": true,
        })));
        // Warnings — ungrouped
        if !snap.warnings.is_empty() {
            toc.push(Value::from_serialize(serde_json::json!({
                "title": "Warnings",
                "count": snap.warnings.len().to_string(),
                "state": "normal",
                "id": "warnings",
                "group_label": "",
                "new_group": false,
            })));
        }

        (cards, toc)
    };

    // ── Packages section data ─────────────────────────────────────
    let packages: Vec<Value> = snap
        .rpm
        .as_ref()
        .map(|rpm| {
            rpm.packages_added
                .iter()
                .map(|p| {
                    Value::from_serialize(serde_json::json!({
                        "name": p.name,
                        "version": p.version,
                        "release": p.release,
                        "arch": p.arch,
                        "repo": p.source_repo,
                        "reason": reason_sentence(&p.disposition, &no_escape),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    let pkg_count = packages.len();
    let has_pkg_reasons = snap.rpm.as_ref().is_some_and(|rpm| {
        rpm.packages_added
            .iter()
            .any(|p| reason_sentence(&p.disposition, &no_escape).is_some())
    });
    let pkg_state = section_state(InspectorId::Rpm, &snap.completeness);
    let pkg_state_str = match pkg_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // Version changes from baseline comparison
    let version_changes: Vec<Value> = snap
        .rpm
        .as_ref()
        .map(|rpm| {
            rpm.version_changes
                .iter()
                .map(|vc| {
                    let dir_str = match vc.direction {
                        inspectah_core::types::rpm::VersionChangeDirection::Upgrade => "upgrade",
                        inspectah_core::types::rpm::VersionChangeDirection::Downgrade => {
                            "downgrade"
                        }
                    };
                    Value::from_serialize(serde_json::json!({
                        "name": vc.name,
                        "arch": vc.arch,
                        "host_version": vc.host_version,
                        "base_version": vc.base_version,
                        "direction": dir_str,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    // ── Config files section data ───────────────────────────────
    let config_files: Vec<Value> = snap
        .config
        .as_ref()
        .map(|cfg| {
            cfg.files
                .iter()
                .map(|f| {
                    let kind_str = serde_json::to_string(&f.kind)
                        .unwrap_or_default()
                        .trim_matches('"')
                        .to_string();
                    let cat_str = serde_json::to_string(&f.category)
                        .unwrap_or_default()
                        .trim_matches('"')
                        .to_string();
                    // An advisory config entry is not an include decision:
                    // it renders in the advisory list, not the table.
                    let (advisory_label, rationale_str) = match &f.disposition {
                        Disposition::Informational {
                            advisory:
                                Some(ReportAdvisory {
                                    advisory_type,
                                    rationale,
                                }),
                        } => (catalog_label(advisory_type), rationale.clone()),
                        _ => (String::new(), String::new()),
                    };
                    Value::from_serialize(serde_json::json!({
                        "path": f.path,
                        "kind": kind_str,
                        "category": cat_str,
                        "package": f.package.as_deref().unwrap_or(""),
                        "is_advisory": f.disposition.is_advisory(),
                        "advisory_label": advisory_label,
                        "rationale": rationale_str,
                        "reason": reason_sentence(&f.disposition, &no_escape),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    let config_count = config_files.len();
    let has_config_reasons = snap.config.as_ref().is_some_and(|cfg| {
        cfg.files
            .iter()
            .any(|f| reason_sentence(&f.disposition, &no_escape).is_some())
    });
    // Carried tmpfiles.d lines naming an account the image lacks: the
    // rows the Markdown audit report and the Containerfile name.
    // Only the scan writes the HTML report, and a scan proves no upload.
    let tmpfiles_owners = Value::from_serialize(super::tmpfiles_accounts::missing_owners(
        snap,
        &VerifiedUploads::new(),
    ));
    let config_advisory_count = config_advisories(snap).len();
    let config_state = section_state(InspectorId::Config, &snap.completeness);
    let config_state_str = match config_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // Check if any config file has a package value
    let has_config_packages = snap
        .config
        .as_ref()
        .map(|cfg| cfg.files.iter().any(|f| f.package.is_some()))
        .unwrap_or(false);

    // Aggregate conflict count: count config files that have aggregate data with conflicts
    let config_conflict_count: usize = snap
        .config
        .as_ref()
        .and_then(|cfg| {
            if snap.aggregate_meta.is_some() {
                Some(cfg.files.iter().filter(|f| f.aggregate.is_some()).count())
            } else {
                None
            }
        })
        .unwrap_or(0);

    // ── Services section data ────────────────────────────────────
    let services: Vec<Value> = snap
        .units
        .as_ref()
        .map(|svc| {
            svc.state_changes
                .iter()
                .map(|s| {
                    let default_str = s
                        .default_state
                        .as_ref()
                        .map(|d| d.to_string())
                        .unwrap_or_else(|| "n/a".to_string());
                    Value::from_serialize(serde_json::json!({
                        "unit": s.unit().name(),
                        "current_state": s.current_state().to_string(),
                        "default_state": default_str,
                        "include": s.disposition.is_included(),
                        "is_advisory": s.disposition.is_advisory(),
                        "reason": reason_sentence(&s.disposition, &no_escape),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let has_svc_reasons = snap.units.as_ref().is_some_and(|svc| {
        svc.state_changes
            .iter()
            .any(|s| reason_sentence(&s.disposition, &no_escape).is_some())
    });

    // Every unit file the scan recorded under /etc/systemd/system, with
    // the decision on it. A full shadow is one of them: a carried file
    // with an advisory, never a services row of its own.
    let unit_files: Vec<Value> = snap
        .units
        .as_ref()
        .map(|svc| {
            svc.drop_ins
                .iter()
                .map(|d| {
                    Value::from_serialize(serde_json::json!({
                        "path": d.path,
                        "unit": d.unit,
                        "include": d.disposition.is_included(),
                        "reason": reason_sentence(&d.disposition, &no_escape),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let has_unit_file_reasons = snap.units.as_ref().is_some_and(|svc| {
        svc.drop_ins
            .iter()
            .any(|d| reason_sentence(&d.disposition, &no_escape).is_some())
    });

    // The section's advisories, each under its catalog label. Only a
    // state change's stored advisory is an informational row and counts
    // as an advisory; a full shadow is a carried file.
    let svc_advisories: Vec<Value> =
        super::advisory::unit_advisories(snap, &VerifiedUploads::new(), &no_escape)
            .into_iter()
            .map(|a| {
                Value::from_serialize(serde_json::json!({
                    "label": a.label,
                    "subject": a.subject,
                    "text": a.text,
                }))
            })
            .collect();

    // A fleet's advisories (§ 10): each item's, each path's ownership
    // advisories and each account's, under their catalog labels, computed
    // from the stored facts. Empty for a single host.
    let fleet_advisories: Vec<Value> = super::fleet_notices::fleet_advisories(snap)
        .into_iter()
        .map(|a| {
            Value::from_serialize(serde_json::json!({
                "label": a.label(),
                "subject": a.subject_with(&no_escape),
                "text": a.sentence_with(&no_escape),
            }))
        })
        .collect();

    let svc_count = services.len();
    let svc_advisory_count = snap
        .units
        .as_ref()
        .map(|svc| {
            svc.state_changes
                .iter()
                .filter(|s| s.disposition.is_advisory())
                .count()
        })
        .unwrap_or(0);
    let svc_state = section_state(InspectorId::Units, &snap.completeness);
    let svc_state_str = match svc_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // Build extra badge with enabled/masked sub-counts
    let svc_extra_badge = snap
        .units
        .as_ref()
        .map(|svc| {
            use inspectah_core::types::units::UnitState;
            let enabled = svc
                .state_changes
                .iter()
                .filter(|s| s.current_state() == UnitState::Enabled)
                .count();
            let masked = svc
                .state_changes
                .iter()
                .filter(|s| s.current_state() == UnitState::Masked)
                .count();
            let mut parts = Vec::new();
            if enabled > 0 {
                parts.push(format!("{enabled} enabled"));
            }
            if masked > 0 {
                parts.push(format!("{masked} masked"));
            }
            parts.join(", ")
        })
        .unwrap_or_default();

    // ── Storage section data (conditional) ────────────────────────
    let has_storage = snap.storage.is_some();
    let storage_items: Vec<Value> = snap
        .storage
        .as_ref()
        .map(|st| {
            st.fstab_entries
                .iter()
                .map(|e| {
                    Value::from_serialize(serde_json::json!({
                        "device": e.device,
                        "mount_point": e.mount_point,
                        "fstype": e.fstype,
                        "options": e.options,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let storage_count = storage_items.len();
    let storage_state = section_state(InspectorId::Storage, &snap.completeness);
    let storage_state_str = match storage_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // The `/var` data note: the README's sentence, its code spans as
    // code runs.
    let mut var_data_note = Vec::new();
    push_copy_runs(&mut var_data_note, super::VAR_DATA_NOTE);
    let var_data_note = Value::from_serialize(var_data_note);

    // ── Network section data (conditional) ────────────────────
    let has_network = snap.network.is_some();
    let network_connections: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.connections
                .iter()
                .map(|c| {
                    Value::from_serialize(serde_json::json!({
                        "name": c.name,
                        "conn_type": c.conn_type,
                        "method": c.method,
                        "path": c.path,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    // Firewall zones
    let firewall_zones: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.firewall_zones
                .iter()
                .map(|z| {
                    Value::from_serialize(serde_json::json!({
                        "name": z.name,
                        "path": z.path,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    // Firewall direct rules
    let firewall_direct_rules: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.firewall_direct_rules
                .iter()
                .map(|r| {
                    Value::from_serialize(serde_json::json!({
                        "table": r.table,
                        "chain": r.chain,
                        "ipv": r.ipv,
                        "priority": r.priority,
                        "args": r.args,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    // Static routes
    let static_routes: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.static_routes
                .iter()
                .map(|r| {
                    Value::from_serialize(serde_json::json!({
                        "name": r.name,
                        "path": r.path,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    // IP routes, IP rules, hosts additions (string lists)
    let ip_routes: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.ip_routes
                .iter()
                .map(|r| Value::from(r.clone()))
                .collect()
        })
        .unwrap_or_default();
    let ip_rules: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.ip_rules
                .iter()
                .map(|r| Value::from(r.clone()))
                .collect()
        })
        .unwrap_or_default();
    let hosts_additions: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.hosts_additions
                .iter()
                .map(|h| Value::from(h.clone()))
                .collect()
        })
        .unwrap_or_default();
    // Resolv.conf provenance
    let resolv_provenance = snap
        .network
        .as_ref()
        .map(|net| net.resolv_provenance.clone())
        .unwrap_or_default();
    // Proxy entries
    let proxy_entries: Vec<Value> = snap
        .network
        .as_ref()
        .map(|net| {
            net.proxy
                .iter()
                .map(|p| {
                    Value::from_serialize(serde_json::json!({
                        "source": p.source,
                        "line": p.line,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    // Total network count includes ALL network item types
    let network_count = network_connections.len()
        + firewall_zones.len()
        + firewall_direct_rules.len()
        + static_routes.len()
        + ip_routes.len()
        + ip_rules.len()
        + hosts_additions.len()
        + proxy_entries.len()
        + if resolv_provenance.is_empty() { 0 } else { 1 };
    let network_state = section_state(InspectorId::Network, &snap.completeness);
    let network_state_str = match network_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };
    let has_ifcfg = snap
        .network
        .as_ref()
        .map(|n| n.has_ifcfg_connections())
        .unwrap_or(false);
    let ifcfg_note = inspectah_core::types::network::IFCFG_DEPRECATION_NOTE;

    // ── Kernel & Boot section data ─────────────────────────────
    let kernel_cmdline = snap
        .kernel_boot
        .as_ref()
        .map(|k| k.cmdline.clone())
        .unwrap_or_default();
    // The active tuned profile's decision and its default's reason (§ 10).
    let tuned = snap
        .kernel_boot
        .as_ref()
        .filter(|kb| !kb.tuned_active.is_empty())
        .map(|kb| {
            Value::from_serialize(serde_json::json!({
                "profile": kb.tuned_active,
                "decision": decision_word(&kb.tuned_disposition),
                "reason": reason_sentence(&kb.tuned_disposition, &no_escape),
            }))
        });
    let sysctl_model = sysctl_report(snap);
    let kernelboot_count = resolved_sysctl_count(&sysctl_model);
    let sysctl = sysctl_context(snap, &sysctl_model);
    let kernelboot_state = section_state(InspectorId::KernelBoot, &snap.completeness);
    let kernelboot_state_str = match kernelboot_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // ── Security & Access Control section data (conditional) ────
    // A section that holds nothing read only names a fleet's hosts.
    let has_security = snap.selinux.as_ref().is_some_and(|s| s.any_read());
    let selinux_mode = snap
        .selinux
        .as_ref()
        .map(|s| s.mode.booted_summary())
        .unwrap_or_default();
    let fips_mode = match snap.selinux.as_ref().and_then(|s| s.fips_mode) {
        Some(true) => "enabled",
        Some(false) => "disabled",
        None => "not read",
    };
    let selinux_modules: Vec<Value> = snap
        .selinux
        .as_ref()
        .map(|s| {
            s.custom_modules
                .iter()
                .map(|m| Value::from(m.name.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let selinux_disabled_modules: Vec<Value> = snap
        .selinux
        .as_ref()
        .map(|s| {
            s.disabled_modules
                .iter()
                .map(Value::from_serialize)
                .collect()
        })
        .unwrap_or_default();
    let selinux_boolean_conflicts: Vec<Value> = snap
        .selinux
        .as_ref()
        .map(|s| {
            s.boolean_conflicts
                .iter()
                .map(Value::from_serialize)
                .collect()
        })
        .unwrap_or_default();
    let selinux_booleans: Vec<Value> = snap
        .selinux
        .as_ref()
        .map(|s| {
            s.boolean_overrides
                .iter()
                .map(Value::from_serialize)
                .collect()
        })
        .unwrap_or_default();
    // § 4: each rule as the command the Containerfile emits or the reason it
    // emits none, read from the one helper all three consumers read. The
    // emitted state is on every row because this is a decision surface: a
    // row shown with no command and no reason reads as "this will be added",
    // which is the inverse of the truth for a row the build refuses.
    let selinux_fcontexts: Vec<Value> = selinux::fcontext_summaries(snap)
        .iter()
        .map(|row| {
            Value::from_serialize(serde_json::json!({
                "rule": selinux::summary_label(&row.rule),
                "disposition": selinux::summary_disposition(row),
                "command": selinux::summary_command(row).unwrap_or_default(),
            }))
        })
        .collect();
    let security_count = selinux_modules.len()
        + selinux_disabled_modules.len()
        + selinux_booleans.len()
        + selinux_boolean_conflicts.len()
        + selinux_fcontexts.len();
    let security_state = section_state(InspectorId::Selinux, &snap.completeness);
    let security_state_str = match security_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };
    let security_extra_badge = snap
        .selinux
        .as_ref()
        .map(|s| s.mode.booted_summary())
        .unwrap_or_default();

    // ── Scheduled Tasks section data (conditional) ──────────────
    let has_scheduled = snap.scheduled_tasks.is_some();
    // A carried crontab has no reason of its own, so its note takes the cell.
    let cron_reason = |job: &CronJob| {
        reason_sentence(&job.disposition, &no_escape)
            .or_else(|| Some(catalog::sentence(&missing_account_note(snap, job)?)))
    };
    let cron_jobs: Vec<Value> = snap
        .scheduled_tasks
        .as_ref()
        .map(|st| {
            st.cron_jobs
                .iter()
                .map(|j| {
                    Value::from_serialize(serde_json::json!({
                        "path": j.path,
                        "source": j.source,
                        "decision": decision_word(&j.disposition),
                        "reason": cron_reason(j),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let systemd_timers: Vec<Value> = snap
        .scheduled_tasks
        .as_ref()
        .map(|st| {
            st.systemd_timers
                .iter()
                .map(|t| {
                    Value::from_serialize(serde_json::json!({
                        "name": t.name,
                        "on_calendar": t.on_calendar,
                        "description": t.description,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let at_jobs: Vec<Value> = snap
        .scheduled_tasks
        .as_ref()
        .map(|st| {
            st.at_jobs
                .iter()
                .map(|a| {
                    Value::from_serialize(serde_json::json!({
                        "file": a.file,
                        "command": a.command,
                        "user": a.user,
                        "decision": decision_word(&a.disposition),
                        "reason": reason_sentence(&a.disposition, &no_escape),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let sched_count = cron_jobs.len() + systemd_timers.len() + at_jobs.len();
    let has_sched_reasons = snap.scheduled_tasks.as_ref().is_some_and(|st| {
        st.cron_jobs.iter().any(|j| cron_reason(j).is_some())
            || st
                .at_jobs
                .iter()
                .any(|a| reason_sentence(&a.disposition, &no_escape).is_some())
    });
    let sched_state = section_state(InspectorId::ScheduledTasks, &snap.completeness);
    let sched_state_str = match sched_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // ── Non-RPM Software section data (conditional) ───────────
    let has_nonrpm = snap.non_rpm_software.is_some();
    let nonrpm_items: Vec<Value> = snap
        .non_rpm_software
        .as_ref()
        .map(|n| {
            n.items
                .iter()
                .map(|item| {
                    Value::from_serialize(serde_json::json!({
                        "name": item.name,
                        "path": item.path,
                        "method": item.method,
                        "confidence": item.confidence,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let nonrpm_count = nonrpm_items.len();
    let nonrpm_state = section_state(InspectorId::NonRpmSoftware, &snap.completeness);
    let nonrpm_state_str = match nonrpm_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // ── Users & Groups section data (conditional) ─────────────
    // SECURITY: Only whitelisted fields are projected into the template
    // context. password_hash and ssh_keys content are EXCLUDED.
    let has_users = snap.users_groups.is_some();
    // The uid and gid shown are the ones the creation lines write: a
    // fleet's selected ids (convergence spec § 6.10). A user the image
    // creates in a primary group the base holds has the base's gid.
    let delivery = super::users::DirectoryNames::of(snap);
    // Only the scan writes the HTML report, and a scan proves no upload.
    let in_image = ContainerfileUserPlan::from_snapshot(snap, &VerifiedUploads::new());
    let users_list: Vec<Value> = snap
        .users_groups
        .as_ref()
        .map(|ug| {
            ug.users
                .iter()
                .filter_map(|v| {
                    serde_json::from_value::<UserGroupDecision>(v.clone())
                        .ok()
                        .map(|u| (u, delivery.delivered_ids(v)))
                })
                .filter(|(u, _)| u.disposition.is_included())
                .map(|(u, (uid, gid))| {
                    let gid = in_image
                        .base_primary_gid(snap, &u.name)
                        .map(u64::from)
                        .or(gid);
                    Value::from_serialize(serde_json::json!({
                        "name": u.name,
                        "uid": super::users::id_text(uid),
                        "gid": super::users::id_text(gid),
                        "shell": u.shell,
                        "home": u.home,
                        "classification": u.classification,
                        "has_sudo": u.has_sudo.unwrap_or(false),
                        "ssh_key_count": u.ssh_key_count.unwrap_or(0),
                        "groups": u.supplementary_groups.as_deref().unwrap_or(&[]).join(", "),
                        "password_status": format!("{:?}", u.password_choice),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let users_count = users_list.len();
    let local_user_delivery = match snap.users_groups.as_ref().map(|ug| ug.local_user_delivery) {
        Some(LocalUserDelivery::Image) => "image",
        _ => "provisioning",
    };
    // The same plan-derived notices the Markdown audit states, each said
    // once.
    let credentials = credentials_in_image(snap);
    let preserved_hash_notice = credentials.hashes.then_some(PRESERVED_HASH_NOTICE);
    let kept_keys_notice = credentials.keys.then_some(KEPT_KEYS_NOTICE);
    // The ownership notice: the rows the Markdown audit lists, from the
    // same plan (spec § 5.8). Host text arrives through `literal_text`
    // and is escaped again by the autoescape.
    // Only the scan writes the HTML report, and a scan proves no upload.
    let ownership_notice = Value::from_serialize(
        super::ownership_notice::OwnershipNotice::from_snapshot(snap, &VerifiedUploads::new())
            .html(),
    );
    let machine_state = Value::from_serialize(machine_state_json(snap));
    let users_state = section_state(InspectorId::UsersGroups, &snap.completeness);
    let users_state_str = match users_state {
        SectionState::Normal => "normal",
        SectionState::Degraded => "degraded",
        SectionState::Failed => "failed",
    };

    // ── Warnings section data (always rendered) ───────────────
    let warnings_list: Vec<Value> = snap
        .warnings
        .iter()
        .map(|w| {
            Value::from_serialize(serde_json::json!({
                "inspector": w.inspector,
                "message": w.message,
            }))
        })
        .collect();

    // ── Redactions section data (always rendered) ─────────────
    let redaction_summary = finding_counts.summary();
    let in_place_summary = in_place.map(|c| c.summary());
    let nothing_found_note = super::findings::NOTHING_FOUND;
    let redaction_skipped_note = super::sensitivity::redaction_skipped_note(snap);
    let sensitivity_banners = Value::from_serialize(super::sensitivity::sensitivity_banners(snap));

    // System type — use serde name for human-readable display
    let system_type = serde_json::to_string(&snap.system_type)
        .unwrap_or_default()
        .trim_matches('"')
        .to_string();

    // Baseline ref from target_image identity (not BaselineData)
    let baseline_ref = snap.target_image.image_ref.clone();

    // Baseline details for the baseline info panel
    let baseline_digest = snap.baseline.image_digest.clone();

    let baseline_strategy = match snap.target_image.strategy {
        inspectah_core::baseline::ResolutionStrategy::CliOverride => "CLI override",
        inspectah_core::baseline::ResolutionStrategy::UniversalBlue => "Universal Blue",
        inspectah_core::baseline::ResolutionStrategy::BootcStatus => "bootc status",
        inspectah_core::baseline::ResolutionStrategy::FedoraAtomicDesktop => {
            "Fedora Atomic Desktop"
        }
        inspectah_core::baseline::ResolutionStrategy::OsRelease => "os-release",
    }
    .to_string();

    // Host count for aggregate snapshots
    let host_count = snap
        .aggregate_meta
        .as_ref()
        .map(|fm| fm.host_count as i64)
        .unwrap_or(0);

    // ── Aggregate data (conditional on aggregate_meta) ─────────
    let is_aggregate = snap.aggregate_meta.is_some();
    let aggregate_label = snap
        .aggregate_meta
        .as_ref()
        .map(|f| f.label.clone())
        .unwrap_or_default();
    let aggregate_host_count = snap
        .aggregate_meta
        .as_ref()
        .map(|f| f.host_count)
        .unwrap_or(0);
    let aggregate_hostnames: Vec<Value> = snap
        .aggregate_meta
        .as_ref()
        .map(|f| {
            f.hostnames
                .iter()
                .map(|h| Value::from(h.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let aggregate_target_agreement = snap
        .aggregate_meta
        .as_ref()
        .map(|f| {
            inspectah_core::types::aggregate::TargetAgreement::of(
                f.baseline_provisional,
                &snap.target_image.strategy,
            )
            .word()
        })
        .unwrap_or_default();
    let aggregate_leaf_authority_hosts = snap
        .rpm
        .as_ref()
        .and_then(|r| r.leaf_authority_hosts)
        .unwrap_or(0);
    let aggregate_leaf_total_hosts = snap
        .rpm
        .as_ref()
        .and_then(|r| r.leaf_total_hosts)
        .unwrap_or(0);
    let aggregate_leaf_partial = aggregate_leaf_total_hosts > 0
        && aggregate_leaf_authority_hosts < aggregate_leaf_total_hosts;

    let aggregate_variant_conflict_count = snap.rpm_repo_conflicts.len();
    let aggregate_section_coverage: Vec<Value> = snap
        .aggregate_meta
        .as_ref()
        .map(|f| {
            f.section_host_counts
                .iter()
                .map(|(section, count)| {
                    Value::from_serialize(serde_json::json!({
                        "section": section,
                        "count": count,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    // ── Section group counts ────────────────────────────────────
    let group_packages_count = pkg_count;
    let group_sysconfig_count = config_count + kernelboot_count + security_count;
    let group_sysconfig_advisory = config_advisory_count;
    let group_services_count = svc_count + sched_count;
    let group_services_advisory = svc_advisory_count;
    let group_identity_count = users_count;
    let group_storage_count = storage_count;
    let group_software_count = nonrpm_count;
    let group_network_count = network_count;

    let tmpl = env
        .get_template("report/base.html")
        .expect("base template must exist at inspectah-pipeline/templates/report/base.html");

    let failed_val = Value::from(failed_sections);
    let degraded_val = Value::from(degraded_sections);

    let summary_cards_val = Value::from(summary_cards);
    let toc_entries_val = Value::from(toc_entries);

    let packages_val = Value::from(packages);
    let version_changes_val = Value::from(version_changes);
    let config_files_val = Value::from(config_files);
    let services_val = Value::from(services);
    let unit_files_val = Value::from(unit_files);
    let svc_advisories_val = Value::from(svc_advisories);
    let storage_items_val = Value::from(storage_items);
    let selinux_modules_val = Value::from(selinux_modules);
    let selinux_booleans_val = Value::from(selinux_booleans);
    let selinux_disabled_modules_val = Value::from(selinux_disabled_modules);
    let selinux_boolean_conflicts_val = Value::from(selinux_boolean_conflicts);
    let selinux_fcontexts_val = Value::from(selinux_fcontexts);
    let cron_jobs_val = Value::from(cron_jobs);
    let systemd_timers_val = Value::from(systemd_timers);
    let at_jobs_val = Value::from(at_jobs);
    let network_connections_val = Value::from(network_connections);
    let firewall_zones_val = Value::from(firewall_zones);
    let firewall_direct_rules_val = Value::from(firewall_direct_rules);
    let static_routes_val = Value::from(static_routes);
    let ip_routes_val = Value::from(ip_routes);
    let ip_rules_val = Value::from(ip_rules);
    let hosts_additions_val = Value::from(hosts_additions);
    let proxy_entries_val = Value::from(proxy_entries);
    let nonrpm_items_val = Value::from(nonrpm_items);
    let users_list_val = Value::from(users_list);
    let warnings_list_val = Value::from(warnings_list);

    tmpl.render(context! {
        os_name,
        hostname,
        warning_count,
        failed_sections => failed_val,
        degraded_sections => degraded_val,
        completeness_reason,
        sensitivity_banners,
        summary_cards => summary_cards_val,
        toc_entries => toc_entries_val,
        system_type,
        baseline_ref,
        baseline_digest,
        baseline_strategy,
        host_count,
        // Aggregate (conditional)
        is_aggregate,
        aggregate_label,
        aggregate_host_count,
        aggregate_hostnames => Value::from(aggregate_hostnames),
        aggregate_target_agreement,
        aggregate_leaf_authority_hosts,
        aggregate_leaf_total_hosts,
        aggregate_leaf_partial,
        aggregate_variant_conflict_count,
        aggregate_section_coverage => Value::from(aggregate_section_coverage),
        fleet_advisories => Value::from(fleet_advisories),
        packages => packages_val,
        pkg_count,
        has_pkg_reasons,
        pkg_state => pkg_state_str,
        version_changes => version_changes_val,
        config_files => config_files_val,
        config_count,
        config_advisory_count,
        config_state => config_state_str,
        config_conflict_count,
        machine_state,
        has_config_packages,
        has_config_reasons,
        tmpfiles_owners,
        tmpfiles_owner_remedy => super::tmpfiles_accounts::remedy_text(),
        services => services_val,
        svc_count,
        svc_advisory_count,
        has_svc_reasons,
        unit_files => unit_files_val,
        has_unit_file_reasons,
        svc_advisories => svc_advisories_val,
        svc_state => svc_state_str,
        svc_extra_badge,
        // Storage (conditional)
        has_storage,
        storage_items => storage_items_val,
        storage_count,
        storage_state => storage_state_str,
        var_data_note,
        // Network (conditional)
        has_network,
        network_connections => network_connections_val,
        firewall_zones => firewall_zones_val,
        firewall_direct_rules => firewall_direct_rules_val,
        static_routes => static_routes_val,
        ip_routes => ip_routes_val,
        ip_rules => ip_rules_val,
        hosts_additions => hosts_additions_val,
        resolv_provenance,
        proxy_entries => proxy_entries_val,
        network_count,
        network_state => network_state_str,
        has_ifcfg,
        ifcfg_note,
        // Kernel & Boot (always rendered)
        kernel_cmdline,
        tuned,
        sysctl,
        kernelboot_count,
        kernelboot_state => kernelboot_state_str,
        // Security & Access Control (conditional)
        has_security,
        selinux_mode,
        fips_mode,
        selinux_modules => selinux_modules_val,
        selinux_booleans => selinux_booleans_val,
        selinux_disabled_modules => selinux_disabled_modules_val,
        selinux_boolean_conflicts => selinux_boolean_conflicts_val,
        selinux_fcontexts => selinux_fcontexts_val,
        security_count,
        security_state => security_state_str,
        security_extra_badge,
        // Scheduled Tasks (conditional)
        has_scheduled,
        cron_jobs => cron_jobs_val,
        systemd_timers => systemd_timers_val,
        at_jobs => at_jobs_val,
        sched_count,
        sched_state => sched_state_str,
        has_sched_reasons,
        // Non-RPM Software (conditional)
        has_nonrpm,
        nonrpm_items => nonrpm_items_val,
        nonrpm_count,
        nonrpm_state => nonrpm_state_str,
        // Users & Groups (conditional)
        has_users,
        users_list => users_list_val,
        users_count,
        local_user_delivery,
        preserved_hash_notice,
        kept_keys_notice,
        ownership_notice,
        users_state => users_state_str,
        // Warnings (always rendered)
        warnings_list => warnings_list_val,
        // Redactions (always rendered)
        redaction_summary,
        in_place_summary,
        nothing_found_note,
        redactions_is_number,
        redactions_shown,
        redactions_state,
        redaction_skipped_note,
        // Section group counts
        group_packages_count,
        group_sysconfig_count,
        group_sysconfig_advisory,
        group_services_count,
        group_services_advisory,
        group_identity_count,
        group_storage_count,
        group_software_count,
        group_network_count,
        patternfly_css => PF_CSS,
        report_css => REPORT_CSS,
        report_js => REPORT_JS,
        filter_data_json => safe_json,
    })
    .unwrap_or_else(|e| format!("<!-- Template error: {e} -->"))
}

/// The machine-state files left out of the image and what a deployed
/// machine owes for them, as the audit report states both. Host text goes
/// through `literal_text`, and the template escapes it again.
fn machine_state_json(snap: &InspectionSnapshot) -> serde_json::Value {
    use super::machine_state::{
        PROVISIONING_TITLE, TABLE_COLUMNS, TABLE_TITLE, provisioning_report, table_rows,
    };
    let literal = |values: &[&str]| -> Vec<String> {
        values.iter().map(|value| literal_text(value)).collect()
    };
    let rows: Vec<serde_json::Value> = table_rows(snap)
        .iter()
        .map(|row| {
            serde_json::json!({
                "path": literal_text(row.path),
                "reason": row.reason,
                "notice": row.notice,
                "file": row.file,
            })
        })
        .collect();
    let provisioning = provisioning_report(snap).map(|report| {
        let steps: Vec<serde_json::Value> = report
            .steps
            .iter()
            .map(|(step, paths)| {
                serde_json::json!({ "command": step.command(), "paths": literal(paths) })
            })
            .collect();
        let mut kernel_arguments_lead = Vec::new();
        push_copy_runs(&mut kernel_arguments_lead, &report.kernel_arguments_lead);
        let kernel_arguments: Vec<String> = report
            .kernel_arguments
            .iter()
            .map(|argument| literal_text(argument))
            .collect();
        serde_json::json!({
            "title": PROVISIONING_TITLE,
            "steps_lead": report.steps_lead,
            "steps": steps,
            "kernel_arguments_lead": kernel_arguments_lead,
            "kernel_arguments": kernel_arguments,
            "automatic": report.automatic,
        })
    });
    serde_json::json!({
        "title": TABLE_TITLE,
        "columns": TABLE_COLUMNS,
        "rows": rows,
        "provisioning": provisioning,
    })
}

// ── Sysctl block (spec § 5.5) ────────────────────────────────────────
//
// `kernel.html` states what the audit's `#### Sysctl` block states, from
// the same `sysctl_report` and the same copy. Each sentence reaches the
// template as runs of text, and the template prints every run through
// MiniJinja's HTML autoescape, never marked safe: a run is either copy or
// a host value, and `code` runs print inside `<code>`. A value is first
// escaped as the audit escapes it (`md_literal::literal_text`).

/// What fills a `{hole}` of a sysctl copy template.
enum Hole<'a> {
    /// A host value: a code run of its literal text, escaped by the template.
    Value(&'a str),
    /// Fixed copy, such as the vendor line's verb.
    Copy(&'a str),
}

/// One run of sysctl text for the template.
fn sysctl_run(text: &str, code: bool) -> serde_json::Value {
    serde_json::json!({ "text": text, "code": code })
}

/// A host value as a run: the audit's literal text (line breaks as
/// `\u{..}`), in a code run, or the plain `(empty)` the audit prints for
/// an empty value.
fn value_run(value: &str) -> serde_json::Value {
    sysctl_run(&literal_text(value), !value.is_empty())
}

/// Copy text as runs: the copy's Markdown code spans (`` `x` ``) become
/// code runs, the rest plain runs.
fn push_copy_runs(runs: &mut Vec<serde_json::Value>, copy: &str) {
    for (i, part) in copy.split('`').enumerate() {
        if !part.is_empty() {
            runs.push(sysctl_run(part, i % 2 == 1));
        }
    }
}

/// A copy template with its `{hole}`s filled, as runs: the HTML
/// counterpart of [`super::sysctl_report::fill`], which fills in one pass
/// and refuses an unfilled or unclosed hole the same way.
fn sysctl_runs(template: &str, holes: &[(&str, Hole<'_>)]) -> Vec<serde_json::Value> {
    let mut runs = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        push_copy_runs(&mut runs, &rest[..open]);
        let after = &rest[open + 1..];
        let close = after
            .find('}')
            .expect("every hole in a sysctl copy template is closed");
        let name = &after[..close];
        match holes
            .iter()
            .find(|(hole, _)| *hole == name)
            .map(|(_, fill)| fill)
            .unwrap_or_else(|| panic!("sysctl copy template hole `{name}` has no value"))
        {
            Hole::Value(value) => runs.push(value_run(value)),
            Hole::Copy(copy) => push_copy_runs(&mut runs, copy),
        }
        rest = &after[close + 1..];
    }
    push_copy_runs(&mut runs, rest);
    runs
}

/// `<path>:<line>` of a sysctl line, as the audit writes it.
fn sysctl_line_ref_text(at: &SysctlLineRef) -> String {
    format!("{}/{}:{}", at.dir.path(), at.name, at.line_no)
}

/// The Kernel & Boot count: the `Resolved` settings, 0 for an `Unknown`
/// explanation, an unavailable one or an aggregate (spec § 5.5).
fn resolved_sysctl_count(report: &SysctlReport) -> usize {
    match report {
        SysctlReport::Host(host) => match &host.explanation {
            SysctlExplanation::Resolved(settings) => settings.len(),
            SysctlExplanation::Unknown(_) => 0,
        },
        SysctlReport::Aggregate | SysctlReport::Unavailable { .. } => 0,
    }
}

/// A row's decision as the reports' tables show it beside its reason.
fn decision_word(disposition: &Disposition) -> &'static str {
    if disposition.is_included() {
        "Included"
    } else {
        "Excluded"
    }
}

/// The `sysctl` context of `kernel.html`.
fn sysctl_context(snap: &InspectionSnapshot, report: &SysctlReport) -> Value {
    let json = match report {
        SysctlReport::Aggregate => serde_json::json!({
            "kind": "aggregate",
            "line": sysctl_runs(AGGREGATE_LINE, &[]),
            "files": super::sysctl_report::fleet_sysctl_rows(snap)
                .iter()
                .map(|row| serde_json::json!({
                    "path": row.path,
                    "decision": decision_word(&row.disposition),
                    "reason": reason_sentence(&row.disposition, &no_escape),
                }))
                .collect::<Vec<_>>(),
        }),
        SysctlReport::Unavailable { reason } => serde_json::json!({
            "kind": "unavailable",
            "line": sysctl_runs(
                &format!("{UNAVAILABLE_LINE} {UNAVAILABLE_TAIL}"),
                &[("reason", Hole::Value(reason))],
            ),
        }),
        SysctlReport::Host(host) => sysctl_host_context(snap, host),
    };
    Value::from_serialize(json)
}

/// Items 1 to 6 of a host's explanation.
fn sysctl_host_context(snap: &InspectionSnapshot, host: &SysctlHostReport) -> serde_json::Value {
    let (settings, unknown_lines) = match &host.explanation {
        SysctlExplanation::Resolved(settings) => (
            settings
                .iter()
                .map(|setting| sysctl_row(snap, setting))
                .collect(),
            Vec::new(),
        ),
        SysctlExplanation::Unknown(inputs) => (
            Vec::new(),
            inputs.iter().map(unknown_input_runs).collect::<Vec<_>>(),
        ),
    };
    let resolved = matches!(host.explanation, SysctlExplanation::Resolved(_));

    let mut drift_intro = sysctl_runs(DRIFT_INTRO, &[]);
    if let Some(profile) = &host.tuned_active {
        push_copy_runs(&mut drift_intro, " ");
        drift_intro.extend(sysctl_runs(
            TUNED_ACTIVE_LINE,
            &[("profile", Hole::Value(profile))],
        ));
    }
    let drift_lines: Vec<Vec<serde_json::Value>> = host
        .drift
        .iter()
        .map(|drift| {
            sysctl_runs(
                DRIFT_LINE,
                &[
                    ("key", Hole::Value(drift.key.as_str())),
                    ("runtime", Hole::Value(&drift.runtime)),
                    ("file_value", Hole::Value(&drift.file_value)),
                    ("source", Hole::Value(&sysctl_line_ref_text(&drift.from))),
                ],
            )
        })
        .collect();

    let as_written_lines: Vec<Vec<serde_json::Value>> = host
        .as_written
        .iter()
        .map(|line| match line {
            AsWritten::GlobAssign { at, pattern, value } => sysctl_runs(
                AS_WRITTEN_GLOB_ASSIGN_LINE,
                &[
                    ("at", Hole::Value(&sysctl_line_ref_text(at))),
                    ("pattern", Hole::Value(pattern)),
                    ("value", Hole::Value(value)),
                ],
            ),
            AsWritten::GlobExclude { at, pattern } => sysctl_runs(
                AS_WRITTEN_GLOB_EXCLUDE_LINE,
                &[
                    ("at", Hole::Value(&sysctl_line_ref_text(at))),
                    ("pattern", Hole::Value(pattern)),
                ],
            ),
            AsWritten::Unparsed { at, text } => sysctl_runs(
                AS_WRITTEN_UNPARSED_LINE,
                &[
                    ("at", Hole::Value(&sysctl_line_ref_text(at))),
                    ("text", Hole::Value(text)),
                ],
            ),
        })
        .collect();

    serde_json::json!({
        "kind": "host",
        "trust_line": sysctl_runs(TRUST_LINE, &[]),
        "resolved": resolved,
        "settings": settings,
        "unknown_intro": sysctl_runs(UNKNOWN_INTRO, &[]),
        "unknown_lines": unknown_lines,
        "drift_label": DRIFT_LABEL,
        "drift_intro": drift_intro,
        "drift_lines": drift_lines,
        "vendor_label": VENDOR_LABEL,
        "vendor_lines": host.vendor_replacements.iter().map(|line| {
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
            sysctl_runs(
                template,
                &[
                    ("admin", Hole::Value(&format!("{}/{name}", SysctlDir::Etc.path()))),
                    ("verb", Hole::Copy(verb)),
                    ("vendor", Hole::Value(&format!("{}/{name}", SysctlDir::UsrLib.path()))),
                ],
            )
        }).collect::<Vec<_>>(),
        "not_carried_label": NOT_CARRIED_LABEL,
        "not_carried_lines": host.not_carried.iter().map(not_carried_runs).collect::<Vec<_>>(),
        "as_written_label": AS_WRITTEN_LABEL,
        "as_written_lines": as_written_lines,
    })
}

/// One row of the settings table: key, file value, runtime value and
/// source, each as runs.
fn sysctl_row(
    snap: &InspectionSnapshot,
    setting: &inspectah_core::types::sysctl::SysctlSetting,
) -> serde_json::Value {
    let (file_value, runtime, from) = match &setting.outcome {
        SysctlOutcome::Writes {
            value,
            from,
            runtime,
        } => (
            vec![value_run(value)],
            match runtime {
                RuntimeObservation::Matches => vec![sysctl_run(RUNTIME_SAME, false)],
                RuntimeObservation::NotExposed => vec![sysctl_run(RUNTIME_NOT_EXPOSED, false)],
                RuntimeObservation::Differs { runtime } => vec![value_run(runtime)],
            },
            from,
        ),
        SysctlOutcome::Cancelled { by, runtime } => (
            vec![sysctl_run(FILE_NOT_WRITTEN, false)],
            match runtime {
                Some(runtime) => vec![value_run(runtime)],
                None => vec![sysctl_run(RUNTIME_NOT_EXPOSED, false)],
            },
            by,
        ),
    };
    let mut source = vec![value_run(&sysctl_line_ref_text(from))];
    if let Some(target) = line_link_target(snap, from) {
        push_copy_runs(&mut source, " ");
        source.extend(sysctl_runs(LINK_NOTE, &[("target", Hole::Value(&target))]));
    }
    serde_json::json!({
        "key": [value_run(setting.key.as_str())],
        "file_value": file_value,
        "runtime": runtime,
        "source": source,
    })
}

/// Item 2, `Unknown`: one line per input inspectah does not know.
fn unknown_input_runs(input: &UnknownInput) -> Vec<serde_json::Value> {
    match input {
        UnknownInput::OutsideLink { file, target } => sysctl_runs(
            OUTSIDE_LINK_LINE,
            &[
                ("path", Hole::Value(&file.path())),
                ("target", Hole::Value(target)),
            ],
        ),
        UnknownInput::RedactedFile { file } => {
            sysctl_runs(REDACTED_FILE_LINE, &[("path", Hole::Value(&file.path()))])
        }
        UnknownInput::WithheldFile { file } => sysctl_runs(
            super::sysctl_report::WITHHELD_FILE_LINE,
            &[("path", Hole::Value(&file.path()))],
        ),
        UnknownInput::RedactedRuntime { key } => {
            sysctl_runs(REDACTED_RUNTIME_LINE, &[("key", Hole::Value(key.as_str()))])
        }
    }
}

/// Item 5: a file the image does not get, with the reason, worded as the
/// audit words it.
fn not_carried_runs(file: &NotCarried) -> Vec<serde_json::Value> {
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
    let mut holes = vec![("path", Hole::Value(path))];
    if let Some(config_path) = config_path {
        holes.push(("config_path", Hole::Value(config_path)));
    }
    // The refusal is the exporter's own fixed text, not host text.
    if let Some(reason) = &reason {
        holes.push(("reason", Hole::Copy(reason)));
    }
    sysctl_runs(template, &holes)
}

#[cfg(test)]
mod tests {
    /// A local module named `name` with a one-line CIL.
    fn local_module(name: &str) -> inspectah_core::types::selinux::LocalModule {
        inspectah_core::types::selinux::LocalModule {
            name: inspectah_core::types::selinux::ModuleName::try_from(name.to_string())
                .expect("a module name"),
            cil: format!("(type {name}_t)\n"),
            redacted: false,
            aggregate: None,
        }
    }

    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::types::rpm::{
        PackageEntry, PackageState, RpmSection, VersionChange, VersionChangeDirection,
    };
    use inspectah_core::types::units::{PresetDefault, UnitInventoryEntry, UnitState};
    use inspectah_core::types::{Disposition, ReportAdvisory};

    fn test_snapshot() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                version: "2.4.57".into(),
                release: "5.el9".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap
    }

    /// A modernization or cross-tree-symlink finding lives on the config
    /// entry's disposition, not in a table column. Rendering it as an
    /// ordinary config row states the opposite of what it means: that the
    /// file is a decision the user made about the image.
    #[test]
    fn config_advisory_renders_as_advisory_not_as_a_table_row() {
        use inspectah_core::types::AdvisoryType;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};

        const ADVISORY_PATH: &str = "/etc/init.d/legacy-app";
        const RATIONALE: &str = "sysvinit script — port to a systemd unit";
        const ACTIONABLE_PATH: &str = "/etc/httpd/conf/httpd.conf";

        let mut snap = test_snapshot();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                ConfigFileEntry {
                    path: ADVISORY_PATH.into(),
                    disposition: Disposition::Informational {
                        advisory: Some(ReportAdvisory::new(AdvisoryType::Modernization, RATIONALE)),
                    },
                    ..Default::default()
                },
                ConfigFileEntry {
                    path: ACTIONABLE_PATH.into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
        });

        // minijinja escapes `/` in HTML text nodes, so paths never appear
        // literally in the rendered output.
        let escaped = |path: &str| path.replace('/', "&#x2f;");

        let html = render_report(&snap, &RenderContext { target: None });

        let config_section = html
            .split_once(r#"<details id="config-files">"#)
            .and_then(|(_, rest)| rest.split_once("</details>"))
            .map(|(body, _)| body)
            .expect("config section must render");
        let advisory_list = config_section
            .split_once(r#"<div class="advisory-list""#)
            .map(|(_, rest)| rest)
            .expect("config section must render an advisory list");

        assert!(
            advisory_list.contains(&escaped(ADVISORY_PATH)),
            "modernization advisory must render in the config advisory list: {config_section}"
        );
        assert!(
            advisory_list.contains(RATIONALE),
            "config advisory must carry its rationale: {config_section}"
        );
        assert!(
            !config_section.contains(&format!("<td>{}</td>", escaped(ADVISORY_PATH))),
            "an advisory is not an include decision and must not render as a \
             config table row: {config_section}"
        );
        assert!(
            config_section.contains(&format!("<td>{}</td>", escaped(ACTIONABLE_PATH))),
            "actionable config entries must still render as table rows: {config_section}"
        );
        // group.html renders "[N actionable, M advisories]" only when the
        // group's advisory count is non-zero.
        assert!(
            html.contains("[1 actionable, 1 advisories]"),
            "System Configuration group badge must count the config advisory: {html}"
        );
    }

    #[test]
    fn test_report_html_renders_with_doctype() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.starts_with("<!DOCTYPE html>"));
    }

    #[test]
    fn test_report_html_contains_csp() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.contains("Content-Security-Policy"));
        assert!(html.contains("default-src 'none'"));
    }

    #[test]
    fn test_report_html_no_external_urls() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains("http://"),
            "report must not contain http:// URLs"
        );
        assert!(
            !html.contains("https://"),
            "report must not contain https:// URLs"
        );
    }

    #[test]
    fn test_report_html_contains_patternfly() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("--pf-t--global"),
            "must contain PF design tokens"
        );
    }

    #[test]
    fn test_report_html_escapes_values() {
        let mut snap = test_snapshot();
        snap.rpm.as_mut().unwrap().packages_added[0].name = "<script>alert(1)</script>".into();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains("<script>alert"),
            "must escape snapshot values"
        );
    }

    #[test]
    fn test_report_failed_section_shows_in_completeness_banner() {
        use inspectah_core::types::completeness::{Completeness, InspectorId};
        let mut snap = test_snapshot();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![],
            reason: "permission denied".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"<div class="completeness-banner">"#),
            "must render completeness banner element for incomplete snapshot"
        );
        assert!(
            html.contains("Failed:"),
            "banner must label failed sections"
        );
        assert!(
            html.contains("Configuration Files"),
            "banner must name the failed section"
        );
    }

    #[test]
    fn test_report_degraded_section_shows_in_completeness_banner() {
        use inspectah_core::types::completeness::{Completeness, InspectorId};
        let mut snap = test_snapshot();
        snap.completeness = Completeness::Partial {
            degraded_sections: vec![InspectorId::Units],
            reason: "partial timeout".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"<div class="completeness-banner">"#),
            "must render completeness banner element for partial snapshot"
        );
        assert!(
            html.contains("Degraded:"),
            "banner must label degraded sections"
        );
        assert!(
            html.contains("Unit State Changes"),
            "banner must name the degraded section"
        );
    }

    #[test]
    fn test_report_completeness_banner_shows_reason() {
        use inspectah_core::types::completeness::{Completeness, InspectorId};
        let mut snap = test_snapshot();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![InspectorId::Units],
            reason: "permission denied reading shadow file".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"<div class="completeness-banner">"#),
            "must render completeness banner element"
        );
        assert!(
            html.contains("permission denied reading shadow file"),
            "must show reason text"
        );
        assert!(
            html.contains("Configuration Files"),
            "must show failed section name"
        );
        assert!(
            html.contains("Unit State Changes"),
            "must show degraded section name"
        );
    }

    #[test]
    fn test_report_complete_has_no_banner() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"<div class="completeness-banner">"#),
            "complete report must not render completeness banner element"
        );
    }

    #[test]
    fn test_report_source_info_bar() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"<div class="source-info">"#),
            "must render source info bar element"
        );
    }

    #[test]
    fn test_report_warnings_not_in_summary_cards() {
        let mut snap = test_snapshot();
        snap.warnings = vec![inspectah_core::types::warnings::Warning {
            inspector: "test".into(),
            message: "test warning".into(),
            severity: None,
            extra: Default::default(),
        }];
        let html = render_report(&snap, &RenderContext { target: None });
        // Cards section should not contain "Warnings" as a card title
        let cards_section = html
            .split(r#"class="report-cards">"#)
            .nth(1)
            .and_then(|rest| rest.split("</div>").next())
            .unwrap_or("");
        assert!(
            !cards_section.contains(">Warnings<"),
            "summary cards must not include Warnings — shown in header badge"
        );
        // But the TOC should contain "Warnings"
        let toc_section = html
            .split(r#"class="report-toc""#)
            .nth(1)
            .and_then(|rest| rest.split("</nav>").next())
            .unwrap_or("");
        assert!(
            toc_section.contains("Warnings"),
            "TOC must include Warnings entry"
        );
    }

    #[test]
    fn test_report_summary_cards_rendered() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"class="report-cards">"#),
            "report must contain summary cards grid"
        );
        // Should contain Packages card with count
        assert!(
            html.contains(">Packages<"),
            "summary cards must include Packages section"
        );
    }

    #[test]
    fn test_report_toc_rendered() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"class="report-toc""#),
            "report must contain TOC navigation bar"
        );
        assert!(
            html.contains(r##"href="#packages""##),
            "TOC must contain anchor link to packages"
        );
    }

    #[test]
    fn test_report_failed_section_shows_na_in_cards() {
        let mut snap = test_snapshot();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![],
            reason: "permission denied".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        // The card for Config Files should show "n/a" (minijinja escapes
        // the slash to &#x2f; in HTML output — that's correct behavior).
        assert!(
            html.contains("n&#x2f;a") || html.contains("n/a"),
            "failed section card must show n/a for count"
        );
        // The card should have the text-failed class
        assert!(
            html.contains("text-failed"),
            "failed section card must have text-failed class"
        );
    }

    #[test]
    fn test_report_header_contains_warning_count() {
        let mut snap = test_snapshot();
        snap.warnings
            .push(inspectah_core::types::warnings::Warning {
                inspector: "test".into(),
                message: "test warning".into(),
                severity: None,
                extra: Default::default(),
            });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.contains("1 warning"), "header must show warning count");
    }

    // -----------------------------------------------------------------------
    // Packages section tests (T7)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_contains_packages_section() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Packages"),
            "report must contain Packages section"
        );
        assert!(
            html.contains("httpd"),
            "packages table must contain package name"
        );
        assert!(
            html.contains("2.4.57"),
            "packages table must contain package version"
        );
    }

    #[test]
    fn test_report_empty_packages_shows_zero() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection::default());
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("(0)"),
            "empty packages section must show (0) badge"
        );
        assert!(
            html.contains("No packages added"),
            "empty packages section must show empty state message"
        );
    }

    #[test]
    fn test_report_packages_table_columns() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<th>Name</th>"),
            "table must have Name column"
        );
        assert!(
            html.contains("<th>Version</th>"),
            "table must have Version column"
        );
        assert!(
            html.contains("<th>Release</th>"),
            "table must have Release column"
        );
        assert!(
            html.contains("<th>Arch</th>"),
            "table must have Arch column"
        );
        assert!(
            html.contains("<th>Repo</th>"),
            "table must have Repo column"
        );
    }

    #[test]
    fn test_report_packages_shows_repo() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("appstream"),
            "packages table must show source repo"
        );
    }

    #[test]
    fn test_report_version_changes_rendered() {
        let mut snap = test_snapshot();
        snap.rpm.as_mut().unwrap().version_changes = vec![VersionChange {
            name: "openssl".into(),
            arch: "x86_64".into(),
            host_version: "3.0.8".into(),
            base_version: "3.0.7".into(),
            direction: VersionChangeDirection::Upgrade,
            ..Default::default()
        }];
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Version Changes"),
            "must render version changes sub-section"
        );
        assert!(
            html.contains("openssl"),
            "version changes must contain package name"
        );
        assert!(
            html.contains("3.0.8"),
            "version changes must contain host version"
        );
        assert!(
            html.contains("3.0.7"),
            "version changes must contain base version"
        );
    }

    #[test]
    fn test_report_no_version_changes_when_empty() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains("Version Changes"),
            "must not show version changes sub-section when empty"
        );
    }

    // -----------------------------------------------------------------------
    // Partial leaf authority in aggregate report
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_aggregate_partial_leaf_authority() {
        let mut snap = test_snapshot();
        snap.aggregate_meta = Some(inspectah_core::types::aggregate::AggregateSnapshotMeta {
            label: "web-tier".into(),
            host_count: 3,
            hostnames: vec!["a".into(), "b".into(), "c".into()],
            merged_at: "2026-06-09T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.rpm.as_mut().unwrap().leaf_authority_hosts = Some(2);
        snap.rpm.as_mut().unwrap().leaf_total_hosts = Some(3);

        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Leaf Classification"),
            "partial leaf authority must render Leaf Classification label"
        );
        assert!(
            html.contains("2/3 hosts"),
            "partial leaf authority must show host counts"
        );
    }

    // -----------------------------------------------------------------------
    // Baseline info panel tests (T7)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_baseline_panel_rendered() {
        let mut snap = test_snapshot();
        snap.target_image = inspectah_core::baseline::TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:9.4".into(),
            strategy: inspectah_core::baseline::ResolutionStrategy::BootcStatus,
        };
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:abc123".into(),
            packages: Default::default(),
            extracted_at: "2026-06-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Baseline Comparison"),
            "must render baseline info panel"
        );
        // minijinja auto-escapes / to &#x2f; in HTML output
        assert!(
            html.contains("registry.redhat.io&#x2f;rhel9&#x2f;rhel-bootc:9.4")
                || html.contains("registry.redhat.io/rhel9/rhel-bootc:9.4"),
            "must show target image ref"
        );
        assert!(html.contains("sha256:abc123"), "must show baseline digest");
        assert!(
            html.contains("bootc status"),
            "must show resolution strategy"
        );
    }

    #[test]
    fn test_report_packages_failed_state() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Rpm],
            degraded_sections: vec![],
            reason: "rpm db locked".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("data unavailable"),
            "failed packages section must show data unavailable badge"
        );
    }

    // -----------------------------------------------------------------------
    // Configuration Files section tests (T8)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_contains_config_section() {
        let mut snap = test_snapshot();
        snap.config = Some(inspectah_core::types::config::ConfigSection {
            withheld: Vec::new(),
            files: vec![inspectah_core::types::config::ConfigFileEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                kind: inspectah_core::types::config::ConfigFileKind::RpmOwnedModified,
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Configuration Files"),
            "report must contain Configuration Files section"
        );
        assert!(
            html.contains("httpd.conf"),
            "config table must contain file path"
        );
    }

    #[test]
    fn test_report_config_table_columns() {
        let mut snap = test_snapshot();
        snap.config = Some(inspectah_core::types::config::ConfigSection {
            withheld: Vec::new(),
            files: vec![inspectah_core::types::config::ConfigFileEntry {
                path: "/etc/sysctl.conf".into(),
                kind: inspectah_core::types::config::ConfigFileKind::Unowned,
                category: inspectah_core::types::config::ConfigCategory::Sysctl,
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<th>Path</th>"),
            "table must have Path column"
        );
        assert!(
            html.contains("<th>Kind</th>"),
            "table must have Kind column"
        );
        assert!(
            html.contains("<th>Category</th>"),
            "table must have Category column"
        );
        assert!(
            html.contains("sysctl"),
            "config table must show category value"
        );
    }

    #[test]
    fn test_report_config_shows_package_column_when_present() {
        let mut snap = test_snapshot();
        snap.config = Some(inspectah_core::types::config::ConfigSection {
            withheld: Vec::new(),
            files: vec![inspectah_core::types::config::ConfigFileEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                kind: inspectah_core::types::config::ConfigFileKind::RpmOwnedModified,
                package: Some("httpd".into()),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<th>Package</th>"),
            "table must have Package column when packages present"
        );
        assert!(html.contains(">httpd<"), "table must show package name");
    }

    #[test]
    fn test_report_empty_config_shows_empty_state() {
        let mut snap = test_snapshot();
        snap.config = Some(inspectah_core::types::config::ConfigSection {
            withheld: Vec::new(),
            files: vec![],
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("(0)"),
            "empty config section must show (0) badge"
        );
        assert!(
            html.contains("No configuration file changes detected"),
            "empty config section must show empty state message"
        );
    }

    #[test]
    fn test_report_config_failed_state() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![],
            reason: "permission denied".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        // The config section should show "data unavailable"
        assert!(
            html.contains("Configuration Files"),
            "failed config section must still have title"
        );
    }

    // -----------------------------------------------------------------------
    // Unit State Changes section tests (T8)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_contains_services_section() {
        let mut snap = test_snapshot();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit(
                        "firewalld.service".to_owned().try_into().unwrap(),
                        Some("firewalld".into()),
                    ),
                    inspectah_core::types::units::UnitState::Enabled,
                    Some(inspectah_core::types::units::PresetDefault::Disable),
                )
                .unwrap(),
            ],
            inventory: vec![UnitInventoryEntry {
                unit: "firewalld.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Enabled,
                preset: None,
            }],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Unit State Changes"),
            "report must contain Unit State Changes section"
        );
        assert!(
            html.contains("firewalld.service"),
            "services table must contain unit name"
        );
        assert!(
            html.contains("enabled"),
            "services table must show current state"
        );
    }

    #[test]
    fn test_report_services_table_columns() {
        let mut snap = test_snapshot();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![{
                let mut change = inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit(
                        "sshd.service".to_owned().try_into().unwrap(),
                        Some("openssh-server".into()),
                    ),
                    inspectah_core::types::units::UnitState::Disabled,
                    Some(inspectah_core::types::units::PresetDefault::Enable),
                )
                .unwrap();
                change.disposition = Disposition::excluded();
                change
            }],
            inventory: vec![UnitInventoryEntry {
                unit: "sshd.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Disabled,
                preset: None,
            }],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<th>Unit</th>"),
            "table must have Unit column"
        );
        assert!(
            html.contains("<th>Current State</th>"),
            "table must have Current State column"
        );
        assert!(
            html.contains("<th>Default State</th>"),
            "table must have Default State column"
        );
        assert!(
            html.contains("<th>Action</th>"),
            "table must have Action column"
        );
        assert!(
            html.contains("exclude"),
            "services table must show exclude for include=false"
        );
    }

    #[test]
    fn test_report_empty_services_shows_empty_state() {
        let mut snap = test_snapshot();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![],
            inventory: vec![],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("(0)"),
            "empty services section must show (0) badge"
        );
        assert!(
            html.contains("No service state changes detected"),
            "empty services section must show empty state message"
        );
    }

    #[test]
    fn test_report_services_extra_badge() {
        let mut snap = test_snapshot();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: vec![
                inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit("firewalld.service".to_owned().try_into().unwrap(), None),
                    inspectah_core::types::units::UnitState::Enabled,
                    Some(inspectah_core::types::units::PresetDefault::Disable),
                )
                .unwrap(),
                inspectah_core::types::units::UnitStateChange::new(
                    test_carried_unit("cups.service".to_owned().try_into().unwrap(), None),
                    inspectah_core::types::units::UnitState::Masked,
                    None,
                )
                .unwrap(),
            ],
            inventory: vec![UnitInventoryEntry {
                unit: "firewalld.service"
                    .to_owned()
                    .try_into()
                    .expect("valid unit name"),
                state: UnitState::Enabled,
                preset: None,
            }],
            drop_ins: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("1 enabled"),
            "extra badge must show enabled count"
        );
        assert!(
            html.contains("1 masked"),
            "extra badge must show masked count"
        );
    }

    // -----------------------------------------------------------------------
    // Storage section tests (T9)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_contains_storage_section() {
        let mut snap = test_snapshot();
        snap.storage = Some(inspectah_core::types::storage::StorageSection {
            fstab_entries: vec![inspectah_core::types::storage::FstabEntry {
                device: "/dev/sda1".into(),
                mount_point: "/boot".into(),
                fstype: "xfs".into(),
                options: "defaults".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Storage"),
            "report must contain Storage section"
        );
        assert!(
            html.contains("/dev/sda1") || html.contains("&#x2f;dev&#x2f;sda1"),
            "storage table must contain device"
        );
        assert!(
            html.contains("/boot") || html.contains("&#x2f;boot"),
            "storage table must contain mount point"
        );
        assert!(html.contains("xfs"), "storage table must contain fs type");
    }

    #[test]
    fn test_report_storage_table_columns() {
        let mut snap = test_snapshot();
        snap.storage = Some(inspectah_core::types::storage::StorageSection {
            fstab_entries: vec![inspectah_core::types::storage::FstabEntry {
                device: "/dev/sda1".into(),
                mount_point: "/boot".into(),
                fstype: "xfs".into(),
                options: "defaults".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<th>Device</th>"),
            "table must have Device column"
        );
        assert!(
            html.contains("<th>Mount Point</th>"),
            "table must have Mount Point column"
        );
        assert!(
            html.contains("<th>Type</th>"),
            "table must have Type column"
        );
        assert!(
            html.contains("<th>Options</th>"),
            "table must have Options column"
        );
    }

    #[test]
    fn test_report_storage_empty_shows_empty_state() {
        let mut snap = test_snapshot();
        snap.storage = Some(inspectah_core::types::storage::StorageSection::default());
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("No fstab entries detected"),
            "empty storage section must show empty state"
        );
    }

    #[test]
    fn test_report_absent_storage_not_rendered() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"id="storage""#),
            "absent storage section must not be rendered"
        );
    }

    // -----------------------------------------------------------------------
    // Kernel & Boot section tests (T9)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_contains_kernel_section() {
        let mut snap = test_snapshot();
        snap.kernel_boot = Some(inspectah_core::types::kernelboot::KernelBootSection {
            cmdline: "quiet crashkernel=auto".into(),
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Kernel &amp; Boot") || html.contains("Kernel & Boot"),
            "report must contain Kernel & Boot section"
        );
        assert!(
            html.contains("quiet crashkernel=auto"),
            "kernel section must show cmdline"
        );
    }

    /// A sysctl sentence as runs: copy code spans and host values are code
    /// runs, a value is one run whatever it holds, and a copy hole (the
    /// vendor verb) is plain text.
    #[test]
    fn sysctl_runs_split_copy_and_values() {
        let run = |text: &str, code: bool| serde_json::json!({ "text": text, "code": code });
        assert_eq!(
            sysctl_runs(
                "{path} links to {target}, outside `/etc`.",
                &[
                    ("path", Hole::Value("a`{target}`")),
                    ("target", Hole::Value("<b>")),
                ],
            ),
            [
                run("a`{target}`", true),
                run(" links to ", false),
                run("<b>", true),
                run(", outside ", false),
                run("/etc", true),
                run(".", false),
            ]
        );
        assert_eq!(
            sysctl_runs(
                "{admin} {verb} it",
                &[
                    ("admin", Hole::Value("x")),
                    ("verb", Hole::Copy("replaces"))
                ]
            ),
            [
                run("x", true),
                run(" ", false),
                run("replaces", false),
                run(" it", false),
            ]
        );
    }

    /// Spec § 5.5: every sysctl field reaches the HTML through MiniJinja's
    /// autoescape, so the template never marks one safe. The whole kernel
    /// template is checked: the `runs` macro the sysctl block prints
    /// through sits above the block's heading.
    #[test]
    fn sysctl_block_has_no_safe_filter() {
        let template = TEMPLATES
            .iter()
            .find(|(name, _)| *name == "report/kernel.html")
            .map(|(_, source)| *source)
            .expect("the kernel template is embedded");
        assert!(
            template.contains("<h4>Sysctl</h4>"),
            "the kernel template has a sysctl block"
        );
        let compact: String = template.split_whitespace().collect();
        assert!(
            !compact.contains("|safe"),
            "the kernel template marks a field safe: {template}"
        );
    }

    /// Kernel & Boot renders with no kernel/boot data, as the audit's
    /// does, because its sysctl block says why the explanation is missing.
    #[test]
    fn test_report_absent_kernel_states_why_sysctl_is_unavailable() {
        let snap = test_snapshot();
        assert!(snap.kernel_boot.is_none());
        let html = render_report(&snap, &RenderContext { target: None });
        let section = html
            .split_once(r#"<details id="kernel-boot">"#)
            .and_then(|(_, rest)| rest.split_once("</details>"))
            .map(|(section, _)| section)
            .expect("the Kernel & Boot section renders without kernel/boot data");
        assert!(
            section.contains("Sysctl explanation unavailable: "),
            "the sysctl block states why: {section}"
        );
        assert!(!section.contains("Kernel Command Line"), "{section}");
        assert!(
            !section.contains("failed-body"),
            "not a failed section: {section}"
        );
    }

    // -----------------------------------------------------------------------
    // Security & Access Control section tests (T9)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_contains_security_section() {
        let mut snap = test_snapshot();
        snap.selinux = Some(inspectah_core::types::selinux::SelinuxSection {
            mode: inspectah_core::types::selinux::SelinuxModes::Host(
                inspectah_core::types::selinux::HostSelinuxMode {
                    configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                    ..Default::default()
                },
            ),
            custom_modules: vec![local_module("myapp")],
            boolean_overrides: vec![inspectah_core::types::selinux::SelinuxBoolean {
                name: "httpd_can_network_connect".into(),
                value: true,
            }],
            fcontext_rules: vec![inspectah_core::types::selinux::FcontextRule::Label {
                spec: "/opt/app(/.*)?".into(),
                file_type: inspectah_core::types::selinux::FcontextFileType::All,
                context: inspectah_core::types::selinux::SelinuxContext {
                    user: "system_u".into(),
                    role: "object_r".into(),
                    type_: "httpd_sys_content_t".into(),
                    level: Some("s0".into()),
                },
                disposition: inspectah_core::types::Disposition::included(),
                aggregate: None,
                values: None,
            }],
            fips_mode: Some(false),
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Security &amp; Access Control")
                || html.contains("Security & Access Control"),
            "report must contain Security & Access Control section"
        );
        assert!(
            html.contains("enforcing"),
            "security section must show SELinux mode"
        );
        assert!(
            html.contains("myapp"),
            "security section must show custom module"
        );
        assert!(
            html.contains("httpd_can_network_connect"),
            "security section must show boolean override"
        );
    }

    /// Disabled modules and fleet boolean conflicts are listed, apart
    /// from the active modules and the agreed booleans.
    #[test]
    fn test_report_security_disabled_modules_and_conflicts() {
        use inspectah_core::types::selinux::{
            DisabledModule, ModuleOrigin, SelinuxBooleanConflict, SelinuxSection,
        };
        let mut snap = test_snapshot();
        snap.selinux = Some(SelinuxSection {
            mode: inspectah_core::types::selinux::SelinuxModes::Host(
                inspectah_core::types::selinux::HostSelinuxMode {
                    configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                    ..Default::default()
                },
            ),
            disabled_modules: vec![DisabledModule {
                name: "oldapp".into(),
                origin: ModuleOrigin::Local,
            }],
            boolean_conflicts: vec![SelinuxBooleanConflict {
                name: "httpd_can_network_connect".into(),
                on_hosts: vec!["host-a".into()],
                off_hosts: vec!["host-b".into()],
            }],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.contains("Modules Disabled with semodule -d"), "{html}");
        assert!(html.contains("oldapp (custom module)"), "{html}");
        assert!(
            html.contains("Booleans Set Differently Across Hosts (not carried)"),
            "{html}"
        );
        assert!(html.contains("host-a") && html.contains("host-b"), "{html}");
    }

    #[test]
    fn test_report_security_fips_enabled() {
        let mut snap = test_snapshot();
        snap.selinux = Some(inspectah_core::types::selinux::SelinuxSection {
            mode: inspectah_core::types::selinux::SelinuxModes::Host(
                inspectah_core::types::selinux::HostSelinuxMode {
                    configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                    ..Default::default()
                },
            ),
            fips_mode: Some(true),
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        // Should show "enabled" somewhere in the FIPS row
        assert!(
            html.contains("enabled"),
            "security section must show FIPS enabled"
        );
    }

    /// A fleet none of whose hosts had a SELinux section still has one,
    /// naming its hosts; nothing in it was read, so the report shows it as
    /// a fleet with no section: no security section, no FIPS state, a zero
    /// count.
    #[test]
    fn an_unread_fleet_has_no_security_section() {
        use inspectah_core::aggregate::merge::{ClassPaths, merge_selinux_sections};
        let mut snap = test_snapshot();
        let absent = render_report(&snap, &RenderContext { target: None });
        snap.selinux = merge_selinux_sections(
            vec![None, None],
            2,
            &["a".to_string(), "b".to_string()],
            &ClassPaths::default(),
        );
        assert!(snap.selinux.is_some(), "the merge keeps the hosts");

        let html = render_report(&snap, &RenderContext { target: None });

        assert!(!html.contains(r#"id="security""#), "{html}");
        assert!(!html.contains("FIPS"), "{html}");
        assert_eq!(html, absent, "rendered as a fleet with no section");
    }

    #[test]
    fn test_report_absent_security_not_rendered() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"id="security""#),
            "absent security section must not be rendered"
        );
    }

    #[test]
    fn test_report_security_extra_badge_shows_mode() {
        let mut snap = test_snapshot();
        snap.selinux = Some(inspectah_core::types::selinux::SelinuxSection {
            mode: inspectah_core::types::selinux::SelinuxModes::Host(
                inspectah_core::types::selinux::HostSelinuxMode {
                    configured: Some(inspectah_core::types::selinux::SelinuxMode::Permissive),
                    ..Default::default()
                },
            ),
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("permissive"),
            "security extra badge must show SELinux mode"
        );
    }

    // -----------------------------------------------------------------------
    // Failed-conditional section tests (T9 — proof #16)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_failed_conditional_section_renders() {
        let mut snap = InspectionSnapshot::new();
        // Storage is absent (None) but in failed_sections
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Storage],
            degraded_sections: vec![],
            reason: "storage inspector failed".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Storage"),
            "failed section must be rendered even when data absent"
        );
        assert!(
            html.contains("data unavailable"),
            "failed section shows data unavailable"
        );
    }

    #[test]
    fn test_report_absent_conditional_section_not_rendered() {
        let snap = InspectionSnapshot::new();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"id="storage""#),
            "absent section must not be rendered"
        );
    }

    #[test]
    fn test_report_failed_kernel_renders() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::KernelBoot],
            degraded_sections: vec![],
            reason: "kernel inspector failed".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Kernel"),
            "failed kernel section must be rendered"
        );
        assert!(
            html.contains("data unavailable"),
            "failed kernel section shows data unavailable"
        );
        let section = html
            .split_once(r#"<details id="kernel-boot">"#)
            .and_then(|(_, rest)| rest.split_once("</details>"))
            .map(|(section, _)| section)
            .expect("a Kernel & Boot section");
        assert!(
            section.contains("Data collection failed for this section."),
            "the generic failed body stays: {section}"
        );
        assert!(
            section.contains("Sysctl explanation unavailable: "),
            "the sysctl block still states why: {section}"
        );
    }

    #[test]
    fn test_report_failed_security_renders() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Selinux],
            degraded_sections: vec![],
            reason: "selinux inspector failed".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Security"),
            "failed security section must be rendered"
        );
        assert!(
            html.contains("data unavailable"),
            "failed security section shows data unavailable"
        );
    }

    // -----------------------------------------------------------------------
    // Scheduled Tasks section tests (T10)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_scheduled_tasks_renders_with_data() {
        use inspectah_core::types::scheduled::{CronJob, ScheduledTaskSection, SystemdTimer};
        let mut snap = test_snapshot();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: vec![CronJob {
                path: "/etc/cron.d/backup".into(),
                source: "file".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            systemd_timers: vec![SystemdTimer {
                name: "logrotate.timer".into(),
                on_calendar: "daily".into(),
                description: "Rotate logs".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Scheduled Tasks"),
            "must render Scheduled Tasks section heading"
        );
        assert!(
            html.contains("/etc/cron.d/backup")
                || html.contains("&#x2f;etc&#x2f;cron.d&#x2f;backup"),
            "must render cron job path"
        );
        assert!(
            html.contains("logrotate.timer"),
            "must render systemd timer name"
        );
        assert!(html.contains("(2)"), "badge must show total count 2");
    }

    #[test]
    fn test_report_scheduled_tasks_hidden_when_absent() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"id="scheduled-tasks""#),
            "scheduled tasks section must not render when data is absent"
        );
    }

    // -----------------------------------------------------------------------
    // Non-RPM Software section tests (T10)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_nonrpm_renders_with_data() {
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        let mut snap = test_snapshot();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/bin".into(),
                name: "custom-app".into(),
                method: "binary".into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Non-RPM Software"),
            "must render Non-RPM Software section heading"
        );
        assert!(html.contains("custom-app"), "must render non-RPM item name");
        assert!(
            html.contains("/opt/app/bin") || html.contains("&#x2f;opt&#x2f;app&#x2f;bin"),
            "must render non-RPM item path"
        );
    }

    #[test]
    fn test_report_nonrpm_hidden_when_absent() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"id="nonrpm""#),
            "non-RPM section must not render when data is absent"
        );
    }

    // -----------------------------------------------------------------------
    // Warnings section tests (T10)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_warnings_always_renders() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"id="warnings""#),
            "warnings section must always render even with 0 warnings"
        );
        assert!(
            html.contains("No warnings"),
            "empty warnings section must show empty state"
        );
    }

    #[test]
    fn test_report_warnings_renders_with_data() {
        let mut snap = test_snapshot();
        snap.warnings = vec![inspectah_core::types::warnings::Warning {
            inspector: "config".into(),
            message: "Found orphaned config file".into(),
            severity: None,
            extra: Default::default(),
        }];
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Found orphaned config file"),
            "must render warning message"
        );
        assert!(
            html.contains("report-section--warning"),
            "warnings section must have warning class"
        );
    }

    // -----------------------------------------------------------------------
    // Redactions section tests (T10)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_redactions_always_renders() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r#"id="redactions""#),
            "redactions section must always render"
        );
        assert!(
            html.contains("secrets-review.md"),
            "redactions section must point to secrets-review.md"
        );
    }

    #[test]
    fn test_report_redactions_shows_count() {
        use inspectah_core::types::redaction::{DetectionMethod, RedactionFinding, RedactionKind};
        let mut snap = test_snapshot();
        snap.redactions = vec![
            RedactionFinding {
                path: "/etc/shadow".into(),
                source: "file".into(),
                kind: RedactionKind::Excluded,
                pattern: String::new(),
                remediation: String::new(),
                line: None,
                replacement: None,
                detection_method: DetectionMethod::Pattern,
                confidence: None,
                finding_kind: None,
            },
            RedactionFinding {
                path: "/etc/pki/key.pem".into(),
                source: "file".into(),
                kind: RedactionKind::Excluded,
                pattern: String::new(),
                remediation: String::new(),
                line: None,
                replacement: None,
                detection_method: DetectionMethod::Pattern,
                confidence: None,
                finding_kind: None,
            },
        ];
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("2 left out of the image. See secrets-review.md"),
            "redactions must show count of redacted items"
        );
    }

    // -----------------------------------------------------------------------
    // Failed section rendering for T10 sections
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_failed_scheduled_renders() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::ScheduledTasks],
            degraded_sections: vec![],
            reason: "scheduled tasks inspector failed".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Scheduled Tasks"),
            "failed scheduled tasks section must be rendered"
        );
        assert!(
            html.contains("data unavailable"),
            "failed scheduled tasks section shows data unavailable"
        );
    }

    #[test]
    fn test_report_failed_nonrpm_renders() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::NonRpmSoftware],
            degraded_sections: vec![],
            reason: "non-rpm inspector failed".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Non-RPM Software"),
            "failed non-RPM section must be rendered"
        );
        assert!(
            html.contains("data unavailable"),
            "failed non-RPM section shows data unavailable"
        );
    }

    // -----------------------------------------------------------------------
    // Users & Groups section tests (T11)
    // -----------------------------------------------------------------------

    fn users_snapshot() -> InspectionSnapshot {
        let mut snap = test_snapshot();
        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection {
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
                "ssh_key_count": 2,
                "supplementary_groups": ["wheel", "docker"]
            })],
            ..Default::default()
        });
        snap
    }

    #[test]
    fn test_report_users_excludes_password_hash() {
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection {
            users: vec![serde_json::json!({
                "name": "alice",
                "uid": 1000,
                "gid": 1000,
                "shell": "/bin/bash",
                "home": "/home/alice",
                "disposition": {"kind": "decided", "include": true, "edited": false},
                "classification": "interactive",
                "password_choice": "preserve",
                "password_hash": "$6$secret_hash_value",
                "ssh_keys": ["ssh-ed25519 AAAA_secret_key_content"]
            })],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.contains("alice"), "user name should appear");
        assert!(
            !html.contains("secret_hash_value"),
            "password_hash must not appear in HTML"
        );
        assert!(
            !html.contains("secret_key_content"),
            "ssh_keys content must not appear in HTML"
        );
    }

    #[test]
    fn test_report_contains_users_section() {
        let snap = users_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Users &amp; Groups") || html.contains("Users & Groups"),
            "report must contain Users & Groups section"
        );
        assert!(html.contains("alice"), "users table must contain user name");
    }

    #[test]
    fn test_report_users_table_columns() {
        let snap = users_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<th>Name</th>"),
            "table must have Name column"
        );
        assert!(html.contains("<th>UID</th>"), "table must have UID column");
        assert!(html.contains("<th>GID</th>"), "table must have GID column");
        assert!(
            html.contains("<th>Shell</th>"),
            "table must have Shell column"
        );
        assert!(
            html.contains("<th>Home</th>"),
            "table must have Home column"
        );
        assert!(
            html.contains("<th>Classification</th>"),
            "table must have Classification column"
        );
        assert!(
            html.contains("<th>Sudo</th>"),
            "table must have Sudo column"
        );
        assert!(
            html.contains("<th>SSH Keys</th>"),
            "table must have SSH Keys column"
        );
        assert!(
            html.contains("<th>Groups</th>"),
            "table must have Groups column"
        );
    }

    #[test]
    fn test_report_users_shows_field_values() {
        let snap = users_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("interactive"),
            "must show classification value"
        );
        assert!(
            html.contains("wheel, docker"),
            "must show supplementary groups"
        );
        assert!(
            html.contains(">yes<"),
            "must show sudo=yes for has_sudo=true"
        );
    }

    #[test]
    fn test_report_users_filters_excluded() {
        let mut snap = test_snapshot();
        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection {
            users: vec![
                serde_json::json!({
                    "name": "included_user",
                    "uid": 1000, "gid": 1000,
                    "shell": "/bin/bash", "home": "/home/included",
                    "disposition": {"kind": "decided", "include": true, "edited": false},
                    "classification": "interactive",
                    "password_choice": "none"
                }),
                serde_json::json!({
                    "name": "excluded_user",
                    "uid": 1001, "gid": 1001,
                    "shell": "/sbin/nologin", "home": "/home/excluded",
                    "disposition": {"kind": "decided", "include": false, "edited": false},
                    "classification": "system",
                    "password_choice": "none"
                }),
            ],
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.contains("included_user"), "included user must appear");
        assert!(
            !html.contains("excluded_user"),
            "excluded user must not appear in rendered HTML"
        );
    }

    #[test]
    fn test_report_users_states_the_delivery() {
        let mut snap = users_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Local user delivery: Provisioning."),
            "{html}"
        );
        snap.users_groups.as_mut().unwrap().local_user_delivery = LocalUserDelivery::Image;
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(html.contains("Local user delivery: Image."), "{html}");
        assert!(html.contains("not recommended for production"), "{html}");
    }

    #[test]
    fn test_report_users_empty_shows_empty_state() {
        let mut snap = test_snapshot();
        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection::default());
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("No user accounts detected"),
            "empty users section must show empty state message"
        );
    }

    #[test]
    fn test_report_users_absent_not_rendered() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains(r#"id="users-groups""#),
            "absent users section must not be rendered"
        );
    }

    #[test]
    fn test_report_failed_users_renders() {
        let mut snap = InspectionSnapshot::new();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::UsersGroups],
            degraded_sections: vec![],
            reason: "users inspector failed".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Users"),
            "failed users section must be rendered"
        );
        assert!(
            html.contains("data unavailable"),
            "failed users section shows data unavailable"
        );
    }

    // -----------------------------------------------------------------------
    // Aggregate Summary tests (T12)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_aggregate_summary_rendered() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use std::collections::BTreeMap;

        let mut snap = test_snapshot();
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "web-servers".into(),
            host_count: 5,
            hostnames: vec![
                "host-a".into(),
                "host-b".into(),
                "host-c".into(),
                "host-d".into(),
                "host-e".into(),
            ],
            merged_at: "2026-06-01T12:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::from([("config".into(), 5usize), ("rpm".into(), 5)]),
            hosts: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Aggregate Overview"),
            "must render aggregate summary heading"
        );
        assert!(html.contains("web-servers"), "must show aggregate label");
        assert!(html.contains("host-a"), "must show hostname in list");
        assert!(
            html.contains("unanimous"),
            "must show unanimous when baseline_provisional is false"
        );
        assert!(
            html.contains("Section Coverage"),
            "must show section coverage table"
        );
    }

    #[test]
    fn test_report_aggregate_summary_provisional_baseline() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use std::collections::BTreeMap;

        let mut snap = test_snapshot();
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "mixed-aggregate".into(),
            host_count: 3,
            hostnames: vec!["a".into(), "b".into(), "c".into()],
            merged_at: "2026-06-01T12:00:00Z".into(),
            baseline_provisional: true,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("provisional"),
            "must show provisional when baseline_provisional is true"
        );
    }

    /// A target the operator chose reads as chosen, not as the hosts
    /// agreeing.
    #[test]
    fn test_report_aggregate_summary_chosen_baseline() {
        use inspectah_core::baseline::{ResolutionStrategy, TargetImageIdentity};
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        use std::collections::BTreeMap;

        let mut snap = test_snapshot();
        snap.target_image = TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:latest".into(),
            strategy: ResolutionStrategy::CliOverride,
        };
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "chosen-aggregate".into(),
            host_count: 2,
            hostnames: vec!["a".into(), "b".into()],
            merged_at: "2026-06-01T12:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        });
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("<dd>chosen by the operator</dd>"),
            "must show chosen when the operator chose the target"
        );
        assert!(
            !html.contains("unanimous"),
            "a chosen target is not unanimous"
        );
    }

    #[test]
    fn test_report_aggregate_summary_not_rendered_for_single_host() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains("Aggregate Overview"),
            "aggregate summary must not render for single-host snapshot"
        );
    }

    #[test]
    fn test_report_aggregate_variant_conflicts_shown() {
        use inspectah_core::types::aggregate::{AggregateSnapshotMeta, RepoSourceEntry};
        use std::collections::BTreeMap;

        let mut snap = test_snapshot();
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "conflict-aggregate".into(),
            host_count: 3,
            hostnames: vec!["a".into(), "b".into(), "c".into()],
            merged_at: "2026-06-01T12:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: BTreeMap::new(),
            hosts: Vec::new(),
        });
        snap.rpm_repo_conflicts.insert(
            "nginx.x86_64".into(),
            vec![
                RepoSourceEntry {
                    repo: "epel".into(),
                    host_count: 2,
                },
                RepoSourceEntry {
                    repo: "appstream".into(),
                    host_count: 1,
                },
            ],
        );
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Version Conflicts"),
            "must show version conflicts label when conflicts exist"
        );
    }

    // -----------------------------------------------------------------------
    // Incomplete Sections tests (T12)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_incomplete_sections_rendered() {
        let mut snap = test_snapshot();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![InspectorId::Units],
            reason: "mixed failures".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains("Incomplete Sections"),
            "must render incomplete sections heading"
        );
        assert!(
            html.contains("Failed (no data collected)"),
            "must show failed sub-heading"
        );
        assert!(
            html.contains("Degraded (partial data collected)"),
            "must show degraded sub-heading"
        );
        assert!(
            html.contains("mixed failures"),
            "must show completeness reason"
        );
    }

    #[test]
    fn test_report_incomplete_sections_has_anchor_links() {
        let mut snap = test_snapshot();
        snap.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Storage],
            degraded_sections: vec![],
            reason: "storage timeout".into(),
        };
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            html.contains(r##"href="#storage""##),
            "incomplete section must have anchor link to storage section"
        );
    }

    #[test]
    fn test_report_incomplete_sections_not_rendered_when_complete() {
        let snap = test_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });
        assert!(
            !html.contains("Incomplete Sections"),
            "incomplete sections must not render for complete snapshot"
        );
    }

    // -----------------------------------------------------------------------
    // Section parity test (T13 — spec proof #1)
    // -----------------------------------------------------------------------

    /// Build a snapshot with every section populated so all sections render.
    fn fully_populated_snapshot() -> InspectionSnapshot {
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
        use inspectah_core::types::redaction::{DetectionMethod, RedactionFinding, RedactionKind};
        use inspectah_core::types::scheduled::{CronJob, ScheduledTaskSection};
        use inspectah_core::types::selinux::SelinuxSection;
        use inspectah_core::types::storage::{FstabEntry, StorageSection};
        use inspectah_core::types::units::{UnitSection, UnitState, UnitStateChange};
        use inspectah_core::types::warnings::Warning;

        let mut snap = InspectionSnapshot::new();

        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                version: "2.4.57".into(),
                release: "5.el9".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: "/etc/sysconfig/network".into(),
                content: "NETWORKING=yes".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });

        snap.units = Some(UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit("httpd.service".to_owned().try_into().unwrap(), None),
                    UnitState::Enabled,
                    None,
                )
                .unwrap(),
            ],
            ..Default::default()
        });

        snap.storage = Some(StorageSection {
            fstab_entries: vec![FstabEntry {
                device: "/dev/sda1".into(),
                mount_point: "/boot".into(),
                fstype: "xfs".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        snap.kernel_boot = Some(KernelBootSection::default());

        snap.selinux = Some(SelinuxSection {
            mode: inspectah_core::types::selinux::SelinuxModes::Host(
                inspectah_core::types::selinux::HostSelinuxMode {
                    configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                    ..Default::default()
                },
            ),
            // This host's FIPS state was read, as off.
            fips_mode: Some(false),
            ..Default::default()
        });

        snap.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: vec![CronJob {
                path: "/etc/cron.d/backup".into(),
                source: "file".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });

        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/usr/local/bin/node".into(),
                name: "node".into(),
                method: "path".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });

        snap.users_groups = Some(inspectah_core::types::users::UserGroupSection {
            users: vec![serde_json::json!({
                "name": "testuser",
                "uid": 1000,
                "gid": 1000,
                "shell": "/bin/bash",
                "home": "/home/testuser",
                "disposition": {"kind": "decided", "include": true, "edited": false},
                "classification": "interactive",
                "password_choice": "preserve"
            })],
            ..Default::default()
        });

        snap.warnings = vec![Warning {
            inspector: "config".into(),
            message: "test warning".into(),
            ..Default::default()
        }];

        snap.redactions = vec![RedactionFinding {
            path: "/etc/shadow".into(),
            source: "config".into(),
            kind: RedactionKind::Excluded,
            pattern: "password_hash".into(),
            remediation: String::new(),
            line: None,
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: None,
            finding_kind: None,
        }];

        snap
    }

    #[test]
    fn test_section_parity_with_audit_report() {
        let snap = fully_populated_snapshot();

        let md = crate::render::audit::render_audit(&snap, &Default::default());
        let html = render_report(&snap, &RenderContext { target: None });

        // Extract markdown ## headings (top-level sections only)
        let md_headings: Vec<&str> = md
            .lines()
            .filter(|l| l.starts_with("## "))
            .map(|l| l.trim_start_matches("## "))
            .collect();

        // Extract HTML <details id="..."> IDs (section macro output)
        let re = regex::Regex::new(r#"<details id="([^"]+)">"#).unwrap();
        let html_ids: Vec<String> = re.captures_iter(&html).map(|c| c[1].to_string()).collect();

        // Parity table: markdown GROUP heading → HTML section ID.
        // Markdown uses grouped architecture (h2 = groups, h3 = sections).
        // HTML uses flat sections. Map group names to their section IDs.
        let expected_mappings = vec![
            ("Packages", "packages"),
            ("System Configuration", "config-files"), // Group contains config, kernel, selinux
            ("Services & Scheduling", "units"),       // Group contains units, scheduled_tasks
            ("Users & Identity", "users-groups"),
            ("Storage", "storage"),
            ("Software & Files", "nonrpm"),
            ("Redactions", "redactions"),
            ("Warnings", "warnings"),
        ];

        for (md_heading, html_id) in &expected_mappings {
            // Use starts_with because some headings include a count suffix,
            // e.g. "Users & Groups (1)".
            assert!(
                md_headings.iter().any(|h| h.starts_with(md_heading)),
                "markdown missing section: {md_heading}"
            );
            assert!(
                html_ids.contains(&html_id.to_string()),
                "HTML missing section ID: {html_id}"
            );
        }
    }

    /// The units table filter: the input's `data-section`, the table's
    /// `data-filterable` and the filter data key `report.js` derives from
    /// `data-section` must be one string, or typing in the box hides
    /// nothing. The input renders from ten rows up.
    #[test]
    fn units_filter_keys_agree_across_input_table_and_data() {
        const ROWS: usize = 10;
        let mut snap = test_snapshot();
        snap.units = Some(inspectah_core::types::units::UnitSection {
            state_changes: (0..ROWS)
                .map(|i| {
                    inspectah_core::types::units::UnitStateChange::new(
                        test_carried_unit(format!("unit{i}.service").try_into().unwrap(), None),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap()
                })
                .collect(),
            ..Default::default()
        });
        let html = render_report(&snap, &RenderContext { target: None });

        let attr = |marker: &str| -> String {
            let rest = html
                .split_once(marker)
                .unwrap_or_else(|| panic!("{marker} must render"))
                .1;
            rest.split_once('"').unwrap().0.to_string()
        };
        let section = attr(r#"id="filter-units" data-section=""#);
        assert_eq!(section, "units");
        assert!(
            html.contains(&format!(r#"data-filterable="{section}""#)),
            "the units table must carry data-filterable=\"{section}\""
        );
        assert!(html.contains(r#"<label for="filter-units">Filter Units</label>"#));

        // `report.js` maps `data-section` to its JSON key by replacing `-`
        // with `_`; `units` has no special case.
        let json_key = section.replace('-', "_");
        let blob = html
            .split_once(r#"id="report-filter-data">"#)
            .and_then(|(_, rest)| rest.split_once("</script>"))
            .map(|(json, _)| json)
            .expect("filter data must render");
        let filter: serde_json::Value = serde_json::from_str(blob).expect("filter data is JSON");
        assert_eq!(
            filter[&json_key].as_array().map(Vec::len),
            Some(ROWS),
            "filter data key {json_key:?} must hold one entry per row: {filter}"
        );
    }

    /// `report.js` matches a filter query against each value as the page
    /// displays it, so it escapes the characters `comment::needs_escape`
    /// lists. It holds that set as `HIDDEN_RANGES`, code point ranges; this
    /// fails when the two differ. The filter's behavior is tested under
    /// Node (`tests/js/report_filter.test.mjs`).
    #[test]
    fn report_js_hidden_ranges_match_needs_escape() {
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for cp in (0..=u32::from(char::MAX))
            .filter_map(char::from_u32)
            .filter(|&c| crate::render::comment::needs_escape(c))
            .map(u32::from)
        {
            match ranges.last_mut() {
                Some((_, end)) if *end + 1 == cp => *end = cp,
                _ => ranges.push((cp, cp)),
            }
        }
        let expected = ranges
            .iter()
            .map(|(start, end)| format!("[{start:#x},{end:#x}]"))
            .collect::<Vec<_>>()
            .join(",");
        let declared: String = REPORT_JS
            .split_once("var HIDDEN_RANGES = [")
            .and_then(|(_, rest)| rest.split_once("];"))
            .map(|(body, _)| body)
            .expect("report.js must declare `var HIDDEN_RANGES = [...];`")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert_eq!(
            declared, expected,
            "report.js HIDDEN_RANGES must list the needs_escape set"
        );
    }

    // -----------------------------------------------------------------------
    // Structure snapshot test (T13 — spec proof #11)
    // -----------------------------------------------------------------------

    #[test]
    fn test_report_html_structure_snapshot() {
        let snap = fully_populated_snapshot();
        let html = render_report(&snap, &RenderContext { target: None });

        // Replace vendored CSS, custom CSS, JS, and DTO JSON with
        // placeholders so the snapshot is stable across asset changes.
        let mut stable = html
            .replace(PF_CSS, "/* PF_CSS_PLACEHOLDER */")
            .replace(REPORT_CSS, "/* REPORT_CSS_PLACEHOLDER */")
            .replace(REPORT_JS, "/* REPORT_JS_PLACEHOLDER */");

        // Replace the filter-data JSON blob (changes with snapshot content)
        if let Some(start) = stable.find(r#"id="report-filter-data">"#) {
            let json_start = start + r#"id="report-filter-data">"#.len();
            if let Some(end) = stable[json_start..].find("</script>") {
                let end_abs = json_start + end;
                stable.replace_range(json_start..end_abs, "/* FILTER_DATA_PLACEHOLDER */");
            }
        }

        insta::assert_snapshot!(stable);
    }

    // -----------------------------------------------------------------------
    // Machine-state files left out
    // -----------------------------------------------------------------------

    /// What a browser shows of `html`: no tags, entities read, one space
    /// between words.
    fn shown_text(html: &str) -> String {
        let mut text = String::new();
        let mut in_tag = false;
        for c in html.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        let text = [
            ("&#x2f;", "/"),
            ("&#x27;", "'"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&amp;", "&"),
        ]
        .iter()
        .fold(text, |t, (entity, c)| t.replace(entity, c));
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// An SSH host key, a whole `.env` file under `/opt` that holds a
    /// private key, a hostname whose text the snapshot has, and a redacted
    /// kernel argument.
    fn machine_state_snapshot() -> InspectionSnapshot {
        use inspectah_core::defaults::reasons::DefaultReason;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_core::types::machine_state::{
            CarriableMember, MachineStateMember, WithheldConfigEntry,
        };
        let withheld = |path: &str, member| WithheldConfigEntry {
            path: path.into(),
            kind: ConfigFileKind::Unowned,
            package: None,
            member,
            mode: Some(0o600),
            size: Some(505),
            aggregate: None,
        };
        let cmdline = "ro rd.iscsi.password=REDACTED_PASSWORD_1";
        let (argument_tallies, argument_order) =
            crate::defaults::host_argument_rows(cmdline, "web01");
        let mut snap = test_snapshot();
        snap.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/hostname".into(),
                content: "secret-host-name\n".into(),
                disposition: Disposition::decided(
                    false,
                    Some(DefaultReason::MachineState {
                        member: CarriableMember::Hostname,
                    }),
                ),
                ..Default::default()
            }],
            withheld: vec![
                withheld("/etc/app/<b>.env", MachineStateMember::PrivateKeyFile),
                withheld("/etc/ssh/ssh_host_rsa_key", MachineStateMember::SshHostKey),
            ],
        });
        snap.kernel_boot = Some(KernelBootSection {
            cmdline: cmdline.into(),
            argument_tallies,
            argument_order,
            ..Default::default()
        });
        snap
    }

    fn config_section_of(snap: &InspectionSnapshot) -> String {
        render_report(snap, &RenderContext { target: None })
            .split_once(r#"<details id="config-files">"#)
            .and_then(|(_, rest)| rest.split_once("</details>"))
            .map(|(body, _)| body.to_string())
            .expect("the configuration section")
    }

    /// Every line of the audit's table and provisioning steps is in the
    /// HTML report, in order, whether the section has files, or its data
    /// was not collected.
    #[test]
    fn the_html_report_lists_the_machine_state_the_audit_lists() {
        let mut failed = machine_state_snapshot();
        failed.completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Config],
            degraded_sections: vec![],
            reason: "config".into(),
        };
        for snap in [machine_state_snapshot(), failed] {
            let section = config_section_of(&snap);
            let text = shown_text(&section);
            let audit: Vec<String> = super::super::machine_state::audit_table(&snap)
                .into_iter()
                .chain(super::super::machine_state::provisioning_markdown(&snap))
                .filter(|l| !l.is_empty() && !l.starts_with("|--"))
                .map(|l| {
                    let plain = l.replace(['`', '|'], " ");
                    let plain = plain.trim_start_matches(['#', '-', ' ']);
                    plain.split_whitespace().collect::<Vec<_>>().join(" ")
                })
                // A code span leaves its spaces behind: "`x`:" is "x :".
                .map(|l| l.replace(" :", ":").replace(" ,", ","))
                .collect();
            assert_eq!(audit.len(), 11, "{audit:#?}");
            let mut rest = text.as_str();
            for line in &audit {
                let at = rest
                    .find(line.as_str())
                    .unwrap_or_else(|| panic!("no {line:?} in order in {text}"));
                rest = &rest[at + line.len()..];
            }
            assert!(section.contains("&lt;b&gt;.env</code>"), "{section}");
            assert!(!section.contains("secret-host-name"), "{section}");
            assert!(!section.contains("REDACTED"), "{section}");
        }
    }

    /// A failed section is muted, but these facts are complete, so they
    /// are in the one part of it that the style sheet leaves alone.
    #[test]
    fn a_failed_section_does_not_dim_the_machine_state() {
        let failed = |mut snap: InspectionSnapshot| {
            snap.completeness = Completeness::Incomplete {
                failed_sections: vec![InspectorId::Config],
                degraded_sections: vec![],
                reason: "config".into(),
            };
            snap
        };
        let wrapper_of = |snap: &InspectionSnapshot| {
            let html = render_report(snap, &RenderContext { target: None });
            let (before, _) = html
                .split_once(r#"<details id="config-files">"#)
                .expect("the configuration section");
            before[before.rfind("<div").expect("its wrapper")..].to_string()
        };

        let snap = failed(machine_state_snapshot());
        assert!(
            wrapper_of(&snap).contains("report-section--failed report-section--failed-with-facts"),
            "{}",
            wrapper_of(&snap)
        );
        let section = config_section_of(&snap);
        let (muted, facts) = section
            .split_once(r#"<div class="failed-facts">"#)
            .expect("the part that is not muted");
        assert!(muted.contains(r#"<p class="failed-body">"#), "{muted}");
        for heading in ["Machine state", "Provisioning steps"] {
            assert!(!muted.contains(heading), "{muted}");
            assert!(facts.contains(heading), "{facts}");
        }

        let nothing_found = failed(test_snapshot());
        assert!(wrapper_of(&nothing_found).contains(r#"report-section--failed""#));
        assert!(!config_section_of(&nothing_found).contains("failed-facts"));
    }

    #[test]
    fn nothing_left_out_as_machine_state_adds_nothing() {
        let section = config_section_of(&test_snapshot());
        assert!(!section.contains("Machine state"), "{section}");
        assert!(!section.contains("Provisioning steps"), "{section}");
    }
}
