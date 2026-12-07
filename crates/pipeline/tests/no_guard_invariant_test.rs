//! The no-guard invariant (containerfile simplification spec § 11.1): a
//! rendered Containerfile holds no `[ -L`, no `[ -e`, no `awk`, no
//! `RUN for `, and no `getent` outside the local-group lines the Users
//! section keeps (`group_lines`, `render/users.rs`). The checks those
//! guards made now live in `verify-base.sh`.
//!
//! Every snapshot fixture under `testdata/fixtures` at the current schema
//! is rendered as recorded and with its local users delivered in the
//! image, and each is also checked against a positive inventory of the
//! `dnf install` operands, `COPY` lines and `systemctl` commands it must
//! render, so a renderer that drops lines cannot pass by rendering less. A
//! property test checks the same invariant over generated snapshots.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use inspectah_core::snapshot::{InspectionSnapshot, SCHEMA_VERSION};
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::render::render_all;
use proptest::prelude::*;
use tempfile::TempDir;

/// What one fixture's Containerfile must contain.
struct Inventory {
    /// Fixture path under `testdata/fixtures`.
    fixture: &'static str,
    /// Every operand of the main `dnf install`, exactly.
    installs: &'static [&'static str],
    /// `COPY` lines, each present as a whole line.
    copies: &'static [&'static str],
    /// `systemctl` verb and operand pairs from active `RUN` lines.
    systemctl: &'static [(&'static str, &'static str)],
    /// Users the Users section creates when local users are delivered in
    /// the image.
    image_users: &'static [&'static str],
}

/// One row per renderable fixture. A fixture at the current schema with no
/// row fails `every_fixture_has_an_inventory`.
const INVENTORIES: &[Inventory] = &[Inventory {
    fixture: "gate-b/rhel10-single.json",
    installs: &[
        "at",
        "audit",
        "audit-rules",
        "bat",
        "cockpit",
        "cronie",
        "device-mapper-multipath",
        "fd-find",
        "firewalld",
        "git",
        "grub2-efi-aa64-cdboot",
        "grub2-tools-extra",
        "htop",
        "httpd",
        "info",
        "langpacks-en",
        "man-pages",
        "nginx",
        "nmap-ncat",
        "nodejs",
        "python3-pip",
        "rsync",
        "rsyslog",
        "sssd",
        "sssd-kcm",
        "strace",
        "tcl",
        "tcpdump",
        "tmux",
        "tree",
        "tuned",
        "unzip",
        "vim-enhanced",
        "wget",
    ],
    copies: &[
        "COPY config/etc/yum.repos.d/ /etc/yum.repos.d/",
        "COPY config/etc/pki/rpm-gpg/ /etc/pki/rpm-gpg/",
        "COPY verify-base.sh /tmp/verify-base.sh",
        "COPY drop-ins/etc/systemd/system/ /etc/systemd/system/",
        "COPY config/etc/systemd/system/ /etc/systemd/system/",
        "COPY config/etc/ /etc/",
        "COPY language-packages/pip/77fce1b75e7a/requirements.txt /tmp/venv-requirements.txt",
        "COPY language-packages/pip/3ee13faaf2c5/requirements.txt /tmp/venv-requirements.txt",
        "COPY language-packages/npm/23f9725da273/package.json /opt/webapp/package.json",
        "COPY language-packages/npm/23f9725da273/package-lock.json /opt/webapp/package-lock.json",
        "COPY unmanaged/opt/legacy-app/requirements.txt /opt/legacy-app/requirements.txt",
        "COPY unmanaged/opt/myapp/ /opt/myapp/",
        "COPY unmanaged/usr/local/bin/ /usr/local/bin/",
        "COPY quadlet/ /etc/containers/systemd/",
        "COPY config/usr/lib/tmpfiles.d/migrated-var.conf /usr/lib/tmpfiles.d/migrated-var.conf",
    ],
    systemctl: &[
        ("set-default", "multi-user.target"),
        ("enable", "driftify-also-member.service"),
        ("enable", "getty@tty2.service"),
        ("enable", "httpd.service"),
        ("enable", "nginx.service"),
        ("enable", "myapp-report.timer"),
        ("enable", "cron-appuser.timer"),
        ("enable", "cron-backup-daily.timer"),
        ("enable", "cron-crontab.timer"),
        ("enable", "cron-daily-cleanup-sh.timer"),
        ("disable", "cockpit.socket"),
        ("mask", "bluetooth.service"),
        ("mask", "kdump.service"),
    ],
    image_users: &["opsadmin", "appuser", "dbuser"],
}];

/// The repository's fixture directory.
fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/fixtures")
}

/// Every snapshot fixture at the current schema, by path under
/// `testdata/fixtures`. Older-schema fixtures exist to be refused, and
/// JSON files that are not snapshots have no `schema_version`.
// Reads the repository's recorded fixtures, not host files.
#[allow(clippy::disallowed_methods)]
fn renderable_fixtures() -> Vec<(String, InspectionSnapshot)> {
    let root = fixtures_dir();
    let mut pending = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("a fixture directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let json = std::fs::read_to_string(&path).expect("a fixture");
            let version = serde_json::from_str::<serde_json::Value>(&json)
                .ok()
                .and_then(|v| v.get("schema_version").and_then(|v| v.as_u64()));
            if version != Some(u64::from(SCHEMA_VERSION)) {
                continue;
            }
            let name = path
                .strip_prefix(&root)
                .expect("under the fixture directory")
                .to_string_lossy()
                .into_owned();
            let snap = InspectionSnapshot::load(&json).unwrap_or_else(|e| {
                panic!("{name} is at the current schema but does not load: {e}")
            });
            found.push((name, snap));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// The Containerfile `inspectah scan` writes for `snap`.
// Reads the export this test just rendered.
#[allow(clippy::disallowed_methods)]
fn containerfile(snap: &InspectionSnapshot) -> String {
    let dir = TempDir::new().expect("tempdir");
    render_all(snap, &RenderContext { target: None }, dir.path()).expect("render");
    std::fs::read_to_string(dir.path().join("Containerfile")).expect("the Containerfile")
}

/// Whether `word` appears in `text` as a whole word (so `hawkey.log` does
/// not count as `awk`).
fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|token| token == word)
}

/// A line `group_lines` (`render/users.rs`) writes, exactly: one of its
/// four forms for the group the line names, with nothing added. Any other
/// line holding `getent`, such as a group line with a second lookup
/// appended, is not one.
fn is_group_line(line: &str) -> bool {
    let first_word = |after: &str| {
        line.split_once(after)
            .and_then(|(_, rest)| rest.split_whitespace().next())
    };
    let Some(name) = first_word("getent group ") else {
        return false;
    };
    let escaped = name.replace('.', "\\.");
    let any_gid = format!("'^{escaped}:'");
    let mut forms = vec![
        format!(
            "RUN grep -q {any_gid} /etc/group || getent group {name} >> /etc/group || groupadd {name}"
        ),
        format!("RUN getent group {name} >/dev/null || groupadd {name}"),
    ];
    if let Some(gid) = first_word("groupadd -g ").filter(|g| g.parse::<u32>().is_ok()) {
        let fixed = format!("'^{escaped}:[^:]*:{gid}:'");
        forms.push(format!(
            "RUN grep -q {fixed} /etc/group || getent group {name} | grep {fixed} >> /etc/group || groupadd -g {gid} {name} || \\"
        ));
        forms.push(format!(
            "RUN getent group {name} | grep -q {fixed} || groupadd -g {gid} {name} || \\"
        ));
    }
    forms.iter().any(|form| form == line)
}

/// Every guard the invariant forbids, one entry per offending line.
fn guards(containerfile: &str) -> Vec<String> {
    containerfile
        .lines()
        .filter(|line| {
            line.contains("[ -L")
                || line.contains("[ -e")
                || line.contains("RUN for ")
                || has_word(line, "awk")
                || (line.contains("getent") && !is_group_line(line))
        })
        .map(str::to_string)
        .collect()
}

/// Active (non-comment) instructions, with continuation lines joined.
fn instructions(containerfile: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in containerfile.lines() {
        if current.is_empty() && (line.starts_with('#') || line.trim().is_empty()) {
            continue;
        }
        let (body, continued) = match line.strip_suffix('\\') {
            Some(body) => (body, true),
            None => (line, false),
        };
        current.push_str(body.trim());
        current.push(' ');
        if !continued {
            out.push(current.trim().to_string());
            current.clear();
        }
    }
    out
}

/// The operands of the main `dnf install -y`, up to its first `&&`.
fn install_operands(containerfile: &str) -> BTreeSet<String> {
    instructions(containerfile)
        .iter()
        .find_map(|i| i.strip_prefix("RUN dnf install -y "))
        .map(|rest| {
            rest.split_whitespace()
                .take_while(|t| *t != "&&")
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Every `systemctl <verb> [--] <operand>...` pair in active `RUN` lines.
fn systemctl_pairs(containerfile: &str) -> BTreeSet<(String, String)> {
    let mut pairs = BTreeSet::new();
    for instruction in instructions(containerfile) {
        let Some(chain) = instruction.strip_prefix("RUN ") else {
            continue;
        };
        for command in chain.split("&&") {
            let mut words = command.split_whitespace();
            if words.next() != Some("systemctl") {
                continue;
            }
            let Some(verb) = words.next() else { continue };
            for operand in words.filter(|w| *w != "--") {
                pairs.insert((verb.to_string(), operand.to_string()));
            }
        }
    }
    pairs
}

/// The inventory problems in `containerfile`, one line each.
fn missing(inventory: &Inventory, containerfile: &str, image: bool) -> Vec<String> {
    let mut problems = Vec::new();
    let expected: BTreeSet<String> = inventory.installs.iter().map(|s| s.to_string()).collect();
    let installed = install_operands(containerfile);
    if installed != expected {
        problems.push(format!(
            "dnf install operands differ: missing {:?}, unexpected {:?}",
            expected.difference(&installed).collect::<Vec<_>>(),
            installed.difference(&expected).collect::<Vec<_>>()
        ));
    }
    for copy in inventory.copies {
        if !containerfile.lines().any(|l| l == *copy) {
            problems.push(format!("no line `{copy}`"));
        }
    }
    let pairs = systemctl_pairs(containerfile);
    for (verb, unit) in inventory.systemctl {
        if !pairs.contains(&(verb.to_string(), unit.to_string())) {
            problems.push(format!("no `systemctl {verb}` of {unit}"));
        }
    }
    for user in inventory.image_users {
        let created = instructions(containerfile)
            .iter()
            .any(|i| i.starts_with("RUN useradd ") && i.ends_with(&format!(" {user}")));
        if created != image {
            problems.push(format!(
                "useradd of {user}: expected {image}, found {created}"
            ));
        }
    }
    problems
}

#[test]
fn every_fixture_has_an_inventory() {
    let found: BTreeSet<String> = renderable_fixtures().into_iter().map(|(n, _)| n).collect();
    let listed: BTreeSet<String> = INVENTORIES.iter().map(|i| i.fixture.to_string()).collect();
    assert_eq!(
        found, listed,
        "every snapshot fixture at schema {SCHEMA_VERSION} needs a row in INVENTORIES, and every row a fixture"
    );
}

/// Each fixture, as recorded and with its local users in the image,
/// renders no guard and every line of its inventory.
#[test]
fn no_guard_invariant() {
    let fixtures = renderable_fixtures();
    assert!(
        !fixtures.is_empty(),
        "no fixture renders, so the invariant is vacuous"
    );
    let mut failures = Vec::new();
    for (name, snap) in fixtures {
        let inventory = INVENTORIES
            .iter()
            .find(|i| i.fixture == name)
            .unwrap_or_else(|| panic!("{name} has no inventory"));
        let mut image = snap.clone();
        image
            .users_groups
            .as_mut()
            .expect("a users section")
            .local_user_delivery = LocalUserDelivery::Image;
        for (variant, snap, in_image) in [
            ("as recorded", &snap, false),
            ("users in image", &image, true),
        ] {
            let text = containerfile(snap);
            for line in guards(&text) {
                failures.push(format!("{name} ({variant}): guard: {line}"));
            }
            for problem in missing(inventory, &text, in_image) {
                failures.push(format!("{name} ({variant}): {problem}"));
            }
            if in_image {
                // The getent exemption must be exercised, or it hides nothing.
                assert!(
                    text.lines().any(is_group_line),
                    "{name} ({variant}): no group line, so the getent exemption is untested"
                );
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The guard check itself: each forbidden form is caught, and the forms it
/// must let through are not.
#[test]
fn guards_are_detected() {
    let caught = [
        "RUN [ -L /etc/foo ] || exit 1",
        "RUN if [ -e /etc/foo ]; then :; fi",
        "RUN for p in /etc /opt; do :; done",
        "RUN awk -F: '{print $1}' /etc/passwd",
        "RUN getent passwd 1001",
        // A group line with a second lookup appended is not a group line.
        "RUN getent group appgroup >/dev/null || groupadd appgroup; getent passwd 1001",
    ];
    for line in caught {
        assert_eq!(guards(line), vec![line.to_string()], "{line}");
    }
    let allowed = [
        "    /var/log/hawkey.log \\",
        "RUN getent group appgroup | grep -q '^appgroup:[^:]*:1001:' || groupadd -g 1001 appgroup || \\",
        "RUN grep -q '^app\\.svc:[^:]*:1002:' /etc/group || getent group app.svc | grep '^app\\.svc:[^:]*:1002:' >> /etc/group || groupadd -g 1002 app.svc || \\",
        "RUN getent group appgroup >/dev/null || groupadd appgroup",
        "RUN grep -q '^wheel:' /etc/group || getent group wheel >> /etc/group || groupadd wheel",
    ];
    for line in allowed {
        assert!(guards(line).is_empty(), "{line}");
    }
}

/// A local directory the generated snapshots carry, with its base kind.
#[derive(Debug, Clone, Copy)]
enum BaseKind {
    Absent,
    Directory,
    Link,
}

/// The snapshot a generated case describes, built as scan JSON.
fn generated(
    packages: &[(&'static str, bool)],
    files: &[&'static str],
    base: Option<&[BaseKind]>,
    dir_mode: &str,
    dir_owner_local: bool,
    image_users: bool,
) -> InspectionSnapshot {
    const DIRS: [&str; 4] = ["/etc/myapp", "/etc/httpd", "/etc/httpd/conf.d", "/etc/sssd"];
    let root = serde_json::json!({"kind": "named", "name": "root", "id": 0});
    let app = serde_json::json!({"kind": "named", "name": "appuser", "id": 1001});
    let appgroup = serde_json::json!({"kind": "named", "name": "appgroup", "id": 1001});
    let owner = if dir_owner_local { &app } else { &root };
    let group = if dir_owner_local { &appgroup } else { &root };
    let mut paths = serde_json::Map::new();
    paths.insert(
        "/etc/myapp".into(),
        serde_json::json!({"kind": "directory", "host": {"state": "recorded", "owner": owner, "group": group, "mode": dir_mode}}),
    );
    let baseline = base.map(|kinds| {
        let mut base_paths = serde_json::Map::new();
        base_paths.insert("/etc".into(), serde_json::json!({"kind": "directory", "mode": "0755", "uid": 0, "gid": 0}));
        for (dir, kind) in DIRS.iter().zip(kinds) {
            match kind {
                BaseKind::Absent => {}
                BaseKind::Directory => {
                    base_paths.insert((*dir).into(), serde_json::json!({"kind": "directory", "mode": "0755", "uid": 0, "gid": 0}));
                }
                BaseKind::Link => {
                    base_paths.insert((*dir).into(), serde_json::json!({"kind": "directory_link", "target": "../usr/share/elsewhere"}));
                }
            }
        }
        serde_json::json!({
            "image_digest": "sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870",
            "packages": {},
            "extracted_at": "2026-12-05T00:00:00Z",
            "release": {"name": "Red Hat Enterprise Linux", "version_id": "10.2", "version": "10.2 (Coughlan)",
                        "id": "rhel", "id_like": "centos fedora", "pretty_name": "Red Hat Enterprise Linux 10.2 (Coughlan)", "variant_id": ""},
            "accounts": {"users": {"root": 0}, "groups": {"root": 0, "wheel": 10},
                         "logins": {"root": {"shell": "/bin/bash", "home": "/root"}},
                         "members": {"root": [], "wheel": []}},
            "paths": base_paths,
            "installs_weak_deps": true,
            "locale": {},
            "selinux": {"configured": "enforcing", "policy_type": "targeted", "kernel_args": [],
                        "booleans": {}, "fcontext_rules": [], "policy_equivalences": {},
                        "port_labels": [], "modules": {}}
        })
    });
    let snapshot = serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "meta": {"hostname": "example-host"},
        "os_release": {"name": "Red Hat Enterprise Linux", "version_id": "10.2", "version": "10.2 (Coughlan)",
                       "id": "rhel", "id_like": "centos fedora", "pretty_name": "Red Hat Enterprise Linux 10.2 (Coughlan)", "variant_id": ""},
        "target_image": {"image_ref": "registry.redhat.io/rhel10/rhel-bootc:latest", "strategy": "os-release"},
        "rpm": {"packages_added": packages.iter().map(|(name, include)| serde_json::json!({
            "name": name, "version": "1.0", "release": "1.el10", "arch": "x86_64",
            "state": "added", "source_repo": "rhel-10-for-x86_64-appstream-rpms",
            "disposition": if *include {
                serde_json::json!({"kind": "decided", "include": true, "edited": false})
            } else {
                serde_json::json!({"kind": "decided", "include": false, "edited": false})
            }
        })).collect::<Vec<_>>()},
        "config": {"files": files.iter().map(|path| serde_json::json!({
            "path": path, "kind": "unowned", "category": "other", "content": "key = value\n",
            "disposition": {"kind": "decided", "include": true, "edited": false}
        })).collect::<Vec<_>>()},
        "users_groups": {
            "local_user_delivery": if image_users { "image" } else { "provisioning" },
            "users": [{"name": "appuser", "uid": 1001, "gid": 1001, "home": "/home/appuser", "shell": "/bin/bash",
                       "include": true, "primary_group": "appgroup", "supplementary_groups": ["wheel"],
                       "group_gids": {"appgroup": 1001, "wheel": 10}, "password_choice": "none"}],
            "groups": [{"name": "appgroup", "gid": 1001, "include": true, "members": [], "source": "custom"}],
            "system_users": [],
            "system_groups": []
        },
        "ownership": {
            "paths": paths,
            "users": {"appuser": {"state": "found", "uid": 1001, "primary_group": appgroup, "home": "/home/appuser", "source": "local_files"}},
            "groups": {"appgroup": {"state": "found", "gid": 1001, "source": "local_files"}},
            "tmpfiles_accounts": {},
            "acl": {"paths": [], "gaps": []},
            "capabilities": {"paths": []}
        },
        "baseline": baseline,
    });
    InspectionSnapshot::load(&snapshot.to_string()).expect("a generated snapshot loads")
}

fn base_kind() -> impl Strategy<Value = BaseKind> {
    prop_oneof![
        Just(BaseKind::Absent),
        Just(BaseKind::Directory),
        Just(BaseKind::Link)
    ]
}

proptest! {
    // No regression file: a failure prints its minimal input instead.
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Generated snapshots, with and without a base, with base links over
    /// carried directories, a private or locally owned directory, and local
    /// users in the image or at provisioning: no guard, every included
    /// package installed, and the local user created exactly when it is
    /// delivered in the image.
    #[test]
    fn no_guard_invariant_over_generated_snapshots(
        includes in proptest::collection::vec(any::<bool>(), 4),
        file_mask in proptest::collection::vec(any::<bool>(), 4),
        base in proptest::option::of(proptest::collection::vec(base_kind(), 4)),
        dir_mode in prop_oneof![Just("0755"), Just("0750"), Just("0700")],
        dir_owner_local in any::<bool>(),
        image_users in any::<bool>(),
    ) {
        const PACKAGES: [&str; 4] = ["httpd", "nginx", "sssd", "tuned"];
        const FILES: [&str; 4] = [
            "/etc/myapp/app.conf",
            "/etc/httpd/conf.d/site.conf",
            "/etc/sssd/sssd.conf",
            "/etc/other.conf",
        ];
        let packages: Vec<(&'static str, bool)> = PACKAGES.into_iter().zip(includes).collect();
        let files: Vec<&'static str> = FILES
            .into_iter()
            .zip(file_mask)
            .filter_map(|(f, keep)| keep.then_some(f))
            .collect();
        let snap = generated(&packages, &files, base.as_deref(), dir_mode, dir_owner_local, image_users);
        let text = containerfile(&snap);
        prop_assert!(guards(&text).is_empty(), "guards {:?} in:\n{}", guards(&text), text);
        let installed = install_operands(&text);
        for (name, include) in &packages {
            prop_assert_eq!(installed.contains(*name), *include, "{} in:\n{}", name, text);
        }
        let created = instructions(&text)
            .iter()
            .any(|i| i.starts_with("RUN useradd ") && i.ends_with(" appuser"));
        prop_assert_eq!(created, image_users, "useradd of appuser in:\n{}", text);
    }
}
