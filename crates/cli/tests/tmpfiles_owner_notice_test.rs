//! A carried tmpfiles.d line naming an account the image cannot get is
//! named in the Containerfile and the audit report, on both export
//! paths, in the scan's HTML audit report (the refine export writes
//! none), and in refine's decision data.
//!
//! `systemd-tmpfiles` skips a line whose user it cannot resolve and
//! `systemd-tmpfiles-setup` counts that as success, so the directory is
//! silently missing on a deployed host. The ownership plan gives the
//! image every account it can (spec § 5.7): a local user provisioning
//! or the users block delivers, a system account a package or
//! `sysusers/` creates. What is named is what it cannot: a name the host did not
//! know, a local user neither delivers, a name the export may not write.

use crate::sysctl_hosts::{SysctlHost, export_session, render_export, scan_with, session};
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::users::UsersGroupsInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::render::tmpfiles_accounts::{MissingOwner, remedy_text};
use inspectah_pipeline::staging::StagingDir;
use inspectah_refine::types::RefinementOp;

const FRAGMENT: &str = "/etc/tmpfiles.d/appone.conf";

/// A delivered local account's line, one naming root, one a system
/// account the build creates, one by number, and one naming an account
/// the host did not know.
const FRAGMENT_CONTENT: &str = "d /var/lib/appone/cache 0750 appuser appgroup 30d\n\
                                d /var/lib/appone/run 0755 root root -\n\
                                d /var/lib/appone/web 0755 apache apache -\n\
                                d /var/lib/appone/spool 0750 1001 1001 -\n\
                                d /var/lib/appone/ghost 0750 ghost - -\n";

/// The host's account files for [`scanned_host`].
const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
                      apache:x:48:48:Apache:/usr/share/httpd:/sbin/nologin\n\
                      appuser:x:1001:1001::/home/appuser:/bin/bash\n";
const GROUP: &str = "root:x:0:\napache:x:48:\nappgroup:x:1001:\n";

/// The audit report row that names the unknown account's line.
const AUDIT_ROW: &str = "- `/etc/tmpfiles.d/appone.conf`: `/var/lib/appone/ghost` needs \
                         user `ghost`";
const AUDIT_HEADING: &str = "#### tmpfiles.d Lines Naming Accounts the Image Lacks";
/// The HTML audit report's heading and row for the same line.
const HTML_HEADING: &str = "tmpfiles.d Lines Naming Accounts the Image Lacks";
const HTML_ROW: &str = "<li><code>/etc/tmpfiles.d/appone.conf</code>: \
                        <code>/var/lib/appone/ghost</code> needs user <code>ghost</code></li>";
/// What the operator does about a named line.
const AUDIT_REMEDY: &str = "Add each missing user or group to the base image or the \
                            Containerfile, or edit the line to name an account the image \
                            has. Otherwise systemd-tmpfiles skips the line, and \
                            systemd-tmpfiles-setup.service still reports success.";

fn scanned_host() -> InspectionSnapshot {
    scan_host(FRAGMENT_CONTENT, PASSWD, GROUP)
}

/// A host carrying `fragment` at [`FRAGMENT`], with these account files,
/// which NSS enumerates.
fn scan_host(fragment: &str, passwd: &str, group: &str) -> InspectionSnapshot {
    let host = with_accounts(SysctlHost::new().file(FRAGMENT, fragment), passwd, group);
    scan_with(
        host,
        vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(UsersGroupsInspector::new()),
        ],
    )
}

/// `host` with these account files, enumerated by `getent` too.
fn with_accounts(host: SysctlHost, passwd: &str, group: &str) -> SysctlHost {
    host.file("/etc/passwd", passwd)
        .file("/etc/group", group)
        .command("getent passwd", 0, passwd, "")
        .command("getent group", 0, group, "")
}

/// The export's own `/var` provisioning fragment.
const VAR_TMPFILES: &str = "config/usr/lib/tmpfiles.d/migrated-var.conf";

/// A host whose `/var/lib/appone/cache` exists, owned by `appuser`, and
/// whose carried fragment quotes that path on a line naming `appuser`.
/// The storage inspector runs too, so the directory's backing comes from
/// the collector and its provisioning from the export.
fn scan_quoted_backing_host() -> InspectionSnapshot {
    let host = with_accounts(
        SysctlHost::new().file(
            FRAGMENT,
            "d \"/var/lib/appone/cache\" 0750 appuser appgroup -\n",
        ),
        "root:x:0:0:root:/root:/bin/bash\n\
         appuser:x:1001:1001::/home/appuser:/bin/bash\n",
        "root:x:0:\nappgroup:x:1001:\n",
    )
    .file("/etc/fstab", "")
    .command("findmnt --json", 0, r#"{"filesystems":[]}"#, "")
    .command(
        "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
        0,
        "/var/lib/appone\n/var/lib/appone/cache\n",
        "",
    )
    // A plain parent, which the image already reproduces.
    .command(
        "stat -c %04a %u %g %U %G /var/lib/appone",
        0,
        "0755 0 0 root root\n",
        "",
    )
    .command(
        "stat -c %04a %u %g %U %G /var/lib/appone/cache",
        0,
        "0750 1001 1001 appuser appgroup\n",
        "",
    );
    scan_with(
        host,
        vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(UsersGroupsInspector::new()),
            Box::new(StorageInspector::new()),
        ],
    )
}

/// `snap` with local users delivered to the image on the scan path.
fn with_image_delivery(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    snap.users_groups
        .as_mut()
        .expect("users")
        .local_user_delivery = LocalUserDelivery::Image;
    snap
}

/// `snap` with a base image whose accounts hold no name the host uses,
/// which refine needs before it delivers users to the image.
fn with_baseline(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    snap.baseline = Some(inspectah_core::baseline::BaselineData {
        image_digest: "sha256:test".into(),
        packages: Default::default(),
        extracted_at: "2026-01-01T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    });
    snap
}

/// The scan export and the refine export of `snap`, each with local users
/// delivered to the image on that path when `image` is set, then on a
/// base that holds none of the host's accounts.
fn both_exports(snap: &InspectionSnapshot, image: bool) -> [(&'static str, StagingDir); 2] {
    let snap = &if image {
        with_baseline(snap.clone())
    } else {
        snap.clone()
    };
    let scan_snap = if image {
        with_image_delivery(snap.clone())
    } else {
        snap.clone()
    };
    let scan = render_export(&scan_snap);
    let mut refine_session = session(snap);
    if image {
        refine_session
            .apply(RefinementOp::SetLocalUserDelivery {
                delivery: LocalUserDelivery::Image,
            })
            .expect("users can be delivered to the image");
    }
    let refine = export_session(&refine_session);
    [("scan export", scan), ("refine export", refine)]
}

/// Refine's decision data for `snap`: the rows it names, checked to be
/// the rows the web view sends the client, with the audit report's remedy
/// exactly when there are rows.
fn refine_rows(snap: &InspectionSnapshot) -> Vec<MissingOwner> {
    let session = session(snap);
    let rows = session.decisions().tmpfiles_missing_owners.clone();
    let view = serde_json::to_value(inspectah_web::adapter::build_web_view(&session))
        .expect("the view serializes");
    let sent: Vec<MissingOwner> = view
        .get("tmpfiles_missing_owners")
        .map(|v| serde_json::from_value(v.clone()).expect("rows deserialize"))
        .unwrap_or_default();
    assert_eq!(rows, sent, "the web view carries refine's rows");
    let remedy = view.get("tmpfiles_owner_remedy");
    if rows.is_empty() {
        assert!(remedy.is_none(), "no rows, no remedy: {remedy:?}");
    } else {
        assert_eq!(
            remedy.and_then(serde_json::Value::as_str),
            Some(AUDIT_REMEDY),
            "the web view carries the audit report's remedy"
        );
    }
    rows
}

/// The row naming `path` for `user` and `group` in the fragment.
fn row(path: &str, user: Option<&str>, group: Option<&str>) -> MissingOwner {
    MissingOwner {
        file: FRAGMENT.into(),
        path: path.into(),
        user: user.map(Into::into),
        group: group.map(Into::into),
    }
}

/// `text` with its whitespace collapsed, so a row reads as one line
/// whatever the template's indentation, and the `/` the HTML escaper
/// writes as `&#x2f;` read back.
fn collapsed(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("&#x2f;", "/")
}

fn read(root: &std::path::Path, rel: &str) -> String {
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The lines of `text` that name a carried tmpfiles.d path.
fn named_rows<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    text.lines()
        .filter(|l| l.starts_with(prefix) && l.contains("/var/lib/appone/"))
        .collect()
}

#[test]
fn the_fragment_is_carried() {
    let snap = scanned_host();
    let tree = render_export(&snap);
    assert_eq!(
        read(tree.path(), "config/etc/tmpfiles.d/appone.conf"),
        FRAGMENT_CONTENT,
        "the fixture proves nothing unless the fragment ships"
    );
}

/// The rows every report surface names for `snap`, checked on both
/// export paths and in the scan's HTML report: `audit_rows` and
/// `html_rows`, with the audit heading exactly when there is a row. The
/// Containerfile names no line: it holds the ownership notice's counts
/// line instead (spec § 5.8).
fn assert_named(snap: &InspectionSnapshot, audit_rows: &[&str], html_rows: &[&str]) {
    for (label, root) in both_exports(snap, false) {
        let containerfile = read(root.path(), "Containerfile");
        assert!(
            !containerfile
                .lines()
                .any(|l| l.starts_with('#') && l.contains("/var/lib/appone/")),
            "{label}: the Containerfile names no tmpfiles.d line:\n{containerfile}"
        );
        // A named line is a notice row, so the counts line is there; it
        // may be there without one, for an account the build creates.
        assert!(
            audit_rows.is_empty()
                || containerfile
                    .lines()
                    .any(|l| l.starts_with("# Carried file ownership: ")),
            "{label}:\n{containerfile}"
        );
        let audit = read(root.path(), "audit-report.md");
        let heading = format!("{AUDIT_HEADING} ({})", audit_rows.len());
        assert_eq!(
            audit.contains(&heading),
            !audit_rows.is_empty(),
            "{label}:\n{audit}"
        );
        assert_eq!(
            named_rows(&audit, "- `/etc/tmpfiles.d/"),
            audit_rows,
            "{label}:\n{audit}"
        );
    }
    let html = collapsed(&read(render_export(snap).path(), "audit-report.html"));
    assert_eq!(
        html.contains(&format!("{HTML_HEADING} ({})", html_rows.len())),
        !html_rows.is_empty(),
        "{html}"
    );
    for row in html_rows {
        assert!(html.contains(row), "{row}\n{html}");
    }
}

/// Of a delivered local user, root, a system account, a number and a
/// name the host did not know, only the last is named. The delivered
/// user is a required-accounts row and the system account one the build
/// declares, both in the ownership notice (spec § 5.7, T11).
#[test]
fn only_an_account_the_image_cannot_get_is_named_on_both_export_paths() {
    let snap = scanned_host();
    assert_named(&snap, &[AUDIT_ROW], &[HTML_ROW]);
    let audit = read(render_export(&snap).path(), "audit-report.md");
    assert!(audit.contains(AUDIT_REMEDY), "{audit}");
    for row in [
        "- user `appuser`, uid 1001, primary group `appgroup`, gid 1001: provisioning must \
         create it at these ids",
        "- user `apache`, uid 48, primary group `apache`: nothing creates it, so it is \
         declared in `sysusers/00-apache.conf`",
        "- line in `/etc/tmpfiles.d/appone.conf` for `/var/lib/appone/ghost`: the image does \
         not get user `ghost`: the host did not know the account `ghost`",
    ] {
        assert!(audit.contains(row), "{row}\n{audit}");
    }
    assert_eq!(
        refine_rows(&snap),
        vec![row("/var/lib/appone/ghost", Some("ghost"), None)]
    );
}

/// Quoted and escaped fields are read as systemd reads them, so a line
/// whose path holds a space, or whose owner is quoted, is named with the
/// owner systemd resolves, in every place the notice appears.
#[test]
fn a_quoted_line_is_named_with_the_owner_systemd_reads() {
    let fragment = "d \"/var/lib/appone/cache dir\" 0750 ghost ghostgrp 30d\n\
                    d /var/lib/appone/x\\x20y 0750 'ghost' - -\n";
    let snap = scan_host(fragment, PASSWD, GROUP);
    assert_eq!(
        refine_rows(&snap),
        vec![
            row("/var/lib/appone/cache dir", Some("ghost"), Some("ghostgrp")),
            row("/var/lib/appone/x y", Some("ghost"), None),
        ]
    );
    assert_named(
        &snap,
        &[
            "- `/etc/tmpfiles.d/appone.conf`: `/var/lib/appone/cache dir` needs user `ghost`, \
             group `ghostgrp`",
            "- `/etc/tmpfiles.d/appone.conf`: `/var/lib/appone/x y` needs user `ghost`",
        ],
        &[
            "<code>/var/lib/appone/cache dir</code> needs user <code>ghost</code>, group \
             <code>ghostgrp</code></li>",
            "<code>/var/lib/appone/x y</code> needs user <code>ghost</code></li>",
        ],
    );
}

/// A local user provisioning refuses, here for a home holding a space,
/// is delivered by neither path, so its line is named (spec § 5.7).
#[test]
fn a_local_user_neither_path_delivers_is_named() {
    let snap = scan_host(
        "d /var/lib/appone/cache 0750 appuser - -\n",
        "root:x:0:0:root:/root:/bin/bash\n\
         appuser:x:1001:1001::/home/app user:/bin/bash\n",
        "root:x:0:\nappuser:x:1001:\n",
    );
    assert_named(
        &snap,
        &["- `/etc/tmpfiles.d/appone.conf`: `/var/lib/appone/cache` needs user `appuser`"],
        &["<code>/var/lib/appone/cache</code> needs user <code>appuser</code></li>"],
    );
}

/// A user or group field the export may not write as an account name
/// is named as the fragment wrote it.
#[test]
fn a_name_the_export_refuses_is_named() {
    let snap = scan_host("d /var/lib/appone/bad 0750 -bad - -\n", PASSWD, GROUP);
    assert_eq!(
        refine_rows(&snap),
        vec![row("/var/lib/appone/bad", Some("-bad"), None)]
    );
    assert_named(
        &snap,
        &["- `/etc/tmpfiles.d/appone.conf`: `/var/lib/appone/bad` needs user `-bad`"],
        &["<code>/var/lib/appone/bad</code> needs user <code>-bad</code></li>"],
    );
}

/// The users block creates a local user under `Image`, so its line is
/// not named on either path.
#[test]
fn a_user_the_image_creates_is_not_named_on_either_export_path() {
    let snap = scan_host(
        "d /var/lib/appone/cache 0750 appuser appgroup 30d\n",
        PASSWD,
        GROUP,
    );
    for (label, root) in both_exports(&snap, true) {
        let containerfile = read(root.path(), "Containerfile");
        assert!(
            containerfile.contains("RUN useradd -M -u 1001 -g appgroup"),
            "{label}: the image creates appuser:\n{containerfile}"
        );
        let audit = read(root.path(), "audit-report.md");
        assert!(!audit.contains(AUDIT_HEADING), "{label}:\n{audit}");
    }
    let html = read(
        render_export(&with_image_delivery(snap.clone())).path(),
        "audit-report.html",
    );
    assert!(!html.contains(HTML_HEADING));
    assert!(refine_rows(&with_image_delivery(snap)).is_empty());
}

/// A quoted path holds whitespace, so splitting on whitespace alone reads
/// the mode as the user and the user as the group. With `appuser`
/// created and an unrelated host group also named `appuser` not created,
/// that misreading would claim the line needs group `appuser`.
#[test]
fn a_quoted_path_never_names_a_misread_owner_on_either_export_path() {
    let snap = scan_host(
        "d \"/var/lib/appone/cache dir\" 0750 appuser appgroup 30d\n",
        "root:x:0:0:root:/root:/bin/bash\n\
         appuser:x:1001:1001::/home/appuser:/bin/bash\n",
        "root:x:0:\nappgroup:x:1001:\nappuser:x:1002:\n",
    );
    for (label, root) in both_exports(&snap, true) {
        let containerfile = read(root.path(), "Containerfile");
        assert!(
            containerfile.contains("RUN useradd -M -u 1001 -g appgroup"),
            "{label}: the image creates appuser:\n{containerfile}"
        );
        let audit = read(root.path(), "audit-report.md");
        assert!(!audit.contains(AUDIT_HEADING), "{label}:\n{audit}");
    }
}

/// A system account a line names, `apache` here, that nothing else
/// creates is declared in `sysusers/` at the host's id, so its line is not
/// named (spec § 5.7).
#[test]
fn a_system_account_the_build_creates_is_not_named_on_either_export_path() {
    let snap = scan_host(
        "d /var/lib/appone/web 0755 apache apache -\n",
        PASSWD,
        GROUP,
    );
    assert_named(&snap, &[], &[]);
    assert!(refine_rows(&snap).is_empty());
    for (label, root) in both_exports(&snap, false) {
        let containerfile = read(root.path(), "Containerfile");
        assert!(
            containerfile.contains("RUN systemd-sysusers /usr/lib/sysusers.d/00-apache.conf"),
            "{label}: the System Accounts section declares apache:\n{containerfile}"
        );
        let declared = read(root.path(), "sysusers/00-apache.conf");
        assert!(
            declared
                .lines()
                .any(|l| l.starts_with("u apache 48:apache ")),
            "{label}:\n{declared}"
        );
    }
}

/// `z` adjusts a path that already exists, so the notice says the line is
/// skipped, not that a path is never created. The audit report is read
/// by its tmpfiles.d subsections, each whole, shared paragraph included:
/// another section can say an account is not created and mean it.
#[test]
fn an_adjust_only_line_gets_operation_neutral_wording_on_both_export_paths() {
    let snap = scan_host("z /var/lib/appone/ghost 0750 ghost - -\n", PASSWD, GROUP);
    assert_named(&snap, &[AUDIT_ROW], &[HTML_ROW]);
    for (label, root) in both_exports(&snap, false) {
        let containerfile = read(root.path(), "Containerfile");
        assert!(
            !containerfile.contains("not be created"),
            "{label}:\n{containerfile}"
        );
        let audit = read(root.path(), "audit-report.md");
        let sections = tmpfiles_subsections(&audit);
        assert_eq!(
            sections.len(),
            2,
            "{label}: both tmpfiles.d subsections:\n{audit}"
        );
        assert!(
            sections[0].contains(&remedy_text()),
            "{label}: the shared paragraph:\n{}",
            sections[0]
        );
        for section in &sections {
            assert!(!section.contains("not be created"), "{label}:\n{section}");
        }
    }
}

/// Each audit report subsection whose heading names tmpfiles.d lines,
/// from its heading to the next heading.
fn tmpfiles_subsections(audit: &str) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut inside = false;
    for line in audit.lines() {
        if line.starts_with('#') {
            inside = line.contains("tmpfiles.d Lines");
            if inside {
                sections.push(String::new());
            }
        }
        if inside {
            let section = sections.last_mut().expect("a heading opened it");
            section.push_str(line);
            section.push('\n');
        }
    }
    sections
}

/// The notice changes what is named, never what is provisioned. A line
/// quoting its path and naming a local user provisioning creates is not
/// named, and the export still provisions the directory with the user by
/// name, which provisioning creates before first boot (spec § 5.6).
#[test]
fn a_quoted_line_naming_a_delivered_user_keeps_the_directory_provisioned() {
    let snap = scan_quoted_backing_host();
    let dirs = &snap
        .storage
        .as_ref()
        .expect("storage section")
        .var_directories;
    assert_eq!(
        dirs.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(),
        vec!["/var/lib/appone/cache"],
        "the fixture proves nothing unless the directory is discovered"
    );
    assert!(refine_rows(&snap).is_empty());
    for (label, root) in both_exports(&snap, false) {
        let containerfile = read(root.path(), "Containerfile");
        assert!(
            named_rows(&containerfile, "#   ").is_empty(),
            "{label}:\n{containerfile}"
        );
        let var_conf = read(root.path(), VAR_TMPFILES);
        assert!(
            var_conf
                .lines()
                .any(|l| l == "d /var/lib/appone/cache 0750 appuser appgroup -"),
            "{label}: the directory is provisioned with its accounts by name:\n{var_conf}"
        );
    }
}
