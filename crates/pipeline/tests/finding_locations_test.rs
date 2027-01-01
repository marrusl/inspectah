//! The file and line a finding names: a line only when it is the file's
//! own, and never a file the value is not in.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{
    ComposeFile, ComposeService, ContainerSection, QuadletUnit,
};
use inspectah_core::types::network::{
    FirewallDirectRule, FirewallZone, NetworkSection, ProxyEntry,
};
use inspectah_core::types::rpm::{RepoFile, RpmSection};
use inspectah_core::types::scheduled::{AtJob, ScheduledTaskSection, SystemdTimer};
use inspectah_core::types::storage::{FstabEntry, MountPoint, StorageSection};
use inspectah_core::types::users::UserGroupSection;
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};
use inspectah_pipeline::render::secrets::render_secrets_review;

const SECRET: &str = "HAZELriver4417";
const SUDO_RULES: &str = "sudo rules: /etc/sudoers and /etc/sudoers.d";

fn with_files(files: &[(&str, String)]) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        files: files
            .iter()
            .map(|(path, content)| ConfigFileEntry {
                path: (*path).into(),
                content: content.clone(),
                ..Default::default()
            })
            .collect(),
        withheld: Vec::new(),
    });
    snapshot
}

/// Redacts `snapshot`, checks that the secret is gone, and returns where
/// each finding says it is, sorted.
fn locations(snapshot: &mut InspectionSnapshot) -> Vec<(String, Option<i32>)> {
    redact(snapshot, &RedactOptions::default());
    assert!(!serde_json::to_string(snapshot).unwrap().contains(SECRET));
    assert!(!render_secrets_review(snapshot).contains(SECRET));
    let mut found: Vec<_> = snapshot
        .redactions
        .iter()
        .map(|f| (f.path.clone(), f.line))
        .collect();
    found.sort();
    found
}

fn at(path: &str, line: impl Into<Option<i32>>) -> (String, Option<i32>) {
    (path.to_owned(), line.into())
}

/// Every line number is the host file's, also below a value that becomes
/// one line, such as a private key, and below a certificate.
#[test]
fn a_line_below_a_multi_line_secret_is_the_files_own() {
    const APP: &str = "/etc/app/app.conf";
    let body = "MIIEfake".repeat(8);
    let content = format!(
        "listen = 443\n\
         -----BEGIN CERTIFICATE-----\n{body}\n{body}\n-----END CERTIFICATE-----\n\
         -----BEGIN PRIVATE KEY-----\n{body}\n{body}\n{body}\n-----END PRIVATE KEY-----\n\
         db_password = {SECRET}\n\
         url = https://app:{SECRET}@db.example/\n"
    );
    assert_eq!(
        locations(&mut with_files(&[(APP, content)])),
        [at(APP, 6), at(APP, 11), at(APP, 12), at(APP, 12)]
    );
}

/// A sudo rule's finding is at the rule's line of the file it is in, once,
/// when the configuration section holds that file, and names no one file
/// otherwise.
#[test]
fn a_sudo_rule_finding_names_the_file_the_rule_is_in() {
    let password = format!("b5 ALL=(root) /usr/bin/sync --password {SECRET}");
    let url = format!("b5 ALL=(root) /usr/bin/curl https://u:{SECRET}@h.example/");
    let file = format!("# b5\nDefaults:b5 !requiretty\n\n  {password}\n\n{url}\n");
    let rules = |mut snapshot: InspectionSnapshot| {
        snapshot.users_groups = Some(UserGroupSection {
            sudoers_rules: vec!["root ALL=(ALL) ALL".into(), password.clone(), url.clone()],
            ..Default::default()
        });
        snapshot
    };
    for path in ["/etc/sudoers.d/b5r", "etc/sudoers.d/b5r"] {
        let mut held = rules(with_files(&[
            ("/etc/sudoers", "root ALL=(ALL) ALL\n".into()),
            // Not a file sudo reads, though it holds the same line.
            ("/etc/app/notes", format!("{password}\n")),
            (path, file.clone()),
        ]));
        assert_eq!(
            locations(&mut held),
            [
                at("/etc/app/notes", 1),
                at(path, 4),
                at(path, 6),
                at(path, 6)
            ]
        );
    }

    let mut not_held = rules(InspectionSnapshot::new());
    assert_eq!(locations(&mut not_held), vec![at(SUDO_RULES, None); 3]);
    let review = render_secrets_review(&not_held);
    assert!(review.contains(&format!("## `{SUDO_RULES}`")), "{review}");
    assert!(review.contains("| -- | `password` |"), "{review}");
    assert!(!review.contains("| 1 |"), "{review}");
}

/// Two files with the same rule are two places to look, also when only
/// one of them is a configuration file here: each line answers for one
/// rule, and a rule with no line left goes under the label.
#[test]
fn a_rule_repeated_in_another_file_keeps_its_own_finding() {
    const A: &str = "/etc/sudoers.d/a";
    const B: &str = "/etc/sudoers.d/b";
    let rule = format!("b5 ALL=(root) /usr/bin/sync --password {SECRET}");
    let held = |path| (path, format!("{rule}\n"));
    let twice = format!("{rule}\n# again\n{rule}\n");
    let cases = [
        (vec![held(A)], vec![at(A, 1), at(SUDO_RULES, None)]),
        (vec![held(A), held(B)], vec![at(A, 1), at(B, 1)]),
        (vec![(A, twice)], vec![at(A, 1), at(A, 3)]),
        (vec![], vec![at(SUDO_RULES, None), at(SUDO_RULES, None)]),
    ];
    for (files, want) in cases {
        let mut snapshot = with_files(&files);
        snapshot.users_groups = Some(UserGroupSection {
            sudoers_rules: vec![rule.clone(), rule.clone()],
            ..Default::default()
        });
        assert_eq!(locations(&mut snapshot), want);
    }
}

/// A timer's command is in a service file and its description in the timer
/// file: each finding names that file, with the line when the
/// configuration section holds it.
#[test]
fn a_timer_finding_names_the_unit_file_the_value_is_in() {
    let command = format!("/usr/bin/sync --password {SECRET}");
    let description = format!("sync with password={SECRET}");
    let service =
        format!("[Unit]\nDescription=x\n\n[Service]\nType=oneshot\nExecStart={command}\n");
    let timer = |name: &str, path: &str, description: &str| {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.scheduled_tasks = Some(ScheduledTaskSection {
            systemd_timers: vec![SystemdTimer {
                name: name.into(),
                path: path.into(),
                exec_start: command.clone(),
                description: description.into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snapshot
    };
    let etc = "etc/systemd/system";
    let vendor = "usr/lib/systemd/system";
    let file = |dir: &str, name: &str| format!("/{dir}/{name}");
    type Files = Vec<(String, String)>;
    let cases: Vec<(&str, InspectionSnapshot, Files, Vec<_>)> = vec![
        (
            "a local timer, both files held",
            timer("b5-job", &format!("{etc}/b5-job.timer"), &description),
            vec![
                (file(etc, "b5-job.service"), service.clone()),
                (
                    file(etc, "b5-job.timer"),
                    format!("[Unit]\nDescription={description}\n"),
                ),
            ],
            vec![
                at("/etc/systemd/system/b5-job.service", 6),
                at("/etc/systemd/system/b5-job.timer", 2),
            ],
        ),
        (
            "a vendor timer, no file held",
            timer("v", &format!("{vendor}/v.timer"), &description),
            vec![],
            vec![
                at("usr/lib/systemd/system/v.service", None),
                at("usr/lib/systemd/system/v.timer", None),
            ],
        ),
        (
            "an instance run by its template's service",
            timer("s@a", &format!("{etc}/s@.timer"), ""),
            vec![(file(etc, "s@.service"), service.clone())],
            vec![at("/etc/systemd/system/s@.service", 6)],
        ),
        (
            "an instance whose service the snapshot does not name",
            timer("s@a", &format!("{vendor}/s@.timer"), ""),
            vec![],
            vec![at("timer:s@a", None)],
        ),
    ];
    for (what, mut snapshot, files, want) in cases {
        let files: Vec<(&str, String)> = files
            .iter()
            .map(|(path, content)| (path.as_str(), content.clone()))
            .collect();
        snapshot.config = with_files(&files).config;
        assert_eq!(locations(&mut snapshot), want, "{what}");
    }
}

/// The network section's copies of lines and elements of four files, and
/// those files.
fn network_files(value: &str) -> (NetworkSection, Vec<(&'static str, String)>) {
    let proxy = format!("https_proxy=https://p.example/?token={value}");
    let host = format!("192.0.2.1 app # password={value}");
    let rule = format!("<rule>\n  <log prefix=\"password={value}\"/>\n</rule>");
    let args = format!("-A INPUT\n  --comment password={value}");
    let zone = format!("<zone>\n<rule><accept/></rule>\n{rule}\n</zone>\n");
    let section = NetworkSection {
        proxy: vec![ProxyEntry {
            source: "etc/environment".into(),
            line: proxy.clone(),
        }],
        hosts_additions: vec!["192.0.2.9 db".into(), host.clone()],
        firewall_zones: vec![FirewallZone {
            path: "etc/firewalld/zones/a.xml".into(),
            content: zone.clone(),
            rich_rules: vec!["<rule><accept/></rule>".into(), rule],
            ..Default::default()
        }],
        firewall_direct_rules: vec![FirewallDirectRule {
            args: args.clone(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let files = vec![
        ("/etc/environment", format!("LANG=C\n{proxy}\n")),
        (
            "/etc/hosts",
            format!("# by hand\n\n192.0.2.9 db\n  {host}\n"),
        ),
        ("/etc/firewalld/zones/a.xml", zone),
        (
            "/etc/firewalld/direct.xml",
            format!("<direct>\n<passthrough ipv=\"ipv4\">\n {args} </passthrough>\n</direct>\n"),
        ),
    ];
    (section, files)
}

/// A line or an element copied out of a file takes the file's redaction, and
/// its value has one row, at its line. With no copy of the file to point
/// into, the value is redacted all the same, under the file's path.
#[test]
fn a_value_copied_out_of_a_file_is_listed_once() {
    let (section, files) = network_files(SECRET);
    let mut held = with_files(&files);
    held.network = Some(section.clone());
    let want = [
        at("/etc/environment", 2),
        at("/etc/firewalld/direct.xml", 4),
        at("/etc/firewalld/zones/a.xml", 4),
        at("/etc/hosts", 4),
    ];
    assert_eq!(locations(&mut held), want);

    let mut not_held = InspectionSnapshot::new();
    not_held.network = Some(section);
    let want = [
        at("/etc/firewalld/direct.xml", None),
        at("/etc/hosts", None),
        at("etc/environment", None),
        at("etc/firewalld/zones/a.xml", 4),
    ];
    assert_eq!(locations(&mut not_held), want);
}

/// A word such as `token` in a host name, a rule or a description is no
/// credential, and the text stays as written.
#[test]
fn an_ordinary_line_copied_out_of_a_file_stays_as_written() {
    let mut snapshot = InspectionSnapshot::new();
    let rules = [
        r#"<rule family="ipv4"><service name="kpasswd"/><log prefix="auth-token "/><accept/></rule>"#,
        r#"<rule><source address="10.0.0.0/8"/><port port="443" protocol="tcp"/><accept/></rule>"#,
    ];
    snapshot.network = Some(NetworkSection {
        proxy: vec![ProxyEntry {
            source: "etc/environment".into(),
            line: "no_proxy=localhost,token.example,secret.example:8443".into(),
        }],
        hosts_additions: vec![
            "10.0.0.5 password.example secret token".into(),
            "fe80::1 vault # the password is in the vault".into(),
        ],
        firewall_zones: vec![FirewallZone {
            path: "etc/firewalld/zones/a.xml".into(),
            content: format!("<zone>\n{}\n</zone>\n", rules.join("\n")),
            rich_rules: rules.map(String::from).to_vec(),
            ..Default::default()
        }],
        firewall_direct_rules: vec![FirewallDirectRule {
            args: "-A INPUT -p tcp -m comment --comment \"token service\" -j ACCEPT".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        systemd_timers: vec![SystemdTimer {
            name: "rotate".into(),
            path: "etc/systemd/system/rotate.timer".into(),
            description: "# Rotate the API token and the password".into(),
            exec_start: "/usr/bin/rotate-password --all".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let read = snapshot.clone();
    redact(&mut snapshot, &RedactOptions::default());
    assert_eq!(snapshot.redactions, []);
    assert_eq!(snapshot.network, read.network);
    assert_eq!(snapshot.scheduled_tasks, read.scheduled_tasks);
}

/// An image reference, a port and a volume stay as written, in the quadlet or
/// compose file and in the fields copied from it.
#[test]
fn an_ordinary_image_port_or_volume_stays_as_written() {
    let digest = format!("quay.io/acme/app@sha256:{}", "0123456789abcdef".repeat(4));
    let images = [
        "quay.io/acme/app:latest",
        "quay.io/acme/token-service:1.2",
        "registry.example:5000/secrets/app:v1.2.3",
        &digest,
    ];
    let ports = ["8080:80", "127.0.0.1:8443:443/tcp", "[::1]:53:53/udp"];
    let volumes = [
        "/srv/app:/data:ro",
        "/srv/secrets:/run/secrets:ro,Z",
        "app-data.volume:/var/lib/app",
    ];
    for image in images {
        let settings = ports.map(|port| format!("PublishPort={port}\n")).concat()
            + &volumes.map(|volume| format!("Volume={volume}\n")).concat();
        let mut snapshot = InspectionSnapshot::new();
        snapshot.containers = Some(ContainerSection {
            quadlet_units: vec![QuadletUnit {
                path: "/etc/containers/systemd/a.container".into(),
                content: format!("[Container]\nImage={image}\n{settings}"),
                image: image.into(),
                ports: ports.map(String::from).to_vec(),
                volumes: volumes.map(String::from).to_vec(),
                ..Default::default()
            }],
            compose_files: vec![ComposeFile {
                path: "/etc/app/compose.yml".into(),
                images: vec![ComposeService {
                    service: "a".into(),
                    image: image.into(),
                }],
                raw_content: Some(format!("services:\n  a:\n    image: {image}\n")),
                ..Default::default()
            }],
            ..Default::default()
        });
        let read = snapshot.containers.clone();
        redact(&mut snapshot, &RedactOptions::default());
        assert_eq!(snapshot.redactions, [], "{image}");
        assert_eq!(snapshot.containers, read);
    }
}

/// The storage section of a host that mounts each of `sources`, as
/// `/etc/fstab` and as the mount table have it.
fn mounted(sources: &[&str]) -> StorageSection {
    StorageSection {
        fstab_entries: sources
            .iter()
            .map(|source| FstabEntry {
                device: source.to_string(),
                ..Default::default()
            })
            .collect(),
        mount_points: sources
            .iter()
            .map(|source| MountPoint {
                source: source.to_string(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// A credential in a mount source goes from `/etc/fstab`'s field and the
/// mount table's. A source a `.mount` unit names is listed at its line there.
#[test]
fn a_credential_in_a_mount_source_is_redacted_and_located() {
    let source = format!("https://files.example/share?token={SECRET}");
    let unit = format!("[Mount]\nWhat={source}\nWhere=/mnt/share\n");
    let mut snapshot = with_files(&[("/etc/systemd/system/mnt-share.mount", unit)]);
    snapshot.storage = Some(mounted(&[&source]));
    let want = [
        at("/etc/fstab", None),
        at("/etc/systemd/system/mnt-share.mount", 2),
    ];
    assert_eq!(locations(&mut snapshot), want);

    let mut snapshot = InspectionSnapshot::new();
    snapshot.storage = Some(mounted(&[&source]));
    redact(&mut snapshot, &RedactOptions::default());
    let storage = snapshot.storage.as_ref().unwrap();
    let want = "https://files.example/share?token=REDACTED_PASSWORD_1";
    assert_eq!(storage.fstab_entries[0].device, want);
    assert_eq!(storage.mount_points[0].source, want);
}

#[test]
fn an_ordinary_mount_source_stays_as_written() {
    let storage = mounted(&[
        "/dev/mapper/rhel-root",
        "/dev/mapper/rhel-root[/home]",
        "UUID=0b1c2d3e-4f50-6172-8394-a5b6c7d8e9f0",
        "PARTLABEL=token",
        "server:/export",
        "token:/export",
        "[fd00::1]:/secret",
        "//server/share",
        "//token/secret",
        "tmpfs",
        "https://files.example/share",
    ]);
    let mut snapshot = InspectionSnapshot::new();
    snapshot.storage = Some(storage.clone());
    redact(&mut snapshot, &RedactOptions::default());
    assert_eq!(snapshot.redactions, []);
    assert_eq!(snapshot.storage, Some(storage));
}

/// Text the snapshot keeps out of its file has no line to name.
#[test]
fn a_finding_in_part_of_a_file_names_no_line() {
    let url = format!("https://u:{SECRET}@h.example/");
    let mut snapshot = InspectionSnapshot::new();
    snapshot.storage = Some(StorageSection {
        fstab_entries: vec![FstabEntry {
            device: url.clone(),
            mount_point: "/srv/dav".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    snapshot.network = Some(NetworkSection {
        proxy: vec![ProxyEntry {
            source: "/etc/environment".into(),
            line: format!("https_proxy={url}"),
        }],
        hosts_additions: vec![format!("10.0.0.9 h # {url}")],
        ..Default::default()
    });
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        at_jobs: vec![AtJob {
            file: "var/spool/at/a0001".into(),
            command: format!("sync --password {SECRET}"),
            ..Default::default()
        }],
        ..Default::default()
    });
    snapshot.users_groups = Some(UserGroupSection {
        shadow_entries: vec![format!(
            "b5:$6$c2FsdA${SECRET}Zq9mkTW1yZ0ab:19000:0:99999:7:::"
        )],
        ..Default::default()
    });
    let mut found = locations(&mut snapshot);
    found.dedup();
    assert_eq!(
        found,
        [
            "/etc/environment",
            "/etc/fstab",
            "/etc/hosts",
            "/etc/shadow",
            "var/spool/at/a0001"
        ]
        .map(|path| at(path, None))
    );
}

/// The `.repo` scrubber takes the line break out of a credential that goes
/// on over an indented line, so the lines after it are no longer the
/// file's and none is named.
#[test]
fn a_repo_credential_over_two_lines_leaves_no_line_to_name() {
    const REPO: &str = "/etc/yum.repos.d/a.repo";
    for (gap, line) in [("", Some(3)), ("\n  ", None)] {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: REPO.into(),
                content: format!(
                    "[a]\nbaseurl=https://u:pa{gap}{SECRET}@h.example/\npassword={SECRET}\n"
                ),
                ..Default::default()
            }],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let password: Vec<_> = snapshot
            .redactions
            .iter()
            .filter(|f| f.pattern == "password")
            .map(|f| f.line)
            .collect();
        assert_eq!(password, [line], "{gap:?}");
    }
}
