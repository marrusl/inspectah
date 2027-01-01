//! Personal crontabs from the host to both exports: scanned by the real
//! inspectors, redacted, rendered by the scan, and rendered again by a
//! refine session opened from the scan's tarball.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::scheduled::ScheduledTasksInspector;
use inspectah_collect::inspectors::users::UsersGroupsInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::types::Disposition;

use inspectah_pipeline::defaults::decide_fleet;

use crate::copy_source_exists_test::assert_every_copy_source_exists;
use crate::own_base::merge_snapshots;
use crate::sysctl_hosts::{
    SysctlHost, export_session, reload, render_export, scan_exec, scan_exec_raw, session,
};

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
    alice:x:1001:1001::/home/alice:/bin/bash\n\
    bob:x:1002:1002::/home/bob:/bin/bash\n";
const CRONTABS_DIR: &str = "config/usr/share/inspectah/crontabs";
const TMPFILES_CONF: &str = "config/usr/lib/tmpfiles.d/inspectah-crontabs.conf";

/// A host with these personal crontabs, each owned by root at `0600`, and
/// these other files.
fn host(crontabs: &[(&str, &str)], files: &[(&str, &str)]) -> MockExecutor {
    let mut host = SysctlHost::new().file("/etc/passwd", PASSWD);
    for (path, content) in files {
        host = host.file(path, content);
    }
    let mut exec = host.build().with_dir(
        "/var/spool/cron",
        crontabs.iter().map(|(user, _)| *user).collect(),
    );
    for (user, text) in crontabs {
        let path = format!("/var/spool/cron/{user}");
        exec = exec.with_file(&path, text).with_file_mode(&path, 0o100600);
    }
    exec
}

fn inspectors() -> Vec<Box<dyn Inspector>> {
    vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(ScheduledTasksInspector::new()),
    ]
}

/// Files by relative path, each with its bytes and mode.
type Tree = BTreeMap<String, (Vec<u8>, u32)>;

/// Every file under `root`.
fn files(root: &Path) -> Tree {
    let mut found = BTreeMap::new();
    let mut dirs: Vec<PathBuf> = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("a directory lists") {
            let path = entry.expect("an entry reads").path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let mode = std::fs::metadata(&path).expect("metadata").permissions();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            let bytes = std::fs::read(&path).expect("a file reads");
            found.insert(name, (bytes, mode.mode() & 0o7777));
        }
    }
    found
}

/// Both exports of `snap`, by name.
fn exports(snap: &InspectionSnapshot) -> [(&'static str, Tree); 2] {
    let scan = render_export(snap);
    assert_every_copy_source_exists("scan", scan.path());
    let refine = export_session(&session(snap));
    assert_every_copy_source_exists("refine", refine.path());
    [
        ("scan", files(scan.path())),
        ("refine", files(refine.path())),
    ]
}

fn text(files: &Tree, name: &str) -> String {
    let (bytes, _) = files.get(name).unwrap_or_else(|| panic!("no {name}"));
    String::from_utf8(bytes.clone()).expect("UTF-8")
}

#[test]
fn both_exports_carry_each_crontab_byte_for_byte_at_0600() {
    let alice = "# nightly\nMAILTO=\"\"\n\n0 2 * * *\t/opt/backup 50\\% \n@reboot /opt/last";
    let bob = "@daily /usr/bin/true\n";
    let snap = scan_exec(&host(&[("bob", bob), ("alice", alice)], &[]), inspectors());
    for (name, tree) in exports(&snap) {
        let containerfile = text(&tree, "Containerfile");
        assert!(
            containerfile.contains(
                "# === Scheduled Tasks ===\n\
                 # Personal crontabs, copied to /var/spool/cron at boot: alice, bob\n\
                 COPY config/usr/share/inspectah/crontabs/ /usr/share/inspectah/crontabs/\n\
                 COPY config/usr/lib/tmpfiles.d/inspectah-crontabs.conf /usr/lib/tmpfiles.d/\n"
            ),
            "{name}: {containerfile}"
        );
        assert!(!containerfile.contains("COPY config/usr/ "), "{name}");
        assert_eq!(
            text(&tree, TMPFILES_CONF),
            "d /var/spool/cron 0700 root root -\n\
             C /var/spool/cron/alice 0600 root root - /usr/share/inspectah/crontabs/alice\n\
             C /var/spool/cron/bob 0600 root root - /usr/share/inspectah/crontabs/bob\n",
            "{name}"
        );
        for (user, expected) in [("alice", alice), ("bob", bob)] {
            let (bytes, mode) = &tree[&format!("{CRONTABS_DIR}/{user}")];
            assert_eq!(bytes, expected.as_bytes(), "{name}: {user}");
            assert_eq!(*mode, 0o600, "{name}: {user} is at {mode:o}");
        }
    }
}

#[test]
fn a_host_with_no_crontab_or_none_switched_on_exports_none() {
    let none = scan_exec(&host(&[], &[]), inspectors());
    let mut off = scan_exec(&host(&[("alice", "# nothing yet\n")], &[]), inspectors());
    for job in &mut off.scheduled_tasks.as_mut().unwrap().cron_jobs {
        job.disposition = Disposition::Decided {
            include: false,
            reason: None,
            edited: true,
        };
    }
    for snap in [none, off] {
        for (name, tree) in exports(&snap) {
            let containerfile = text(&tree, "Containerfile");
            assert!(!containerfile.contains("Scheduled Tasks"), "{name}");
            assert!(!containerfile.contains("crontab"), "{name}");
            let staged: Vec<&String> = tree.keys().filter(|f| f.contains("crontab")).collect();
            assert!(staged.is_empty(), "{name}: {staged:?}");
        }
    }
}

/// One crontab for each reason a scan can give, beside one that is
/// carried: none of their text is staged, and the Containerfile says why.
#[test]
fn a_crontab_that_is_not_carried_says_why_in_both_exports() {
    const JOB: &str = "@daily /usr/bin/true\n";
    let users = ["alice", "bob", "dir@example.com", "root"];
    let crontabs: Vec<(&str, &str)> = users.iter().map(|user| (*user, JOB)).collect();
    let exec = host(&crontabs, &[])
        .with_file_error(
            "/var/spool/cron/alice",
            std::io::ErrorKind::PermissionDenied,
        )
        .with_file_mode("/var/spool/cron/bob", 0o100620);
    let snap = scan_exec(&exec, inspectors());
    for (name, tree) in exports(&snap) {
        let containerfile = text(&tree, "Containerfile");
        for line in [
            "# Personal crontabs, copied to /var/spool/cron at boot: root\n",
            "# FIXME: the crontab of alice is not carried: the scan could not read it\n",
            "# FIXME: the crontab of bob is not carried: it is not a regular file, or cron \
             refuses its owner or permissions\n",
            "# FIXME: the crontab of dir@example.com is not carried: inspectah does not write \
             this user name into a build file. Add this crontab to the image yourself\n",
        ] {
            assert!(containerfile.contains(line), "{name}: {containerfile}");
        }
        let staged: Vec<&String> = tree
            .keys()
            .filter(|f| f.starts_with(CRONTABS_DIR))
            .collect();
        assert_eq!(staged, [&format!("{CRONTABS_DIR}/root")], "{name}");
        assert_eq!(
            text(&tree, TMPFILES_CONF),
            "d /var/spool/cron 0700 root root -\n\
             C /var/spool/cron/root 0600 root root - /usr/share/inspectah/crontabs/root\n",
            "{name}"
        );
    }
}

/// Hosts whose texts for a user differ get no crontab for that user, and
/// the Containerfile says so. Hosts with one text get it.
#[test]
fn a_fleet_carries_only_a_crontab_its_hosts_agree_on() {
    let named = |name: &str, alice: &str| {
        let crontabs = [("alice", alice), ("bob", "@daily /usr/bin/true\n")];
        let mut snap = scan_exec(&host(&crontabs, &[]), inspectors());
        snap.meta.insert("hostname".into(), name.into());
        snap
    };
    let hosts = vec![named("a", "@daily /opt/a\n"), named("b", "@daily /opt/b\n")];
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let snap = decide_fleet(facts);
    for (name, tree) in exports(&snap) {
        let containerfile = text(&tree, "Containerfile");
        for line in [
            "# Personal crontabs, copied to /var/spool/cron at boot: bob\n",
            "# FIXME: the crontab of alice is not carried: the hosts have different crontabs \
             for this user\n",
        ] {
            assert!(containerfile.contains(line), "{name}: {containerfile}");
        }
        assert!(tree.contains_key(&format!("{CRONTABS_DIR}/bob")), "{name}");
        assert!(
            !tree.contains_key(&format!("{CRONTABS_DIR}/alice")),
            "{name}"
        );
    }
}

/// [`inspectors`], with the one that reads the host's accounts.
fn inspectors_with_accounts() -> Vec<Box<dyn Inspector>> {
    let mut all = inspectors();
    all.push(Box::new(UsersGroupsInspector::new()));
    all
}

/// `erin` has a crontab and no line in `/etc/passwd`, as a deleted account
/// leaves it, or one from a directory service. The scan cannot tell these
/// apart, so nothing says that the jobs did not run.
#[test]
fn a_crontab_whose_user_has_no_local_account_says_so() {
    const JOB: &str = "@daily /usr/bin/true\n";
    let crontabs = [("alice", JOB), ("erin", JOB), ("frank", JOB), ("root", JOB)];
    let snap = scan_exec(&host(&crontabs, &[]), inspectors_with_accounts());
    for (name, tree) in exports(&snap) {
        let containerfile = text(&tree, "Containerfile");
        assert!(
            containerfile.contains(
                "# Personal crontabs, copied to /var/spool/cron at boot: alice, erin, frank, root\n\
                 # No local account on the host: erin, frank. Cron runs a user's jobs only where the\n\
                 # user exists, for example from a directory service.\n\
                 COPY config/usr/share/inspectah/crontabs/ "
            ),
            "{name}: {containerfile}"
        );
        let audit = text(&tree, "audit-report.md");
        // A refine export has no HTML report.
        let html = (name == "scan").then(|| text(&tree, "audit-report.html"));
        for user in ["erin", "frank"] {
            let line = format!(
                "- `/var/spool/cron/{user}`: Copied to the image as `{user}`'s crontab. The scan \
                 found no local account for `{user}`. Cron runs these jobs only where `{user}` \
                 exists, for example from a directory service.\n"
            );
            assert!(audit.contains(&line), "{name}: {audit}");
            let cell = format!("The scan found no local account for {user}.");
            assert!(
                html.iter().all(|html| html.contains(&cell)),
                "{name}: {user}"
            );
        }
        for user in ["alice", "root"] {
            for report in html.iter().chain([&audit]) {
                let claim = format!("no local account for {user}");
                assert!(!report.replace('`', "").contains(&claim), "{name}: {user}");
            }
        }
    }
}

/// A scan whose accounts were not read, and a fleet, which keeps no system
/// account, cannot say that an account is missing.
#[test]
fn a_snapshot_without_the_hosts_accounts_claims_no_missing_one() {
    let crontabs = [("erin", "@daily /usr/bin/true\n")];
    let unread = scan_exec(&host(&crontabs, &[]), inspectors());
    let named = |name: &str| {
        let mut snap = scan_exec(&host(&crontabs, &[]), inspectors_with_accounts());
        snap.meta.insert("hostname".into(), name.into());
        snap
    };
    let (facts, _) =
        merge_snapshots(vec![named("a"), named("b")], None, None).expect("the hosts merge");
    for snap in [unread, decide_fleet(facts)] {
        for (name, tree) in exports(&snap) {
            assert!(tree.contains_key(&format!("{CRONTABS_DIR}/erin")), "{name}");
            for (file, (bytes, _)) in &tree {
                let content = String::from_utf8_lossy(bytes).to_lowercase();
                assert!(!content.contains("no local account"), "{name}: {file}");
            }
        }
    }
}

/// A crontab only one host has is left out by default, and the
/// Containerfile names it, as it names a local timer that is left out.
#[test]
fn a_fleet_names_a_crontab_only_one_host_has() {
    let named = |name: &str, crontabs: &[(&str, &str)]| {
        let mut snap = scan_exec(&host(crontabs, &[]), inspectors());
        snap.meta.insert("hostname".into(), name.into());
        snap
    };
    let bob = ("bob", "@daily /usr/bin/true\n");
    let hosts = vec![
        named(
            "a",
            &[
                bob,
                ("alice", "@daily /opt/a\n"),
                ("root", "@daily /opt/r\n"),
            ],
        ),
        named("b", &[bob]),
    ];
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    for (name, tree) in exports(&decide_fleet(facts)) {
        let containerfile = text(&tree, "Containerfile");
        assert!(
            containerfile.contains(
                "COPY config/usr/lib/tmpfiles.d/inspectah-crontabs.conf /usr/lib/tmpfiles.d/\n\
                 # Personal crontabs not carried (2): alice (not on every host), root (not on every \
                 host)\n"
            ),
            "{name}: {containerfile}"
        );
        for user in ["alice", "root"] {
            assert!(
                !tree.contains_key(&format!("{CRONTABS_DIR}/{user}")),
                "{name}"
            );
        }
    }
}

/// The words a redacted scan may not hold anywhere.
const SECRETS: [&str; 5] = [
    "alphaword",
    "bravoword",
    "charlieword",
    "deltaword",
    "echoword",
];

/// A host whose crontabs of all three kinds hold passwords.
fn host_with_passwords() -> MockExecutor {
    host(
        &[(
            "alice",
            "PASSWORD=alphaword bravoword\n\
             0 2 * * * API_TOKEN=charlieword /usr/bin/backup --full\n",
        )],
        &[
            (
                "/etc/crontab",
                "PASSWORD=deltaword bravoword\n0 1 * * * root /usr/bin/true\n",
            ),
            (
                "/etc/cron.d/backup",
                "PASSWORD=echoword bravoword\n0 1 * * * root /usr/bin/true\n",
            ),
        ],
    )
}

/// `--preserve` keeps account material and changes no other redaction.
#[test]
fn a_password_in_a_crontab_reaches_no_artifact() {
    let normal = scan_exec(&host_with_passwords(), inspectors());
    let mut preserve = normal.clone();
    preserve.preserved_credentials = true;
    preserve.preserved_ssh_keys = true;
    preserve.sensitive_snapshot = true;
    for (scan, snap) in [("normal", normal), ("--preserve", preserve)] {
        let json = serde_json::to_string(&reload(&snap)).unwrap();
        for secret in SECRETS {
            assert!(!json.contains(secret), "{scan}: {secret} in the snapshot");
        }
        for (name, tree) in exports(&snap) {
            for (file, (bytes, _)) in &tree {
                let content = String::from_utf8_lossy(bytes);
                for secret in SECRETS {
                    assert!(
                        !content.contains(secret),
                        "{scan}, {name}: {secret} in {file}"
                    );
                }
            }
            let crontab = text(&tree, &format!("{CRONTABS_DIR}/alice"));
            assert!(crontab.starts_with("PASSWORD=REDACTED_"), "{crontab}");
            assert!(crontab.ends_with(" /usr/bin/backup --full\n"), "{crontab}");
            let review = text(&tree, "secrets-review.md");
            assert!(
                review.contains(
                    "Carried in the image with placeholders in place. A job with a placeholder \
                     still runs on schedule, so first put the real value in on each machine with \
                     `crontab -u alice -e`, or remove the job. An image upgrade keeps that change."
                ),
                "{scan}, {name}: {review}"
            );
            assert!(review.contains("/var/spool/cron/alice"), "{review}");
        }
    }
}

#[test]
fn an_unredacted_scan_keeps_the_crontabs_text() {
    let snap = scan_exec_raw(&host_with_passwords(), inspectors());
    for (name, tree) in exports(&snap) {
        let crontab = text(&tree, &format!("{CRONTABS_DIR}/alice"));
        assert!(
            crontab.starts_with("PASSWORD=alphaword bravoword\n"),
            "{name}: {crontab}"
        );
    }
}
