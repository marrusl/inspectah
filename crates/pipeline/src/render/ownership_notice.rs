//! The ownership notice (spec § 5.8): every row the [`OwnershipPlan`]
//! reports, in the audit report and the HTML report, with how carried
//! ownership behaves after deployment said once on each.
//!
//! Every row comes from the plan alone, the host owner, group and mode a
//! row quotes included (the plan carries the scan's record). A row is a
//! list of [`Span`]s: fixed text, and code, which is where every piece of
//! host text goes. Each surface escapes code its own way: the audit report
//! through [`md_code`], the HTML report through [`literal_text`] and
//! MiniJinja's autoescape. The export warnings and the Containerfile get
//! counts only ([`OwnershipPlan::export_notice`],
//! [`OwnershipPlan::containerfile_counts_line`]), plus the
//! after-deployment text in the export warnings, which is fixed.

use std::collections::BTreeSet;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::{AccountRef, Detection, Ownership};
use inspectah_core::types::verified_upload::VerifiedUploads;
use serde::Serialize;

use super::md_literal::{literal_text, md_code};
use super::ownership::{
    AccountPlan, CommandSubjects, DetectionKind, FallbackCause, FirstLayer, FirstLayerCause,
    FirstWriter, InstallStep, Metadata, Namespace, NoticeRow, NumericVia, OwnershipPlan, PathNote,
    PlannedKind, PlannedPath, SnapshotScope, SpecialBits, SpecialDrop, Subject, Uncreatable,
    missing_tool_hosts, root_default_metadata,
};
use super::safety::ExportPath;
use super::sysusers::{SYSUSERS_DIR, sysusers_files};
use super::users::DeliveryGap;
use crate::export_warning::{ExportMessage, ExportWarning};

/// The audit report's heading for the notice, and the HTML section's
/// title.
pub const NOTICE_TITLE: &str = "Carried File Ownership";

/// The warning on a setuid or setgid file kept under a number
/// provisioning places (§ 5.5).
const PROVISIONING_SPECIAL_WARNING: &str = "This file is setuid or setgid and owned by a \
     number. The bit only does what the host intended if provisioning creates the account \
     at that uid and gid; otherwise it runs as whoever holds that number. Confirm the \
     fixed-id check (R11) on your install path.";

/// The warning on a setuid or setgid file kept under a number a directory
/// service serves (§ 5.5).
const DIRECTORY_SPECIAL_WARNING: &str = "This file is setuid or setgid and owned by a \
     number a directory service serves. The bit only does what the host intended if the \
     directory serves that account at that uid and gid on every host that boots this \
     image; otherwise it runs as whoever holds that number.";

/// How carried ownership behaves after deployment (§ 5.8), one item per
/// kind of path: its label, then its text. Backticks mark code.
const AFTER_DEPLOYMENT: [(&str, &str); 3] = [
    (
        "/etc files.",
        "The image's ownership of an `/etc` file is the default every later image \
         updates. A host where someone changes that file's owner, group or mode keeps its \
         own copy, content included, and takes no later image change to it, with no \
         warning. Copying the image default back (`cp -a /usr/etc/<file> /etc/<file>`) \
         makes it follow the image again.",
    ),
    (
        "/etc directories.",
        "A directory's owner and mode stop following the image on any host with a \
         modified or added file directly inside it: the merge copies the host's directory \
         metadata over the image's.",
    ),
    (
        "/opt and /usr/local.",
        "Read-only on a deployed host, so the image is the only place to change them.",
    ),
];

/// What follows the three items.
const AFTER_DEPLOYMENT_CLOSING: &str = "So a wrong owner or a fallback is fixed in the \
     Containerfile and rebuilt before deployment, not with `chown` on hosts.";

/// The after-deployment list's heading.
const AFTER_DEPLOYMENT_TITLE: &str = "After Deployment";

/// One piece of a row: fixed text, or code. Host text is only ever code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text(String),
    Code(String),
}

/// One row of the notice.
pub type Row = Vec<Span>;

/// One kind of fact the notice reports, with its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeGroup {
    pub title: &'static str,
    /// What the rows have in common, when the title does not say it.
    pub lead: Option<&'static str>,
    pub rows: Vec<Row>,
}

/// The ownership notice: each kind of fact the plan reports, in § 5.8's
/// order, leaving out the kinds with none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnershipNotice {
    pub groups: Vec<NoticeGroup>,
}

/// A span as the HTML report's template reads it: code already through
/// [`literal_text`], and both escaped again by the autoescape.
#[derive(Serialize)]
struct HtmlSpan {
    text: String,
    code: bool,
}

#[derive(Serialize)]
struct HtmlGroup {
    title: &'static str,
    lead: Option<&'static str>,
    rows: Vec<Vec<HtmlSpan>>,
}

#[derive(Serialize)]
struct HtmlItem {
    title: &'static str,
    row: Vec<HtmlSpan>,
}

/// What the HTML report's ownership section renders.
#[derive(Serialize)]
pub struct HtmlNotice {
    groups: Vec<HtmlGroup>,
    after: Vec<HtmlItem>,
    closing: Vec<HtmlSpan>,
    row_count: usize,
}

fn text(s: impl Into<String>) -> Span {
    Span::Text(s.into())
}

fn code(s: impl Into<String>) -> Span {
    Span::Code(s.into())
}

/// Fixed text with backticks marking code. Never host text.
fn fixed(s: &str) -> Row {
    s.split('`')
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(i, part)| if i % 2 == 0 { text(part) } else { code(part) })
        .collect()
}

impl OwnershipNotice {
    /// The notice for `plan`.
    pub fn of(plan: &OwnershipPlan) -> Self {
        let groups = [
            fallback_paths(plan),
            tmpfiles_lines(plan),
            accounts(plan),
            not_delivered(plan),
            uncreatable(plan),
            special_files(plan),
            world_writable(plan),
            first_layer_directories(plan),
            first_writers(plan),
            detections(plan),
            image_users(plan),
        ];
        Self {
            groups: groups.into_iter().filter(|g| !g.rows.is_empty()).collect(),
        }
    }

    /// The notice for `snap`'s own plan, given the uploads the export
    /// proved.
    pub fn from_snapshot(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> Self {
        Self::of(&OwnershipPlan::from_snapshot(snap, uploads))
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Every row, across groups.
    pub fn row_count(&self) -> usize {
        self.groups.iter().map(|g| g.rows.len()).sum()
    }

    /// The audit report's section; empty when the plan reports nothing.
    pub fn markdown_lines(&self) -> Vec<String> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![format!("## {NOTICE_TITLE}"), String::new()];
        for group in &self.groups {
            lines.push(format!("### {} ({})", group.title, group.rows.len()));
            lines.push(String::new());
            if let Some(lead) = group.lead {
                lines.push(lead.to_string());
                lines.push(String::new());
            }
            lines.extend(group.rows.iter().map(|r| format!("- {}", markdown(r))));
            lines.push(String::new());
        }
        lines.push(format!("### {AFTER_DEPLOYMENT_TITLE}"));
        lines.push(String::new());
        for (label, body) in AFTER_DEPLOYMENT {
            lines.push(format!("- **{label}** {}", markdown(&fixed(body))));
        }
        lines.push(String::new());
        lines.push(markdown(&fixed(AFTER_DEPLOYMENT_CLOSING)));
        lines.push(String::new());
        lines
    }

    /// The HTML report's section data; `None` when the plan reports
    /// nothing.
    pub fn html(&self) -> Option<HtmlNotice> {
        if self.is_empty() {
            return None;
        }
        Some(HtmlNotice {
            groups: self
                .groups
                .iter()
                .map(|g| HtmlGroup {
                    title: g.title,
                    lead: g.lead,
                    rows: g.rows.iter().map(html_row).collect(),
                })
                .collect(),
            after: AFTER_DEPLOYMENT
                .iter()
                .map(|(label, body)| HtmlItem {
                    title: label,
                    row: html_row(&fixed(body)),
                })
                .collect(),
            closing: html_row(&fixed(AFTER_DEPLOYMENT_CLOSING)),
            row_count: self.row_count(),
        })
    }
}

/// The export warnings' after-deployment entry: the three items and the
/// closing, as plain text. Fixed text only.
pub fn after_deployment_notice() -> ExportWarning {
    let items: Vec<String> = AFTER_DEPLOYMENT
        .iter()
        .map(|(label, body)| format!("{label} {}", plain(&fixed(body))))
        .collect();
    ExportWarning::notice(format!(
        "Carried file ownership after deployment: {} {}",
        items.join(" "),
        plain(&fixed(AFTER_DEPLOYMENT_CLOSING))
    ))
}

/// The ownership entries of an export's warnings: the counts, then the
/// after-deployment text, then the keyed entry naming how many users'
/// kept SSH keys the image holds when it holds any; empty when the plan
/// reports nothing.
pub fn export_warnings(plan: &OwnershipPlan) -> Vec<ExportWarning> {
    let Some(counts) = plan.export_notice() else {
        return Vec::new();
    };
    let mut warnings = vec![counts, after_deployment_notice()];
    if let Some(users) = plan.image_users.filter(|u| u.credentials.keys) {
        warnings.push(ExportWarning::notice_message(
            ExportMessage::ImageHoldsKeptSshKeys {
                users: users.users_with_keys,
            },
        ));
    }
    warnings
}

fn markdown(row: &Row) -> String {
    row.iter()
        .map(|span| match span {
            Span::Text(t) => t.clone(),
            Span::Code(c) => md_code(c),
        })
        .collect()
}

fn plain(row: &Row) -> String {
    row.iter()
        .map(|span| match span {
            Span::Text(t) | Span::Code(t) => t.as_str(),
        })
        .collect()
}

fn html_row(row: &Row) -> Vec<HtmlSpan> {
    row.iter()
        .map(|span| match span {
            Span::Text(t) => HtmlSpan {
                text: t.clone(),
                code: false,
            },
            Span::Code(c) => HtmlSpan {
                text: literal_text(c),
                code: true,
            },
        })
        .collect()
}

/// The name the scan recorded for an account: its name, the host's
/// name the export may not write, or the bare id.
fn scan_name(account: &AccountRef) -> String {
    match account {
        AccountRef::Named { name, .. } => name.as_str().to_string(),
        AccountRef::Unnamed {
            host_name: Some(host_name),
            ..
        } => host_name.clone(),
        AccountRef::Unnamed { id, .. } => id.to_string(),
    }
}

/// `owner appsvc (985), group named (25), mode 0640`, or why there is
/// none.
fn host_spans(host: Option<&Ownership>) -> Row {
    match host {
        Some(Ownership::Recorded { owner, group, mode }) => {
            let mut row = vec![text("host owner ")];
            row.extend(account_spans(owner));
            row.push(text(", group "));
            row.extend(account_spans(group));
            row.push(text(", mode "));
            row.push(code(mode.to_string()));
            row
        }
        Some(Ownership::Unknown { .. }) => vec![text("the scan could not read its ownership")],
        None => vec![text("no host ownership recorded")],
    }
}

fn account_spans(account: &AccountRef) -> Row {
    match account {
        AccountRef::Named { name, id } => vec![code(name.as_str()), text(format!(" ({id})"))],
        AccountRef::Unnamed {
            id,
            host_name: Some(host_name),
        } => vec![text(format!("{id}, host name ")), code(host_name.as_str())],
        AccountRef::Unnamed {
            id,
            host_name: None,
        } => vec![text(format!("{id}, no name"))],
    }
}

fn namespace_word(namespace: Namespace) -> &'static str {
    match namespace {
        Namespace::User => "user",
        Namespace::Group => "group",
    }
}

fn subject_word(namespace: Namespace) -> &'static str {
    match namespace {
        Namespace::User => "owner",
        Namespace::Group => "group",
    }
}

fn kind_word(kind: PlannedKind) -> &'static str {
    match kind {
        PlannedKind::File => "file",
        PlannedKind::Directory => "directory",
    }
}

/// The image's field for a subject: a name, a number, or `root`.
fn subject_field(subject: &Subject) -> String {
    match subject {
        Subject::Root | Subject::Fallback(_) => "root".to_string(),
        Subject::ByName(name) => name.as_str().to_string(),
        Subject::ByNumber { id, .. } => id.to_string(),
    }
}

fn gap_spans(gap: &DeliveryGap) -> Row {
    match gap {
        DeliveryGap::Refused(why) => vec![text(format!("refused for provisioning: {why}"))],
        DeliveryGap::Excluded => vec![text("excluded from the aggregate")],
        DeliveryGap::NoFixedId => vec![text("no fixed id")],
    }
}

fn uncreatable_spans(why: &Uncreatable) -> Row {
    match why {
        Uncreatable::PrimaryGroupUnnamed => {
            vec![text("its primary group has no name the export may write")]
        }
        Uncreatable::PrimaryGroupLocal { group, scope } => vec![
            text("its primary group "),
            code(group.as_str()),
            text(match scope {
                SnapshotScope::Host => {
                    " is a local group, created after the System Accounts section"
                }
                SnapshotScope::Fleet => " is a local group, created only with the local users",
            }),
        ],
        Uncreatable::PrimaryGroupDirectory(group) => vec![
            text("its primary group "),
            code(group.as_str()),
            text(" is served by a directory and never created"),
        ],
        Uncreatable::PrimaryGroupFromPackage { group, package } => vec![
            text("its primary group "),
            code(group.as_str()),
            text(" comes from "),
            code(package.as_str()),
            text(
                ", which installs after the declarations, so it is not declared; declare it \
                 in a sysusers.d file after that package if the image needs it",
            ),
        ],
        Uncreatable::PrimaryGroupNotInImage { group, package } => vec![
            text("its primary group "),
            code(group.as_str()),
            text(" comes from "),
            code(package.as_str()),
            text(", which this image does not install"),
        ],
    }
}

/// Why a subject falls back to `root`.
fn cause_spans(cause: &FallbackCause) -> Row {
    match cause {
        FallbackCause::StatFailed => vec![text("the scan could not read its ownership")],
        FallbackCause::NotRecorded => vec![text("the scan recorded no ownership for it")],
        FallbackCause::OrphanId(id) => vec![text(format!("the host has no name for id {id}"))],
        FallbackCause::InvalidName(host_name) => vec![
            text("the host name "),
            code(host_name.as_str()),
            text(" is not one the export may write"),
        ],
        FallbackCause::NotDelivered { name, why } => {
            let mut row = vec![
                text("local account "),
                code(name.as_str()),
                text(" is not delivered: "),
            ];
            row.extend(gap_spans(why));
            row
        }
        FallbackCause::Uncreatable { name, why } => {
            let mut row = vec![
                text("system user "),
                code(name.as_str()),
                text(" cannot be declared: "),
            ];
            row.extend(uncreatable_spans(why));
            row
        }
        FallbackCause::CreatorNotInImage { name, package } => vec![
            code(name.as_str()),
            text(" comes from "),
            code(package.as_str()),
            text(", which this image does not install"),
        ],
        FallbackCause::NotFound(name) => vec![
            text("the host did not know the account "),
            code(name.as_str()),
        ],
        FallbackCause::NotPinned(name) => vec![
            text("directory account "),
            code(name.as_str()),
            text(" has no id left to pin across the fleet's hosts"),
        ],
    }
}

/// Whether `cause` settles that the image lacks the account: a local
/// account neither path delivers, a system user the build cannot declare,
/// one whose package the image does not install, a name the host did not
/// know.
fn is_confirmed_missing(cause: &FallbackCause) -> bool {
    matches!(
        cause,
        FallbackCause::NotDelivered { .. }
            | FallbackCause::Uncreatable { .. }
            | FallbackCause::CreatorNotInImage { .. }
            | FallbackCause::NotFound(_)
    )
}

fn special_words(bits: SpecialBits) -> String {
    let words: Vec<&str> = [
        (bits.setuid(), "setuid"),
        (bits.setgid(), "setgid"),
        (bits.sticky(), "sticky"),
    ]
    .into_iter()
    .filter_map(|(on, word)| on.then_some(word))
    .collect();
    words.join(" and ")
}

fn fallback_paths(plan: &OwnershipPlan) -> NoticeGroup {
    let mut rows = Vec::new();
    for path in &plan.paths {
        let falls_back: Vec<(Namespace, &FallbackCause)> = path
            .notes
            .iter()
            .filter_map(|n| match n {
                PathNote::Fallback { namespace, cause } => Some((*namespace, cause)),
                _ => None,
            })
            .collect();
        if falls_back.is_empty() {
            continue;
        }
        let mut row = vec![
            code(path.path.as_str()),
            text(format!(" ({}): ", kind_word(path.kind))),
        ];
        row.extend(host_spans(path.host.as_ref()));
        for (namespace, cause) in falls_back {
            row.push(text(format!(
                "; {} falls back to root: ",
                subject_word(namespace)
            )));
            row.extend(cause_spans(cause));
        }
        row.push(text("; the image gets "));
        row.push(code(format!(
            "{}:{} {}",
            subject_field(&path.owner),
            subject_field(&path.group),
            path.image_mode()
        )));
        rows.push(row);
    }
    for r in &plan.rows {
        if let NoticeRow::RefusedPath {
            path,
            kind,
            mode,
            host,
        } = r
        {
            let mut row = vec![
                code(path.as_str()),
                text(format!(" ({}): ", kind_word(*kind))),
            ];
            row.extend(host_spans(host.as_ref()));
            row.push(text("; kept "));
            row.push(code(format!("root:root {mode}")));
            row.push(text(": no chown or chmod can name the path"));
            rows.push(row);
        }
    }
    NoticeGroup {
        title: "Paths That Fall Back to root",
        lead: None,
        rows,
    }
}

fn tmpfiles_lines(plan: &OwnershipPlan) -> NoticeGroup {
    let rows = plan
        .rows
        .iter()
        .filter_map(|r| match r {
            NoticeRow::TmpfilesFallback {
                file,
                path,
                namespace,
                name,
                cause,
                ..
            } => {
                let account = format!("{} ", namespace_word(*namespace));
                let mut row = vec![
                    text("line in "),
                    code(file.as_str()),
                    text(" for "),
                    code(path.as_str()),
                ];
                // Only a cause that settles the account's absence says it
                // is missing; for the rest the base or a package may
                // still provide it.
                if is_confirmed_missing(cause) {
                    row.push(text(format!(": the image does not get {account}")));
                    row.push(code(name.as_str()));
                    row.push(text(": "));
                    row.extend(cause_spans(cause));
                } else {
                    row.push(text(format!(
                        ": the line may be skipped at boot if the image does not provide {account}"
                    )));
                    row.push(code(name.as_str()));
                    row.push(text(": "));
                    row.extend(match cause {
                        FallbackCause::NotRecorded => {
                            vec![text("the scan recorded nothing for the account")]
                        }
                        other => cause_spans(other),
                    });
                }
                Some(row)
            }
            NoticeRow::TmpfilesRefusedName {
                file,
                path,
                namespace,
                host_name,
                ..
            } => Some(vec![
                text("line in "),
                code(file.as_str()),
                text(" for "),
                code(path.as_str()),
                text(format!(": {} ", namespace_word(*namespace))),
                code(host_name.as_str()),
                text(" is not a name the export may write"),
            ]),
            _ => None,
        })
        .collect();
    NoticeGroup {
        title: "tmpfiles.d Lines Whose Account the Image May Lack",
        lead: Some(
            "systemd-tmpfiles skips a line whose account the image lacks, and \
             systemd-tmpfiles-setup.service still reports success.",
        ),
        rows,
    }
}

/// The id word of `namespace`.
fn id_word(namespace: Namespace) -> &'static str {
    match namespace {
        Namespace::User => "uid",
        Namespace::Group => "gid",
    }
}

/// Every account the plan declares, every account whose package the image
/// does not install, then the accounts provisioning must create and the
/// directory accounts (§ 7.3).
fn accounts(plan: &OwnershipPlan) -> NoticeGroup {
    let mut rows = Vec::new();
    let files = sysusers_files(plan, plan.scope());
    for ((namespace, name), account) in plan.accounts() {
        match account {
            AccountPlan::Declare { id, base_holder } => {
                let mut row = vec![
                    text(format!("{} ", namespace_word(*namespace))),
                    code(name.as_str()),
                    text(match id {
                        Some(id) => format!(", {} {id}", id_word(*namespace)),
                        None => format!(", no fixed {}", id_word(*namespace)),
                    }),
                ];
                if let Some(user) = plan.declared_user(name)
                    && *namespace == Namespace::User
                {
                    row.push(text(", primary group "));
                    row.push(code(user.primary_group.as_str()));
                }
                let file = files
                    .iter()
                    .find(|f| f.declares(*namespace, name))
                    .map_or("", |f| f.name.as_str());
                row.push(text(": nothing creates it, so it is declared in "));
                row.push(code(format!("{SYSUSERS_DIR}/{file}")));
                if let (Some(holder), Some(id)) = (base_holder, id) {
                    row.push(text(format!(
                        "; the base image gives {} {id} to ",
                        id_word(*namespace)
                    )));
                    row.push(code(holder.as_str()));
                    row.push(text(
                        ", so verify-base.sh stops the build until you pick another id",
                    ));
                }
                rows.push(row);
            }
            AccountPlan::CreatorNotInImage { package } => rows.push(vec![
                text(format!("{} ", namespace_word(*namespace))),
                code(name.as_str()),
                text(": comes from "),
                code(package.as_str()),
                text(
                    ", which this image does not install, so it is not declared and the \
                     files it owns are copied as root",
                ),
            ]),
            _ => {}
        }
    }
    for r in &plan.rows {
        match r {
            NoticeRow::ProvisioningUser {
                name,
                uid,
                primary_group,
                gid,
            } => {
                let mut row = vec![
                    text("user "),
                    code(name.as_str()),
                    text(format!(", uid {uid}, ")),
                ];
                match (primary_group, gid) {
                    (Some(group), Some(gid)) => {
                        row.push(text("primary group "));
                        row.push(code(group.as_str()));
                        row.push(text(format!(", gid {gid}")));
                    }
                    (Some(group), None) => {
                        row.push(text("primary group "));
                        row.push(code(group.as_str()));
                        row.push(text(", no fixed gid"));
                    }
                    (None, _) => row.push(text("primary group not recorded")),
                }
                row.push(text(": provisioning must create it at these ids"));
                rows.push(row);
            }
            NoticeRow::ProvisioningGroup { name, gid } => rows.push(vec![
                text("group "),
                code(name.as_str()),
                text(format!(
                    ", gid {gid}: provisioning must create it at this id"
                )),
            ]),
            _ => {}
        }
    }
    let mut seen: BTreeSet<(Namespace, &str)> = BTreeSet::new();
    for r in &plan.rows {
        if let NoticeRow::DirectoryAccount {
            namespace,
            name,
            id,
        } = r
            && seen.insert((*namespace, name.as_str()))
        {
            let id_word = match namespace {
                Namespace::User => "uid",
                Namespace::Group => "gid",
            };
            rows.push(vec![
                text(format!("{} ", namespace_word(*namespace))),
                code(name.as_str()),
                text(format!(
                    ", {id_word} {id}: a directory service serves it; files are owned by number"
                )),
            ]);
        }
    }
    for r in &plan.rows {
        if let NoticeRow::DirectoryNotCreated { namespace, name } = r {
            rows.push(vec![
                text(format!("{} ", namespace_word(*namespace))),
                code(name.as_str()),
                text(
                    ": a directory account, never created: a directory service serves it \
                     on at least one host, so neither provisioning nor the image creates it",
                ),
            ]);
        }
    }
    for r in &plan.rows {
        if let NoticeRow::TmpfilesDirectoryAccount {
            file,
            path,
            namespace,
            name,
        } = r
        {
            rows.push(vec![
                text("line in "),
                code(file.as_str()),
                text(" for "),
                code(path.as_str()),
                text(format!(": directory {} ", namespace_word(*namespace))),
                code(name.as_str()),
                text(
                    " is carried as written, and skipped at boot if the directory service \
                     is not reachable yet",
                ),
            ]);
        }
    }
    NoticeGroup {
        title: "Accounts Carried Files Need",
        lead: None,
        rows,
    }
}

fn not_delivered(plan: &OwnershipPlan) -> NoticeGroup {
    let rows = plan
        .rows
        .iter()
        .filter_map(|r| {
            let NoticeRow::NotDelivered {
                namespace,
                name,
                why,
            } = r
            else {
                return None;
            };
            let mut row = vec![
                text(format!("{} ", namespace_word(*namespace))),
                code(name.as_str()),
                text(": "),
            ];
            row.extend(gap_spans(why));
            let fell_back: Vec<&PlannedPath> = plan
                .paths
                .iter()
                .filter(|p| {
                    p.notes.iter().any(|note| {
                        matches!(
                            note,
                            PathNote::Fallback {
                                namespace: ns,
                                cause: FallbackCause::NotDelivered { name: who, .. },
                            } if ns == namespace && who == name
                        )
                    })
                })
                .collect();
            if !fell_back.is_empty() {
                row.push(text("; paths falling back to root for it: "));
                for (i, p) in fell_back.into_iter().enumerate() {
                    if i > 0 {
                        row.push(text(", "));
                    }
                    row.push(code(p.path.as_str()));
                }
            }
            Some(row)
        })
        .collect();
    NoticeGroup {
        title: "Local Accounts Neither Provisioning Nor the Image Delivers",
        lead: None,
        rows,
    }
}

fn uncreatable(plan: &OwnershipPlan) -> NoticeGroup {
    let rows = plan
        .rows
        .iter()
        .filter_map(|r| match r {
            NoticeRow::Uncreatable { name, why } => {
                let mut row = vec![text("user "), code(name.as_str()), text(": ")];
                row.extend(uncreatable_spans(why));
                Some(row)
            }
            _ => None,
        })
        .collect();
    NoticeGroup {
        title: "System Users the Build Cannot Declare",
        lead: None,
        rows,
    }
}

/// Carried setuid and setgid files, setuid-root first, then the dropped
/// special bits (§ 5.5).
fn special_files(plan: &OwnershipPlan) -> NoticeGroup {
    let mut carried: Vec<&PlannedPath> =
        plan.paths.iter().filter(|p| p.is_special_file()).collect();
    carried.sort_by_key(|p| !(p.special.setuid() && p.owner == Subject::Root));
    let mut rows = Vec::new();
    for p in carried {
        let mut row = vec![
            code(p.path.as_str()),
            text(format!(" carried {} as ", special_words(p.special))),
            code(format!(
                "{}:{} {}",
                subject_field(&p.owner),
                subject_field(&p.group),
                p.image_mode()
            )),
        ];
        // A numeric subject: the host's full uid:gid and the names the
        // scan recorded, so both ids can be checked (§ 5.5).
        let numeric = [&p.owner, &p.group]
            .into_iter()
            .any(|s| matches!(s, Subject::ByNumber { .. }));
        if numeric && let Some(Ownership::Recorded { owner, group, .. }) = &p.host {
            row.push(text(", host uid:gid "));
            row.push(code(format!("{}:{}", owner.id(), group.id())));
            row.push(text(", recorded at scan as "));
            row.push(code(format!("{}:{}", scan_name(owner), scan_name(group))));
        }
        for note in &p.notes {
            if let PathNote::NumericSpecial { via } = note {
                let warning = match via {
                    NumericVia::Provisioning => PROVISIONING_SPECIAL_WARNING,
                    NumericVia::Directory => DIRECTORY_SPECIAL_WARNING,
                };
                row.push(text(format!(". Warning: {warning}")));
            }
        }
        rows.push(row);
    }
    for p in &plan.paths {
        for note in &p.notes {
            if let PathNote::SpecialDropped { bits, why } = note {
                let mut row = vec![
                    code(p.path.as_str()),
                    text(format!(": {} dropped (", special_words(*bits))),
                ];
                row.extend(host_spans(p.host.as_ref()));
                row.push(text(match why {
                    SpecialDrop::SubjectFallback => "): the owner or group falls back to root",
                    SpecialDrop::Writable => "): the mode is group- or world-writable",
                }));
                rows.push(row);
            }
        }
    }
    NoticeGroup {
        title: "setuid and setgid Files",
        lead: None,
        rows,
    }
}

fn world_writable(plan: &OwnershipPlan) -> NoticeGroup {
    let mut rows = Vec::new();
    for p in &plan.paths {
        for note in &p.notes {
            match note {
                PathNote::Clamped { host, .. } => rows.push(vec![
                    code(p.path.as_str()),
                    text(": host mode "),
                    code(host.to_string()),
                    text(" narrowed to "),
                    code(p.image_mode().to_string()),
                    text(" under /etc"),
                ]),
                PathNote::WorldWritable => rows.push(vec![
                    code(p.path.as_str()),
                    text(": carried world-writable at "),
                    code(p.image_mode().to_string()),
                ]),
                _ => {}
            }
        }
    }
    NoticeGroup {
        title: "World-Writable Paths",
        lead: None,
        rows,
    }
}

/// Why a deployed host may not get the image's owner and mode for a
/// directory.
fn first_layer_spans(cause: &FirstLayerCause) -> Row {
    match cause {
        FirstLayerCause::LateAccount {
            namespace,
            name,
            package,
        } => {
            let mut row = match package {
                None => vec![text(format!(
                    "the users block creates {} ",
                    namespace_word(*namespace)
                ))],
                Some(package) => vec![
                    text("package "),
                    code(package.as_str()),
                    text(format!(" creates {} ", namespace_word(*namespace))),
                ],
            };
            row.push(code(name.as_str()));
            row.push(text(match package {
                None => format!(
                    " after the directory is made, with no fixed id, so a deployed host has root for its {}",
                    subject_word(*namespace)
                ),
                Some(_) => format!(
                    " after the directory is made before a COPY ahead of the packages, so a deployed host has root for its {}",
                    subject_word(*namespace)
                ),
            }));
            row
        }
        FirstLayerCause::NotCompared { package } => vec![
            text("package "),
            code(package.as_str()),
            text(
                ", which the image installs, ships it, and the scan has no rpm -Va to compare \
                 the host's owner and mode with the package's, so a deployed host keeps the \
                 package's owner and mode",
            ),
        ],
        FirstLayerCause::EarlyCopyNotCompared { package } => vec![
            text("package "),
            code(package.as_str()),
            text(
                ", which the image installs, ships it, but a COPY ahead of the packages, or the \
                 RUN that makes the directory for it, holds it first; the scan has no rpm -Va to \
                 compare the host's owner and mode with the package's, so a deployed host keeps \
                 that first layer's owner and mode and the image may show the package's",
            ),
        ],
    }
}

/// Planned directories a deployed host does not get at the image's
/// owner and mode (§ 5.3), one row per directory.
fn first_layer_directories(plan: &OwnershipPlan) -> NoticeGroup {
    let mut dirs: Vec<&str> = Vec::new();
    for r in &plan.rows {
        if let NoticeRow::FirstLayerDirectory { path, .. } = r
            && !dirs.contains(&path.as_str())
        {
            dirs.push(path.as_str());
        }
    }
    let rows = dirs
        .into_iter()
        .map(|dir| {
            let planned = plan.paths.iter().find(|p| p.path.as_str() == dir);
            let mut row = vec![code(dir), text(" (directory): ")];
            match planned.and_then(|p| p.host.as_ref()) {
                // The scan leaves out a carried directory at `root:root
                // 0755`, so one it did not record had that on the host.
                None => {
                    row.push(text(
                        "no host ownership recorded, so the carried directory defaults to ",
                    ));
                    row.push(code(metadata_text(&root_default_metadata())));
                }
                host => row.extend(host_spans(host)),
            }
            if let Some(p) = planned {
                row.push(text("; the image gets "));
                row.push(code(format!(
                    "{}:{} {}",
                    subject_field(&p.owner),
                    subject_field(&p.group),
                    p.image_mode()
                )));
            }
            for r in &plan.rows {
                if let NoticeRow::FirstLayerDirectory { path, cause } = r
                    && path.as_str() == dir
                {
                    row.push(text("; "));
                    row.extend(first_layer_spans(cause));
                }
            }
            row
        })
        .collect();
    NoticeGroup {
        title: "Directory Owner and Mode on a Deployed Host",
        lead: Some(
            "A deployed bootc host takes a directory's owner and mode from the first image \
             layer that holds it and drops a later layer's change. Each directory here may \
             get a different owner and mode on a deployed host than in the image, for the \
             reason given.",
        ),
        rows,
    }
}

/// `owner:group mode`, each account as the scan or the base names it.
fn metadata_text(m: &Metadata) -> String {
    format!("{}:{} {}", scan_name(&m.owner), scan_name(&m.group), m.mode)
}

/// What the first layer's directory command writes when an account it
/// names does not exist yet where it runs (§ 7.11): that command's
/// `owner:group mode`, and what the `chown` after the last `COPY` gives
/// the image.
struct LateSubjects {
    written: String,
    restored: Option<String>,
}

/// `owner:group`, as a directory command writes them.
fn subjects_text(s: &CommandSubjects) -> String {
    format!("{}:{}", s.owner, s.group)
}

/// The plan's record of a first-layer command that writes `root` for an
/// account that does not exist yet: the late-account row for `path`, and
/// the subjects the plan's directory command and restoring `chown` write.
fn late_subjects(
    plan: &OwnershipPlan,
    chowns: &[(ExportPath, CommandSubjects)],
    path: &ExportPath,
    dest: &Destination,
) -> Option<LateSubjects> {
    let late = plan.rows.iter().any(|r| {
        matches!(
            r,
            NoticeRow::FirstLayerDirectory {
                path: p,
                cause: FirstLayerCause::LateAccount { .. },
            } if p == path
        )
    });
    if !late {
        return None;
    }
    let commands = plan.directory_commands().get(dest)?;
    let subjects = match plan.directories().get(dest).map(|d| &d.first_layer)? {
        FirstLayer::MakeBeforeEarlyCopy { .. } => commands.before_early_copy.as_ref(),
        FirstLayer::FixAfterInstall { .. } | FirstLayer::MakeAfterInstall => {
            match &commands.in_install {
                Some(InstallStep::Make(s) | InstallStep::Fix(s)) => Some(s),
                None => None,
            }
        }
        FirstLayer::AlreadyRight | FirstLayer::InBase { .. } => None,
    }?;
    Some(LateSubjects {
        written: format!("{} {}", subjects_text(subjects), commands.mode),
        restored: chowns
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, s)| subjects_text(s)),
    })
}

/// The instruction that writes a directory first, and what the
/// Containerfile does for it in that layer (§ 7.4). With `late`, that
/// layer holds `root` for an account that does not exist yet, and the
/// row says what the command writes instead of the image's metadata.
fn first_writer_spans(
    writer: &FirstWriter,
    layer: Option<&FirstLayer>,
    late: Option<&LateSubjects>,
) -> Row {
    let mut row = match writer {
        FirstWriter::Base => vec![text("the base image")],
        FirstWriter::EarlyCopy => vec![text("a COPY ahead of the packages")],
        FirstWriter::Package { package } => vec![
            text("package "),
            code(package.as_str()),
            text(", which the image installs"),
        ],
        FirstWriter::Build => vec![text(
            "the build: nothing in the base or the packages creates it",
        )],
    };
    let made = match layer {
        Some(FirstLayer::MakeBeforeEarlyCopy { .. }) => Some("; a RUN before that COPY makes it "),
        Some(FirstLayer::FixAfterInstall { .. }) => Some(
            "; the package ships it with another owner or mode, and the install RUN sets it to ",
        ),
        Some(FirstLayer::MakeAfterInstall) => Some("; the install RUN makes it "),
        _ => None,
    };
    if let (Some(made), Some(late)) = (made, late) {
        row.push(text(made));
        row.push(code(late.written.as_str()));
        row.push(text(
            ", with root for an account that does not exist yet, so the first layer holds root",
        ));
        if let Some(restored) = &late.restored {
            row.push(text(
                " and the chown after the last COPY restores the image's ",
            ));
            row.push(code(restored.as_str()));
        }
        return row;
    }
    row.push(text(match layer {
        Some(FirstLayer::InBase {
            host_differs: Some(_),
        }) => {
            "; a deployed host keeps the base's owner and mode, which no later layer can \
             change, so the image does not carry the source host's"
        }
        Some(FirstLayer::InBase { host_differs: None }) => {
            "; the base's owner and mode match the source host's"
        }
        Some(FirstLayer::MakeBeforeEarlyCopy { .. }) => {
            "; a RUN before that COPY makes it with the image's owner and mode"
        }
        Some(FirstLayer::FixAfterInstall { .. }) => {
            "; the package ships it with another owner or mode, and the install RUN sets the \
             image's"
        }
        Some(FirstLayer::MakeAfterInstall) => {
            "; the install RUN makes it with the image's owner and mode"
        }
        Some(FirstLayer::AlreadyRight) | None => {
            "; that layer already has the image's owner and mode"
        }
    }));
    row
}

/// Every carried directory the scan recorded, and each base-held one the
/// source host had at other metadata, with the instruction that writes it
/// first (§ 7.4), one row per directory.
fn first_writers(plan: &OwnershipPlan) -> NoticeGroup {
    let chowns = plan.directory_chowns();
    let rows = plan
        .rows
        .iter()
        .filter_map(|r| match r {
            NoticeRow::DirectoryFirstWriter { path, writer } => Some((path, writer)),
            _ => None,
        })
        .map(|(path, writer)| {
            let dest = Destination::new(path.as_str()).ok();
            let dir = dest.as_ref().and_then(|d| plan.directories().get(d));
            let planned = plan.paths.iter().find(|p| p.path == *path);
            let mut row = vec![code(path.as_str()), text(" (directory): ")];
            match (planned, dir.map(|d| &d.first_layer)) {
                (Some(p), _) => row.extend(host_spans(p.host.as_ref())),
                (
                    None,
                    Some(FirstLayer::InBase {
                        host_differs: Some(host),
                    }),
                ) => {
                    row.push(text("host "));
                    row.push(code(metadata_text(host)));
                }
                (None, _) => row.push(text("no host ownership recorded")),
            }
            if let Some(dir) = dir {
                row.push(text("; the image gets "));
                row.push(code(metadata_text(&dir.final_metadata)));
            }
            row.push(text("; first written by "));
            let late = dest
                .as_ref()
                .and_then(|d| late_subjects(plan, &chowns, path, d));
            row.extend(first_writer_spans(
                writer,
                dir.map(|d| &d.first_layer),
                late.as_ref(),
            ));
            row
        })
        .collect();
    NoticeGroup {
        title: "Carried Directories and Their First Writer",
        lead: Some(
            "Each carried directory and the instruction that writes it first. A deployed bootc \
             host takes a directory's owner and mode from that first layer.",
        ),
        rows,
    }
}

/// One detection's rows: each path found, then one row per host where
/// its tool is not installed, then each other gap by root.
fn detection_rows(rows: &mut Vec<Row>, detection: &Detection, kind: DetectionKind) {
    rows.extend(
        detection
            .paths
            .iter()
            .map(|p| vec![text(format!("{}: ", kind.found)), code(p.as_str())]),
    );
    for host in missing_tool_hosts(detection, kind.tool) {
        let mut row = vec![code(kind.tool), text(" is not installed")];
        match host {
            None => row.push(text(format!(", so {} were not checked", kind.unchecked))),
            Some(h) => {
                row.push(text(" on host "));
                row.push(code(h));
                row.push(text(format!(
                    ", so {} were not checked there",
                    kind.unchecked
                )));
            }
        }
        rows.push(row);
    }
    for gap in detection
        .gaps
        .iter()
        .filter(|g| !g.is_not_installed(kind.tool))
    {
        let mut row = vec![
            text(format!("the {} check could not run on ", kind.found)),
            code(gap.root.as_str()),
        ];
        if let Some(h) = &gap.host {
            row.push(text(" on host "));
            row.push(code(h.as_str()));
        }
        row.push(text(": "));
        row.push(code(gap.reason.as_str()));
        rows.push(row);
    }
}

fn detections(plan: &OwnershipPlan) -> NoticeGroup {
    let mut rows = Vec::new();
    detection_rows(&mut rows, &plan.acl, DetectionKind::ACL);
    detection_rows(&mut rows, &plan.capabilities, DetectionKind::CAPABILITY);
    NoticeGroup {
        title: "ACLs and File Capabilities Not Carried",
        lead: Some(
            "No export carries an ACL or a file capability: set each one below in the \
             Containerfile if the image needs it.",
        ),
        rows,
    }
}

fn image_users(plan: &OwnershipPlan) -> NoticeGroup {
    let mut rows = Vec::new();
    if let Some(users) = plan.image_users {
        rows.push(fixed(
            "Local user delivery is Image: local users are in the image, which is not \
             recommended for production.",
        ));
        if users.credentials.hashes {
            rows.push(fixed(
                "Password hashes kept with Preserve are in an image layer, where anyone who \
                 can pull the image can read them.",
            ));
        }
        if users.credentials.keys {
            rows.push(fixed(
                "The image contains SSH keys kept by this scan: their holders can log in to \
                 every machine built from it.",
            ));
        }
    }
    NoticeGroup {
        title: "Local Users in the Image",
        lead: None,
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export_warning::ExportWarningKind;
    use crate::render::ownership::PlannedPath;
    use crate::render::safety::ExportPath;
    use inspectah_core::types::account_name::AccountName;
    use inspectah_core::types::ownership::{DetectionGap, Mode};

    /// The export warnings carry the plan's counts, then the
    /// after-deployment text as plain text, both notices; a plan with
    /// nothing to report adds neither.
    #[test]
    fn export_warnings_carry_counts_then_after_deployment() {
        assert!(export_warnings(&OwnershipPlan::default()).is_empty());
        let plan = OwnershipPlan {
            paths: vec![PlannedPath {
                path: ExportPath::parse("/opt/foo").expect("path"),
                kind: PlannedKind::File,
                owner: Subject::Root,
                group: Subject::Root,
                mode: Mode::new(0o666).expect("mode"),
                special: SpecialBits::default(),
                notes: vec![PathNote::WorldWritable],
                host: None,
            }],
            ..OwnershipPlan::default()
        };
        let warnings = export_warnings(&plan);
        let texts: Vec<&str> = warnings
            .iter()
            .map(|w| w.text().expect("a text entry"))
            .collect();
        assert_eq!(
            texts[0],
            "Carried file ownership: 1 world-writable path carried. See audit-report.md."
        );
        assert!(
            texts[1].starts_with(
                "Carried file ownership after deployment: /etc files. The image's ownership"
            ),
            "{}",
            texts[1]
        );
        assert!(
            texts[1].ends_with("not with chown on hosts."),
            "{}",
            texts[1]
        );
        assert!(!texts[1].contains('`'), "{}", texts[1]);
        assert_eq!(texts.len(), 2);
        assert!(
            warnings
                .iter()
                .all(|w| w.kind() == ExportWarningKind::Notice)
        );
    }

    /// The "Local Users in the Image" keys row shows exactly when the
    /// image holds kept keys; `users_with_keys` is the users plan's count;
    /// the summary clauses do not change with the keys.
    #[test]
    fn ownership_keys_row() {
        use crate::render::ownership::ImageUsers;
        use crate::render::users::{ContainerfileUserPlan, CredentialsInImage};
        use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
        use serde_json::json;

        const KEYS_ROW: &str = "- The image contains SSH keys kept by this scan: their \
             holders can log in to every machine built from it.";
        let user = |name: &str, uid: u32, home: &str| {
            json!({
                "name": name, "uid": uid, "gid": uid, "home": home,
                "shell": "/bin/bash", "supplementary_groups": [],
                "primary_group": name, "group_gids": {name: uid},
                "ssh_key_count": 1,
                "ssh_keys": [format!("ssh-ed25519 AAAA...test {name}@host")]
            })
        };
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(UserGroupSection {
            local_user_delivery: LocalUserDelivery::Image,
            users: vec![
                user("alice", 1001, "/home/alice"),
                user("dave", 1003, "/home/dave"),
                user("bob", 1002, "/opt/bob"),
            ],
            ..Default::default()
        });
        let uploads = VerifiedUploads::new();
        let plan = OwnershipPlan::from_snapshot(&snap, &uploads);
        let users = plan.image_users.expect("local users in the image");
        assert_eq!(
            users.users_with_keys,
            ContainerfileUserPlan::from_snapshot(&snap, &uploads).users_with_keys_in_image()
        );
        assert_eq!(users.users_with_keys, 2);
        assert_eq!(
            users.credentials,
            CredentialsInImage {
                hashes: false,
                keys: true,
            }
        );
        let md = OwnershipNotice::of(&plan).markdown_lines();
        assert_eq!(md.iter().filter(|l| *l == KEYS_ROW).count(), 1, "{md:#?}");

        let mut without = plan.clone();
        without.image_users = Some(ImageUsers {
            credentials: CredentialsInImage::default(),
            users_with_keys: 0,
        });
        let md = OwnershipNotice::of(&without).markdown_lines();
        assert!(!md.iter().any(|l| l == KEYS_ROW), "{md:#?}");
        assert_eq!(plan.export_notice(), without.export_notice());
        assert_eq!(
            plan.containerfile_counts_line(),
            without.containerfile_counts_line()
        );
    }

    /// A system user whose primary group is local: a single host keeps
    /// the sentence it always had, and a fleet, whose accounts under image
    /// delivery are created in one phase, says the group is created only
    /// with the local users.
    #[test]
    fn local_primary_group_sentence_by_scope() {
        let row = |scope| {
            let plan = OwnershipPlan {
                rows: vec![NoticeRow::Uncreatable {
                    name: AccountName::parse("svc").expect("name"),
                    why: Uncreatable::PrimaryGroupLocal {
                        group: AccountName::parse("localgrp").expect("name"),
                        scope,
                    },
                }],
                ..OwnershipPlan::default()
            };
            OwnershipNotice::of(&plan)
                .markdown_lines()
                .into_iter()
                .find(|l| l.starts_with("- user `svc`"))
                .expect("the row")
        };
        assert_eq!(
            row(SnapshotScope::Host),
            "- user `svc`: its primary group `localgrp` is a local group, \
             created after the System Accounts section"
        );
        assert_eq!(
            row(SnapshotScope::Fleet),
            "- user `svc`: its primary group `localgrp` is a local group, \
             created only with the local users"
        );
    }

    fn gap(root: &str, reason: &str, host: Option<&str>) -> DetectionGap {
        DetectionGap {
            root: root.into(),
            reason: reason.into(),
            host: host.map(str::to_string),
        }
    }

    /// The rows of the notice's ACL and capability group.
    fn detection_group_rows(md: &[String]) -> Vec<&str> {
        md.iter()
            .map(String::as_str)
            .skip_while(|l| !l.starts_with("### ACLs and File Capabilities"))
            .skip(1)
            .take_while(|l| !l.starts_with("### "))
            .filter(|l| l.starts_with("- "))
            .collect()
    }

    /// A tool that is not installed is one row per host saying so and
    /// that the check did not run, with no root; any other gap keeps its
    /// row per root. The counts say the same.
    #[test]
    fn missing_tool_says_not_installed_and_not_checked() {
        let not_installed = |tool: &str| format!("{tool} is not installed");
        let mut plan = OwnershipPlan::default();
        for root in ["/etc", "/opt", "/usr/local"] {
            plan.acl
                .gaps
                .push(gap(root, &not_installed("getfacl"), None));
            plan.capabilities
                .gaps
                .push(gap(root, &not_installed("getcap"), None));
        }
        let md = OwnershipNotice::of(&plan).markdown_lines();
        let rows = detection_group_rows(&md);
        assert_eq!(
            rows,
            [
                "- `getfacl` is not installed, so ACLs were not checked",
                "- `getcap` is not installed, so capabilities were not checked",
            ],
            "{md:?}"
        );
        let counts = plan.containerfile_counts_line().expect("counts");
        assert_eq!(
            counts,
            "# Carried file ownership: getfacl is not installed, so ACLs were not checked; \
             getcap is not installed, so capabilities were not checked; \
             audit-report.md lists each."
        );
        let warnings = export_warnings(&plan);
        assert_eq!(
            warnings[0].text().expect("a text entry"),
            "Carried file ownership: getfacl is not installed, so ACLs were not checked; \
             getcap is not installed, so capabilities were not checked. See audit-report.md."
        );

        // An aggregate: one row per host, and a failure keeps its root.
        let mut fleet = OwnershipPlan::default();
        for host in ["web1", "web2"] {
            for root in ["/etc", "/opt", "/usr/local"] {
                fleet
                    .acl
                    .gaps
                    .push(gap(root, &not_installed("getfacl"), Some(host)));
            }
        }
        fleet
            .capabilities
            .gaps
            .push(gap("/opt", "getcap exited 1: denied", Some("web1")));
        let md = OwnershipNotice::of(&fleet).markdown_lines();
        let rows = detection_group_rows(&md);
        assert_eq!(
            rows,
            [
                "- `getfacl` is not installed on host `web1`, so ACLs were not checked there",
                "- `getfacl` is not installed on host `web2`, so ACLs were not checked there",
                "- the file capability check could not run on `/opt` on host `web1`: \
                 `getcap exited 1: denied`",
            ],
            "{md:?}"
        );
        assert_eq!(
            fleet.containerfile_counts_line().expect("counts"),
            "# Carried file ownership: 1 root where the ACL or capability check could not run; \
             getfacl is not installed on 2 hosts, so ACLs were not checked there; \
             audit-report.md lists each."
        );
    }
}
