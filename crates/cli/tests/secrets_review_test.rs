//! `secrets-review.md` grouped per file, from collector-produced
//! snapshots: each file a heading with its redactions under it and one
//! line on how to supply the real value, the same file on every export
//! path, and no byte of any secret in it.

use crate::sysctl_hosts::{
    SysctlHost, export_session, reload, render_export, scan, scan_exec, scan_exec_raw, scan_with,
    session,
};
use inspectah_collect::inspectors::{
    config::ConfigInspector, containers::ContainersInspector, network::NetworkInspector,
    nonrpm::NonRpmInspector, rpm::RpmInspector, scheduled::ScheduledTasksInspector,
    units::UnitsInspector, users::UsersGroupsInspector,
};
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::types::rpm::VersionLockEntry;
use inspectah_pipeline::staging::StagingDir;
use inspectah_refine::types::{ItemId, RefinementOp};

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
            assert_eq!(
                rows(section),
                ["| 1 | `systemd_credential` | redacted inline | \
                  `REDACTED_SYSTEMD_CREDENTIAL_<N>` | path-based |"]
            );
        }
        for (path, content) in OTHER {
            assert_eq!(read(&tree, &format!("config{path}")), *content, "{path}");
            assert!(!md.contains(path), "{path}: {md}");
        }
    }
    assert_eq!(one.redactions.len(), PLAIN.len(), "{:?}", one.redactions);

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

/// Every inspector that keeps a second copy of a configuration file, or
/// hints at a line of one.
fn all_readers() -> Vec<Box<dyn Inspector>> {
    vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(ContainersInspector::new()),
        Box::new(NetworkInspector::new()),
        Box::new(ScheduledTasksInspector::new()),
        Box::new(UsersGroupsInspector::new()),
        Box::new(NonRpmInspector::with_roots(vec!["/opt".into()])),
    ]
}

/// Files whose rows the test below counts: the path, the text and the line
/// of each row that has one.
const COUNTED: &[(&str, &str, &[u32])] = &[
    // The snapshot holds each of these twice.
    (
        "/etc/yum.repos.d/app.repo",
        "[app]\nname=app\nbaseurl=https://repo.example.com/el\npassword=canary-n-repo\nproxy_password=canary-n-proxy\n",
        &[4, 5],
    ),
    (
        "/etc/systemd/system/app.service.d/10-key.conf",
        "[Service]\nEnvironment=MODE=batch\nEnvironment=APP_API_KEY=canary-n-dropin\n",
        &[3],
    ),
    (
        "/etc/containers/systemd/app.container",
        "[Container]\nImage=registry.example.com/app:1\nEnvironment=DB_PASSWORD=canary-n-quadlet\n",
        &[3],
    ),
    (
        "/etc/app/compose.yml",
        "services:\n  app:\n    image: registry.example.com/app:1\n    environment:\n      DB_PASSWORD: canary-n-compose\n",
        &[5],
    ),
    // The snapshot holds a line of each of these a second time.
    (
        "/etc/sudoers.d/app",
        "# two rules\nalice ALL=(root) NOPASSWD: /usr/bin/agent --token canary-n-sudo1\nalice ALL=(root) NOPASSWD: /usr/bin/agent --token canary-n-sudo2\n",
        &[2, 3],
    ),
    // The same value as in the file above is a value of this file too.
    (
        "/etc/sudoers.d/copy",
        "alice ALL=(root) NOPASSWD: /usr/bin/agent --token canary-n-sudo1\n",
        &[1],
    ),
    (
        "/etc/systemd/system/report.service",
        "[Service]\nType=oneshot\nExecStart=/usr/bin/report --password canary-n-timer --queue mail\n",
        &[3],
    ),
    (
        "/etc/environment",
        "LANG=C\nHTTPS_PROXY=http://canary-n-user:canary-n-proxypw@proxy.example.com:3128\n",
        &[2, 2],
    ),
    (
        "/etc/dnf/dnf.conf",
        "[main]\nproxy=http://proxy.example.com:3128\nproxy_password=canary-n-dnfpw\n",
        &[3],
    ),
    // Each of these has lines that the snapshot holds once more, in a field.
    (
        "/etc/hosts",
        "127.0.0.1 localhost\n192.0.2.1 app # password=canary-n-hosts\n",
        &[2],
    ),
    (
        "/etc/firewalld/zones/office.xml",
        "<zone>\n<rule>\n<log prefix=\"password=canary-n-rule \"/>\n</rule>\n</zone>\n",
        &[3],
    ),
    (
        "/etc/firewalld/direct.xml",
        "<direct>\n<passthrough ipv=\"ipv4\">-A INPUT --comment password=canary-n-direct </passthrough>\n</direct>\n",
        &[2],
    ),
    (
        "/etc/systemd/system/report.timer",
        "[Unit]\nDescription=# password=canary-n-about\n[Timer]\nOnCalendar=daily # password=canary-n-when\n",
        &[2, 4],
    ),
    (
        "/etc/containers/systemd/note.container",
        "[Container]\nImage=registry.example.com/note:1 # password=canary-n-image\nPublishPort=8080:80 # password=canary-n-port\nVolume=/srv:/srv # password=canary-n-volume\n",
        &[2, 3, 4],
    ),
    (
        "/etc/note/compose.yml",
        "services:\n  note:\n    image: registry.example.com/note:1 # password=canary-n-service\n",
        &[3],
    ),
    (
        "/etc/dnf/plugins/versionlock.list",
        "bash-0:5.1.8-9.el9.* # password=canary-n-lock\n",
        &[1],
    ),
    (
        "/etc/NetworkManager/system-connections/lan.nmconnection",
        "[connection]\ntype=ethernet # password=canary-n-type\n[ipv4]\nmethod=manual # password=canary-n-method\n",
        &[2, 4],
    ),
    // Two values on one line are two rows.
    (
        "/etc/systemd/system/app.service.d/20-two.conf",
        "[Service]\nEnvironment=\"A_PASSWORD=canary-n-two1\" \"B_PASSWORD=canary-n-two2\"\n",
        &[2, 2],
    ),
];

/// The line of each row of `section` that has one, in order.
fn row_lines(section: &str) -> Vec<u32> {
    let cell = |row: &&str| row.split('|').nth(1).unwrap().trim().parse().ok();
    rows(section).iter().filter_map(cell).collect()
}

/// A value at one line of one file is one row and counts once, though the
/// snapshot holds the file, or that line, twice. Two values are two rows. The
/// raw list has the same rows, but one for two values on one line.
#[test]
fn a_value_is_listed_and_counted_once() {
    let host = || {
        let host = SysctlHost::new()
            // A packaged file, as the two here, is carried only when edited.
            .rpm_owned("/etc/dnf/dnf.conf", "dnf-data")
            .rpm_va("S.5....T.", "/etc/dnf/dnf.conf")
            .rpm_owned("/etc/dnf/plugins/versionlock.list", "dnf-data")
            .rpm_va("S.5....T.", "/etc/dnf/plugins/versionlock.list")
            // What the users and units inspectors need to run at all.
            .file("/etc/passwd", "root:x:0:0:root:/root:/bin/bash\n")
            .file("/etc/group", "root:x:0:\n")
            .file(
                "/usr/lib/systemd/system-preset/90-default.preset",
                "disable *\n",
            )
            .command(
                "systemctl list-unit-files --no-pager",
                0,
                "UNIT FILE STATE PRESET\nreport.timer static -\n\n1 unit files listed.\n",
                "",
            )
            .command("test -d /etc/systemd/system/app.service.d", 0, "", "");
        COUNTED
            .iter()
            .fold(host, |host, (path, text, ..)| host.file(path, text))
    };
    let snap = reload(&scan_with(host(), all_readers()));
    let tree = render_export(&snap);
    assert!(!everything(tree.path()).contains("canary-n"));
    let md = read(&tree, "secrets-review.md");
    let mut replaced = 0;
    for (path, _, lines) in COUNTED {
        let section = file_section(&md, path);
        assert_eq!(row_lines(section), *lines, "{path}\n{section}");
        replaced += lines.len();
    }
    let summary = format!("{replaced} replaced with a placeholder, ");
    assert!(md.contains(&format!("\n> {summary}")), "{md}");
    let audit = read(&tree, "audit-report.md");
    assert!(audit.contains(&format!("\n{summary}")), "{audit}");

    let mut raw = scan_exec_raw(&host().build(), all_readers());
    raw.secrets_in_place = inspectah_pipeline::redaction::in_place::secrets_in_place(&raw);
    let md = read(&render_export(&reload(&raw)), "secrets-review.md");
    assert!(!md.contains("canary-n"), "{md}");
    for (path, _, lines) in COUNTED {
        let mut want = lines.to_vec();
        if path.ends_with("20-two.conf") {
            want.dedup();
        }
        let section = file_section(&md, path);
        assert_eq!(row_lines(section), want, "{path}\n{section}");
    }
}

/// A credential the scan could not read is not carried, so both reports say
/// to supply it on each machine, never to add it to the image. Any other
/// file it could not read keeps the usual advice.
#[test]
fn an_unread_credential_is_supplied_and_not_added_to_the_image() {
    const PLAIN: &str = "/etc/credstore/api key";
    const BELOW: &str = "/etc/credstore/sub/api.key";
    const LARGE: &str = "/etc/credstore/large";
    const ENCRYPTED: &str = "/etc/credstore.encrypted/api.key";
    const OTHER: &str = "/etc/app/blob";
    const PLAIN_ADVICE: &str = "supply it on each deployed machine at deploy time";
    const ENCRYPTED_ADVICE: &str = "encrypt it again on each deployed machine, because an \
                                    encrypted credential opens only on the machine that made it";
    const BY_HAND: &str = "Add the file to the image by hand if it is needed.";
    let not_text = b"\xff\xfecanary-unread\n";
    let host = [PLAIN, BELOW, ENCRYPTED, OTHER]
        .iter()
        .fold(SysctlHost::new(), |host, path| {
            host.file_bytes(path, not_text)
        })
        .file(LARGE, &"canary-unread ".repeat(20_000));
    let exec = host.build();
    let inspectors = || -> Vec<Box<dyn Inspector>> {
        vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
        ]
    };
    let redacted = reload(&scan_exec(&exec, inspectors()));
    let mut raw = scan_exec_raw(&exec, inspectors());
    raw.secrets_in_place = inspectah_pipeline::redaction::in_place::secrets_in_place(&raw);
    let raw = reload(&raw);
    for tree in [
        render_export(&redacted),
        export_session(&session(&redacted)),
        render_export(&raw),
    ] {
        assert!(!everything(tree.path()).contains("canary-unread"));
        let md = read(&tree, "secrets-review.md");
        let audit = read(&tree, "audit-report.md");
        let section = md
            .split("\n## ")
            .find(|section| section.starts_with("Credential files to supply\n"))
            .unwrap_or_else(|| panic!("{md}"));
        for (path, advice) in [
            (PLAIN, PLAIN_ADVICE),
            (BELOW, PLAIN_ADVICE),
            (LARGE, PLAIN_ADVICE),
            (ENCRYPTED, ENCRYPTED_ADVICE),
        ] {
            assert!(
                section.contains(&format!("\n- `{path}`: {advice}.\n")),
                "{md}"
            );
            let line = audit
                .lines()
                .find(|l| l.contains(path) && l.contains("Content not captured"))
                .unwrap_or_else(|| panic!("{path}: {audit}"));
            let advice = format!("Do not add this credential to the image: {advice}.");
            assert!(line.contains(&advice), "{line}");
            assert!(!line.contains(BY_HAND), "{line}");
        }
        assert!(!md.contains(OTHER), "{md}");
        assert!(
            audit
                .lines()
                .any(|l| l.contains(OTHER) && l.contains(BY_HAND)),
            "{audit}"
        );
        // They are files to supply, not values found.
        assert!(!md.contains("for you to check"), "{md}");
    }
}

/// Every review with something to move out links to the page that explains
/// how, once and above the first file; one with nothing does not.
#[test]
fn the_review_links_to_the_how_to_once() {
    const PAGE: &str = "https://marrusl.github.io/inspectah/how-to/move-secrets-out.html";
    let raw = |host: SysctlHost| {
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
        ];
        let mut raw = scan_exec_raw(&host.build(), inspectors);
        raw.secrets_in_place = inspectah_pipeline::redaction::in_place::secrets_in_place(&raw);
        reload(&raw)
    };
    let named = |name: &str| secret_host().file("/etc/hostname", &format!("{name}\n"));
    let hosts = vec![reload(&scan(named("host-a"))), raw(named("host-b"))];
    let (fleet, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let fleet = reload(&inspectah_pipeline::defaults::decide_fleet(fleet));
    let unread = SysctlHost::new().file_bytes("/etc/credstore/key", b"\xff\xfe");
    for snap in [
        reload(&scan(secret_host())),
        raw(secret_host()),
        fleet,
        reload(&scan(unread)),
    ] {
        let md = read(&render_export(&snap), "secrets-review.md");
        assert_eq!(md.matches(PAGE).count(), 1, "{md}");
        assert!(md.find(PAGE) < md.find("\n## "), "{md}");
    }
    let clean = reload(&scan(SysctlHost::new()));
    let md = read(&render_export(&clean), "secrets-review.md");
    assert!(!md.contains(PAGE), "{md}");
}

/// The scan of `host` with `--no-redaction`, as it is written and loaded.
fn raw_scan(host: SysctlHost, inspectors: Vec<Box<dyn Inspector>>) -> InspectionSnapshot {
    let mut raw = scan_exec_raw(&host.build(), inspectors);
    raw.secrets_in_place = inspectah_pipeline::redaction::in_place::secrets_in_place(&raw);
    reload(&raw)
}

/// The fleet aggregate of `hosts`, as it is written and loaded.
fn fleet_of(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let (fleet, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    reload(&inspectah_pipeline::defaults::decide_fleet(fleet))
}

fn rpm_and_config() -> Vec<Box<dyn Inspector>> {
    vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
    ]
}

/// The section that names the credential files the scan could not read.
fn unread_section(md: &str) -> &str {
    md.split("\n## ")
        .find(|section| section.starts_with("Credential files to supply\n"))
        .unwrap_or_else(|| panic!("{md}"))
}

/// A file's name can hold a value. The list masks it, takes the advice from
/// the real path, and says how many files a masked name stands for.
#[test]
fn a_value_in_the_name_of_an_unread_credential_is_masked() {
    const LISTED: &[&str] = &[
        "- `/etc/credstore.encrypted/token=REDACTED_PASSWORD_1`: encrypt it again on each deployed \
         machine, because an encrypted credential opens only on the machine that made it.",
        "- `/etc/credstore/plain`: supply it on each deployed machine at deploy time.",
        "- `/etc/credstore/token=REDACTED_PASSWORD_1` (2 files): supply it on each deployed machine \
         at deploy time.",
    ];
    let host = |name: &str| {
        [
            "/etc/credstore/token=canary-name-1",
            "/etc/credstore/token=canary-name-2",
            "/etc/credstore/plain",
            "/etc/credstore.encrypted/token=canary-name-3",
        ]
        .iter()
        .fold(
            SysctlHost::new().file("/etc/hostname", &format!("{name}\n")),
            |host, path| host.file_bytes(path, b"\xff\xfe"),
        )
    };
    let redacted = reload(&scan_with(host("host-a"), rpm_and_config()));
    let raw = raw_scan(host("host-b"), rpm_and_config());
    let fleet = fleet_of(vec![redacted.clone(), raw.clone()]);
    for tree in [
        render_export(&redacted),
        export_session(&session(&redacted)),
        render_export(&raw),
        render_export(&fleet),
    ] {
        let md = read(&tree, "secrets-review.md");
        assert!(!md.contains("canary-name"), "{md}");
        let listed: Vec<&str> = unread_section(&md)
            .lines()
            .filter(|l| l.starts_with("- "))
            .collect();
        assert_eq!(listed, LISTED);
    }
}

/// A credential one host could not read and another could: the other host's
/// copy is in the export, so the list does not say that no content is. The
/// list of one host says it.
#[test]
fn a_credential_some_hosts_could_not_read_can_be_in_the_export() {
    const KEY: &str = "/etc/credstore/api.key";
    const NONE_COPIED: &str = "so it copied none of their content";
    let host = |name: &str| SysctlHost::new().file("/etc/hostname", &format!("{name}\n"));
    let unread = || host("host-a").file_bytes(KEY, b"\xff\xfe");
    let readable = || host("host-b").file(KEY, "canary-read");
    let redacted = [unread(), readable()].map(|h| reload(&scan_with(h, rpm_and_config())));
    let raw = [unread(), readable()].map(|h| raw_scan(h, rpm_and_config()));
    for (hosts, shipped) in [
        (redacted, "REDACTED_SYSTEMD_CREDENTIAL_1"),
        (raw, "canary-read"),
    ] {
        let alone = read(&render_export(&hosts[0]), "secrets-review.md");
        assert!(unread_section(&alone).contains(NONE_COPIED), "{alone}");

        let tree = render_export(&fleet_of(hosts.to_vec()));
        assert_eq!(read(&tree, &format!("config{KEY}")), shipped);
        let md = read(&tree, "secrets-review.md");
        assert!(!md.contains("canary-read"), "{md}");
        let section = unread_section(&md);
        assert!(section.contains(&format!("\n- `{KEY}`: ")), "{md}");
        assert!(!section.contains(NONE_COPIED), "{md}");
        assert!(
            section.contains("Another host's copy can be in this export."),
            "{md}"
        );
    }
}

/// Files the snapshot holds twice, whose copies on two hosts differ: every
/// host's values are listed at their own lines and counted once, no copy in
/// the snapshot or the export holds one, and the raw list prints none. The
/// values of the compose file are found under a key any file's pass reads, and
/// under one only the compose pass knows.
#[test]
fn a_file_held_twice_that_differs_across_hosts_is_scrubbed_and_listed() {
    const REPO: &str = "/etc/yum.repos.d/app.repo";
    const COMPOSE: &str = "/etc/app/compose.yml";
    const FOUND: usize = 6;
    let host = |name: &str, comment: &str| {
        SysctlHost::new()
            .file("/etc/hostname", &format!("{name}\n"))
            .file(
                REPO,
                &format!(
                    "{comment}[app]\nname=app\nbaseurl=https://repo.example.com/el\n\
                     password=canary-v-repo-{name}\n"
                ),
            )
            .file(
                COMPOSE,
                &format!(
                    "{comment}services:\n  app:\n    environment:\n      \
                     DB_PASSWORD: canary-v-both-{name}\n      WEB_AUTHN: canary-v-compose-{name}\n"
                ),
            )
    };
    let hosts = || [host("host-a", ""), host("host-b", "# second host\n")];
    // The same text twice on one host is one row for each value.
    let listed = |md: &str| {
        assert!(!md.contains("canary-v"), "{md}");
        assert_eq!(row_lines(file_section(md, REPO)), [4, 5], "{md}");
        let compose = file_section(md, COMPOSE);
        assert_eq!(row_lines(compose), [4, 5, 5, 6], "{md}");
        for row in ["| 4 | `password` |", "| 5 | `password` |"] {
            assert_eq!(compose.matches(row).count(), 1, "{compose}");
        }
        for row in [
            "| 5 | `compose_secret_value` |",
            "| 6 | `compose_secret_value` |",
        ] {
            assert_eq!(compose.matches(row).count(), 1, "{compose}");
        }
    };

    let fleet = fleet_of(
        hosts()
            .map(|h| reload(&scan_with(h, all_readers())))
            .to_vec(),
    );
    for tree in [render_export(&fleet), export_session(&session(&fleet))] {
        let text = everything(tree.path());
        let survivor = text.lines().find(|line| line.contains("canary-v"));
        assert_eq!(survivor, None);
        let md = read(&tree, "secrets-review.md");
        listed(&md);
        let summary = format!("\n> {FOUND} replaced with a placeholder, ");
        assert!(md.contains(&summary), "{md}");
    }

    let raw = fleet_of(hosts().map(|h| raw_scan(h, all_readers())).to_vec());
    // A fleet's raw list has its files one heading level lower.
    let md = read(&render_export(&raw), "secrets-review.md");
    listed(&md.replace("\n### ", "\n## "));
}

/// A version lock that redaction changed has no package name left. Each
/// stays a row of its own in a fleet, and refine changes the one it names.
#[test]
fn version_locks_without_a_package_name_stay_apart() {
    const LOCKS: &str = "/etc/dnf/plugins/versionlock.list";
    let host = |name: &str| {
        let lines = "bash-0:5.1.8-9.el9.* # password=canary-v-1\n\
                     curl-0:7.76.1-26.el9.* # password=canary-v-2\n\
                     sed-0:4.8-9.el9.*\n\
                     tar-1.34*\n\
                     zip-3.0*\n";
        let host = SysctlHost::new()
            .file("/etc/hostname", name)
            .file(LOCKS, lines);
        reload(&scan_with(host, rpm_and_config()))
    };
    let bash = "bash-0:5.1.8-9.el9.* # password=REDACTED_PASSWORD_1";
    let curl = "curl-0:7.76.1-26.el9.* # password=REDACTED_PASSWORD_1";
    let one = host("host-a");
    let fleet = fleet_of(vec![one.clone(), host("host-b")]);
    for snap in [one, fleet] {
        let rows = |snap: &InspectionSnapshot| -> Vec<(String, bool)> {
            let locks = &snap.rpm.as_ref().unwrap().version_locks;
            let row = |lock: &VersionLockEntry| {
                (lock.raw_pattern.clone(), lock.disposition.is_included())
            };
            let mut rows: Vec<_> = locks.iter().map(row).collect();
            rows.sort();
            rows
        };
        // The last two are in no form that gives a package name either.
        let [sed, tar, zip] = ["sed-0:4.8-9.el9.*", "tar-1.34*", "zip-3.0*"];
        let all = [bash, curl, sed, tar, zip].map(|lock| (lock.to_owned(), true));
        assert_eq!(rows(&snap), all);

        let mut session = session(&snap);
        session
            .apply(RefinementOp::SetInclude {
                item_id: ItemId::VersionLock {
                    name_arch: bash.into(),
                },
                include: false,
                acknowledged: false,
            })
            .expect("the lock is a target");
        let want = [bash, curl, sed, tar, zip].map(|lock| (lock, lock != bash));
        let want = want.map(|(lock, included)| (lock.to_owned(), included));
        assert_eq!(rows(&session.snapshot_projected()), want);
    }
}
