//! The fleet notices on each surface (spec § 10): every fleet advisory,
//! the items', the ownership ones and the accounts', in both reports; the
//! accounts whose ids differ (audit report, Containerfile comment, warning
//! line); the local users whose other fields differ (audit report,
//! warning line); and the hosts' own changes the image does not carry
//! (warning line, audit report).
//!
//! Every sentence comes from the catalog, rendered from the typed values
//! in [`inspectah_core::aggregate::notices`], with each host value escaped
//! for its surface. Only paths, account names, ids and host names are
//! printed, never content (§ 6.9). A single host has none of them.

use inspectah_core::aggregate::advisories::fleet_item_advisories;
use inspectah_core::aggregate::notices::{
    self, AccountNamespace, FleetNotice, HostChange, HostChangeReason,
};
use inspectah_core::catalog;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::ownership::OwnershipSection;

use super::advisory::{Escape, catalog_label};
use super::comment::escape_comment_text;
use super::md_literal::{md_code, md_code_cell};
use crate::export_warning::{ExportWarning, header_value};

/// Most bytes of one host value (a path, a host name, an account name) in
/// a warning line.
const HEADER_VALUE_MAX: usize = 64;

/// The audit report's heading for the fleet advisories and the account
/// listing.
const FLEET_TITLE: &str = "Fleet Advisories and Accounts";

/// The audit report's heading for the local users whose other fields
/// differ across the hosts.
const USER_FIELDS_TITLE: &str = "Users Whose Settings Differ";

/// The audit report's heading for the host changes left out.
const HOST_CHANGES_TITLE: &str = "Host Changes Not Carried";

/// The warning lines, in this order: the host changes notice (at most
/// one), then one line per account whose ids differ and per user field
/// the hosts disagree on, every one ([`account_warnings`]). The
/// aggregate command prints them all. Refine's export sends the same
/// lines ([`host_changes_warning`], [`account_warnings`]); only its
/// response header bounds how many bytes of them it carries.
pub fn export_warnings(snap: &InspectionSnapshot) -> Vec<ExportWarning> {
    host_changes_warning(snap)
        .into_iter()
        .chain(account_warnings(snap))
        .collect()
}

/// The host changes notice as a warning line, when a host's own content
/// is left out.
pub fn host_changes_warning(snap: &InspectionSnapshot) -> Option<ExportWarning> {
    notices::host_changes_not_carried(&notices::host_changes(snap))
        .as_ref()
        .map(header_line)
}

/// One warning line per account whose ids differ across the hosts, users
/// then groups, then one per local user field the hosts disagree on,
/// every one.
pub fn account_warnings(snap: &InspectionSnapshot) -> Vec<ExportWarning> {
    notices::account_ids_differ(snap)
        .iter()
        .chain(&notices::user_fields_differ(snap))
        .map(header_line)
        .collect()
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
/// hosts. The System Accounts section prints the one for each account it
/// declares beside the call that applies its file.
pub fn account_comments(snap: &InspectionSnapshot) -> Vec<AccountComment> {
    notices::account_ids_differ(snap)
        .into_iter()
        .filter_map(|notice| match &notice {
            FleetNotice::AccountIdsDiffer {
                namespace, name, ..
            }
            | FleetNotice::DirectoryAccountIdsDiffer {
                namespace, name, ..
            } => Some(AccountComment {
                namespace: *namespace,
                name: name.as_str().to_string(),
                line: format!(
                    "# {}",
                    catalog::sentence_with(&notice, &|v| escape_comment_text(v))
                ),
            }),
            FleetNotice::UserFieldDiffers { .. } | FleetNotice::HostChangesNotCarried { .. } => {
                None
            }
        })
        .collect()
}

/// One fleet advisory as both reports list it: what it is about and the
/// advisory. Computed from the stored facts, never stored (§ 3.4 rule 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetAdvisory {
    /// For an account's advisory, whether the account is a user or a
    /// group; `None` for an item's or a path's.
    pub namespace: Option<AccountNamespace>,
    /// The item's path or name, or the account's name.
    pub subject: String,
    pub advisory: CarryAdvisory,
}

impl FleetAdvisory {
    /// The advisory's catalog label.
    pub fn label(&self) -> String {
        catalog_label(&self.advisory)
    }

    /// What the advisory is about, its host value through the surface's
    /// `escape`: an account's preceded by `user` or `group`.
    pub fn subject_with(&self, escape: Escape<'_>) -> String {
        let subject = escape(&self.subject);
        match self.namespace {
            Some(AccountNamespace::User) => format!("user {subject}"),
            Some(AccountNamespace::Group) => format!("group {subject}"),
            None => subject,
        }
    }

    /// The advisory's catalog sentence, its values through `escape`.
    pub fn sentence_with(&self, escape: Escape<'_>) -> String {
        catalog::sentence_with(&self.advisory, escape)
    }
}

/// Every advisory of a fleet, in this order: each item's
/// (`tied_winner`, `minority_winner`, `payload_differs`,
/// `content_not_read`; [`fleet_item_advisories`]), each path's and `/var`
/// directory's ownership advisories, then each user's and each group's
/// account advisories (`account_id_varies` or `account_not_pinned`, then
/// `account_source_differs`). The HTML report and the audit report list
/// them under "Advisories" (§ 10). Empty for a single host.
pub fn fleet_advisories(snap: &InspectionSnapshot) -> Vec<FleetAdvisory> {
    let items = fleet_item_advisories(snap)
        .into_iter()
        .map(|item| FleetAdvisory {
            namespace: None,
            subject: item.subject,
            advisory: item.advisory,
        });
    let ownership = snap
        .ownership
        .as_ref()
        .map(ownership_advisories)
        .unwrap_or_default();
    items.chain(ownership).collect()
}

/// The audit report's sections: the fleet's advisories, its accounts
/// whose ids differ and its users whose other fields differ, then every
/// host change left out with its hosts. Empty for a single host and for
/// a fleet whose hosts agree.
pub fn audit_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    let advisories = fleet_advisories(snap);
    let accounts = notices::account_ids_differ(snap);
    let user_fields = notices::user_fields_differ(snap);
    if !advisories.is_empty() || !accounts.is_empty() || !user_fields.is_empty() {
        lines.push(format!("## {FLEET_TITLE}"));
        lines.push(String::new());
        if !advisories.is_empty() {
            lines.push("### Advisories".into());
            lines.push(String::new());
            for advisory in &advisories {
                lines.push(format!(
                    "- ℹ **{}:** {}. {}",
                    advisory.label(),
                    advisory.subject_with(&md_code),
                    advisory.sentence_with(&md_code)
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
        if !user_fields.is_empty() {
            lines.push(format!("### {USER_FIELDS_TITLE}"));
            lines.push(String::new());
            for notice in &user_fields {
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

/// Every ownership advisory a fleet's section computes: each path's and
/// each `/var` directory's, by path, then each user's and each group's
/// account advisories, by name.
fn ownership_advisories(section: &OwnershipSection) -> Vec<FleetAdvisory> {
    let paths = section.fleet.paths.iter().flat_map(|(path, tally)| {
        tally
            .advisories()
            .into_iter()
            .map(move |advisory| FleetAdvisory {
                namespace: None,
                subject: path.as_str().to_string(),
                advisory,
            })
    });
    let accounts = [
        (AccountNamespace::User, &section.fleet.users),
        (AccountNamespace::Group, &section.fleet.groups),
    ]
    .into_iter()
    .flat_map(|(namespace, tallies)| {
        tallies.iter().flat_map(move |(name, tally)| {
            tally
                .advisories(name)
                .into_iter()
                .map(move |advisory| FleetAdvisory {
                    namespace: Some(namespace),
                    subject: name.as_str().to_string(),
                    advisory,
                })
        })
    });
    paths.chain(accounts).collect()
}
