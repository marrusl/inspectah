//! Integration tests for the user/group renderers (kickstart, TOML, Containerfile).
//!
//! The Containerfile tests run the users inspector, and the storage
//! inspector where a case needs `/var` directories, over a
//! `MockExecutor`: every user and directory is collector output, never a
//! hand-written snapshot field.
//!
//! The § 4.4 host of the users block spec lives in
//! `testdata/fixtures/users-block/` with the sections it renders
//! (`alice.containerfile`, `four-users.containerfile`). The real build
//! test, `users_build_test`, builds its snapshots with [`spec_host`],
//! [`useradd`] and the collector helpers here.

use std::path::Path;

use inspectah_collect::accounts::index_host_accounts;
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::users::{UserGroupOptions, UsersGroupsInspector};
use inspectah_core::aggregate::merge::merge_usersgroups_sections;
use inspectah_core::baseline::BaselineData;
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::{ExecResult, Executor};
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput,
};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::RpmSection;
use inspectah_core::types::storage::StorageSection;
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
use inspectah_pipeline::collect::finish_ownership;
use inspectah_pipeline::render::users;

/// Build a test snapshot with the given users and groups.
fn snap_with(users: Vec<serde_json::Value>, groups: Vec<serde_json::Value>) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(UserGroupSection {
        users,
        groups,
        ..Default::default()
    });
    snap
}

fn test_user() -> serde_json::Value {
    serde_json::json!({
        "name": "alice",
        "uid": 1001,
        "gid": 1001,
        "home": "/home/alice",
        "shell": "/bin/bash",
        "include": true,
        "supplementary_groups": ["wheel", "docker"],
        "password_choice": "preserve",
        "password_hash": "$6$rounds=65536$salt$hash",
        "ssh_keys": ["ssh-rsa AAAA... alice@host"]
    })
}

fn test_group() -> serde_json::Value {
    serde_json::json!({
        "name": "docker",
        "gid": 1010,
        "source": "custom",
        "include": true
    })
}

// ============================================================
// Kickstart
// ============================================================

#[test]
fn kickstart_renders_group_before_user() {
    let snap = snap_with(vec![test_user()], vec![test_group()]);
    let ks = users::render_kickstart(&snap);

    let group_pos = ks.find("group --name=docker").expect("group line missing");
    let user_pos = ks.find("user --name=alice").expect("user line missing");
    assert!(
        group_pos < user_pos,
        "group must come before user in kickstart output"
    );

    // Correct flags
    assert!(ks.contains("--gid=1010"), "group gid flag missing");
    assert!(ks.contains("--uid=1001"), "user uid flag missing");
    assert!(ks.contains("--gid=1001"), "user gid flag missing");
    assert!(
        ks.contains("--groups=wheel,docker"),
        "supplementary groups missing"
    );
    assert!(
        ks.contains("--iscrypted --password="),
        "password flag missing"
    );
    assert!(
        ks.contains("sshkey --username=alice"),
        "sshkey line missing"
    );
}

// ============================================================
// Blueprint TOML
// ============================================================

#[test]
fn toml_renders_group_and_user_blocks() {
    let snap = snap_with(vec![test_user()], vec![test_group()]);
    let toml = users::render_blueprint_toml(&snap);

    assert!(
        toml.contains("[[customizations.group]]"),
        "group block missing"
    );
    assert!(
        toml.contains("[[customizations.user]]"),
        "user block missing"
    );
    assert!(toml.contains("name = \"docker\""), "group name missing");
    assert!(toml.contains("gid = 1010"), "group gid missing");
    assert!(toml.contains("name = \"alice\""), "user name missing");
    assert!(toml.contains("uid = 1001"), "user uid missing");

    // Order: group block before user block
    let g_pos = toml.find("[[customizations.group]]").unwrap();
    let u_pos = toml.find("[[customizations.user]]").unwrap();
    assert!(g_pos < u_pos, "group block must precede user block");
}

#[test]
fn toml_multi_key_uses_first_with_comment() {
    let user = serde_json::json!({
        "name": "bob",
        "uid": 1002,
        "gid": 1002,
        "include": true,
        "ssh_keys": ["ssh-rsa KEY1 bob@a", "ssh-rsa KEY2 bob@b", "ssh-ed25519 KEY3 bob@c"]
    });
    let snap = snap_with(vec![user], vec![]);
    let toml = users::render_blueprint_toml(&snap);

    assert!(
        toml.contains("key = \"ssh-rsa KEY1 bob@a\""),
        "first key missing"
    );
    assert!(
        toml.contains("# NOTE: 2 additional SSH key(s)"),
        "multi-key comment missing"
    );
}

// ============================================================
// Containerfile: collector-built fixtures
// ============================================================

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testdata/fixtures/users-block"
);

pub(crate) fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(FIXTURES).join(name))
        .unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

fn pkg_source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.6".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    }
}

fn run(inspector: &dyn Inspector, exec: &MockExecutor) -> InspectorOutput {
    let source = pkg_source();
    let ctx = InspectionContext {
        source_system: &source,
        executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
        rpm_state: None,
        baseline_data: &inspectah_core::test_support::test_base(),
        accounts: &inspectah_core::accounts::HostAccounts::empty(),
        ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
    };
    match inspector.inspect(&ctx, &NullProgress) {
        Ok(output) => output,
        Err(InspectorError::Degraded { partial, .. }) => *partial,
        Err(e) => panic!("inspector failed: {e}"),
    }
}

pub(crate) fn collect_users(exec: &MockExecutor, preserve_keys: bool) -> UserGroupSection {
    collect_users_with(
        exec,
        UserGroupOptions {
            preserve_ssh_keys: preserve_keys,
            ..Default::default()
        },
    )
}

/// The users section the collector records with `options`.
fn collect_users_with(exec: &MockExecutor, options: UserGroupOptions) -> UserGroupSection {
    let inspector = UsersGroupsInspector::with_options(options);
    match run(&inspector, exec).section {
        SectionData::UsersGroups(section) => section,
        other => panic!("expected the users section, got {other:?}"),
    }
}

pub(crate) fn collect_storage(exec: &MockExecutor) -> StorageSection {
    match run(&StorageInspector::new(), exec).section {
        SectionData::Storage(section) => section,
        other => panic!("expected the storage section, got {other:?}"),
    }
}

/// Finish `snap`'s ownership section as the scan does, so the render
/// resolves each `/var` directory's owner and group from the host's
/// accounts.
fn finish(snap: &mut InspectionSnapshot, exec: &MockExecutor) {
    let screened = ScreenedExecutor::new(exec);
    let accounts = index_host_accounts(&screened);
    finish_ownership(snap, &screened, &accounts, OwnershipRecorder::new());
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// A host whose `/var/lib` walk finds `dirs`, each `(path, stat output)`.
/// `getent` lists the host's `/etc/passwd` and `/etc/group`, as the
/// account index ([`finish`]) reads them.
pub(crate) fn with_var_lib(exec: MockExecutor, dirs: &[(&str, &str)]) -> MockExecutor {
    let found: String = dirs.iter().map(|(p, _)| format!("{p}\n")).collect();
    let read = |path: &str| exec.read_file(Path::new(path)).unwrap_or_default();
    let (passwd, group) = (read("/etc/passwd"), read("/etc/group"));
    let mut exec = exec
        .with_command("getent passwd", ok(&passwd))
        .with_command("getent group", ok(&group))
        .with_file("/etc/fstab", "")
        .with_command("findmnt --json", ok(r#"{"filesystems": []}"#))
        .with_command(
            "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
            ok(&found),
        );
    for (path, stat) in dirs {
        exec = exec.with_command(&format!("stat -c %04a %u %g %U %G {path}"), ok(stat));
    }
    exec
}

/// The § 4.4 host: `alice` (primary `appgrp`, in `wheel`, two keys),
/// `carol` (primary `users`, gid 100), `dave` (in `users`) and `erin` (in
/// `wheel`).
pub(crate) fn spec_host() -> MockExecutor {
    MockExecutor::new()
        .with_file("/etc/passwd", &fixture("passwd"))
        .with_file("/etc/group", &fixture("group"))
        .with_file(
            "/home/alice/.ssh/authorized_keys",
            &fixture("alice-authorized_keys"),
        )
}

/// A snapshot of the named users of `users`, delivered to the image as
/// the refine switch does. `Image` creates each local user the base image
/// lacks, unless a package in the image creates it, so a case that wants
/// some of the host's users keeps only those.
pub(crate) fn useradd(users: UserGroupSection, names: &[&str]) -> InspectionSnapshot {
    let mut users = users;
    users
        .users
        .retain(|user| names.iter().any(|n| user["name"] == *n));
    users.local_user_delivery = LocalUserDelivery::Image;
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(users);
    snap
}

fn section(snap: &InspectionSnapshot) -> String {
    users::render_containerfile_users(snap, &Default::default()).join("\n")
}

/// The lines a build runs.
fn active(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .collect()
}

/// U1: a primary group the base lacks, the L5 case. The section is the
/// spec's first example, line for line.
#[test]
fn u1_primary_group_the_base_lacks() {
    let snap = with_base_groups(
        useradd(collect_users(&spec_host(), false), &["alice"]),
        &BASE_GROUPS,
    );
    assert_eq!(section(&snap), fixture("alice.containerfile"));
}

/// U2: all four users, the spec's second example: groups deduplicated in
/// first-appearance order, the base's `users` copied into `/etc/group`
/// because `dave` names it in `-G`.
#[test]
fn u2_all_four_users() {
    let snap = with_base_groups(
        useradd(
            collect_users(&spec_host(), false),
            &["alice", "carol", "dave", "erin"],
        ),
        &BASE_GROUPS,
    );
    assert_eq!(section(&snap), fixture("four-users.containerfile"));
}

/// U3: the group line forms. Rows: (group, its line): a group the base
/// lacks is created with the host's gid whether `-g` or `-G` names it; a
/// base group a `-G` names is copied into `/etc/group`; a base group
/// only a `-g` names gets no line.
#[test]
fn u3_group_line_forms() {
    let exec = MockExecutor::new()
        .with_file(
            "/etc/passwd",
            "ann:x:1050:1050::/home/ann:/bin/bash\n\
             ben:x:1051:1051::/home/ben:/bin/bash\n\
             cy:x:1052:100::/home/cy:/bin/bash\n",
        )
        .with_file(
            "/etc/group",
            "my.grp:x:1050:\nben:x:1051:\nusers:x:100:\ndev.ops:x:1060:ann,ben\nwheel:x:10:ann\n",
        );
    let snap = with_base_groups(
        useradd(collect_users(&exec, false), &["ann", "ben", "cy"]),
        &BASE_GROUPS,
    );
    let out = section(&snap);
    let lines = active(&out);
    let rows = [
        ("my.grp", Some("RUN groupadd -g 1050 my.grp")),
        ("ben", Some("RUN groupadd -g 1051 ben")),
        ("dev.ops", Some("RUN groupadd -g 1060 dev.ops")),
        (
            "wheel",
            Some("RUN grep -q '^wheel:' /etc/group || grep '^wheel:' /usr/lib/group >> /etc/group"),
        ),
        ("users", None),
    ];
    for (group, expected) in rows {
        let found: Vec<&&str> = lines
            .iter()
            .filter(|l| {
                !l.contains("useradd")
                    && (l.ends_with(&format!(" {group}"))
                        || l.contains(&format!("'^{}:'", group.replace('.', "\\."))))
            })
            .collect();
        assert_eq!(found, Vec::from_iter(expected.as_ref()), "{group}:\n{out}");
    }
    assert!(
        lines.contains(
            &"RUN useradd -M -u 1050 -g my.grp -G dev.ops,wheel -s '/bin/bash' -d '/home/ann' ann"
        ),
        "{out}"
    );
    assert!(
        lines.contains(&"RUN useradd -M -u 1052 -g users -s '/bin/bash' -d '/home/cy' cy"),
        "{out}"
    );
}

/// U4: nothing under `/home` or `/var` at build time.
#[test]
fn u4_nothing_under_home_or_var_at_build_time() {
    let out = section(&useradd(
        collect_users(&spec_host(), true),
        &["alice", "carol", "dave", "erin"],
    ));
    let lines = active(&out);
    assert!(!out.contains("useradd -m"), "{out}");
    for line in lines.iter().filter(|l| l.contains("useradd")) {
        assert!(line.starts_with("RUN useradd -M "), "{line}");
    }
    for word in ["install ", "mkdir", "chown", "COPY"] {
        assert!(
            !lines.iter().any(|l| l.contains(word)),
            "`{word}` in the users block:\n{out}"
        );
    }
    for line in lines.iter().filter(|l| l.contains("/var")) {
        assert!(
            line.starts_with("    'd /var/home/"),
            "a /var string outside the printf argument: {line}"
        );
    }
}

/// T10 (scan half, through today's renderer): a `/var` parent whose
/// ownership departs from `0755 root:root` survives the scan and gets
/// its own `d` line in the `/var` fragment, before its leaf's, with its
/// owner and group by name. `postgres` is in the local-user range so the
/// users section creates it in the image, which is what lets today's
/// renderer write the name rather than the number.
#[test]
fn t10_a_kept_var_parent_gets_its_own_line_before_its_leaf() {
    let exec = with_var_lib(
        MockExecutor::new()
            .with_file(
                "/etc/passwd",
                "postgres:x:1026:1026::/var/lib/pgsql:/bin/bash\n",
            )
            .with_file("/etc/group", "postgres:x:1026:\n"),
        &[
            ("/var/lib/pgsql", "0700 1026 1026 postgres postgres\n"),
            ("/var/lib/pgsql/data", "0700 1026 1026 postgres postgres\n"),
        ],
    );
    let mut snap = useradd(collect_users(&exec, false), &["postgres"]);
    snap.storage = Some(collect_storage(&exec));

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
        .expect("render");
    let var_conf = std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
    )
    .expect("the /var fragment");

    let d_lines: Vec<&str> = var_conf.lines().filter(|l| l.starts_with("d ")).collect();
    assert_eq!(
        d_lines,
        vec![
            "d /var/lib/pgsql 0700 postgres postgres -",
            "d /var/lib/pgsql/data 0700 postgres postgres -",
        ],
        "{var_conf}"
    );
}

/// U5: every home gets exactly one of a users line, a `/var` fragment
/// rule, or the "not created" comment, across the whole export.
#[test]
fn u5_homes_across_the_whole_export() {
    let exec = with_var_lib(
        MockExecutor::new()
            .with_file(
                "/etc/passwd",
                "bob:x:1005:1005::/home/staff/bob:/bin/bash\n\
                 vic:x:1006:1006::/var/home/vic:/bin/bash\n\
                 svc:x:1007:1007::/var/lib/svc:/sbin/nologin\n\
                 app:x:1008:1008::/var/opt/app:/sbin/nologin\n\
                 opt:x:1009:1009::/opt/app:/sbin/nologin\n\
                 rooty:x:1010:1010::/:/sbin/nologin\n",
            )
            .with_file(
                "/etc/group",
                "bob:x:1005:\nvic:x:1006:\nsvc:x:1007:\napp:x:1008:\nopt:x:1009:\nrooty:x:1010:\n",
            ),
        &[("/var/lib/svc", "0750 1007 1007 svc svc\n")],
    );
    let mut snap = useradd(
        collect_users(&exec, false),
        &["bob", "vic", "svc", "app", "opt", "rooty"],
    );
    snap.storage = Some(collect_storage(&exec));

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
        .expect("render");
    let containerfile = std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");
    let var_conf = std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
    )
    .expect("the /var fragment");

    let users_lines: Vec<&str> = containerfile
        .lines()
        .filter_map(|l| l.trim().strip_prefix('\''))
        .filter_map(|l| l.split('\'').next())
        .filter(|l| l.starts_with("d "))
        .collect();
    assert_eq!(
        users_lines,
        vec![
            "d /var/home/staff/bob 0700 bob bob -",
            "d /var/home/vic 0700 vic vic -",
        ],
        "{containerfile}"
    );
    assert_eq!(
        var_conf
            .lines()
            .filter(|l| l.contains("/var/lib/svc"))
            .collect::<Vec<_>>(),
        vec!["d /var/lib/svc 0750 svc svc -"],
        "{var_conf}"
    );
    for (user, home) in [("app", "/var/opt/app"), ("opt", "/opt/app")] {
        assert!(
            containerfile.contains(&format!(
                "# {user}'s home, {home}, is not created by this image."
            )),
            "{user}: no comment:\n{containerfile}"
        );
        assert!(!var_conf.contains(home), "{user}: a rule in the fragment");
    }
    for user in ["bob", "vic", "svc", "rooty"] {
        assert!(
            !containerfile.contains(&format!("# {user}'s home")),
            "{user}: a comment beside a rule:\n{containerfile}"
        );
    }

    // No /home or /var/home home at all: no printf and no home comment.
    let only_var = useradd(collect_users(&exec, false), &["svc", "app"]);
    let out = section(&only_var);
    assert!(!out.contains("printf"), "{out}");
    assert!(!out.contains("Home directories are created"), "{out}");
}

/// U5b: the `/var` fragment names a local group either way: the users
/// block creates it when an accepted user is in it, and provisioning
/// creates it at its host gid before first boot otherwise, so tmpfiles
/// resolves the name at boot (§ 5.6). Rows: (`homeowners` member list,
/// expected fragment line).
#[test]
fn u5b_var_home_group_by_name_when_delivered() {
    let rows = [
        // Nobody accepted is in `homeowners`: provisioning creates it.
        ("", "d /var/lib/svc 0750 svc homeowners -"),
        // `svc` is in it, so its group line guarantees the name and gid.
        ("svc", "d /var/lib/svc 0750 svc homeowners -"),
    ];
    for (members, expected) in rows {
        let exec = with_var_lib(
            MockExecutor::new()
                .with_file(
                    "/etc/passwd",
                    "svc:x:1007:1007::/var/lib/svc:/sbin/nologin\n",
                )
                .with_file(
                    "/etc/group",
                    &format!("svc:x:1007:\nhomeowners:x:45001:{members}\n"),
                ),
            &[("/var/lib/svc", "0750 1007 45001 svc homeowners\n")],
        );
        let mut snap = useradd(collect_users(&exec, false), &["svc"]);
        snap.storage = Some(collect_storage(&exec));
        finish(&mut snap, &exec);

        let dir = tempfile::tempdir().expect("tempdir");
        inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
            .expect("render");
        let var_conf = std::fs::read_to_string(
            dir.path()
                .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
        )
        .expect("the /var fragment");
        assert_eq!(
            active(&var_conf),
            vec![expected],
            "members {members:?}: {var_conf}"
        );
        let containerfile =
            std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");
        assert!(
            !containerfile.contains("# svc's home"),
            "members {members:?}: the fragment creates the home:\n{containerfile}"
        );
    }
}

/// The `rpm -qa` query the RPM inspector lists packages with.
const RPM_QA: &str = "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n";
/// The `rpm -qa` query the RPM inspector lists owned paths with.
const RPM_FILE_OWNERSHIP: &str = "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]";
/// The query the RPM inspector reads each package's source repo with.
const DNF_SOURCE_REPO: &str = "dnf repoquery --installed --queryformat";

/// The RPM section the collector records on a host with `httpd` installed.
fn collect_rpm_with_httpd() -> RpmSection {
    collect_rpm_with("httpd", "2.4.62-1.el9", "/usr/sbin/httpd")
}

/// The RPM section the collector records on a host with the one package
/// `name` installed at `version_release`, owning `file`.
fn collect_rpm_with(name: &str, version_release: &str, file: &str) -> RpmSection {
    let exec = MockExecutor::new()
        .with_command(RPM_QA, ok(&format!("0:{name}-{version_release}.x86_64\n")))
        .with_command("rpm -Va", ok(""))
        .with_command(RPM_FILE_OWNERSHIP, ok(&format!("@@{name}\n{file}\n")))
        .with_command_prefix(DNF_SOURCE_REPO, ok(&format!("{name} x86_64 baseos\n")));
    match run(&RpmInspector::new(), &exec).section {
        SectionData::Rpm(section) => section,
        other => panic!("expected the rpm section, got {other:?}"),
    }
}

/// U5c: a directory owned by a system account names it: `sysusers/`
/// declares the account at the host's id unless a carried package creates
/// it. Its group is named too, created the same way, by the users block
/// or by provisioning. Rows: (`/var/lib/web` stat, accepted
/// useradd users, expected fragment line).
#[test]
fn u5c_package_account_by_name_from_sysusers() {
    let rows = [
        // Provisioning creates `homeowners`.
        (
            "0750 48 45001 apache homeowners\n",
            &[][..],
            "d /var/lib/web 0750 apache homeowners -",
        ),
        // `sysusers/` declares `apache` and its own group.
        (
            "0750 48 48 apache apache\n",
            &[][..],
            "d /var/lib/web 0750 apache apache -",
        ),
        // `svc` is in `homeowners`: its group line guarantees name and gid.
        (
            "0750 48 45001 apache homeowners\n",
            &["svc"][..],
            "d /var/lib/web 0750 apache homeowners -",
        ),
    ];
    for (stat, accepted, expected) in rows {
        let exec = with_var_lib(
            MockExecutor::new()
                .with_file(
                    "/etc/passwd",
                    "apache:x:48:48::/usr/share/httpd:/sbin/nologin\n\
                     svc:x:1007:1007::/var/lib/svc:/sbin/nologin\n",
                )
                .with_file(
                    "/etc/group",
                    "apache:x:48:\nsvc:x:1007:\nhomeowners:x:45001:svc\n",
                ),
            &[("/var/lib/web", stat)],
        );
        let mut snap = useradd(collect_users(&exec, false), accepted);
        snap.storage = Some(collect_storage(&exec));
        finish(&mut snap, &exec);
        snap.rpm = Some(collect_rpm_with_httpd());

        let dir = tempfile::tempdir().expect("tempdir");
        inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
            .expect("render");
        let var_conf = std::fs::read_to_string(
            dir.path()
                .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
        )
        .expect("the /var fragment");
        assert!(
            var_conf.lines().any(|l| l == expected),
            "{stat:?} {accepted:?}: {var_conf}"
        );
    }
}

/// `nfs-utils` creates the legacy `nfsnobody` account only when uid 65534
/// is free, so carrying the package proves nothing. The line names
/// `nfsnobody` because `sysusers/` declares it at the host's id, and
/// `verify-base.sh` stops the build when the base already uses that id.
#[test]
fn nfsnobody_owned_dir_names_the_declared_account() {
    let exec = with_var_lib(
        MockExecutor::new()
            .with_file(
                "/etc/passwd",
                "nfsnobody:x:65534:65534:Anonymous NFS User:/var/lib/nfs:/sbin/nologin\n",
            )
            .with_file("/etc/group", "nfsnobody:x:65534:\n"),
        &[("/var/lib/exports", "0755 65534 65534 nfsnobody nfsnobody\n")],
    );
    let mut snap = useradd(collect_users(&exec, false), &[]);
    snap.storage = Some(collect_storage(&exec));
    finish(&mut snap, &exec);
    snap.rpm = Some(collect_rpm_with(
        "nfs-utils",
        "2.5.4-27.el9",
        "/usr/sbin/rpc.nfsd",
    ));

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
        .expect("render");
    let var_conf = std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
    )
    .expect("the /var fragment");
    assert_eq!(
        active(&var_conf),
        vec!["d /var/lib/exports 0755 nfsnobody nfsnobody -"],
        "{var_conf}"
    );
}

/// A `/var` line names a system account whatever package is carried,
/// whether or not the package proves the account (`tomcat` skips its
/// account when uid 53 is taken, `grafana`'s vendor RPM lets the name be
/// configured): `sysusers/` declares every one at the host's id.
#[test]
fn package_account_rows_name_every_system_account() {
    // (package, version-release, owned file, account, uid, expected line)
    let rows = [
        (
            "tomcat",
            "9.0.87-1.el9",
            "/usr/libexec/tomcat/server",
            "tomcat",
            53,
            "d /var/lib/svcdata 0750 tomcat tomcat -",
        ),
        (
            "mongodb-server",
            "6.0.0-1.el9",
            "/usr/bin/mongod",
            "mongod",
            990,
            "d /var/lib/svcdata 0750 mongod mongod -",
        ),
        (
            "grafana",
            "10.2.6-1.el9",
            "/usr/sbin/grafana-server",
            "grafana",
            989,
            "d /var/lib/svcdata 0750 grafana grafana -",
        ),
        (
            "prometheus",
            "2.45.0-1.el9",
            "/usr/bin/prometheus",
            "prometheus",
            988,
            "d /var/lib/svcdata 0750 prometheus prometheus -",
        ),
        (
            "httpd",
            "2.4.62-1.el9",
            "/usr/sbin/httpd",
            "apache",
            48,
            "d /var/lib/svcdata 0750 apache apache -",
        ),
        (
            "elasticsearch",
            "8.15.0-1",
            "/usr/share/elasticsearch/bin/elasticsearch",
            "elasticsearch",
            987,
            "d /var/lib/svcdata 0750 elasticsearch elasticsearch -",
        ),
    ];
    let mut failures = Vec::new();
    for (package, version_release, file, account, id, expected) in rows {
        let exec = with_var_lib(
            MockExecutor::new()
                .with_file(
                    "/etc/passwd",
                    &format!("{account}:x:{id}:{id}::/var/lib/svcdata:/sbin/nologin\n"),
                )
                .with_file("/etc/group", &format!("{account}:x:{id}:\n")),
            &[(
                "/var/lib/svcdata",
                &format!("0750 {id} {id} {account} {account}\n"),
            )],
        );
        let mut snap = useradd(collect_users(&exec, false), &[]);
        snap.storage = Some(collect_storage(&exec));
        finish(&mut snap, &exec);
        snap.rpm = Some(collect_rpm_with(package, version_release, file));

        let dir = tempfile::tempdir().expect("tempdir");
        inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
            .expect("render");
        let var_conf = std::fs::read_to_string(
            dir.path()
                .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
        )
        .expect("the /var fragment");
        if !var_conf.lines().any(|l| l == expected) {
            failures.push(format!("{package}: expected `{expected}` in\n{var_conf}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// U6: the keys comment.
#[test]
fn u6_keys_comment() {
    let exec = spec_host().with_file(
        "/home/erin/.ssh/authorized_keys",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIErin erin@host\n",
    );
    for preserve in [false, true] {
        let out = section(&useradd(
            collect_users(&exec, preserve),
            &["alice", "carol", "erin"],
        ));
        assert_eq!(
            out.matches("# SSH keys are not part of this image.")
                .count(),
            1,
            "{out}"
        );
        assert!(
            out.contains("# alice had 2 keys in /home/alice/.ssh/authorized_keys on the host."),
            "{out}"
        );
        assert!(
            out.contains("# erin had 1 key in /home/erin/.ssh/authorized_keys on the host."),
            "{out}"
        );
        assert!(!out.contains("# carol had"), "{out}");
        assert_eq!(
            out.contains("# inspectah-users.ks has the sshkey lines"),
            preserve,
            "preserve = {preserve}: {out}"
        );
    }
    let out = section(&useradd(collect_users(&exec, true), &["carol", "dave"]));
    assert!(!out.contains("SSH keys"), "{out}");
}

/// The hashes U7's host keeps in `/etc/shadow`.
const ZED_HASH: &str = "$6$zedsalt$ZedHashForTheRefusedUser";
const CAROL_HASH: &str = "$6$carolsalt$CarolHashForTheAcceptedUser";

/// The export files that carry every included user's kept hash, whatever
/// the Containerfile does with the user.
const HASH_HOLDERS: [&str; 3] = [
    "inspectah-users.ks",
    "inspectah-users.toml",
    "inspection-snapshot.json",
];

/// Every file under `root`, relative to it, whose content holds `needle`.
fn files_containing(root: &Path, needle: &str) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, needle: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("read the export") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                walk(&path, root, needle, out);
            } else if std::fs::read(&path)
                .expect("read a file")
                .windows(needle.len())
                .any(|w| w == needle.as_bytes())
            {
                let rel = path.strip_prefix(root).expect("under the root");
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, needle, &mut out);
    out.sort();
    out
}

/// U7: a refusal costs the whole user in the image. The `/var` fragment
/// still names `zed`, whom the kickstart and blueprint fragments create
/// before first boot (§ 5.6), and its unnamed group falls back to
/// `root`. The refused `zed` and the accepted `carol`
/// both have a hash the scan kept: only `carol`'s reaches `chpasswd`.
#[test]
fn u7_refusals_and_the_plan() {
    let exec = with_var_lib(
        spec_host()
            .with_file(
                "/etc/passwd",
                &format!(
                    "{}zed:x:1009:1009::/home/zed:/bin/bash\n",
                    fixture("passwd")
                ),
            )
            .with_file(
                "/etc/shadow",
                &format!(
                    "zed:{ZED_HASH}:19000:0:99999:7:::\ncarol:{CAROL_HASH}:19000:0:99999:7:::\n"
                ),
            )
            .with_file(
                "/home/zed/.ssh/authorized_keys",
                "ssh-ed25519 AAAAZed zed@host\n",
            ),
        &[("/var/lib/zed", "0700 1009 1009 zed UNKNOWN\n")],
    );
    let users = collect_users_with(
        &exec,
        UserGroupOptions {
            preserve_ssh_keys: true,
            preserve_password_hashes: true,
            ..Default::default()
        },
    );
    for (name, hash) in [("zed", ZED_HASH), ("carol", CAROL_HASH)] {
        let user = users
            .users
            .iter()
            .find(|u| u["name"] == name)
            .unwrap_or_else(|| panic!("the collector records {name}"));
        assert_eq!(user["password_hash"], hash, "the scan keeps {name}'s hash");
    }
    let mut snap = useradd(users.clone(), &["zed", "carol"]);
    snap.storage = Some(collect_storage(&exec));
    finish(&mut snap, &exec);

    let out = section(&snap);
    assert!(
        out.contains(
            "# FIXME: user zed not created: its primary group (gid 1009) has no entry in the host's /etc/group"
        ),
        "{out}"
    );
    assert!(out.contains("RUN useradd -M -u 1002 -g users"), "{out}");
    let zed_lines: Vec<&str> = out
        .lines()
        .filter(|l| l.contains("zed") && !l.starts_with("# FIXME"))
        .collect();
    assert!(
        zed_lines.is_empty(),
        "lines for the refused user: {zed_lines:?}"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
        .expect("render");
    let var_conf = std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
    )
    .expect("the /var fragment");
    assert_eq!(
        active(&var_conf),
        vec!["d /var/lib/zed 0700 zed root -"],
        "{var_conf}"
    );

    // Only the accepted user's hash reaches `chpasswd`, and the refused
    // user's is nowhere in the Containerfile, comments included.
    let containerfile = std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");
    let chpasswd: Vec<&str> = containerfile
        .lines()
        .filter(|l| l.contains("chpasswd"))
        .collect();
    assert_eq!(
        chpasswd,
        vec![format!("RUN printf '%s\\n' 'carol:{CAROL_HASH}' | chpasswd -e").as_str()],
        "{containerfile}"
    );
    assert!(!containerfile.contains(ZED_HASH), "{containerfile}");
    // Outside the Containerfile, the hash is only where the scan keeps it
    // for every included user: the snapshot, and the kickstart and
    // blueprint fragments, which create `zed` though the plan refuses it.
    // Nothing the image build reads carries it.
    assert_eq!(
        files_containing(dir.path(), ZED_HASH),
        HASH_HOLDERS,
        "zed's hash outside the snapshot and the fragments"
    );
    let mut carol_files = HASH_HOLDERS.to_vec();
    carol_files.insert(0, "Containerfile");
    assert_eq!(files_containing(dir.path(), CAROL_HASH), carol_files);

    // The kickstart fragment does not read the new fields. The blueprint
    // reads them only through the plan: without them the plan creates no
    // user, so carol, whom it created, gets her gid line back.
    let mut without = snap.clone();
    for user in &mut without.users_groups.as_mut().expect("users").users {
        let user = user.as_object_mut().expect("an object");
        user.remove("primary_group");
        user.remove("group_gids");
    }
    assert_eq!(
        users::render_kickstart(&snap),
        users::render_kickstart(&without)
    );
    let toml = users::render_blueprint_toml(&snap);
    let carol_gid = "# No gid: the image already has carol with gid 100, \
                     and bootc-image-builder cannot set a gid on a user that exists.";
    assert_eq!(toml.matches(carol_gid).count(), 1, "{toml}");
    assert!(!toml.contains("already has zed"), "{toml}");
    assert_eq!(
        users::render_blueprint_toml(&without),
        toml.replacen(carol_gid, "gid = 100", 1)
    );
}

/// U8: a group the operator excluded is still created for a user that
/// needs it.
#[test]
fn u8_excluded_custom_group() {
    let mut users = collect_users(&spec_host(), false);
    let appgrp = users
        .groups
        .iter_mut()
        .find(|g| g["name"] == "appgrp")
        .expect("appgrp is a custom group");
    appgrp["include"] = serde_json::json!(false);
    let out = section(&useradd(users, &["alice"]));
    assert!(
        active(&out).contains(&"RUN groupadd -g 1001 appgrp"),
        "{out}"
    );
}

/// U9: an owner the host has no account for falls back to `root`, and
/// the group the users block creates keeps its name.
#[test]
fn u9_unknown_owner_falls_back() {
    let exec = with_var_lib(
        spec_host(),
        &[("/var/lib/shared", "0770 500 1001 legacy appgrp\n")],
    );
    let mut snap = useradd(collect_users(&exec, false), &["alice"]);
    snap.storage = Some(collect_storage(&exec));
    finish(&mut snap, &exec);

    let dir = tempfile::tempdir().expect("tempdir");
    inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
        .expect("render");
    let var_conf = std::fs::read_to_string(
        dir.path()
            .join("config/usr/lib/tmpfiles.d/migrated-var.conf"),
    )
    .expect("the /var fragment");
    assert!(
        var_conf
            .lines()
            .any(|l| l == "d /var/lib/shared 0770 root appgrp -"),
        "{var_conf}"
    );
    let containerfile = std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");
    assert!(
        containerfile
            .lines()
            .any(|l| l == "RUN groupadd -g 1001 appgrp"),
        "{containerfile}"
    );
}

/// Two hosts' users sections, merged as `aggregate` merges them.
fn fleet(hosts: &[MockExecutor]) -> UserGroupSection {
    let sections = hosts
        .iter()
        .map(|h| Some(collect_users(h, false)))
        .collect();
    let names: Vec<String> = (0..hosts.len()).map(|i| format!("host{i}")).collect();
    merge_usersgroups_sections(sections, hosts.len(), &names, None).expect("a merged section")
}

/// U10: in a fleet aggregate, two users can disagree on a group's gid. The
/// first renders; the second is refused.
#[test]
fn u10_conflicting_gids_across_users() {
    let host_a = MockExecutor::new()
        .with_file("/etc/passwd", "amy:x:1001:1001::/home/amy:/bin/bash\n")
        .with_file("/etc/group", "amy:x:1001:\ndevs:x:2000:amy\n");
    let host_b = MockExecutor::new()
        .with_file("/etc/passwd", "bea:x:1002:1002::/home/bea:/bin/bash\n")
        .with_file("/etc/group", "bea:x:1002:\ndevs:x:2001:bea\n");
    let out = section(&useradd(fleet(&[host_a, host_b]), &["amy", "bea"]));
    assert!(
        out.contains("RUN useradd -M -u 1001 -g amy -G devs"),
        "{out}"
    );
    assert!(
        out.contains(
            "# FIXME: user bea not created: group devs has gid 2001 here and 2000 for an earlier user"
        ),
        "{out}"
    );
    assert!(!out.contains("groupadd -g 2001"), "{out}");
}

/// F1: the fleet merge keeps every host's supplementary groups for a
/// user, each with a recorded gid.
#[test]
fn f1_fleet_merge_keeps_every_hosts_groups() {
    let host = |group: &str| {
        MockExecutor::new()
            .with_file("/etc/passwd", "alice:x:1001:1001::/home/alice:/bin/bash\n")
            .with_file("/etc/group", &format!("alice:x:1001:\n{group}:alice\n"))
    };
    let merged = fleet(&[host("wheel:x:10"), host("docker:x:975")]);
    let alice = &merged.users[0];
    assert_eq!(
        alice["supplementary_groups"],
        serde_json::json!(["docker", "wheel"])
    );
    assert_eq!(
        alice["group_gids"],
        serde_json::json!({"alice": 1001, "docker": 975, "wheel": 10})
    );
    let out = section(&useradd(merged, &["alice"]));
    assert!(
        out.contains("RUN useradd -M -u 1001 -g alice -G docker,wheel"),
        "{out}"
    );
}

/// The hash T36's host keeps for alice in `/etc/shadow`.
const ALICE_HASH: &str = "$6$alicesalt$AliceHashForTheImageLayer";

/// The audit report's notice that a preserved hash goes into an image
/// layer, matched by this fragment.
const HASH_NOTICE: &str = "written into an image layer";

/// T36 (§ 0): the kickstart and blueprint hold every local user under
/// both delivery values, and a single host ignores a user's
/// `include: false`; the Containerfile users block exists only under
/// `Image`, with its warning; `Image` with a `preserve` password adds the
/// hash notice once to each audit report, Markdown and HTML. In a fleet aggregate `include: false`
/// still drops the user from all three.
///
/// Rows: (delivery, aggregate, alice's password choice).
#[test]
fn t36_local_user_delivery() {
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;

    let exec = spec_host().with_file(
        "/etc/shadow",
        &format!("alice:{ALICE_HASH}:19000:0:99999:7:::\n"),
    );
    let collected = collect_users_with(
        &exec,
        UserGroupOptions {
            preserve_password_hashes: true,
            ..Default::default()
        },
    );
    assert_eq!(
        collected.local_user_delivery,
        LocalUserDelivery::Provisioning,
        "the scan writes provisioning"
    );

    let rows = [
        (LocalUserDelivery::Provisioning, false, "preserve"),
        (LocalUserDelivery::Image, false, "preserve"),
        (LocalUserDelivery::Image, false, "none"),
        (LocalUserDelivery::Provisioning, true, "preserve"),
        (LocalUserDelivery::Image, true, "preserve"),
    ];
    for (delivery, aggregate, choice) in rows {
        let case = format!("{delivery:?}, aggregate {aggregate}, {choice}");
        let mut users = collected.clone();
        users
            .users
            .retain(|u| u["name"] == "alice" || u["name"] == "carol");
        for user in &mut users.users {
            if user["name"] == "carol" {
                user["include"] = serde_json::json!(false);
            } else {
                user["password_choice"] = serde_json::json!(choice);
            }
        }
        users.local_user_delivery = delivery;
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(users);
        if aggregate {
            snap.aggregate_meta = Some(AggregateSnapshotMeta {
                label: "fleet".into(),
                host_count: 2,
                hostnames: vec!["host0".into(), "host1".into()],
                merged_at: "2026-11-25T00:00:00Z".into(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            });
        }

        let ks = users::render_kickstart(&snap);
        let toml = users::render_blueprint_toml(&snap);
        assert!(ks.contains("user --name=alice"), "{case}: {ks}");
        assert!(toml.contains("name = \"alice\""), "{case}: {toml}");
        assert_eq!(
            ks.contains("user --name=carol"),
            !aggregate,
            "{case}: carol in the kickstart: {ks}"
        );
        assert_eq!(
            toml.contains("name = \"carol\""),
            !aggregate,
            "{case}: carol in the blueprint: {toml}"
        );

        let image = delivery == LocalUserDelivery::Image;
        let block = section(&snap);
        assert_eq!(!block.is_empty(), image, "{case}: {block}");

        let dir = tempfile::tempdir().expect("tempdir");
        inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
            .expect("render");
        let containerfile =
            std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");
        assert_eq!(
            containerfile.contains("# === Users and Groups ==="),
            image,
            "{case}: {containerfile}"
        );
        // A fleet creates its users in the accounts phase before the
        // packages (convergence spec § 6.10, decision 58); a single host
        // keeps them in the users block.
        assert_eq!(
            containerfile.contains("# === Accounts ==="),
            image && aggregate,
            "{case}: {containerfile}"
        );
        assert_eq!(
            containerfile.contains("not recommended for production"),
            image,
            "{case}: {containerfile}"
        );
        assert_eq!(
            containerfile.contains("RUN useradd -M -u 1001 -g appgrp"),
            image,
            "{case}: {containerfile}"
        );
        assert_eq!(
            containerfile.contains("RUN useradd -M -u 1002 -g users"),
            image && !aggregate,
            "{case}: {containerfile}"
        );
        let notices = usize::from(image && choice == "preserve");
        for report in ["audit-report.md", "audit-report.html"] {
            let audit = std::fs::read_to_string(dir.path().join(report)).expect("read");
            assert_eq!(
                audit.matches(HASH_NOTICE).count(),
                notices,
                "{case}, {report}: {audit}"
            );
        }
    }
}

/// Which of T36's preserved hashes the users plan writes.
#[derive(Debug, Clone, Copy)]
enum HashCase {
    /// alice at `preserve` with a crypt hash: the plan writes it.
    Accepted,
    /// alice at `preserve` with a crypt hash, but refused: her primary
    /// group has no entry, so the block creates no alice.
    RefusedOnly,
    /// alice at `preserve` with no hash recorded.
    MissingHash,
    /// alice at `preserve` with a value that is not a crypt hash.
    NotCrypt,
    /// alice accepted and carol refused, both at `preserve` with a hash.
    Mixed,
}

/// T36, the hash notice: it follows the users plan, not the password
/// choice. It shows, once, exactly when delivery is `Image` and an
/// accepted user's preserved crypt hash is written into the image, and
/// the Markdown audit, the HTML audit and the flag refine reads agree.
///
/// Rows: (delivery, case, whether the image holds a preserved hash).
#[test]
fn t36_hash_notice_follows_the_users_plan() {
    let exec = spec_host().with_file(
        "/etc/shadow",
        &format!("alice:{ALICE_HASH}:19000:0:99999:7:::\n"),
    );
    let collected = collect_users_with(
        &exec,
        UserGroupOptions {
            preserve_password_hashes: true,
            ..Default::default()
        },
    );

    let rows = [
        (LocalUserDelivery::Image, HashCase::Accepted, true),
        (LocalUserDelivery::Provisioning, HashCase::Accepted, false),
        (LocalUserDelivery::Image, HashCase::RefusedOnly, false),
        (LocalUserDelivery::Image, HashCase::MissingHash, false),
        (LocalUserDelivery::Image, HashCase::NotCrypt, false),
        (LocalUserDelivery::Image, HashCase::Mixed, true),
        (LocalUserDelivery::Provisioning, HashCase::Mixed, false),
    ];
    for (delivery, hash_case, written) in rows {
        let case = format!("{delivery:?}, {hash_case:?}");
        let mut users = collected.clone();
        users
            .users
            .retain(|u| u["name"] == "alice" || u["name"] == "carol");
        for user in &mut users.users {
            let alice = user["name"] == "alice";
            if alice {
                user["password_choice"] = serde_json::json!("preserve");
            }
            match hash_case {
                HashCase::Accepted => {}
                HashCase::RefusedOnly if alice => {
                    user.as_object_mut()
                        .expect("object")
                        .remove("primary_group");
                }
                HashCase::MissingHash if alice => user["password_hash"] = serde_json::json!(""),
                HashCase::NotCrypt if alice => user["password_hash"] = serde_json::json!("!!"),
                HashCase::Mixed if !alice => {
                    user["password_choice"] = serde_json::json!("preserve");
                    user["password_hash"] = serde_json::json!(ALICE_HASH);
                    user.as_object_mut()
                        .expect("object")
                        .remove("primary_group");
                }
                _ => {}
            }
        }
        users.local_user_delivery = delivery;
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(users);

        assert_eq!(users::preserved_hash_in_image(&snap), written, "{case}");
        let block = section(&snap);
        assert_eq!(
            block.contains(&format!("'alice:{ALICE_HASH}'")),
            written,
            "{case}: the block writes alice's hash: {block}"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
            .expect("render");
        for report in ["audit-report.md", "audit-report.html"] {
            let audit = std::fs::read_to_string(dir.path().join(report)).expect("read");
            assert_eq!(
                audit.matches(HASH_NOTICE).count(),
                usize::from(written),
                "{case}, {report}: {audit}"
            );
        }
    }
}

/// A hash refine's "Set new password" stores for alice.
const NEW_HASH: &str = "$6$newsalt$NewHashFromRefine";

/// The spec host's shadow, with a crypt hash for alice and none for carol.
fn shadow_host() -> MockExecutor {
    spec_host().with_file(
        "/etc/shadow",
        &format!("alice:{ALICE_HASH}:19000:0:99999:7:::\ncarol:!!:19000::::::\n"),
    )
}

/// The collected `password_choice` and `password_hash` of user `name`.
fn choice_and_hash(section: &UserGroupSection, name: &str) -> (String, Option<String>) {
    let user = section
        .users
        .iter()
        .find(|u| u["name"] == name)
        .expect("the user is collected");
    (
        user["password_choice"].as_str().unwrap_or("").to_string(),
        user.get("password_hash")
            .and_then(|v| v.as_str())
            .map(str::to_string),
    )
}

/// The scan's default password choice matches what it kept: `preserve`
/// for a user whose hash `--preserve password-hashes` kept, `none` for a
/// user with no hash and for every user when hashes were not kept.
#[test]
fn scan_defaults_the_password_choice_to_what_it_kept() {
    for (preserve, alice) in [
        (true, ("preserve", Some(ALICE_HASH))),
        (false, ("none", None)),
    ] {
        let section = collect_users_with(
            &shadow_host(),
            UserGroupOptions {
                preserve_password_hashes: preserve,
                ..Default::default()
            },
        );
        assert_eq!(
            choice_and_hash(&section, "alice"),
            (alice.0.to_string(), alice.1.map(str::to_string)),
            "preserve {preserve}"
        );
        assert_eq!(
            choice_and_hash(&section, "carol"),
            ("none".to_string(), None),
            "preserve {preserve}"
        );
    }
}

/// A hash ships only when the password choice says so: `none` writes no
/// password in the kickstart, the blueprint or the Image users block,
/// even with a kept hash beside it; `preserve` and `new` write the hash
/// in all three. The image-layer notice follows `preserve` under Image.
#[test]
fn password_choice_decides_whether_a_hash_ships() {
    let collected = collect_users_with(
        &shadow_host(),
        UserGroupOptions {
            preserve_password_hashes: true,
            ..Default::default()
        },
    );
    for (choice, hash) in [
        ("none", ALICE_HASH),
        ("preserve", ALICE_HASH),
        ("new", NEW_HASH),
    ] {
        let mut users = collected.clone();
        users.users.retain(|u| u["name"] == "alice");
        users.users[0]["password_choice"] = serde_json::json!(choice);
        users.users[0]["password_hash"] = serde_json::json!(hash);
        users.local_user_delivery = LocalUserDelivery::Image;
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(users);
        let ships = choice != "none";

        let ks = users::render_kickstart(&snap);
        assert_eq!(
            ks.contains(&format!("--iscrypted --password={hash}")),
            ships,
            "{choice}: {ks}"
        );
        assert_eq!(ks.contains("--password"), ships, "{choice}: {ks}");
        let toml = users::render_blueprint_toml(&snap);
        assert_eq!(toml.contains(hash), ships, "{choice}: {toml}");
        assert_eq!(toml.contains("password ="), ships, "{choice}: {toml}");
        let block = section(&snap);
        assert_eq!(
            block.contains(&format!("'alice:{hash}'")),
            ships,
            "{choice}: {block}"
        );
        assert_eq!(block.contains("chpasswd"), ships, "{choice}: {block}");
        assert_eq!(
            users::preserved_hash_in_image(&snap),
            choice == "preserve",
            "{choice}"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        inspectah_pipeline::render::render_all(&snap, &RenderContext { target: None }, dir.path())
            .expect("render");
        let containerfile =
            std::fs::read_to_string(dir.path().join("Containerfile")).expect("read");
        assert_eq!(
            containerfile.contains(hash),
            ships,
            "{choice}: {containerfile}"
        );
        for report in ["audit-report.md", "audit-report.html"] {
            let audit = std::fs::read_to_string(dir.path().join(report)).expect("read");
            assert_eq!(
                audit.matches(HASH_NOTICE).count(),
                usize::from(choice == "preserve"),
                "{choice}, {report}: {audit}"
            );
        }
    }
}

/// A fleet carries each user's choice with its hash: two hosts scanned
/// with kept hashes merge to alice at `preserve`, and Image writes the
/// hash with its notice. An aggregate whose user holds a hash at `none`,
/// as one built from older scans does, ships no password.
#[test]
fn fleet_password_choice_travels_with_the_hash() {
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;

    let options = || UserGroupOptions {
        preserve_password_hashes: true,
        ..Default::default()
    };
    let sections = vec![
        Some(collect_users_with(&shadow_host(), options())),
        Some(collect_users_with(&shadow_host(), options())),
    ];
    let names = vec!["host0".to_string(), "host1".to_string()];
    let merged = merge_usersgroups_sections(sections, 2, &names, None).expect("merged");
    assert_eq!(
        choice_and_hash(&merged, "alice"),
        ("preserve".to_string(), Some(ALICE_HASH.to_string()))
    );
    for (choice, ships) in [("preserve", true), ("none", false)] {
        let mut users = merged.clone();
        users.users.retain(|u| u["name"] == "alice");
        users.users[0]["password_choice"] = serde_json::json!(choice);
        users.local_user_delivery = LocalUserDelivery::Image;
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(users);
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "fleet".into(),
            host_count: 2,
            hostnames: names.clone(),
            merged_at: "2026-12-15T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        assert_eq!(
            users::render_kickstart(&snap).contains(ALICE_HASH),
            ships,
            "{choice}"
        );
        assert_eq!(
            users::render_containerfile_users(&snap, &Default::default())
                .join("\n")
                .contains(ALICE_HASH),
            ships,
            "{choice}"
        );
        assert_eq!(users::preserved_hash_in_image(&snap), ships, "{choice}");
    }
}

// ============================================================
// R11: the fixed-id fixture the provisioning gate runs on
// ============================================================

/// The R11 host: `appuser` at uid 1001 with its private group `appuser`
/// at gid 1002, and a member of `appgrp` at gid 1050.
fn r11_host() -> MockExecutor {
    MockExecutor::new()
        .with_file("/etc/passwd", &fixture("r11-fixed-ids/passwd"))
        .with_file("/etc/group", &fixture("r11-fixed-ids/group"))
}

/// The one line of `text` that starts with `prefix`.
fn line_starting<'a>(text: &'a str, prefix: &str) -> &'a str {
    let mut found = text.lines().filter(|l| l.starts_with(prefix));
    let line = found
        .next()
        .unwrap_or_else(|| panic!("no line starting {prefix:?}: {text}"));
    assert!(
        found.next().is_none(),
        "more than one line starting {prefix:?}: {text}"
    );
    line
}

/// The `[[<table>]]` block of `toml` whose `name` is `name`.
fn toml_block<'a>(toml: &'a str, table: &str, name: &str) -> &'a str {
    let header = format!("[[{table}]]");
    let name_line = format!("name = \"{name}\"");
    toml.split(header.as_str())
        .skip(1)
        .map(|rest| rest.split("[[").next().unwrap_or(rest))
        .find(|block| block.lines().any(|l| l.trim() == name_line))
        .unwrap_or_else(|| panic!("no {header} block named {name}: {toml}"))
}

/// R11: the kickstart and the blueprint pin `appuser` at uid 1001 with
/// primary group `appuser` at gid 1002, and `appgrp` at gid 1050, each
/// group created before the user; the `Image` users block creates the
/// same ids. The real-host half of the gate installs from these files.
#[test]
fn r11_fixture_pins_uid_and_gid() {
    let collected = collect_users(&r11_host(), false);
    assert_eq!(
        collected.local_user_delivery,
        LocalUserDelivery::Provisioning,
        "the scan writes provisioning"
    );
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(collected.clone());

    let ks = users::render_kickstart(&snap);
    let appuser_group = line_starting(&ks, "group --name=appuser ");
    let appgrp_group = line_starting(&ks, "group --name=appgrp ");
    let user = line_starting(&ks, "user --name=appuser ");
    assert!(
        appuser_group.split_whitespace().any(|f| f == "--gid=1002"),
        "{appuser_group}"
    );
    assert!(
        appgrp_group.split_whitespace().any(|f| f == "--gid=1050"),
        "{appgrp_group}"
    );
    for flag in ["--uid=1001", "--gid=1002", "--groups=appgrp"] {
        assert!(
            user.split_whitespace().any(|f| f == flag),
            "{flag} missing: {user}"
        );
    }
    let pos = |line: &str| ks.find(line).expect("line is in the kickstart");
    assert!(pos(appuser_group) < pos(user), "{ks}");
    assert!(pos(appgrp_group) < pos(user), "{ks}");

    let toml = users::render_blueprint_toml(&snap);
    let appuser_block = toml_block(&toml, "customizations.group", "appuser");
    let appgrp_block = toml_block(&toml, "customizations.group", "appgrp");
    let user_block = toml_block(&toml, "customizations.user", "appuser");
    let has = |block: &str, line: &str| block.lines().any(|l| l.trim() == line);
    assert!(has(appuser_block, "gid = 1002"), "{toml}");
    assert!(has(appgrp_block, "gid = 1050"), "{toml}");
    assert!(has(user_block, "uid = 1001"), "{toml}");
    assert!(has(user_block, "gid = 1002"), "{toml}");
    let pos = |block: &str| toml.find(block).expect("block is in the blueprint");
    assert!(pos(appuser_block) < pos(user_block), "{toml}");
    assert!(pos(appgrp_block) < pos(user_block), "{toml}");

    let image = useradd(collected, &["appuser"]);
    let block = section(&image);
    let lines = active(&block);
    assert!(
        lines.iter().any(|l| l.contains("groupadd -g 1002 appuser")),
        "{block}"
    );
    assert!(
        lines.iter().any(|l| l.contains("groupadd -g 1050 appgrp")),
        "{block}"
    );
    let useradds: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.starts_with("RUN useradd "))
        .collect();
    assert_eq!(
        useradds,
        [R11_IMAGE_USERADD],
        "exactly one useradd, creating appuser at 1001:1002: {block}"
    );
}

/// The one `useradd` the R11 `Image` block runs: `appuser`, by name, at
/// uid 1001 with primary group `appuser` and a member of `appgrp`.
const R11_IMAGE_USERADD: &str =
    "RUN useradd -M -u 1001 -g appuser -G appgrp -s '/bin/bash' -d '/home/appuser' appuser";

/// The `Image` blueprint leaves out `gid` on each user the Containerfile
/// users block creates: bootc-image-builder's osbuild `org.osbuild.users`
/// stage calls `usermod` for a user the image already has and passes the
/// gid as an int, which aborts the build. The groups keep their gids, the
/// user keeps its uid, and nothing else changes; `Provisioning` writes the
/// blueprint as before, byte for byte, and the kickstart fragment is the
/// same under both.
#[test]
fn r11_image_blueprint_drops_the_user_gid() {
    let collected = collect_users(&r11_host(), false);
    let mut provisioning = InspectionSnapshot::new();
    provisioning.users_groups = Some(collected.clone());
    let image = useradd(collected, &["appuser"]);

    let before = fixture("r11-fixed-ids/provisioning-blueprint.toml");
    assert_eq!(users::render_blueprint_toml(&provisioning), before);

    let toml = users::render_blueprint_toml(&image);
    let user_block = toml_block(&toml, "customizations.user", "appuser");
    let has = |block: &str, line: &str| block.lines().any(|l| l.trim() == line);
    assert!(
        !user_block.lines().any(|l| l.trim().starts_with("gid")),
        "{toml}"
    );
    assert!(has(user_block, "uid = 1001"), "{toml}");
    assert!(
        has(
            toml_block(&toml, "customizations.group", "appuser"),
            "gid = 1002"
        ),
        "{toml}"
    );
    assert!(
        has(
            toml_block(&toml, "customizations.group", "appgrp"),
            "gid = 1050"
        ),
        "{toml}"
    );
    let expected = before.replacen(
        "uid = 1001\ngid = 1002\n",
        &format!("uid = 1001\n{IMAGE_GID_COMMENT}\n"),
        1,
    );
    assert_ne!(expected, before, "the fixture has the user's gid line");
    assert_eq!(toml, expected);

    assert_eq!(
        users::render_kickstart(&image),
        users::render_kickstart(&provisioning)
    );
}

/// The comment the `Image` blueprint writes in place of appuser's gid.
const IMAGE_GID_COMMENT: &str = "# No gid: the image already has appuser with gid 1002, \
     and bootc-image-builder cannot set a gid on a user that exists.";

/// Under `Image`, a user the users block refuses is not in the image, so
/// the blueprint still creates it with its gid.
#[test]
fn image_blueprint_keeps_the_gid_of_a_refused_user() {
    let mut collected = collect_users(&r11_host(), false);
    for user in &mut collected.users {
        user.as_object_mut()
            .expect("object")
            .remove("primary_group");
    }
    let image = useradd(collected, &["appuser"]);
    assert!(
        section(&image).contains("# FIXME: user appuser not created"),
        "{}",
        section(&image)
    );
    let toml = users::render_blueprint_toml(&image);
    let user_block = toml_block(&toml, "customizations.user", "appuser");
    assert!(
        user_block.lines().any(|l| l.trim() == "gid = 1002"),
        "{toml}"
    );
}

/// `inspectah-users.ks` ends with a newline, so a kickstart that appends
/// another file after it keeps that file's first line whole.
#[test]
fn users_kickstart_ends_with_a_newline() {
    let collected = collect_users(&r11_host(), false);
    for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
        let mut users = collected.clone();
        users.local_user_delivery = delivery;
        let mut snap = InspectionSnapshot::new();
        snap.users_groups = Some(users);
        let ks = users::render_kickstart(&snap);
        assert!(ks.ends_with('\n'), "{delivery:?}: {ks:?}");
        assert!(!ks.ends_with("\n\n"), "{delivery:?}: {ks:?}");
    }
}

/// `snap` with a base image that holds `groups`, each `(name, gid)`, as
/// baseline extraction records them. Every scan has a baseline; the
/// users block reads it to leave the base's groups to the base.
pub(crate) fn with_base_groups(
    mut snap: InspectionSnapshot,
    groups: &[(&str, u32)],
) -> InspectionSnapshot {
    let mut base = BaselineData {
        image_digest: "sha256:0000".into(),
        packages: Default::default(),
        extracted_at: "2026-12-16T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    for (name, gid) in groups {
        base.accounts
            .groups
            .insert(AccountName::parse(name).expect("a group name"), *gid);
    }
    snap.baseline = base;
    snap
}

/// The groups a RHEL bootc base holds that the § 4.4 host names.
pub(crate) const BASE_GROUPS: [(&str, u32); 3] = [("root", 0), ("wheel", 10), ("users", 100)];

/// A typical host: `alice` in `wheel` and `devs`, `bob` in `devs`, each
/// with a subordinate id range and its own primary group, and `devs`
/// administered by `alice`.
fn typical_host() -> MockExecutor {
    MockExecutor::new()
        .with_file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\n\
             alice:x:1000:1000::/home/alice:/bin/bash\n\
             bob:x:1001:1001::/home/bob:/bin/bash\n",
        )
        .with_file(
            "/etc/group",
            "root:x:0:\nwheel:x:10:alice\nalice:x:1000:\nbob:x:1001:\ndevs:x:1100:alice,bob\n",
        )
        .with_file("/etc/gshadow", "devs:!:alice:alice,bob\n")
        .with_file("/etc/subuid", "alice:100000:65536\nbob:165536:65536\n")
        .with_file("/etc/subgid", "alice:100000:65536\nbob:165536:65536\n")
}

/// The users block, the kickstart and the blueprint leave subordinate
/// ids to `useradd` and write no build-time group guard, under either
/// delivery: plain `groupadd` lines, `wheel` copied from
/// `/usr/lib/group`, and the group administrators kept.
#[test]
fn no_subordinate_id_lines_or_group_guards() {
    let collected = collect_users(&typical_host(), false);
    assert!(
        !collected.subuid_entries.is_empty(),
        "the scan keeps the ranges"
    );
    let image = with_base_groups(useradd(collected.clone(), &["alice", "bob"]), &BASE_GROUPS);
    let mut provisioning = image.clone();
    provisioning
        .users_groups
        .as_mut()
        .expect("users")
        .local_user_delivery = LocalUserDelivery::Provisioning;

    let block = section(&image);
    let outputs = [
        ("Containerfile", block.clone()),
        ("kickstart", users::render_kickstart(&provisioning)),
        ("blueprint", users::render_blueprint_toml(&provisioning)),
        ("kickstart under Image", users::render_kickstart(&image)),
        (
            "blueprint under Image",
            users::render_blueprint_toml(&image),
        ),
    ];
    for (what, text) in &outputs {
        for word in ["subuid", "subgid", "subordinate", "getent group", "exit 1"] {
            assert!(!text.contains(word), "{what}: `{word}` in:\n{text}");
        }
    }

    let active = active(&block);
    for line in [
        "RUN groupadd -g 1000 alice",
        "RUN grep -q '^wheel:' /etc/group || grep '^wheel:' /usr/lib/group >> /etc/group",
        "RUN groupadd -g 1100 devs",
        "RUN groupadd -g 1001 bob",
        "RUN gpasswd -A alice devs",
    ] {
        assert!(active.contains(&line), "no `{line}` in:\n{block}");
    }
    assert!(!block.contains("groupadd -g 10 wheel"), "{block}");
    let ks = users::render_kickstart(&provisioning);
    assert!(ks.contains("%post\ngpasswd -A alice devs\n%end"), "{ks}");
}

/// A host whose `users` is at 1100 against the base's 100, with
/// `hostuser` in it, as the build test's same-name case: the block
/// leaves `users` to the base, so the image gives `hostuser` gid 100,
/// and the `Image` blueprint's comment and the HTML report say 100 too.
#[test]
fn a_base_primary_group_reports_the_base_gid() {
    let exec = MockExecutor::new()
        .with_file(
            "/etc/passwd",
            "hostuser:x:1101:1100::/home/hostuser:/bin/bash\n",
        )
        .with_file("/etc/group", "users:x:1100:\n");
    let snap = with_base_groups(
        useradd(collect_users(&exec, false), &["hostuser"]),
        &BASE_GROUPS,
    );

    let block = section(&snap);
    let lines = active(&block);
    assert!(!block.contains("groupadd"), "{block}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("RUN useradd -M -u 1101 -g users ")),
        "{block}"
    );

    let toml = users::render_blueprint_toml(&snap);
    let user_block = toml_block(&toml, "customizations.user", "hostuser");
    assert!(
        user_block.lines().any(|l| l.trim()
            == "# No gid: the image already has hostuser with gid 100, \
                and bootc-image-builder cannot set a gid on a user that exists."),
        "{toml}"
    );

    let html =
        inspectah_pipeline::render::report::render_report(&snap, &RenderContext { target: None });
    let row: Vec<&str> = html
        .split("<td>hostuser</td>")
        .nth(1)
        .unwrap_or_else(|| panic!("no hostuser row: {html}"))
        .split("<td>")
        .skip(1)
        .take(2)
        .map(|cell| cell.split("</td>").next().unwrap_or(cell))
        .collect();
    assert_eq!(row, ["1101", "100"], "hostuser's uid and gid in the report");
}
