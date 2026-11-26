//! Carried tmpfiles.d lines that name an account the image will not have.
//!
//! `systemd-tmpfiles` skips a line whose user or group it cannot resolve,
//! and `systemd-tmpfiles-setup.service` accepts its exit status as
//! success, so whatever the line does (create a path, set ownership on
//! one) silently does not happen on a deployed host. The export does not
//! change such a line; it names it, in the Containerfile next to the
//! config `COPY` and in both audit reports, and refine carries the same
//! rows, so the operator can give the image the account.
//!
//! The ownership plan places every account a carried line names (spec
//! § 5.7): a local account provisioning or the users block delivers, a
//! system account the accounts block creates, and a directory account
//! carried by name need no row here. What is left is named: a system
//! user the build cannot create, a name the host did not know, a local
//! account neither delivers, and a name the export may not write.

use inspectah_core::snapshot::InspectionSnapshot;
use serde::{Deserialize, Serialize};

use super::language_packages::sanitize_for_comment;
use super::md_literal::md_code;
use super::ownership::{FallbackCause, Namespace, NoticeRow, OwnershipPlan};

/// What the operator does about a named line, one Containerfile comment
/// line each. The audit reports join them into one paragraph.
const REMEDY: [&str; 3] = [
    "Add each missing user or group to the base image or the Containerfile, or",
    "edit the line to name an account the image has. Otherwise systemd-tmpfiles",
    "skips the line, and systemd-tmpfiles-setup.service still reports success.",
];

/// [`REMEDY`] as one paragraph, for the audit reports and refine's view.
pub fn remedy_text() -> String {
    REMEDY.join(" ")
}

/// One carried tmpfiles.d line whose user or group the image lacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingOwner {
    /// Where the fragment lands in the image.
    pub file: String,
    /// The path the line names.
    pub path: String,
    /// The user field, when the image lacks that user.
    pub user: Option<String>,
    /// The group field, when the image lacks that group.
    pub group: Option<String>,
}

impl MissingOwner {
    /// `user appuser, group appgroup`, or whichever of the two is missing,
    /// each name written by `name`.
    fn accounts(&self, name: impl Fn(&str) -> String) -> String {
        let user = self.user.as_deref().map(|u| format!("user {}", name(u)));
        let group = self.group.as_deref().map(|g| format!("group {}", name(g)));
        user.into_iter().chain(group).collect::<Vec<_>>().join(", ")
    }

    fn set(&mut self, namespace: Namespace, name: &str) {
        match namespace {
            Namespace::User => self.user = Some(name.to_string()),
            Namespace::Group => self.group = Some(name.to_string()),
        }
    }
}

/// Whether a line naming an account that falls back for `cause` is named
/// here. A name the scan did not record may be one the base provides,
/// which the export cannot check, so it is not.
fn is_named(cause: &FallbackCause) -> bool {
    matches!(
        cause,
        FallbackCause::Uncreatable { .. }
            | FallbackCause::NotFound(_)
            | FallbackCause::NotDelivered { .. }
    )
}

/// One line's identity: its fragment, its place there (none for a
/// refused name, which the plan records by path), and the path it acts
/// on.
type LineKey = (String, Option<usize>, String);

/// Every carried tmpfiles.d line whose user or group the image lacks, in
/// file order, from `snap`'s ownership plan.
pub fn missing_owners(snap: &InspectionSnapshot) -> Vec<MissingOwner> {
    missing_owners_in(&OwnershipPlan::from_snapshot(snap))
}

/// [`missing_owners`] from a plan already built: one entry per line,
/// identified by its fragment and its place there, or, for a name the
/// export may not write, by its fragment and path.
pub fn missing_owners_in(plan: &OwnershipPlan) -> Vec<MissingOwner> {
    let mut out: Vec<(LineKey, MissingOwner)> = Vec::new();
    let mut add = |file: &str, line: Option<usize>, path: &str, ns: Namespace, name: &str| {
        let key = (file.to_string(), line, path.to_string());
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, entry)) => entry.set(ns, name),
            None => {
                let mut entry = MissingOwner {
                    file: file.to_string(),
                    path: path.to_string(),
                    user: None,
                    group: None,
                };
                entry.set(ns, name);
                out.push((key, entry));
            }
        }
    };
    for row in &plan.rows {
        match row {
            NoticeRow::TmpfilesFallback {
                file,
                line,
                path,
                namespace,
                name,
                cause,
            } if is_named(cause) => {
                add(file.as_str(), Some(*line), path, *namespace, name.as_str())
            }
            NoticeRow::TmpfilesRefusedName {
                file,
                path,
                namespace,
                host_name,
            } => add(file.as_str(), None, path, *namespace, host_name),
            _ => {}
        }
    }
    let mut out: Vec<MissingOwner> = out.into_iter().map(|(_, entry)| entry).collect();
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

/// The Containerfile comment that names each line, for the Configuration
/// Files section. Empty when there is none.
pub(crate) fn containerfile_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let missing = missing_owners(snap);
    if missing.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        String::new(),
        "# NOTE: these carried tmpfiles.d lines name an account this image does not".into(),
        "# create.".into(),
    ];
    for m in &missing {
        lines.push(format!(
            "#   {}: {} needs {}",
            sanitize_for_comment(&m.file),
            sanitize_for_comment(&m.path),
            m.accounts(sanitize_for_comment)
        ));
    }
    lines.extend(REMEDY.iter().map(|l| format!("# {l}")));
    lines
}

/// The audit report subsection that names each line, under
/// Configuration Files. Empty when there is none.
pub(crate) fn audit_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let missing = missing_owners(snap);
    if missing.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        format!(
            "#### tmpfiles.d Lines Naming Accounts the Image Lacks ({})",
            missing.len()
        ),
        String::new(),
        "Each line below names an account the image does not create.".into(),
        String::new(),
    ];
    for m in &missing {
        lines.push(format!(
            "- {}: {} needs {}",
            md_code(&m.file),
            md_code(&m.path),
            m.accounts(md_code)
        ));
    }
    lines.push(String::new());
    lines.push(remedy_text());
    lines.push(String::new());
    lines
}
