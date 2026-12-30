//! `secrets-review.md` grouped per file, from collector-produced
//! snapshots: each file a heading with its redactions under it and one
//! line on how to supply the real value, the same file on every export
//! path, and no byte of any secret in it.

use crate::sysctl_hosts::{
    SysctlHost, export_session, reload, render_export, scan, scan_exec_raw, scan_with, session,
};
use inspectah_collect::inspectors::{
    config::ConfigInspector, nonrpm::NonRpmInspector, rpm::RpmInspector,
};
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::traits::inspector::Inspector;
use inspectah_pipeline::staging::StagingDir;

/// A config file with two secrets the image carries.
const APP_CONF: &str = "/etc/app/app.conf";
/// A second config file with two secrets.
const BACKUP_CONF: &str = "/etc/backup/creds.conf";
/// A sysctl file with one secret, read by the config and sysctl passes.
const SYSCTL_CONF: &str = "/etc/sysctl.d/80-app.conf";
/// A machine-state file whose content redaction also scrubs.
const IPA_CONF: &str = "/etc/ipa/default.conf";

/// Every secret value planted on the host.
const CANARIES: &[&str] = &[
    "canary-app-pw",
    "AKIACANARYAPPKEY0001",
    "canary-backup-1",
    "canary-backup-2",
    "canary-sysctl",
    "canary-ipa",
];

fn secret_host() -> SysctlHost {
    SysctlHost::new()
        .file(
            APP_CONF,
            "[db]\n  password = canary-app-pw\n# note\nAKIACANARYAPPKEY0001\n",
        )
        .file(
            BACKUP_CONF,
            "user = backup\npassword = canary-backup-1\nsecret = canary-backup-2\n",
        )
        .file(
            SYSCTL_CONF,
            "vm.swappiness = 10\ndb_password = canary-sysctl\n",
        )
        .file(
            IPA_CONF,
            "[global]\nrealm = EXAMPLE.COM\npassword = canary-ipa\n",
        )
        .sysctl_a("vm.swappiness = 60\n")
}

/// The `## `path`` section of `md`, up to the next heading of its level.
fn file_section<'a>(md: &'a str, path: &str) -> &'a str {
    let heading = format!("## `{path}`\n");
    let start = md
        .find(&heading)
        .unwrap_or_else(|| panic!("no heading for {path}:\n{md}"));
    let rest = &md[start + heading.len()..];
    let end = rest.find("\n## ").map_or(rest.len(), |i| i + 1);
    &rest[..end]
}

/// The table rows of a file section: lines that start with a cell and
/// are not the header or its rule.
fn rows(section: &str) -> Vec<&str> {
    section
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| Line ") && !l.starts_with("|---"))
        .collect()
}

/// The one `**At deploy time:**` line of a file section.
fn advice(section: &str) -> &str {
    let lines: Vec<&str> = section
        .lines()
        .filter(|l| l.starts_with("**At deploy time:** "))
        .collect();
    assert_eq!(lines.len(), 1, "one advice line per file:\n{section}");
    lines[0]
}

fn assert_no_canary(label: &str, md: &str) {
    for canary in CANARIES {
        assert!(!md.contains(canary), "{label}: `{canary}` survives:\n{md}");
    }
}

fn read(tree: &StagingDir, name: &str) -> String {
    std::fs::read_to_string(tree.path().join(name))
        .unwrap_or_else(|e| panic!("the export's {name} reads: {e}"))
}

/// The scan export groups every finding under its file, each with the
/// redactions on it and the line that fits the kind of file.
#[test]
fn the_scan_export_groups_findings_per_file() {
    let snap = reload(&scan(secret_host()));
    let md = read(&render_export(&snap), "secrets-review.md");
    assert_no_canary("scan export", &md);

    let app = file_section(&md, APP_CONF);
    let app_rows = rows(app);
    assert_eq!(app_rows.len(), 2, "{app}");
    assert!(
        app_rows[0].starts_with("| 2 | `password` | redacted inline | `REDACTED_PASSWORD_<N>` |"),
        "{app}"
    );
    assert!(
        app_rows[1].starts_with("| 4 | `awskey` | redacted inline | `REDACTED_AWSKEY_<N>` |"),
        "{app}"
    );
    assert!(
        advice(app).contains("Carried in the image with placeholders in place"),
        "{app}"
    );

    let backup = file_section(&md, BACKUP_CONF);
    assert_eq!(rows(backup).len(), 2, "{backup}");
    assert!(rows(backup)[0].starts_with("| 2 |"), "{backup}");
    assert!(rows(backup)[1].starts_with("| 3 |"), "{backup}");
    assert!(advice(backup).contains("Carried in the image"), "{backup}");

    let sysctl = file_section(&md, SYSCTL_CONF);
    assert_eq!(rows(sysctl).len(), 1, "{sysctl}");

    // A machine-state file is described once, the way the class
    // describes it, and names the step the provisioning notice names.
    let ipa = file_section(&md, IPA_CONF);
    assert!(!rows(ipa).is_empty(), "{ipa}");
    let ipa_advice = advice(ipa);
    assert!(
        ipa_advice.contains("Left out of the image as this host's own state"),
        "{ipa}"
    );
    assert!(
        ipa_advice.contains("ipa-client-install, realm join or adcli join"),
        "{ipa}"
    );
    assert!(!ipa_advice.contains("Carried"), "{ipa}");
    let audit = read(&render_export(&snap), "audit-report.md");
    assert!(
        audit.contains("ipa-client-install, realm join or adcli join"),
        "the audit report names the same step:\n{audit}"
    );

    // Every file a finding names has one heading, in path order.
    let headings: Vec<&str> = md.lines().filter(|l| l.starts_with("## `")).collect();
    let mut sorted = headings.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(headings, sorted, "{md}");
}

/// The fleet aggregate's export writes the same per-file layout, with no
/// secret from any host.
#[test]
fn the_fleet_export_groups_findings_per_file() {
    let hosts = ["host-a", "host-b"]
        .map(|name| {
            reload(&scan(
                secret_host().file("/etc/hostname", &format!("{name}\n")),
            ))
        })
        .to_vec();
    let (merged, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let merged = inspectah_pipeline::defaults::decide_fleet(merged);
    let merged = reload(&merged);
    let md = read(&render_export(&merged), "secrets-review.md");
    assert_no_canary("fleet export", &md);
    let app = file_section(&md, APP_CONF);
    assert!(!rows(app).is_empty(), "{app}");
    advice(app);
    advice(file_section(&md, BACKUP_CONF));
}

/// The refine export writes the same file as the scan export, byte for
/// byte, from a session opened on the scan's tarball.
#[test]
fn the_refine_export_writes_the_same_file() {
    let snap = reload(&scan(secret_host()));
    let from_scan = read(&render_export(&snap), "secrets-review.md");
    let from_refine = read(&export_session(&session(&snap)), "secrets-review.md");
    assert_no_canary("refine export", &from_refine);
    assert_eq!(from_scan, from_refine);
    advice(file_section(&from_refine, APP_CONF));
}

/// Files that hold a host's registry logins, which no package owns:
/// the scan carries each as a config file, with a placeholder for every
/// credential and the registries it names, and neither export holds a
/// credential.
#[test]
fn a_registry_login_file_is_carried_without_its_credentials() {
    // base64 of `deploy:canary-registry-pw`, and an identity token.
    let auth = ["ZGVwbG95OmNhbmFyeS1y", "ZWdpc3RyeS1wdw=="].concat();
    let identity = "canary-identity-token";
    let paths = ["/etc/containers/auth.json", "/etc/ostree/auth.json"];
    let login = format!(
        "{{\n\t\"auths\": {{\n\t\t\"registry.example.com\": {{\n\t\t\t\"auth\": \"{auth}\",\n\t\t\t\"identitytoken\": \"{identity}\"\n\t\t}}\n\t}}\n}}\n"
    );
    let host = paths
        .into_iter()
        .fold(SysctlHost::new(), |host, path| host.file(path, &login));
    let snap = reload(&scan(host));
    for tree in [render_export(&snap), export_session(&session(&snap))] {
        let mut pending = vec![tree.path().to_path_buf()];
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                pending.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            for secret in [&auth[..20], identity] {
                assert!(!text.contains(secret), "{secret} in {}", path.display());
            }
        }
        for path in paths {
            let text = read(&tree, &format!("config{path}"));
            serde_json::from_str::<serde_json::Value>(&text).expect("still JSON");
            assert!(text.contains("registry.example.com"), "{text}");
            assert!(text.contains("REDACTED_REGISTRY_LOGIN_"), "{text}");
        }
        let md = read(&tree, "secrets-review.md");
        for path in paths {
            let section = file_section(&md, path);
            assert_eq!(rows(section).len(), 2, "{section}");
            assert!(section.contains("`registry_login`"), "{section}");
            assert!(
                advice(section).contains("Carried in the image"),
                "{section}"
            );
        }
    }
}

/// The text of every file under `dir`, as one string.
fn everything(dir: &std::path::Path) -> String {
    let entries = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    entries
        .map(|path| {
            if path.is_dir() {
                everything(&path)
            } else {
                String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned()
            }
        })
        .collect()
}

/// systemd reads each file in `/etc/credstore` as one credential, so
/// redaction replaces the whole file whatever is in it, and lists it once: a
/// bare password, one that starts as a comment does, a file other patterns
/// match in, and a word NSS files use. An empty file has nothing to list, and
/// neither has a file elsewhere, an encrypted credential included. A raw scan
/// keeps the same files and lists them.
#[test]
fn a_plain_systemd_credential_is_one_secret() {
    const PLAIN: &[(&str, &str)] = &[
        ("bare", "canary-cred-bare"),
        ("comment", "#canary-cred-comment\n"),
        (
            "keyed",
            "user = canary-cred-user\n\npassword = canary-cred-keyed\nurl=https://canary-cred-login:canary-cred-url@db.example.com/\n",
        ),
        ("word", "files"),
        // With `--scan-path /etc/credstore`, the non-RPM section holds this
        // one too, under a path with no leading `/`.
        (".env", "canary-cred-env\n"),
    ];
    const OTHER: &[(&str, &str)] = &[
        ("/etc/credstore/empty", ""),
        ("/etc/credstore/below/note", "kept-below\n"),
        ("/etc/credstore.encrypted/orders", "kept-encrypted\n"),
        ("/etc/app/credstore/note", "kept-elsewhere\n"),
    ];
    let host = |name: &str| {
        let host = SysctlHost::new().file("/etc/hostname", &format!("{name}\n"));
        let plain = PLAIN.iter().map(|(file, text)| (plain(file), *text));
        let other = OTHER.iter().map(|(path, text)| (path.to_string(), *text));
        plain
            .chain(other)
            .fold(host, |host, (path, text)| host.file(&path, text))
    };
    fn plain(file: &str) -> String {
        format!("/etc/credstore/{file}")
    }

    fn inspectors() -> Vec<Box<dyn Inspector>> {
        vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(NonRpmInspector::with_roots(vec!["/etc/credstore".into()])),
        ]
    }

    let one = reload(&scan_with(host("host-a"), inspectors()));
    let two = host("host-b").file(&plain("bare"), "canary-cred-other");
    let two = scan_with(two, inspectors());
    let (fleet, _) = merge_snapshots(vec![one.clone(), reload(&two)], None, None).unwrap();
    let fleet = reload(&inspectah_pipeline::defaults::decide_fleet(fleet));
    for tree in [
        render_export(&one),
        export_session(&session(&one)),
        render_export(&fleet),
    ] {
        assert_eq!(
            read(&tree, "env-files/etc/credstore/.env"),
            "REDACTED_SYSTEMD_CREDENTIAL_1"
        );
        let text = everything(tree.path());
        assert!(!text.contains("canary-cred"), "{text}");
        let md = read(&tree, "secrets-review.md");
        for (file, _) in PLAIN {
            let path = plain(file);
            assert_eq!(
                read(&tree, &format!("config{path}")),
                "REDACTED_SYSTEMD_CREDENTIAL_1"
            );
            let section = file_section(&md, &path);
            assert!(!rows(section).is_empty(), "{section}");
            for row in rows(section) {
                assert_eq!(
                    row,
                    "| 1 | `systemd_credential` | redacted inline | \
                     `REDACTED_SYSTEMD_CREDENTIAL_<N>` | path-based |"
                );
            }
        }
        for (path, content) in OTHER {
            assert_eq!(read(&tree, &format!("config{path}")), *content, "{path}");
            assert!(!md.contains(path), "{path}: {md}");
        }
    }
    // The `.env` file is a finding in each of its two sections.
    let found = PLAIN.len() + 1;
    assert_eq!(one.redactions.len(), found, "{:?}", one.redactions);

    let exec = host("host-a").build();
    let mut raw = scan_exec_raw(&exec, inspectors());
    raw.secrets_in_place = inspectah_pipeline::redaction::in_place::secrets_in_place(&raw);
    assert_eq!(raw.secrets_in_place.len(), PLAIN.len());
    let tree = render_export(&reload(&raw));
    let md = read(&tree, "secrets-review.md");
    assert!(!md.contains("canary-cred"), "{md}");
    for (file, text) in PLAIN {
        let path = plain(file);
        assert_eq!(read(&tree, &format!("config{path}")), *text);
        assert_eq!(
            rows(file_section(&md, &path)),
            ["| 1 | `systemd_credential` | known pattern |"]
        );
    }
}
