//! The fleet notices of the convergence spec § 10 on every surface the
//! pipeline renders: the ownership advisories in the audit report, the
//! accounts whose ids differ (audit report, Containerfile comment beside
//! the pinning line, the warning line), and the host changes the image
//! does not carry (the warning line, and every row with its hosts in the
//! audit report).

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership, OwnershipSection,
    PathRecord, UserLookup,
};
use inspectah_core::types::storage::{StorageSection, VarDirectory};
use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::export_warning::ExportWarningKind;
use inspectah_pipeline::render::audit::render_audit;
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_pipeline::render::fleet_notices::export_warnings;
use inspectah_pipeline::render::report::render_report;
use inspectah_pipeline::render::users::{render_blueprint_toml, render_kickstart};

const APP: &str = "/etc/appsvc/app.conf";
const DATA: &str = "/var/lib/appsvc";

/// The audit report's heading for the fleet advisories and accounts.
const FLEET_SECTION: &str = "## Fleet Advisories and Accounts";

/// The consequence the account listing states (§ 10, § 12.5's
/// R-accounts checks): pinning repairs nothing on disk, because a
/// tmpfiles.d `d` line re-owns only the directory and sysusers leaves an
/// existing account's id alone.
const CONSEQUENCE: [&str; 3] = [
    "files under these directories keep that host's old id",
    "systemd-sysusers leaves the account at its old id",
    TMPFILES_PINNED,
];

/// The measured tmpfiles.d fact (§ 12.5): a `d` line, not any line.
const TMPFILES_PINNED: &str = "A tmpfiles.d line of type d re-owns only the directory it names, \
     not the files inside it, so pinning the id repairs nothing already on disk.";

fn name(n: &str) -> AccountName {
    AccountName::parse(n).expect("an account name")
}

fn named(n: &str, id: u32) -> AccountRef {
    AccountRef::Named { name: name(n), id }
}

fn rec(owner: (&str, u32), group: (&str, u32), bits: u16) -> Ownership {
    Ownership::Recorded {
        owner: named(owner.0, owner.1),
        group: named(group.0, group.1),
        mode: Mode::new(bits).expect("a mode"),
    }
}

/// One host's snapshot, built up section by section.
struct Host(InspectionSnapshot);

impl Host {
    fn new(hostname: &str) -> Self {
        let mut snapshot = InspectionSnapshot::new();
        snapshot
            .meta
            .insert("hostname".into(), serde_json::json!(hostname));
        snapshot.os_release = Some(OsRelease {
            version_id: "9.4".into(),
            ..Default::default()
        });
        snapshot.config = Some(ConfigSection::default());
        snapshot.ownership = Some(OwnershipSection::default());
        Self(snapshot)
    }

    fn section(&mut self) -> &mut OwnershipSection {
        self.0.ownership.as_mut().expect("ownership")
    }

    fn config(mut self, path: &str, content: &str) -> Self {
        let files = &mut self.0.config.as_mut().expect("config").files;
        files.push(ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            ..Default::default()
        });
        self
    }

    fn file(mut self, path: &str, host: Ownership) -> Self {
        self.section().paths.insert(
            Destination::new(path).expect("a destination"),
            PathRecord::File { host, clamp: None },
        );
        self
    }

    /// The local user and same-named group `n` at `id`.
    fn account(self, n: &str, id: u32) -> Self {
        self.account_ids(n, id, id)
    }

    /// The local group `n` at `gid`, with no user of that name.
    fn group_only(mut self, n: &str, gid: u32) -> Self {
        self.section().groups.insert(
            name(n),
            GroupLookup::Found(HostGroup {
                gid,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        self
    }

    /// The local user `n` at `uid` and its same-named group at `gid`.
    fn account_ids(mut self, n: &str, uid: u32, gid: u32) -> Self {
        let id = gid;
        self.section().users.insert(
            name(n),
            UserLookup::Found(HostUser {
                uid,
                primary_group: named(n, id),
                home: format!("/var/lib/{n}"),
                shell: "/sbin/nologin".into(),
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        self.section().groups.insert(
            name(n),
            GroupLookup::Found(HostGroup {
                gid: id,
                source: AccountSource::LocalFiles,
                declared_by: None,
            }),
        );
        self
    }

    /// A carried directory's recorded ownership.
    fn dir(mut self, path: &str, host: Ownership) -> Self {
        self.section().paths.insert(
            Destination::new(path).expect("a destination"),
            PathRecord::Directory { host, clamp: None },
        );
        self
    }

    /// The directory user and same-named group `n` at `id`.
    fn directory_account(mut self, n: &str, id: u32) -> Self {
        self.section().users.insert(
            name(n),
            UserLookup::Found(HostUser {
                uid: id,
                primary_group: named(n, id),
                home: format!("/home/{n}"),
                shell: "/bin/bash".into(),
                source: AccountSource::Directory,
                declared_by: None,
            }),
        );
        self.section().groups.insert(
            name(n),
            GroupLookup::Found(HostGroup {
                gid: id,
                source: AccountSource::Directory,
                declared_by: None,
            }),
        );
        self
    }

    /// The local user `n` at `id` in the users section, its primary group
    /// of the same name and id.
    fn local_user(self, n: &str, id: u32) -> Self {
        self.local_user_ids(n, id, id)
    }

    /// The local user `n` at `uid` in the users section, its primary group
    /// of the same name at `gid`.
    fn local_user_ids(mut self, n: &str, uid: u32, gid: u32) -> Self {
        let section = self
            .0
            .users_groups
            .get_or_insert_with(UserGroupSection::default);
        section.users.push(serde_json::json!({
            "name": n,
            "uid": uid,
            "gid": gid,
            "home": format!("/var/lib/{n}"),
            "shell": "/sbin/nologin",
            "include": true,
            "primary_group": n,
            "group_gids": {n: gid},
            "classification": "service",
            "password_choice": "none",
        }));
        self
    }

    /// A config file whose content the scan could not read.
    fn unread_config(mut self, path: &str) -> Self {
        let files = &mut self.0.config.as_mut().expect("config").files;
        files.push(ConfigFileEntry {
            path: path.into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "over the size cap",
                )),
            },
            ..Default::default()
        });
        self
    }

    /// The active tuned profile.
    fn tuned(mut self, profile: &str) -> Self {
        self.0.kernel_boot = Some(KernelBootSection {
            tuned_active: profile.into(),
            ..Default::default()
        });
        self
    }

    fn var_dir(mut self, path: &str, ownership: Ownership) -> Self {
        self.0
            .storage
            .get_or_insert_with(StorageSection::default)
            .var_directories
            .push(VarDirectory {
                path: path.into(),
                backing: None,
                ownership,
            });
        self
    }
}

/// The hosts written and read back, as the aggregate command reads them,
/// merged and decided.
fn fleet(hosts: Vec<Host>) -> InspectionSnapshot {
    let hosts = hosts
        .into_iter()
        .map(|Host(snapshot)| {
            let json = snapshot.to_validated_json().expect("the host writes");
            InspectionSnapshot::load(&json).expect("the host reads back")
        })
        .collect();
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    decide_fleet(facts)
}

/// `appsvc` at 1001 on web-1 and web-2 and at 2001 on db-3, owning a
/// carried config file and its data directory under /var.
fn account_fleet() -> InspectionSnapshot {
    let host = |label: &str, id: u32| {
        Host::new(label)
            .config(APP, "x\n")
            .file(APP, rec(("appsvc", id), ("appsvc", id), 0o640))
            .account("appsvc", id)
            .var_dir(DATA, rec(("appsvc", id), ("appsvc", id), 0o750))
    };
    fleet(vec![
        host("web-1", 1001),
        host("web-2", 1001),
        host("db-3", 2001),
    ])
}

fn audit_of(snap: &InspectionSnapshot) -> String {
    render_audit(snap, &VerifiedUploads::new())
}

/// The lines of the audit report section headed `heading`, up to the next
/// heading of the same level or above.
fn audit_section<'a>(audit: &'a str, heading: &str) -> Vec<&'a str> {
    let level = heading.chars().take_while(|c| *c == '#').count();
    let mut lines = audit.lines().skip_while(|l| *l != heading);
    let Some(_) = lines.next() else {
        return Vec::new();
    };
    lines
        .take_while(|l| {
            let hashes = l.chars().take_while(|c| *c == '#').count();
            !(hashes > 0 && hashes <= level && l.chars().nth(hashes) == Some(' '))
        })
        .collect()
}

/// § 10 "Ownership": the audit report lists every row with
/// `ownership_differs` or `narrower_mode_elsewhere`, under "Advisories"
/// with each advisory's catalog label.
#[test]
fn ownership_advisories_in_audit_report() {
    let snap = fleet(vec![
        Host::new("web-1")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
        Host::new("web-2")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
        Host::new("db-3")
            .config(APP, "x\n")
            .file(APP, rec(("root", 0), ("app", 1000), 0o600))
            .account("app", 1000),
    ]);
    let audit = audit_of(&snap);
    let section = audit_section(&audit, FLEET_SECTION);
    let advisories = audit_section(&section.join("\n"), "### Advisories").join("\n");
    assert!(
        advisories.contains(&format!(
            "- ℹ **Ownership differs:** `{APP}`. The hosts with the selected variant disagree \
             on owner and group: `app`:`app` (`web-1` and `web-2`) and `root`:`app` (`db-3`)."
        )),
        "the ownership_differs line:\n{audit}"
    );
    assert!(
        advisories.contains(&format!(
            "- ℹ **Narrower mode elsewhere:** `{APP}`. Hosts outside the selected owner and \
             group had a narrower mode: `0600` (`db-3`)."
        )),
        "the narrower_mode_elsewhere line:\n{audit}"
    );

    // A fleet whose hosts agree lists no fleet ownership section.
    let agreeing = fleet(vec![
        Host::new("web-1")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
        Host::new("web-2")
            .config(APP, "x\n")
            .file(APP, rec(("app", 1000), ("app", 1000), 0o644))
            .account("app", 1000),
    ]);
    assert!(
        !audit_of(&agreeing).contains(FLEET_SECTION),
        "nothing to list"
    );
}

/// § 10 "Accounts whose ids differ" (decision 19): the account, its pinned
/// id, each other id with its hosts and the directories recorded as its,
/// with what that means on a host that keeps its own state, in the audit
/// report, as a comment beside the line that pins the id, and as one
/// warning line. No unit and no shell snippet.
#[test]
fn account_listing_on_every_surface() {
    let snap = account_fleet();

    // The audit report.
    let audit = audit_of(&snap);
    let section = audit_section(&audit, FLEET_SECTION).join("\n");
    let accounts = audit_section(&section, "### Accounts Whose Ids Differ");
    let user = accounts
        .iter()
        .find(|l| l.starts_with("- The user `appsvc` has different ids"))
        .unwrap_or_else(|| panic!("the user's line:\n{audit}"));
    for part in [
        "Where the image or provisioning creates it, it gets id 1001; hosts also hold it at \
         2001 (`db-3`).",
        "Directories recorded as its: `/var/lib/appsvc`.",
    ]
    .into_iter()
    .chain(CONSEQUENCE)
    {
        assert!(user.contains(part), "{part:?} in {user}");
    }
    assert!(
        accounts
            .iter()
            .any(|l| l.starts_with("- The group `appsvc` has different ids")),
        "the group's line:\n{audit}"
    );

    // The Containerfile: a comment beside the line that pins the id, in
    // the accounts block, ahead of its RUN.
    let containerfile = render_containerfile(&snap, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let pin = lines
        .iter()
        .position(|l| l.contains("useradd -r -M -u 1001 -g appsvc"))
        .unwrap_or_else(|| panic!("the pinning line:\n{containerfile}"));
    let run = lines[..pin]
        .iter()
        .rposition(|l| l.starts_with("RUN "))
        .expect("the accounts RUN");
    let comment = lines[..run]
        .iter()
        .rev()
        .take_while(|l| l.starts_with('#'))
        .find(|l| l.starts_with("# The user appsvc has different ids"))
        .unwrap_or_else(|| panic!("the comment beside the pinning line:\n{containerfile}"));
    for part in [
        "Where the image or provisioning creates it, it gets id 1001; hosts also hold it at \
         2001 (db-3).",
        "Directories recorded as its: /var/lib/appsvc.",
    ]
    .into_iter()
    .chain(CONSEQUENCE)
    {
        assert!(comment.contains(part), "{part:?} in {comment}");
    }

    // The warning line the aggregate command prints and the export sends.
    let warnings = export_warnings(&snap);
    let user_lines: Vec<String> = warnings
        .iter()
        .filter(|w| w.text().starts_with("The user appsvc has different ids"))
        .map(|w| w.to_string())
        .collect();
    assert_eq!(user_lines.len(), 1, "one line for the user: {warnings:?}");
    assert!(user_lines[0].starts_with("Notice: The user appsvc"));
    for part in CONSEQUENCE {
        assert!(
            user_lines[0].contains(part),
            "{part:?} in {}",
            user_lines[0]
        );
    }

    // No unit and no shell snippet, on any of the three.
    let all_text = [
        accounts.join("\n"),
        comment.to_string(),
        user_lines.join("\n"),
    ]
    .join("\n");
    for snippet in ["chown", "[Unit]", "ExecStart", "systemctl", "Z /", "find "] {
        assert!(!all_text.contains(snippet), "{snippet:?} in:\n{all_text}");
    }
}

/// Every account gets its warning line, however many there are: the
/// list the aggregate command prints and the export sends is complete.
/// Only the response header bounds its size, where refine serializes it
/// (`warnings_header_value` in the web crate). The audit report lists
/// every one too.
#[test]
fn account_warnings_name_every_account() {
    let names = ["svc-a", "svc-b", "svc-c", "svc-d", "svc-e"];
    let host = |label: &str, base: u32| {
        let mut host = Host::new(label);
        for (i, n) in names.iter().enumerate() {
            let id = base + i as u32;
            let path = format!("/etc/{n}.conf");
            host = host
                .config(&path, "x\n")
                .file(&path, rec((n, id), (n, id), 0o640))
                .account(n, id);
        }
        host
    };
    let snap = fleet(vec![host("web-1", 1001), host("web-2", 2001)]);
    let warnings = export_warnings(&snap);
    let accounts: Vec<&str> = warnings
        .iter()
        .map(|w| w.text())
        .filter(|t| t.contains("has different ids"))
        .collect();
    assert_eq!(accounts.len(), names.len() * 2, "{warnings:?}");
    for n in names {
        for namespace in ["user", "group"] {
            let lead = format!("The {namespace} {n} has different ids");
            assert_eq!(
                accounts.iter().filter(|t| t.starts_with(&lead)).count(),
                1,
                "{lead}: {warnings:?}"
            );
        }
    }
    assert!(
        warnings
            .iter()
            .all(|w| !w.text().contains(" more accounts")),
        "no line stands in for others: {warnings:?}"
    );
    let audit = audit_of(&snap);
    let section = audit_section(&audit, FLEET_SECTION).join("\n");
    assert_eq!(
        audit_section(&section, "### Accounts Whose Ids Differ")
            .iter()
            .filter(|l| l.starts_with("- "))
            .count(),
        names.len() * 2,
        "every user and group:\n{audit}"
    );
}

/// § 10 "Host changes not carried": one warning line with the count by
/// reason and the first few paths; the audit report lists every row with
/// its hosts.
#[test]
fn host_changes_not_carried_warning() {
    let snap = fleet(vec![
        Host::new("web-1")
            .config("/etc/only-web-1.conf", "hardened\n")
            .config("/etc/differs.conf", "x\n"),
        Host::new("web-2").config("/etc/differs.conf", "x\n"),
        Host::new("db-3").config("/etc/differs.conf", "hardened\n"),
    ]);
    let warnings = export_warnings(&snap);
    let line = warnings
        .iter()
        .find(|w| {
            w.text()
                .starts_with("The image leaves out content some hosts changed.")
        })
        .unwrap_or_else(|| panic!("the host changes line: {warnings:?}"));
    assert_eq!(line.kind(), ExportWarningKind::Notice);
    assert_eq!(
        line.text(),
        "The image leaves out content some hosts changed. Rows by reason: content differs per \
         host, 0; not on every host, 1; not included on every host, 0; another variant selected, \
         1. Among them: /etc/differs.conf and /etc/only-web-1.conf. inspectah cannot tell which \
         copy is stricter, so check that no host's hardened copy is left out. audit-report.md \
         lists each one with its hosts."
    );

    let audit = audit_of(&snap);
    let rows = audit_section(&audit, "## Host Changes Not Carried");
    for row in [
        "| `/etc/differs.conf` | Another variant selected | `db-3` |",
        "| `/etc/only-web-1.conf` | Not on every host | `web-1` |",
    ] {
        assert!(rows.contains(&row), "{row} in:\n{audit}");
    }

    // A fleet whose hosts agree drops nothing and says nothing.
    let agreeing = fleet(vec![
        Host::new("web-1").config("/etc/same.conf", "x\n"),
        Host::new("web-2").config("/etc/same.conf", "x\n"),
    ]);
    assert!(export_warnings(&agreeing).is_empty());
    assert!(!audit_of(&agreeing).contains("## Host Changes Not Carried"));
}

/// Every host value a warning line holds is bounded and printable, since
/// the line rides in the `x-export-warnings` header.
#[test]
fn fleet_warning_values_are_header_safe() {
    let long = format!("/etc/{}\u{7f}é.conf", "a".repeat(300));
    let snap = fleet(vec![
        Host::new("web-1").config(&long, "x\n"),
        Host::new("web-2"),
    ]);
    let warnings = export_warnings(&snap);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let text = warnings[0].text();
    assert!(text.bytes().all(|b| (0x20..0x7f).contains(&b)), "{text}");
    assert!(text.len() < 600, "{} bytes: {text}", text.len());
}

/// The HTML report's fleet advisories: the part of the page from the
/// fleet advisory list on. Empty when the page has none.
fn html_fleet_advisories(html: &str) -> &str {
    html.find("class=\"fleet-advisories\"")
        .map_or("", |start| &html[start..])
}

/// The audit report's fleet `### Advisories` list.
fn audit_fleet_advisories(audit: &str) -> String {
    let section = audit_section(audit, FLEET_SECTION).join("\n");
    audit_section(&section, "### Advisories").join("\n")
}

/// § 10 "Advisories": both reports list each fleet item's computed
/// advisories, `tied_winner`, `minority_winner`, `payload_differs` and
/// `content_not_read`, under "Advisories" with the catalog label, computed
/// from the stored facts (§ 3.4 rule 2).
#[test]
fn item_advisories_in_both_reports() {
    let snap = fleet(vec![
        Host::new("web-1")
            .config("/etc/three.conf", "a\n")
            .config("/etc/unread.conf", "x\n")
            .tuned("app-a"),
        Host::new("web-2")
            .config("/etc/three.conf", "b\n")
            .config("/etc/unread.conf", "x\n")
            .tuned("app-a"),
        Host::new("db-3")
            .config("/etc/three.conf", "c\n")
            .unread_config("/etc/unread.conf")
            .tuned("app-b"),
    ]);
    let audit = audit_of(&snap);
    let advisories = audit_fleet_advisories(&audit);
    for line in [
        "- ℹ **Tied winner:** `/etc/three.conf`. The variant on ",
        "- ℹ **Minority winner:** `/etc/three.conf`. The selected variant is on 1 of 3 hosts, \
         fewer than half.",
        "- ℹ **Content not read:** `/etc/unread.conf`. 1 host has this item, but its copy could \
         not be read.",
        "- ℹ **Payload differs:** `app-a`. 2 of 3 hosts have the carried payload.",
    ] {
        assert!(advisories.contains(line), "{line:?} in:\n{audit}");
    }

    let html = render_report(&snap, &RenderContext { target: None });
    let listed = html_fleet_advisories(&html);
    for text in [
        "Tied winner",
        "Minority winner",
        "The selected variant is on 1 of 3 hosts, fewer than half.",
        "Content not read",
        "1 host has this item, but its copy could not be read.",
        "Payload differs",
        "2 of 3 hosts have the carried payload.",
        "/etc/three.conf",
        "/etc/unread.conf",
        "app-a",
    ] {
        assert!(
            listed.contains(text),
            "{text:?} in the HTML fleet advisories"
        );
    }

    // A fleet whose hosts agree lists none in either report.
    let agreeing = fleet(vec![
        Host::new("web-1").config("/etc/same.conf", "x\n"),
        Host::new("web-2").config("/etc/same.conf", "x\n"),
    ]);
    assert!(!audit_of(&agreeing).contains(FLEET_SECTION));
    let html = render_report(&agreeing, &RenderContext { target: None });
    assert_eq!(html_fleet_advisories(&html), "");
}

/// § 10 "Advisories": both reports list the ownership and account
/// advisories, `account_id_varies`, `account_not_pinned` and
/// `account_source_differs` among them, each with its catalog label.
#[test]
fn ownership_and_account_advisories_in_both_reports() {
    let host = |label: &str, id: u32| {
        Host::new(label)
            .config(APP, "x\n")
            .file(APP, rec(("appsvc", id), ("appsvc", id), 0o640))
            .account("appsvc", id)
            .var_dir(DATA, rec(("appsvc", id), ("appsvc", id), 0o750))
    };
    let snap = fleet(vec![
        // `svc-a` and `svc-b` both want 3001; `svc-a` is pinned first and
        // `svc-b` has no id left (§ 6.10 rule 4).
        host("web-1", 1001)
            .account("svc-a", 3001)
            .account("mixed", 4001),
        host("web-2", 1001)
            .account("svc-b", 3001)
            .directory_account("mixed", 4001),
        host("db-3", 2001).file(APP, rec(("root", 0), ("appsvc", 2001), 0o600)),
    ]);
    let audit = audit_of(&snap);
    let advisories = audit_fleet_advisories(&audit);
    for line in [
        "- ℹ **Account id varies:** user `appsvc`. `appsvc` has different ids on different \
         hosts: 1001 (`web-1` and `web-2`) and 2001 (`db-3`). It is pinned to id 1001.",
        "- ℹ **Account id varies:** group `appsvc`.",
        "- ℹ **Account not pinned:** user `svc-b`. No id was left to pin `svc-b` to. Its ids on \
         the hosts: 3001 (`web-2`).",
        "- ℹ **Account source differs:** user `mixed`.",
        "- ℹ **Ownership differs:** `/etc/appsvc/app.conf`.",
    ] {
        assert!(advisories.contains(line), "{line:?} in:\n{audit}");
    }

    let html = render_report(&snap, &RenderContext { target: None });
    let listed = html_fleet_advisories(&html);
    for text in [
        "Account id varies",
        "user appsvc",
        "group appsvc",
        "Account not pinned",
        "user svc-b",
        "Account source differs",
        "user mixed",
        "Ownership differs",
        APP,
    ] {
        assert!(
            listed.contains(text),
            "{text:?} in the HTML fleet advisories"
        );
    }
}

/// A directory account's listing (decision 16, Tasks 22 and 23): the
/// image never creates it, so the text says how its files are owned
/// instead, by number when pinned and by root when not, and says nothing
/// about sysusers, which declares no directory account.
#[test]
fn directory_account_listing_says_the_image_does_not_create_it() {
    let pinned = fleet(vec![
        Host::new("web-1")
            .var_dir(
                "/var/lib/dirsvc",
                rec(("dirsvc", 5001), ("dirsvc", 5001), 0o750),
            )
            .directory_account("dirsvc", 5001),
        Host::new("web-2")
            .var_dir(
                "/var/lib/dirsvc",
                rec(("dirsvc", 5001), ("dirsvc", 5001), 0o750),
            )
            .directory_account("dirsvc", 5001),
        Host::new("db-3")
            .var_dir(
                "/var/lib/dirsvc",
                rec(("dirsvc", 5002), ("dirsvc", 5002), 0o750),
            )
            .directory_account("dirsvc", 5002),
    ]);
    // `aaa` and `zzz` both want 5001; `aaa` is pinned first, and the
    // directory account `zzz` has no id left.
    let unpinned = fleet(vec![
        Host::new("web-1").account("aaa", 5001),
        Host::new("web-2").directory_account("zzz", 5001),
    ]);
    let cases = [
        (
            &pinned,
            "dirsvc",
            "The directory user dirsvc has different ids on different hosts. The image does not \
             create it: the files the image carries for it are owned by the number 5001. Hosts \
             also hold it at 5002 (db-3). Directories recorded as its: /var/lib/dirsvc.",
            TMPFILES_PINNED,
        ),
        (
            &unpinned,
            "zzz",
            "No id was left to pin the directory user zzz to, so the image does not create it \
             and the files the image carries for it are owned by root. The hosts hold it at \
             5001 (web-2).",
            "A tmpfiles.d line of type d re-owns only the directory it names, not the files \
             inside it, so the build repairs nothing already on disk.",
        ),
    ];
    for (snap, account, lead, tail) in cases {
        let warnings = export_warnings(snap);
        let line = warnings
            .iter()
            .map(|w| w.text())
            .find(|t| t.contains(&format!("directory user {account} ")))
            .unwrap_or_else(|| panic!("{account}'s line: {warnings:?}"));
        assert!(line.starts_with(lead), "{lead:?}\nin {line}");
        assert!(line.ends_with(tail), "{tail:?}\nin {line}");
        for wrong in [
            "The image creates",
            "an id the build picks",
            "systemd-sysusers",
        ] {
            assert!(!line.contains(wrong), "{wrong:?} in {line}");
        }
        let audit = audit_of(snap);
        assert!(
            audit.contains(&format!("- The directory user `{account}`"))
                || audit.contains(&format!(
                    "- No id was left to pin the directory user `{account}`"
                )),
            "{account} in the audit report:\n{audit}"
        );
    }
}

/// A host whose local account `n` (user and same-named group) is at `id`,
/// owning a carried file, its directory and a `/var` directory.
fn local_account_host(host: Host, n: &str, id: u32) -> Host {
    local_account_host_ids(host, n, id, id)
}

/// [`local_account_host`] with the user at `uid` and its group at `gid`.
fn local_account_host_ids(host: Host, n: &str, uid: u32, gid: u32) -> Host {
    let path = format!("/etc/{n}/app.conf");
    host.config(&path, "x\n")
        .file(&path, rec((n, uid), (n, gid), 0o640))
        .dir(&format!("/etc/{n}"), rec((n, uid), (n, gid), 0o750))
        .account_ids(n, uid, gid)
        .local_user_ids(n, uid, gid)
}

/// `fleet`, its local users delivered by `delivery`.
fn delivered(mut snap: InspectionSnapshot, delivery: LocalUserDelivery) -> InspectionSnapshot {
    snap.users_groups
        .as_mut()
        .expect("the users section")
        .local_user_delivery = delivery;
    snap
}

/// `snap` with every config file included, as an operator includes a
/// file not every host has, so its ownership is planned.
fn every_config_included(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    for file in &mut snap.config.as_mut().expect("config").files {
        file.disposition = Disposition::Decided {
            include: true,
            reason: None,
            edited: true,
        };
    }
    snap
}

/// The index of the first line holding every one of `parts`.
fn line_with(lines: &[&str], parts: &[&str]) -> Option<usize> {
    lines
        .iter()
        .position(|l| parts.iter().all(|p| l.contains(p)))
}

/// Whether a comment starting `lead` sits in the comment lines right
/// above line `at`.
fn comment_above(lines: &[&str], at: usize, lead: &str) -> bool {
    lines[..at]
        .iter()
        .rev()
        .take_while(|l| l.starts_with('#'))
        .any(|l| l.starts_with(lead))
}

/// § 6.10: every path that creates an account honors the pinned id, also
/// when the first host by name (whose entry the users section keeps)
/// holds a minority id. `db-3` sorts first and holds 2001; `web-1` and
/// `web-2` hold 1001, the pinned id. The listing, the users block, the
/// kickstart, the blueprint and the numeric ownership all say 1001.
#[test]
fn account_creation_honors_the_pinned_id_with_a_minority_first_host() {
    let fleet_of = || {
        fleet(vec![
            local_account_host(Host::new("db-3"), "appsvc", 2001),
            local_account_host(Host::new("web-1"), "appsvc", 1001),
            local_account_host(Host::new("web-2"), "appsvc", 1001),
        ])
    };

    // The listing names the pinned id.
    let image = delivered(fleet_of(), LocalUserDelivery::Image);
    let listing = export_warnings(&image)
        .into_iter()
        .map(|w| w.text().to_string())
        .find(|t| t.starts_with("The user appsvc has different ids"))
        .expect("the user's line");
    assert!(listing.contains("it gets id 1001"), "{listing}");
    assert!(
        listing.contains("hosts also hold it at 2001 (db-3)"),
        "{listing}"
    );

    // Image delivery: the users block creates both at 1001, with the
    // comment above each; the early directory block owns the carried
    // directory by the same number.
    let containerfile = render_containerfile(&image, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let useradd = line_with(&lines, &["RUN useradd -M -u 1001 -g appsvc", " appsvc"])
        .unwrap_or_else(|| panic!("useradd at 1001:\n{containerfile}"));
    assert!(comment_above(
        &lines,
        useradd,
        "# The user appsvc has different ids"
    ));
    let group = line_with(&lines, &["groupadd -g 1001 appsvc"])
        .unwrap_or_else(|| panic!("groupadd at 1001:\n{containerfile}"));
    assert!(comment_above(
        &lines,
        group,
        "# The group appsvc has different ids"
    ));
    assert!(
        line_with(&lines, &["1001:1001", "/etc/appsvc"]).is_some(),
        "the directory owned by 1001:\n{containerfile}"
    );
    for wrong in ["-u 2001", "-g 2001", "2001:"] {
        assert!(
            !lines
                .iter()
                .any(|l| !l.starts_with('#') && l.contains(wrong)),
            "{wrong:?} in:\n{containerfile}"
        );
    }

    // Provisioning: the kickstart and the blueprint create it at 1001, and
    // the carried files are owned by that number.
    let provisioning = delivered(fleet_of(), LocalUserDelivery::Provisioning);
    let kickstart = render_kickstart(&provisioning);
    assert!(
        kickstart.contains("user --name=appsvc --uid=1001 --gid=1001"),
        "{kickstart}"
    );
    let blueprint = render_blueprint_toml(&provisioning);
    assert!(blueprint.contains("uid = 1001"), "{blueprint}");
    assert!(blueprint.contains("gid = 1001"), "{blueprint}");
    assert!(!blueprint.contains("2001"), "{blueprint}");
    let containerfile = render_containerfile(&provisioning, None, None);
    assert!(
        containerfile
            .lines()
            .any(|l| l.contains("1001:1001") && l.contains("/etc/appsvc/app.conf")),
        "the file owned by 1001:1001:\n{containerfile}"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| !l.starts_with('#') && l.contains("2001")),
        "{containerfile}"
    );
}

/// § 6.10 rule 4: an account with no id left is created with no fixed id
/// on every path, after the accounts with one, so automatic allocation
/// cannot take a pinned id first. `svc-b` holds 3001 on two hosts and is
/// pinned; `svc-a` holds it on one and has no id left, and sorts first.
/// Each file is on only some hosts, so the operator includes them.
#[test]
fn an_account_with_no_id_left_gets_no_fixed_id() {
    let fleet_of = || {
        every_config_included(fleet(vec![
            local_account_host(Host::new("web-1"), "svc-a", 3001),
            local_account_host(Host::new("web-2"), "svc-b", 3001),
            local_account_host(Host::new("web-3"), "svc-b", 3001),
        ]))
    };

    let image = delivered(fleet_of(), LocalUserDelivery::Image);
    let listing = export_warnings(&image)
        .into_iter()
        .map(|w| w.text().to_string())
        .find(|t| t.starts_with("No id was left to pin the user svc-a"))
        .expect("svc-a's line");
    assert!(!listing.contains("3001;"), "{listing}");

    let containerfile = render_containerfile(&image, None, None);
    let lines: Vec<&str> = containerfile.lines().collect();
    let pinned = line_with(&lines, &["RUN useradd -M -u 3001 -g svc-b", " svc-b"])
        .unwrap_or_else(|| panic!("svc-b at 3001:\n{containerfile}"));
    let unpinned = line_with(&lines, &["RUN useradd -M -g svc-a", " svc-a"])
        .unwrap_or_else(|| panic!("svc-a with no -u:\n{containerfile}"));
    assert!(pinned < unpinned, "the fixed id first:\n{containerfile}");
    assert!(comment_above(
        &lines,
        unpinned,
        "# No id was left to pin the user svc-a"
    ));
    let pinned_group = line_with(&lines, &["groupadd -g 3001 svc-b"])
        .unwrap_or_else(|| panic!("svc-b's group at 3001:\n{containerfile}"));
    let unpinned_group = line_with(&lines, &["groupadd svc-a"])
        .unwrap_or_else(|| panic!("svc-a's group with no -g:\n{containerfile}"));
    assert!(pinned_group < unpinned_group, "{containerfile}");
    assert!(
        !lines.iter().any(|l| !l.starts_with('#')
            && l.contains("svc-a")
            && (l.contains("3001") || l.contains("-g 0") || l.contains("-u 0"))),
        "svc-a at no fixed id:\n{containerfile}"
    );
    // The ownership block names it, once the users block made it.
    assert!(
        lines
            .iter()
            .any(|l| l.contains("chown -h svc-a:svc-a /etc/svc-a /etc/svc-a/app.conf")),
        "{containerfile}"
    );
    // Its directory is created before the users block, so it cannot
    // name svc-a by number; it is root there.
    assert!(
        !lines
            .iter()
            .any(|l| !l.starts_with('#') && l.contains("/etc/svc-a") && l.contains("3001")),
        "{containerfile}"
    );

    let provisioning = delivered(fleet_of(), LocalUserDelivery::Provisioning);
    let kickstart = render_kickstart(&provisioning);
    let ks: Vec<&str> = kickstart.lines().collect();
    let pinned = line_with(&ks, &["user --name=svc-b --uid=3001 --gid=3001"])
        .unwrap_or_else(|| panic!("{kickstart}"));
    let unpinned = ks
        .iter()
        .position(|l| l.starts_with("user --name=svc-a"))
        .unwrap_or_else(|| panic!("{kickstart}"));
    assert!(pinned < unpinned, "{kickstart}");
    assert!(
        !ks[unpinned].contains("--uid") && !ks[unpinned].contains("--gid"),
        "{kickstart}"
    );
    let blueprint = render_blueprint_toml(&provisioning);
    let svc_a = blueprint
        .split("[[customizations.user]]")
        .find(|b| b.contains("name = \"svc-a\""))
        .unwrap_or_else(|| panic!("{blueprint}"));
    assert!(
        !svc_a.contains("uid =") && !svc_a.contains("gid ="),
        "{blueprint}"
    );
    // svc-b's files are owned by its number; svc-a's, with no id to own
    // them by, fall back to root and never take 3001.
    let containerfile = render_containerfile(&provisioning, None, None);
    assert!(
        containerfile
            .lines()
            .any(|l| l.contains("3001:3001") && l.contains("/etc/svc-b/app.conf")),
        "{containerfile}"
    );
    assert!(
        containerfile.contains("chown -h root:root /etc/svc-a \\"),
        "{containerfile}"
    );
    assert!(
        !containerfile
            .lines()
            .any(|l| !l.starts_with('#') && l.contains("3001") && l.contains("/etc/svc-a")),
        "{containerfile}"
    );
}

/// Provisioning reserves each namespace on its own (§ 6.10): every fixed
/// gid is created before any account whose gid is allocated, and every
/// user with a fixed uid before any user without one. `z` holds uid 1001
/// on two hosts and is pinned, its group losing gid 2001 to `a`'s
/// (a tie, `a` first by name); `a`'s user has no uid left. So `a` has a
/// fixed gid and no fixed uid, `z` the other way round.
#[test]
fn provisioning_reserves_uids_and_gids_separately() {
    let snap = every_config_included(fleet(vec![
        local_account_host_ids(Host::new("web-1"), "a", 1001, 2001),
        local_account_host_ids(Host::new("web-2"), "z", 1001, 2001),
        local_account_host_ids(Host::new("web-3"), "z", 1001, 2001),
        Host::new("web-4").group_only("a", 2001),
    ]));
    let snap = delivered(snap, LocalUserDelivery::Provisioning);

    let kickstart = render_kickstart(&snap);
    let ks: Vec<&str> = kickstart.lines().collect();
    let group_a = line_with(&ks, &["group --name=a --gid=2001"])
        .unwrap_or_else(|| panic!("a's group created first:\n{kickstart}"));
    let user_z = line_with(&ks, &["user --name=z --uid=1001"])
        .unwrap_or_else(|| panic!("z at uid 1001:\n{kickstart}"));
    let user_a = ks
        .iter()
        .position(|l| l.starts_with("user --name=a "))
        .unwrap_or_else(|| panic!("{kickstart}"));
    let first_user = ks
        .iter()
        .position(|l| l.starts_with("user "))
        .expect("a user");
    assert!(group_a < first_user, "every fixed gid first:\n{kickstart}");
    assert!(user_z < user_a, "the fixed uid first:\n{kickstart}");
    assert!(!ks[user_z].contains("--gid"), "{kickstart}");
    assert!(!ks[user_a].contains("--uid"), "{kickstart}");
    assert!(ks[user_a].contains("--gid=2001"), "{kickstart}");

    let blueprint = render_blueprint_toml(&snap);
    let at = |needle: &str| {
        blueprint
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} in:\n{blueprint}"))
    };
    let group_a = at("[[customizations.group]]\nname = \"a\"\ngid = 2001");
    let user_z = at("[[customizations.user]]\nname = \"z\"\nuid = 1001");
    let user_a = at("[[customizations.user]]\nname = \"a\"");
    assert!(group_a < user_z && user_z < user_a, "{blueprint}");
}

/// § 6.10 across the two blocks: the system accounts block runs before
/// the packages and the local users, so its automatic allocation must
/// not take an id a later local account is pinned to. `sysx`, a system
/// account owning a carried file, holds 990 on one host; the local
/// `loc` holds 990 on two and is pinned, user and group. The accounts
/// block holds uid 990 and gid 990 while it creates `sysx` with no fixed
/// id, then frees them for `loc`, whichever way `loc` is delivered.
#[test]
fn system_accounts_never_take_a_later_local_id() {
    for delivery in [LocalUserDelivery::Image, LocalUserDelivery::Provisioning] {
        let snap = every_config_included(fleet(vec![
            Host::new("web-1")
                .config("/etc/sysx.conf", "x\n")
                .file("/etc/sysx.conf", rec(("sysx", 990), ("sysx", 990), 0o640))
                .account("sysx", 990),
            local_account_host(Host::new("web-2"), "loc", 990),
            local_account_host(Host::new("web-3"), "loc", 990),
        ]));
        let snap = delivered(snap, delivery);
        let containerfile = render_containerfile(&snap, None, None);
        let lines: Vec<&str> = containerfile.lines().collect();
        let find = |parts: &[&str]| {
            line_with(&lines, parts)
                .unwrap_or_else(|| panic!("{delivery:?}: {parts:?} in:\n{containerfile}"))
        };
        let hold_gid = find(&["groupadd -r -g 990 inspectah-hold-g990"]);
        let sysx_group = find(&["groupadd -r sysx"]);
        let free_gid = find(&["groupdel inspectah-hold-g990"]);
        let hold_uid = find(&["useradd -r -M -N -g root -u 990", "inspectah-hold-u990"]);
        let sysx_user = find(&["useradd -r", " sysx"]);
        let free_uid = find(&["userdel inspectah-hold-u990"]);
        assert!(
            hold_gid < sysx_group && sysx_group < free_gid,
            "{delivery:?}: gid 990 held around sysx's group:\n{containerfile}"
        );
        assert!(
            hold_uid < sysx_user && sysx_user < free_uid,
            "{delivery:?}: uid 990 held around sysx's user:\n{containerfile}"
        );
        assert!(
            !lines[sysx_group].contains("-g ") && !lines[sysx_user].contains("-u "),
            "{delivery:?}: sysx has no fixed id:\n{containerfile}"
        );
        // `loc` is then created at 990: by the users block in the image,
        // or at provisioning.
        match delivery {
            LocalUserDelivery::Image => {
                let loc = find(&["RUN useradd -M -u 990 -g loc", " loc"]);
                assert!(free_uid < loc, "{containerfile}");
            }
            LocalUserDelivery::Provisioning => {
                let kickstart = render_kickstart(&snap);
                assert!(
                    kickstart.contains("user --name=loc --uid=990 --gid=990"),
                    "{kickstart}"
                );
            }
        }
    }
}

/// Both reports' users tables show the ids the creation lines write: a
/// fleet's selected id, and "not fixed" where none was left, never the
/// first host's recorded id.
#[test]
fn users_tables_show_the_delivered_ids() {
    let minority_first = delivered(
        fleet(vec![
            local_account_host(Host::new("db-3"), "appsvc", 2001),
            local_account_host(Host::new("web-1"), "appsvc", 1001),
            local_account_host(Host::new("web-2"), "appsvc", 1001),
        ]),
        LocalUserDelivery::Image,
    );
    let audit = audit_of(&minority_first);
    assert!(audit.contains("| appsvc | 1001 |"), "{audit}");
    let html = render_report(&minority_first, &RenderContext { target: None });
    assert!(
        html.contains("<td>appsvc</td>\n      <td>1001</td>\n      <td>1001</td>"),
        "the HTML users row"
    );

    let exhausted = delivered(
        fleet(vec![
            local_account_host(Host::new("web-1"), "svc-a", 3001),
            local_account_host(Host::new("web-2"), "svc-b", 3001),
            local_account_host(Host::new("web-3"), "svc-b", 3001),
        ]),
        LocalUserDelivery::Image,
    );
    let audit = audit_of(&exhausted);
    assert!(audit.contains("| svc-a | not fixed |"), "{audit}");
    assert!(audit.contains("| svc-b | 3001 |"), "{audit}");
    let html = render_report(&exhausted, &RenderContext { target: None });
    assert!(
        html.contains("<td>svc-a</td>\n      <td>not fixed</td>\n      <td>not fixed</td>"),
        "the HTML users row"
    );
}
