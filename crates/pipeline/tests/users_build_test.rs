//! B1: the users block builds on a real bootc base, and fails where a
//! group it creates has a name or gid the image already uses.
//!
//! The unit tests in `users_render_test` prove the text of every line.
//! Only a real build proves that `grep` and `groupadd` behave as the group
//! lines assume against the base's `/etc/group` and `/usr/lib/group` and
//! against groups a package creates, that `useradd
//! -M` succeeds, that `bootc container lint` passes, and that the
//! tmpfiles lines resolve. Every case here does that, so every case is
//! `#[ignore]`d and needs a Linux host with podman.
//!
//! # Running it
//!
//! On a subscribed RHEL host (or any Linux host whose podman can pull the
//! base and whose builds reach the base's dnf repositories), after
//! `podman login registry.redhat.io`:
//!
//! ```text
//! INSPECTAH_BUILD_TEST_BASE=registry.redhat.io/rhel10/rhel-bootc:10.2 \
//!     cargo test -p inspectah-pipeline --test integration users_build_test \
//!     -- --ignored --test-threads=1
//! ```
//!
//! and again with `registry.redhat.io/rhel9/rhel-bootc:9.8`.
//!
//! - `INSPECTAH_BUILD_TEST_BASE` is the image every case builds `FROM`: a
//!   RHEL `rhel-bootc` base, because the cases rely on its layout (most
//!   groups in `/usr/lib/group` read through nss-altfiles, `/home` a link
//!   to `/var/home`). Every case fails when it is unset.
//! - The two package cases run `dnf -y install httpd`, so the base's
//!   repositories must be reachable from the build; on RHEL that means a
//!   subscribed build host. They fail, not skip, when dnf cannot reach
//!   them.
//! - `bootc container lint` exits non-zero on an error and fails the
//!   build there, so a case that expects a build to succeed also proves
//!   the lint clean.
//! - `--test-threads=1` is not required, but keeps the podman logs of
//!   concurrent builds from interleaving.
//! - The two key cases (`keys_create`, `keys_existing_file`) give `alice`
//!   two made-up kept keys and run the image's own `systemd-tmpfiles`,
//!   so they settle, per release, that an `f` line writes its argument
//!   byte for byte (C escapes and `%` specifiers resolved, no newline
//!   added) and only when the file is missing.
//! - The key cases also compare the lint step's warnings with those of a
//!   keyless build of the same base, by warning name and the paths it
//!   lists, not by exit status: lint reports a warning without failing
//!   the build, so the exit status cannot show a new one.
//! - `custom_profile_finds_the_base_accounts` builds the authselect
//!   section, after a `COPY` of the config tree, instead of the users one.
//!
//! Each other case gives its collector-built snapshot the base's groups as its
//! baseline, as a scan records them, renders it with `render_all`, takes
//! the Containerfile's users section, and builds it between `FROM <base>` (plus any earlier
//! `RUN` the case names) and `RUN bootc container lint`, using the render
//! directory as the build context. Gids the base or a package owns are
//! read from the base first, never hard-coded. The built image is removed
//! when the case ends.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::users::LocalUserDelivery;

use crate::users_render_test::{
    collect_users, set_keys, spec_host, useradd, useradd_kept, with_base_groups,
};

/// The environment variable naming the base image every case builds from.
const BASE_ENV: &str = "INSPECTAH_BUILD_TEST_BASE";

/// The section headers this harness takes from the rendered Containerfile.
const USERS_SECTION: &str = "# === Users and Groups ===";

const AUTHSELECT_SECTION: &str = "# === Authentication Profile (authselect) ===";

/// The earlier `RUN` of the package cases: `httpd` creates `apache`.
const INSTALL_HTTPD: &str = "RUN dnf -y install httpd";

/// The users tmpfiles file, as installed.
const USERS_CONF: &str = "/usr/lib/tmpfiles.d/inspectah-users.conf";

/// Offset that turns a gid the image uses into one it does not.
const GID_OFFSET: u32 = 1000;

/// alice's kept keys in the key cases, made up: a `%` in a comment, and
/// an option holding quotes and a literal backslash and `n`.
const KEPT_KEYS: [&str; 2] = [
    "ssh-ed25519 AAAA... a%b",
    r#"command="echo a\nb" ssh-ed25519 AAAA... c"#,
];

/// alice's `.ssh` directory and `authorized_keys` in the image.
const ALICE_SSH: &str = "/var/home/alice/.ssh";
const ALICE_KEYS_FILE: &str = "/var/home/alice/.ssh/authorized_keys";

/// What `stat -c '%a %U %G'` prints for alice's `.ssh` and then her
/// `authorized_keys` after tmpfiles.
const ALICE_SSH_STAT: &str = "700 alice appgrp\n600 alice appgrp\n";

/// Bytes an installer or a user edit left in alice's `authorized_keys`
/// before the first boot, made up.
const SEEDED_KEYS: &str = "ssh-ed25519 AAAA... seeded@installer\n";

/// The prefix of each warning `bootc container lint` prints; the paths
/// the warning lists follow on lines indented under it.
const LINT_WARNING: &str = "Lint warning: ";

fn base() -> String {
    std::env::var(BASE_ENV).unwrap_or_else(|_| {
        panic!(
            "set {BASE_ENV} to a rhel-bootc base image, e.g. \
             registry.redhat.io/rhel10/rhel-bootc:10.2; see this file's doc comment"
        )
    })
}

fn podman(args: &[&str]) -> Output {
    Command::new("podman")
        .args(args)
        .output()
        .expect("podman runs; this test needs podman on the host")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The gid of `group` in a fresh container of `image`, after `setup`
/// (a shell command, or `""`). Panics when `setup` fails or the group is
/// missing, so a case never runs on a gid it guessed.
fn gid_in(image: &str, setup: &str, group: &str) -> u32 {
    let script = if setup.is_empty() {
        format!("getent group {group}")
    } else {
        format!("{setup} >/dev/null && getent group {group}")
    };
    let out = podman(&["run", "--rm", image, "sh", "-c", &script]);
    assert!(
        out.status.success(),
        "reading group {group} from {image} failed:\n{}",
        text(&out)
    );
    let entry = String::from_utf8_lossy(&out.stdout);
    entry
        .trim()
        .split(':')
        .nth(2)
        .and_then(|g| g.parse().ok())
        .unwrap_or_else(|| panic!("no gid in `{}`", entry.trim()))
}

/// Every group the base lists, with its gid, as baseline extraction
/// reads them.
fn base_groups() -> Vec<(String, u32)> {
    let out = podman(&["run", "--rm", &base(), "getent", "group"]);
    assert!(
        out.status.success(),
        "reading the base's groups failed:\n{}",
        text(&out)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            Some((fields.first()?.to_string(), fields.get(2)?.parse().ok()?))
        })
        .collect()
}

/// The gid the base gives `group`.
fn base_gid(group: &str) -> u32 {
    gid_in(&base(), "", group)
}

/// The gid `httpd`'s install gives `apache` on the base.
fn apache_gid() -> u32 {
    gid_in(&base(), "dnf -y install httpd", "apache")
}

/// The lines of `section` in a rendered Containerfile, header included,
/// up to the blank line that ends it.
fn section_of(containerfile: &str, header: &str) -> Vec<String> {
    let lines: Vec<&str> = containerfile.lines().collect();
    let start = lines
        .iter()
        .position(|l| *l == header)
        .unwrap_or_else(|| panic!("no `{header}` in:\n{containerfile}"));
    lines[start..]
        .iter()
        .take_while(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect()
}

/// A built image, removed when dropped.
struct Image {
    tag: String,
}

impl Image {
    /// Run `script` in a fresh container of the image.
    fn run(&self, script: &str) -> Output {
        podman(&["run", "--rm", &self.tag, "sh", "-c", script])
    }

    /// Run `script` and return its stdout, panicking when it fails.
    fn stdout(&self, script: &str) -> String {
        let out = self.run(script);
        assert!(out.status.success(), "`{script}` failed:\n{}", text(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let _ = podman(&["rmi", "-f", &self.tag]);
    }
}

/// A finished build: the image when it succeeded, and the whole log.
struct Build {
    image: Option<Image>,
    log: String,
}

/// Render `snap` and build its users section on the base, after the
/// `earlier` lines.
fn build(case: &str, snap: &InspectionSnapshot, earlier: &[&str]) -> Build {
    build_section(case, snap, earlier, USERS_SECTION)
}

/// [`build`] for the section under `header`.
fn build_section(case: &str, snap: &InspectionSnapshot, earlier: &[&str], header: &str) -> Build {
    let groups = base_groups();
    let groups: Vec<(&str, u32)> = groups.iter().map(|(n, g)| (n.as_str(), *g)).collect();
    let snap = with_base_groups(snap.clone(), &groups);
    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
        .expect("render");
    let rendered = std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");

    let mut lines = vec![format!("FROM {}", base())];
    lines.extend(earlier.iter().map(|l| l.to_string()));
    lines.extend(section_of(&rendered, header));
    lines.push("RUN bootc container lint".into());
    let containerfile = dir.path().join("Containerfile.users-build");
    std::fs::write(&containerfile, lines.join("\n") + "\n").expect("write");

    let tag = format!(
        "localhost/inspectah-users-build-{case}-{}",
        std::process::id()
    );
    let out = podman(&[
        "build",
        "-f",
        path_str(&containerfile),
        "-t",
        &tag,
        path_str(dir.path()),
    ]);
    let log = format!(
        "{}\n--- Containerfile ---\n{}",
        text(&out),
        lines.join("\n")
    );
    let image = out.status.success().then_some(Image { tag });
    Build { image, log }
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 temp path")
}

/// The build must succeed; returns its image.
fn built(build: Build) -> Image {
    match build.image {
        Some(image) => image,
        None => panic!("the build failed:\n{}", build.log),
    }
}

/// The build must stop at the `groupadd` for `group` with `gid`.
fn stopped_at(build: Build, group: &str, gid: u32) {
    assert!(
        build.image.is_none(),
        "the build succeeded; it must stop at group {group}:\n{}",
        build.log
    );
    let step = format!("RUN groupadd -g {gid} {group}");
    assert!(
        build.log.contains(&step) && build.log.contains("groupadd: "),
        "the build failed without groupadd's error at `{step}`:\n{}",
        build.log
    );
}

/// Every accepted user of `snap`: its primary group exists with the host's
/// gid, each supplementary group is in its `id`, `/etc/group` holds one
/// line for each such group, and tmpfiles makes its home `drwx------`
/// owned by it and its primary group.
fn assert_users_in(image: &Image, snap: &InspectionSnapshot) {
    let section = snap.users_groups.as_ref().expect("users");
    assert_eq!(section.local_user_delivery, LocalUserDelivery::Image);
    let useradd: Vec<&serde_json::Value> = section.users.iter().collect();
    assert!(!useradd.is_empty(), "the case creates no user");

    let mut script = format!("systemd-tmpfiles --create {USERS_CONF} || exit 90\n");
    for user in &useradd {
        let name = user["name"].as_str().expect("a name");
        script.push_str(&format!(
            "stat -c '%A %U %G' /var/home/{name} || echo 'no home'\n"
        ));
    }
    let homes = image.stdout(&script);
    let homes: Vec<&str> = homes.lines().collect();

    for (user, home) in useradd.iter().zip(homes) {
        let name = user["name"].as_str().expect("a name");
        let primary = user["primary_group"].as_str().expect("a primary group");
        let gid = &user["group_gids"][primary];
        let entry = image.stdout(&format!("getent group {primary}"));
        assert_eq!(
            entry.trim().split(':').nth(2),
            Some(gid.to_string().as_str()),
            "{name}: group {primary} is `{}`, not the host's gid {gid}",
            entry.trim()
        );
        let ids = image.stdout(&format!("id -nG {name}"));
        let supplementary = user["supplementary_groups"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|g| g.as_str().expect("a name"));
        for group in supplementary {
            assert!(
                ids.split_whitespace().any(|g| g == group),
                "{name}: `id -nG` is `{}`, without {group}",
                ids.trim()
            );
            let count = image.stdout(&format!("grep -c '^{group}:' /etc/group"));
            assert_eq!(count.trim(), "1", "{name}: /etc/group lines for {group}");
        }
        assert_eq!(
            home,
            format!("drwx------ {name} {primary}"),
            "{name}: its home after tmpfiles"
        );
    }
}

/// U1's snapshot: `alice`, primary group `appgrp` the base lacks, in
/// `wheel`, which the base keeps in `/usr/lib/group`.
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn b1_positive_one_user() {
    let snap = useradd(collect_users(&spec_host(), false), &["alice"]);
    let image = built(build("one-user", &snap, &[]));
    assert_eq!(image.stdout("getent group appgrp").trim(), "appgrp:x:1001:");
    assert_users_in(&image, &snap);
}

/// U2's snapshot: all four users of the spec's host.
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn b1_positive_four_users() {
    let snap = useradd(
        collect_users(&spec_host(), false),
        &["alice", "carol", "dave", "erin"],
    );
    let image = built(build("four-users", &snap, &[]));
    assert_users_in(&image, &snap);
}

/// A host whose one user, `hostuser`, has primary group `group` with `gid`.
fn host_with_group(group: &str, gid: u32) -> InspectionSnapshot {
    let exec = MockExecutor::new()
        .with_file(
            "/etc/passwd",
            &format!("hostuser:x:1101:{gid}::/home/hostuser:/bin/bash\n"),
        )
        .with_file("/etc/group", &format!("{group}:x:{gid}:\n"));
    useradd(collect_users(&exec, false), &["hostuser"])
}

/// A host group whose name the image lacks, with a gid the image already
/// gives another group: in the base's `/etc/group` (`kvm`), only in its
/// `/usr/lib/group` (`users`), or created by a package (`apache`).
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn b1_missing_name_occupied_gid() {
    let kvm = base_gid("kvm");
    stopped_at(
        build("virt", &host_with_group("virt", kvm), &[]),
        "virt",
        kvm,
    );

    let users = base_gid("users");
    stopped_at(
        build("staff", &host_with_group("staff", users), &[]),
        "staff",
        users,
    );

    let apache = apache_gid();
    stopped_at(
        build("web", &host_with_group("web", apache), &[INSTALL_HTTPD]),
        "web",
        apache,
    );
}

/// A host group the image has by name with another gid. One the base
/// holds, in its `/etc/group` (`kvm`) or only in its `/usr/lib/group`
/// (`users`), gets no line: the user joins the base's group at the base's
/// gid. One a package creates (`apache`) is created and stops the build.
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn b1_same_name_different_gid() {
    for group in ["kvm", "users"] {
        let base = base_gid(group);
        let snap = host_with_group(group, base + GID_OFFSET);
        let image = built(build(group, &snap, &[]));
        let gid = image.stdout("id -g hostuser");
        assert_eq!(
            gid.trim(),
            base.to_string(),
            "{group}: hostuser's primary gid"
        );
    }

    let apache = apache_gid() + GID_OFFSET;
    stopped_at(
        build(
            "apache",
            &host_with_group("apache", apache),
            &[INSTALL_HTTPD],
        ),
        "apache",
        apache,
    );
}

/// The warnings in a build log's lint output, as (warning name, listed
/// path) pairs; a warning that lists nothing gives one pair with an empty
/// path. Each listed line is kept whole, so an `...and N more` line that
/// changes count also differs.
fn lint_warnings(log: &str) -> BTreeSet<(String, String)> {
    let mut warnings = BTreeSet::new();
    let mut lines = log.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix(LINT_WARNING) else {
            continue;
        };
        let name = rest.split(':').next().unwrap_or(rest).trim().to_string();
        let mut listed = false;
        while let Some(path) = lines.next_if(|l| l.starts_with(char::is_whitespace)) {
            if !path.trim().is_empty() {
                warnings.insert((name.clone(), path.trim().to_string()));
                listed = true;
            }
        }
        if !listed {
            warnings.insert((name, String::new()));
        }
    }
    warnings
}

/// A `RUN` line unique to `case` and this process, for a build's earlier
/// lines: podman's layer cache keys on the instruction text, so every
/// later step, the lint included, runs again and prints its output into
/// the log instead of reusing a cached layer.
fn cache_buster(case: &str) -> String {
    format!("RUN : {case} {}", std::process::id())
}

/// Build `snap` as `case` with its lint output certain to be in the log.
fn build_linted(case: &str, snap: &InspectionSnapshot) -> Build {
    build(case, snap, &[cache_buster(case).as_str()])
}

/// § 3 Criteria 2: the keyed build's lint warnings are those of a
/// keyless build of the same users on the same base.
fn assert_lint_matches_keyless(case: &str, keyed_log: &str) {
    let keyless = useradd(collect_users(&spec_host(), false), &["alice"]);
    let keyless = build_linted(&format!("{case}-keyless"), &keyless);
    let keyless_log = keyless.log.clone();
    drop(built(keyless));
    for log in [keyed_log, keyless_log.as_str()] {
        assert!(
            log.contains("Checks passed: "),
            "no lint output in the build log:\n{log}"
        );
    }
    assert_eq!(
        lint_warnings(keyed_log),
        lint_warnings(&keyless_log),
        "{case}: the keyed build's lint warnings differ from the keyless build's\n\
         --- keyed ---\n{keyed_log}\n--- keyless ---\n{keyless_log}"
    );
}

/// `spec_host()`'s `alice` delivered to the image with [`KEPT_KEYS`]
/// kept.
fn alice_with_kept_keys() -> InspectionSnapshot {
    let mut snap = useradd_kept(&spec_host(), &["alice"]);
    set_keys(&mut snap, "alice", &KEPT_KEYS);
    snap
}

/// Build `snap` as `case`, check its lint against a keyless build, and
/// return the image.
fn built_keyed(case: &str, snap: &InspectionSnapshot) -> Image {
    let build = build_linted(case, snap);
    let log = build.log.clone();
    let image = built(build);
    assert_lint_matches_keyless(case, &log);
    image
}

/// § 8 Create: after `systemd-tmpfiles --create`, with the users file
/// named and, in a fresh container, with no file named, alice's `.ssh`
/// is `700` and her `authorized_keys` `600`, both owned by her and
/// `appgrp`, and the file holds her two keys exactly as kept, each
/// followed by one newline: the `%` and the backslash and `n` reach it
/// as written, and the last byte is a newline.
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn keys_create() {
    let image = built_keyed("keys-create", &alice_with_kept_keys());
    let kept: String = KEPT_KEYS.iter().map(|k| format!("{k}\n")).collect();
    let expected = format!("{ALICE_SSH_STAT}{kept}");

    // The named run must succeed. The unnamed run also processes every
    // other tmpfiles.d file, some of whose lines can fail in a container,
    // so only its result is checked; its output goes to stderr either way.
    for create in [
        format!("systemd-tmpfiles --create {USERS_CONF} 1>&2 || exit 90"),
        "systemd-tmpfiles --create 1>&2 || echo \"systemd-tmpfiles exited $?\" 1>&2".into(),
    ] {
        let script = format!(
            "{create}\nstat -c '%a %U %G' {ALICE_SSH} {ALICE_KEYS_FILE} && cat {ALICE_KEYS_FILE}"
        );
        let out = image.run(&script);
        assert!(
            out.status.success() && out.stdout == expected.as_bytes(),
            "`{create}`: expected\n{expected:?}\ngot\n{:?}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// § 8 Existing file: an `authorized_keys` that already holds other
/// bytes, as an installer or a user edit leaves it, keeps them through
/// `systemd-tmpfiles --create`: first with the users file named, which
/// must succeed so the case cannot pass without tmpfiles reading that
/// file, then with no file named.
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn keys_existing_file() {
    let image = built_keyed("keys-existing-file", &alice_with_kept_keys());
    let script = format!(
        "mkdir -p {ALICE_SSH} || exit 90\n\
         printf '%s' '{SEEDED_KEYS}' > {ALICE_KEYS_FILE} || exit 91\n\
         systemd-tmpfiles --create {USERS_CONF} 1>&2 || exit 92\n\
         systemd-tmpfiles --create 1>&2 || echo \"systemd-tmpfiles exited $?\" 1>&2\n\
         cat {ALICE_KEYS_FILE}"
    );
    let out = image.run(&script);
    assert!(
        out.status.success() && out.stdout == SEEDED_KEYS.as_bytes(),
        "expected {SEEDED_KEYS:?}, got {:?}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A custom profile whose `nsswitch.conf` has the host's sources and no
/// `altfiles`: the rendered edit, the base's `authselect select` and the
/// check work together, and the check stops the build when an action ends
/// the lookup before the added source. The profile's other files are the
/// base's own `sssd` ones. Both releases' template lines run on either
/// base.
#[test]
#[ignore = "needs podman and INSPECTAH_BUILD_TEST_BASE; see the module docs"]
fn custom_profile_finds_the_base_accounts() {
    const EARLIER: [&str; 2] = [
        "RUN authselect create-profile corp -b sssd",
        "COPY config/etc/ /etc/",
    ];
    /// The `passwd:` and `group:` lines of authselect's `sssd` template on
    /// RHEL 9.8 and on RHEL 10.2.
    const RHEL_9_8: &str = r#"passwd:     {if "with-files-domain":sss files|files sss} systemd   {exclude if "with-custom-passwd"}
group:      {if "with-files-domain":sss [SUCCESS=merge] files [SUCCESS=merge]|files [SUCCESS=merge] sss [SUCCESS=merge]} systemd   {exclude if "with-custom-group"}
"#;
    const RHEL_10_2: &str = r#"passwd:     {if "with-tlog":sss }files {if "with-altfiles":altfiles }{if not "with-tlog":sss }systemd
group:      {if "with-tlog":sss [SUCCESS=merge] }files [SUCCESS=merge] {if "with-altfiles":altfiles [SUCCESS=merge] }{if not "with-tlog":sss [SUCCESS=merge] }systemd
"#;
    const EARLY_RETURN: &str =
        "passwd: files [NOTFOUND=return] systemd\ngroup: files [NOTFOUND=return] systemd\n";
    for (case, template, finds) in [
        ("rhel-9-8", RHEL_9_8, true),
        ("rhel-10-2", RHEL_10_2, true),
        ("early-return", EARLY_RETURN, false),
    ] {
        let file = |path: &str, content: &str| ConfigFileEntry {
            path: format!("/etc/authselect/{path}"),
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![
                file("authselect.conf", "custom/corp\nwith-faillock\n"),
                file("custom/corp/README", "corp\n"),
                file("custom/corp/nsswitch.conf", template),
            ],
        });
        let build = build_section(case, &snap, &EARLIER, AUTHSELECT_SECTION);
        if finds {
            let image = built(build);
            image.stdout("authselect check && getent passwd sshd");
        } else {
            assert!(build.image.is_none(), "{case}:\n{}", build.log);
            // The build log also echoes the command, so match the output line.
            assert!(
                build
                    .log
                    .lines()
                    .any(|l| l.starts_with("The base image's accounts are not found")),
                "{case}:\n{}",
                build.log
            );
        }
    }
}

/// The lint parser reads the warning layout `bootc container lint` prints
/// on the RHEL bases (measured 2026-12-16), so the key cases' comparison
/// is not empty by construction.
#[test]
fn lint_warnings_reads_lint_output() {
    let log = "STEP 9/9: RUN bootc container lint\n\
               Lint warning: var-tmpfiles: Found non-directory/non-symlink files in /var:\n\
               \x20 var/roothome/buildinfo/content-sets.json\n\
               \n\
               Lint warning: sysusers: Found /etc/passwd entry without corresponding systemd sysusers.d:\n\
               \x20 sssd\n\
               \x20 ...and 2 more\n\
               Lint warning: other: no list\n\
               Checks passed: 13\n";
    let pairs = |p: &[(&str, &str)]| {
        p.iter()
            .map(|(n, l)| (n.to_string(), l.to_string()))
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        lint_warnings(log),
        pairs(&[
            ("var-tmpfiles", "var/roothome/buildinfo/content-sets.json"),
            ("sysusers", "sssd"),
            ("sysusers", "...and 2 more"),
            ("other", ""),
        ])
    );
}
