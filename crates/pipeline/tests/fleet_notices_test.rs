//! The fleet notices of the convergence spec § 10 on every surface the
//! pipeline renders: the ownership advisories in the audit report, the
//! accounts whose ids differ (audit report, Containerfile comment beside
//! the pinning line, the warning line), and the host changes the image
//! does not carry (the warning line, and every row with its hosts in the
//! audit report).

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership, OwnershipSection,
    PathRecord, UserLookup,
};
use inspectah_core::types::storage::{StorageSection, VarDirectory};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::defaults::decide_fleet;
use inspectah_pipeline::export_warning::ExportWarningKind;
use inspectah_pipeline::render::audit::render_audit;
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_pipeline::render::fleet_notices::{ACCOUNT_WARNINGS_MAX, export_warnings};

const APP: &str = "/etc/appsvc/app.conf";
const DATA: &str = "/var/lib/appsvc";

/// The consequence the account listing states (§ 10, § 12.5's
/// R-accounts checks): pinning repairs nothing on disk, because a
/// tmpfiles.d line re-owns only the directory and sysusers leaves an
/// existing account's id alone.
const CONSEQUENCE: [&str; 3] = [
    "files under these directories keep that host's old id",
    "systemd-sysusers leaves the account at its old id",
    "A tmpfiles.d line re-owns only the directory it names, not the files inside it, \
     so pinning the id repairs nothing already on disk.",
];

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
    fn account(mut self, n: &str, id: u32) -> Self {
        self.section().users.insert(
            name(n),
            UserLookup::Found(HostUser {
                uid: id,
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
    let section = audit_section(&audit, "## Fleet Ownership and Accounts");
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
        !audit_of(&agreeing).contains("## Fleet Ownership and Accounts"),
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
    let section = audit_section(&audit, "## Fleet Ownership and Accounts").join("\n");
    let accounts = audit_section(&section, "### Accounts Whose Ids Differ");
    let user = accounts
        .iter()
        .find(|l| l.starts_with("- The user `appsvc` has different ids"))
        .unwrap_or_else(|| panic!("the user's line:\n{audit}"));
    for part in [
        "The image creates it with id 1001; hosts also hold it at 2001 (`db-3`).",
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
        "The image creates it with id 1001; hosts also hold it at 2001 (db-3).",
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

/// More accounts than the warnings name are counted in one more line; the
/// audit report lists every one.
#[test]
fn account_warnings_are_bounded() {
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
    assert_eq!(accounts.len(), ACCOUNT_WARNINGS_MAX, "{warnings:?}");
    let tail = warnings.last().expect("a tail line");
    assert_eq!(tail.kind(), ExportWarningKind::Notice);
    assert_eq!(
        tail.text(),
        "7 more accounts have different ids on different hosts. audit-report.md lists every one."
    );
    let audit = audit_of(&snap);
    let section = audit_section(&audit, "## Fleet Ownership and Accounts").join("\n");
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
