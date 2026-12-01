//! The fleet notices on each surface (spec § 10): the ownership and
//! account advisories in the audit report, the accounts whose ids differ
//! (audit report, Containerfile comment, warning line), and the hosts'
//! own changes the image does not carry (warning line, audit report).
//!
//! Every sentence comes from the catalog, rendered from the typed values
//! in [`inspectah_core::aggregate::notices`], with each host value escaped
//! for its surface. Only paths, account names, ids and host names are
//! printed, never content (§ 6.9). A single host has none of them.

use inspectah_core::aggregate::notices::{
    self, AccountNamespace, FleetNotice, HostChange, HostChangeReason,
};
use inspectah_core::catalog;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::ownership::OwnershipSection;

use super::advisory::catalog_label;
use super::comment::escape_comment_text;
use super::md_literal::{md_code, md_code_cell};
use crate::export_warning::{ExportWarning, header_value};

/// Most account lines the warnings carry before one line counts the rest:
/// each line states the consequence in full, and the warnings ride in a
/// response header that must stay small. The audit report lists all.
pub const ACCOUNT_WARNINGS_MAX: usize = 3;

/// Most bytes of one host value (a path, a host name, an account name) in
/// a warning line.
const HEADER_VALUE_MAX: usize = 64;

/// The audit report's heading for the ownership advisories and the
/// account listing.
const OWNERSHIP_TITLE: &str = "Fleet Ownership and Accounts";

/// The audit report's heading for the host changes left out.
const HOST_CHANGES_TITLE: &str = "Host Changes Not Carried";

/// The warning lines, in this order: the host changes notice (at most
/// one), then one line per account whose ids differ, up to
/// [`ACCOUNT_WARNINGS_MAX`], then one line counting the rest. The
/// aggregate command prints them and refine's export sends them.
pub fn export_warnings(snap: &InspectionSnapshot) -> Vec<ExportWarning> {
    let mut out: Vec<ExportWarning> =
        notices::host_changes_not_carried(&notices::host_changes(snap))
            .iter()
            .map(header_line)
            .collect();
    let accounts = notices::account_ids_differ(snap);
    out.extend(accounts.iter().take(ACCOUNT_WARNINGS_MAX).map(header_line));
    let rest = accounts.len().saturating_sub(ACCOUNT_WARNINGS_MAX);
    if rest > 0 {
        out.push(ExportWarning::notice(format!(
            "{rest} more accounts have different ids on different hosts. \
             audit-report.md lists every one."
        )));
    }
    out
}

/// A notice as a warning line: its catalog sentence, each host value
/// made printable and bounded for the response header.
fn header_line(notice: &FleetNotice) -> ExportWarning {
    ExportWarning::notice(catalog::sentence_with(notice, &|value| {
        header_value(value, HEADER_VALUE_MAX)
    }))
}

/// The Containerfile comment of one account whose ids differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountComment {
    pub namespace: AccountNamespace,
    pub name: String,
    /// The comment line: `# ` and the catalog sentence, each host value
    /// escaped for a comment.
    pub line: String,
}

/// The Containerfile comment of each account whose ids differ across the
/// hosts. The accounts block prints the one for each account it creates
/// beside the line that creates it.
pub fn account_comments(snap: &InspectionSnapshot) -> Vec<AccountComment> {
    notices::account_ids_differ(snap)
        .into_iter()
        .filter_map(|notice| match &notice {
            FleetNotice::AccountIdsDiffer {
                namespace, name, ..
            } => Some(AccountComment {
                namespace: *namespace,
                name: name.as_str().to_string(),
                line: format!(
                    "# {}",
                    catalog::sentence_with(&notice, &|v| escape_comment_text(v))
                ),
            }),
            FleetNotice::HostChangesNotCarried { .. } => None,
        })
        .collect()
}

/// The audit report's sections: the fleet's ownership advisories and its
/// accounts whose ids differ, then every host change left out with its
/// hosts. Empty for a single host and for a fleet whose hosts agree.
pub fn audit_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    let advisories = snap
        .ownership
        .as_ref()
        .map(ownership_advisories)
        .unwrap_or_default();
    let accounts = notices::account_ids_differ(snap);
    if !advisories.is_empty() || !accounts.is_empty() {
        lines.push(format!("## {OWNERSHIP_TITLE}"));
        lines.push(String::new());
        if !advisories.is_empty() {
            lines.push("### Advisories".into());
            lines.push(String::new());
            for (subject, advisory) in &advisories {
                lines.push(format!(
                    "- ℹ **{}:** {}. {}",
                    catalog_label(advisory),
                    md_code(subject),
                    catalog::sentence_with(advisory, &md_code)
                ));
            }
            lines.push(String::new());
        }
        if !accounts.is_empty() {
            lines.push("### Accounts Whose Ids Differ".into());
            lines.push(String::new());
            for notice in &accounts {
                lines.push(format!("- {}", catalog::sentence_with(notice, &md_code)));
            }
            lines.push(String::new());
        }
    }
    let changes = notices::host_changes(snap);
    if let Some(notice) = notices::host_changes_not_carried(&changes) {
        lines.push(format!("## {HOST_CHANGES_TITLE}"));
        lines.push(String::new());
        lines.push(catalog::sentence_with(&notice, &md_code));
        lines.push(String::new());
        lines.push("| Path | Reason | Hosts |".into());
        lines.push("|------|--------|-------|".into());
        lines.extend(changes.iter().map(change_row));
        lines.push(String::new());
    }
    lines
}

/// One host change as an audit table row, every host named.
fn change_row(change: &HostChange) -> String {
    let hosts: Vec<String> = change.hosts.iter().map(|h| md_code_cell(h)).collect();
    format!(
        "| {} | {} | {} |",
        md_code_cell(&change.path),
        reason_text(change.reason),
        hosts.join(", ")
    )
}

/// A host change reason in the audit table. Render-only fixed English,
/// as the other render notice rows; the warning line's counts come from
/// the catalog.
fn reason_text(reason: HostChangeReason) -> &'static str {
    match reason {
        HostChangeReason::PerHostContent => "Content differs per host",
        HostChangeReason::NotOnEveryHost => "Not on every host",
        HostChangeReason::NotIncludedOnEveryHost => "Not included on every host",
        HostChangeReason::OtherVariantSelected => "Another variant selected",
    }
}

/// Every ownership advisory a fleet's section computes, with what it is
/// about: each path's and each `/var` directory's, by path, then each
/// account's `account_source_differs`. The id advisories are the account
/// listing's.
fn ownership_advisories(section: &OwnershipSection) -> Vec<(String, CarryAdvisory)> {
    let paths = section
        .fleet
        .paths
        .iter()
        .flat_map(|(path, tally)| {
            tally
                .advisories()
                .into_iter()
                .map(move |a| (path.as_str().to_string(), a))
        })
        .chain(
            section
                .fleet
                .var_directories
                .iter()
                .flat_map(|(path, tally)| {
                    tally
                        .advisories()
                        .into_iter()
                        .map(move |a| (path.clone(), a))
                }),
        );
    let accounts = [&section.fleet.users, &section.fleet.groups]
        .into_iter()
        .flat_map(|tallies| {
            tallies.iter().flat_map(|(name, tally)| {
                tally
                    .advisories(name)
                    .into_iter()
                    .filter(|a| matches!(a, CarryAdvisory::AccountSourceDiffers { .. }))
                    .map(move |a| (name.as_str().to_string(), a))
            })
        });
    paths.chain(accounts).collect()
}
