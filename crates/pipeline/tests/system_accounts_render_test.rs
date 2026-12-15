//! Changes a host made to accounts outside what the users block creates:
//! system accounts the base or nothing in the image has, local users'
//! subordinate ids and local groups' administrators.
//!
//! Each case scans one host with the users collector over a
//! `MockExecutor`, finishes its ownership section as the scan does and
//! renders, so every account is collector output.

use std::collections::BTreeMap;

use inspectah_collect::accounts::index_host_accounts;
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::users::{UserGroupOptions, UsersGroupsInspector};
use inspectah_core::baseline::{BaseAccounts, BaseLogin, BaselineData, BaselinePackageEntry};
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::aggregate::AggregateSnapshotMeta;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership, PathRecord,
    UserLookup,
};
use inspectah_core::types::rpm::{FileOwnershipEntry, RpmSection};
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::collect::finish_ownership;
use inspectah_pipeline::render::audit::render_audit;
use inspectah_pipeline::render::ownership::{OwnershipPlan, SnapshotScope};
use inspectah_pipeline::render::sysusers::sysusers_files;
use inspectah_pipeline::render::users;

/// The host's crypt hash for root. It must reach no output.
const ROOT_HASH: &str = "$6$rootsalt$roothashvalue";

/// root's shell changed; `appsvc` added by hand and owning no carried
/// file, in `wheel`; two local users, `bob` with a range `useradd` would
/// not give him; `devs` with `alice` as its administrator.
const PASSWD: &str = "\
root:x:0:0:root:/root:/bin/zsh
bin:x:1:1:bin:/bin:/sbin/nologin
appsvc:x:975:975:appsvc:/var/lib/appsvc:/bin/bash
alice:x:1000:1000:Alice:/home/alice:/bin/bash
bob:x:1001:1001:Bob:/home/bob:/bin/bash
";
const GROUP: &str = "\
root:x:0:
bin:x:1:
wheel:x:10:alice,appsvc
appsvc:x:975:
alice:x:1000:
bob:x:1001:
devs:x:1002:alice,bob
";
const GSHADOW: &str = "\
root:::
wheel:::alice,appsvc
devs:!:alice:alice,bob
";
const SUBUID: &str = "alice:100000:65536\nbob:300000:65536\n";

fn shadow() -> String {
    format!(
        "root:{ROOT_HASH}:19000:0:99999:7:::\n\
         bin:*:19000:0:99999:7:::\n\
         appsvc:!!:19000::::::\n\
         alice:!!:19000::::::\n\
         bob:!!:19000::::::\n"
    )
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

fn host() -> MockExecutor {
    MockExecutor::new()
        .with_file("/etc/passwd", PASSWD)
        .with_file("/etc/shadow", &shadow())
        .with_file("/etc/group", GROUP)
        .with_file("/etc/gshadow", GSHADOW)
        .with_file("/etc/subuid", SUBUID)
        .with_file("/etc/subgid", SUBUID)
        .with_command("getent passwd", ok(PASSWD))
        .with_command("getent group", ok(GROUP))
}

fn name(value: &str) -> AccountName {
    AccountName::parse(value).expect("a valid test name")
}

/// A base image holding `root` and `bin` with their stock shells, and
/// `wheel` with no members.
fn baseline() -> BaselineData {
    let login = |shell: &str, home: &str| BaseLogin {
        shell: shell.into(),
        home: home.into(),
    };
    BaselineData {
        image_digest: "sha256:0000".into(),
        packages: Default::default(),
        extracted_at: "2026-12-07T00:00:00Z".into(),
        release: Default::default(),
        accounts: BaseAccounts {
            users: BTreeMap::from([(name("root"), 0), (name("bin"), 1)]),
            groups: BTreeMap::from([(name("root"), 0), (name("bin"), 1), (name("wheel"), 10)]),
            logins: BTreeMap::from([
                (name("root"), login("/bin/bash", "/root")),
                (name("bin"), login("/sbin/nologin", "/bin")),
            ]),
            members: BTreeMap::from([
                (name("root"), vec![]),
                (name("bin"), vec![]),
                (name("wheel"), vec![]),
            ]),
        },
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

/// `exec` scanned with `options` against [`baseline`], under `delivery`.
fn scan_with(
    exec: &MockExecutor,
    options: UserGroupOptions,
    delivery: LocalUserDelivery,
) -> InspectionSnapshot {
    let source = SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.6".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    };
    let screened = ScreenedExecutor::new(exec);
    let accounts = index_host_accounts(&screened);
    let ctx = InspectionContext {
        source_system: &source,
        executor: &screened,
        rpm_state: None,
        baseline_data: None,
        accounts: &accounts,
        ownership: &OwnershipRecorder::new(),
    };
    let output = match UsersGroupsInspector::with_options(options).inspect(&ctx, &NullProgress) {
        Ok(output) => output,
        Err(InspectorError::Degraded { partial, .. }) => *partial,
        Err(e) => panic!("inspector failed: {e}"),
    };
    let SectionData::UsersGroups(mut section) = output.section else {
        panic!("expected the users section");
    };
    section.local_user_delivery = delivery;
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(section);
    snap.baseline = Some(baseline());
    finish_ownership(&mut snap, &screened, &accounts, OwnershipRecorder::new());
    snap
}

fn scan(delivery: LocalUserDelivery) -> InspectionSnapshot {
    scan_with(&host(), UserGroupOptions::default(), delivery)
}

fn containerfile(snap: &InspectionSnapshot) -> String {
    users::render_containerfile_users(snap, &VerifiedUploads::new()).join("\n")
}

/// The `sysusers/` file of `account`, its comment lines included.
fn sysusers_file(snap: &InspectionSnapshot, account: &str) -> Option<String> {
    let plan = OwnershipPlan::from_snapshot(snap, &VerifiedUploads::new());
    sysusers_files(&plan, SnapshotScope::Host)
        .into_iter()
        .find(|f| f.name == format!("00-{account}.conf"))
        .map(|f| f.text)
}

/// The file `appsvc` owns in [`carried_file_owner_without_base`].
const APPSVC_FILE: &str = "/etc/appsvc/app.conf";

/// `snap` with no base facts and a carried file `appsvc` owns, so the
/// plan declares `appsvc` for the file rather than as an account the
/// base lacks. The file's record is the one the ownership pass would
/// have made for it, with the host's values for `appsvc`.
fn carried_file_owner_without_base(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    snap.baseline = None;
    let appsvc = name("appsvc");
    let user = snap
        .users_groups
        .as_ref()
        .and_then(|ug| ug.system_users.iter().find(|u| u.name == appsvc))
        .expect("the host has appsvc")
        .clone();
    snap.config
        .get_or_insert_with(ConfigSection::default)
        .files
        .push(ConfigFileEntry {
            path: APPSVC_FILE.into(),
            category: ConfigCategory::Other,
            content: "key = value\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
    let group = AccountRef::Named {
        name: appsvc.clone(),
        id: user.gid,
    };
    let section = snap.ownership.as_mut().expect("an ownership section");
    section.paths.insert(
        Destination::new(APPSVC_FILE).expect("a path"),
        PathRecord::File {
            host: Ownership::Recorded {
                owner: AccountRef::Named {
                    name: appsvc.clone(),
                    id: user.uid,
                },
                group: group.clone(),
                mode: Mode::new(0o640).expect("a mode"),
            },
            clamp: None,
        },
    );
    section.users.insert(
        appsvc.clone(),
        UserLookup::Found(HostUser {
            uid: user.uid,
            primary_group: group,
            home: user.home,
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    section.groups.insert(
        appsvc,
        GroupLookup::Found(HostGroup {
            gid: user.gid,
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    snap
}

/// Requirement 1: a system account the base lacks and nothing creates is
/// declared at the host's ids, with its shell and home, though no carried
/// file names it. `bin`, which the base holds, is not.
#[test]
fn hand_added_system_account_without_carried_files_is_declared() {
    let snap = scan(LocalUserDelivery::Provisioning);
    let file = sysusers_file(&snap, "appsvc").expect("appsvc is declared");
    let lines: Vec<&str> = file.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(
        lines,
        [
            "g appsvc 975",
            "u appsvc 975:appsvc \"appsvc\" /var/lib/appsvc /bin/bash"
        ],
        "{file}"
    );
    assert!(
        file.starts_with("# appsvc is on the source host, and nothing in the image creates it."),
        "{file}"
    );
    assert!(sysusers_file(&snap, "bin").is_none());
    let audit = render_audit(&snap, &VerifiedUploads::new());
    assert!(
        audit.contains("The image creates the user `appsvc` at id 975 from sysusers/"),
        "{audit}"
    );
}

/// Requirement 2: root's shell, changed on the host, is set on the
/// image's root; `appsvc`'s membership of the base's `wheel` is added
/// after copying `wheel` into `/etc/group`. Nothing is written for `bin`.
#[test]
fn edits_to_accounts_the_image_has_are_applied() {
    let snap = scan(LocalUserDelivery::Provisioning);
    let cf = containerfile(&snap);
    assert!(
        cf.contains(
            "# The host changed these accounts, which the image already has.\n\
             RUN grep -q '^wheel:' /etc/group || getent group wheel >> /etc/group\n\
             RUN usermod -s '/bin/zsh' root\n\
             RUN usermod -a -G wheel appsvc"
        ),
        "{cf}"
    );
    assert!(!cf.contains(" bin"), "{cf}");
    let audit = render_audit(&snap, &VerifiedUploads::new());
    assert!(audit.contains("**Shell carried:**"), "{audit}");
    assert!(audit.contains("adds `appsvc` to `wheel`"), "{audit}");
}

/// Requirement 2: a uid the base gives the account differently is not
/// carried, and the audit report says so.
#[test]
fn changed_id_of_a_base_account_is_reported_not_carried() {
    let exec = host().with_file("/etc/passwd", &PASSWD.replace("bin:x:1:1", "bin:x:7:1"));
    let snap = scan_with(
        &exec,
        UserGroupOptions::default(),
        LocalUserDelivery::Provisioning,
    );
    let cf = containerfile(&snap);
    assert!(!cf.contains("usermod -u"), "{cf}");
    let audit = render_audit(&snap, &VerifiedUploads::new());
    assert!(
        audit.contains("The host gives the user `bin` id 7, and the base image gives it 1."),
        "{audit}"
    );
}

/// Requirement 3: root's hash reaches no output, with the default
/// password choice and even when the scan keeps local users' hashes; the
/// audit report says the password is not carried.
#[test]
fn root_password_hash_is_never_written() {
    for options in [
        UserGroupOptions::default(),
        UserGroupOptions {
            preserve_password_hashes: true,
            ..Default::default()
        },
    ] {
        for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
            let snap = scan_with(&host(), options.clone(), delivery);
            let root = snap
                .users_groups
                .as_ref()
                .expect("users")
                .system_users
                .iter()
                .find(|u| u.name.as_str() == "root")
                .expect("root is recorded");
            assert!(root.password_set);
            let outputs = [
                serde_json::to_string(&snap).expect("serializes"),
                users::render_kickstart(&snap),
                users::render_blueprint_toml(&snap),
                containerfile(&snap),
                render_audit(&snap, &VerifiedUploads::new()),
            ];
            for out in &outputs {
                assert!(!out.contains("roothashvalue"), "{out}");
            }
            assert!(
                !outputs[1].lines().any(|l| l.starts_with("rootpw")),
                "{}",
                outputs[1]
            );
            assert!(
                outputs[4].contains("**Password not carried:**"),
                "{}",
                outputs[4]
            );
        }
    }
}

/// The deletion that drops whatever ranges `useradd` gave an account:
/// every id a range may hold, whatever the image's `/etc/login.defs`.
const DROP_EVERY_RANGE: &str = "--del-subuids 0-4294967294 --del-subgids 0-4294967294";

/// Requirement 4 at provisioning: each local user with ranges on the host
/// gets them back in the kickstart's `%post`; the blueprint says it
/// cannot.
#[test]
fn subids_carried_at_provisioning() {
    let snap = scan(LocalUserDelivery::Provisioning);
    let ks = users::render_kickstart(&snap);
    assert!(
        ks.contains(&format!(
            "%post\n\
             usermod {DROP_EVERY_RANGE} alice\n\
             usermod --add-subuids 100000-165535 --add-subgids 100000-165535 alice\n\
             usermod {DROP_EVERY_RANGE} bob\n\
             usermod --add-subuids 300000-365535 --add-subgids 300000-365535 bob\n"
        )),
        "{ks}"
    );
    let toml = users::render_blueprint_toml(&snap);
    assert!(
        toml.contains("# NOTE: a blueprint cannot set the subordinate ids of bob"),
        "{toml}"
    );
    let audit = render_audit(&snap, &VerifiedUploads::new());
    assert!(
        audit.contains("The kickstart fragment gives `bob` the host's subordinate"),
        "{audit}"
    );
}

/// Requirement 4 in the image: every created user with ranges on the host
/// gets them back, `alice` too, whose range is the one a stock RHEL 9
/// `useradd` would give her first: what it gives depends on the image's
/// `/etc/login.defs` (RHEL 10 starts at 524288) and on ranges the image
/// already handed out, neither of which the scan knows.
#[test]
fn subids_restored_for_every_image_user_with_ranges() {
    let snap = scan(LocalUserDelivery::Image);
    let cf = containerfile(&snap);
    for (user, range) in [("alice", "100000-165535"), ("bob", "300000-365535")] {
        assert!(
            cf.contains(&format!(
                "RUN usermod {DROP_EVERY_RANGE} {user} && \\\n    \
                 usermod --add-subuids {range} --add-subgids {range} {user}"
            )),
            "{user}: {cf}"
        );
    }
    assert!(
        !users::render_kickstart(&snap).contains("%post"),
        "the image sets them"
    );
}

/// Requirement 4: a user with ranges in `/etc/subuid` only gets those
/// back and keeps whatever `/etc/subgid` gives it: no deletion without
/// the host's ranges to add.
#[test]
fn subids_restored_only_in_the_file_that_lists_them() {
    let exec = host().with_file("/etc/subgid", "alice:100000:65536\n");
    let snap = scan_with(
        &exec,
        UserGroupOptions::default(),
        LocalUserDelivery::Provisioning,
    );
    let ks = users::render_kickstart(&snap);
    assert!(
        ks.contains(
            "usermod --del-subuids 0-4294967294 bob\n\
             usermod --add-subuids 300000-365535 bob\n"
        ),
        "{ks}"
    );
}

/// Requirement 4: a range that is malformed, holds no id or passes the
/// last id is refused: no line drops or adds the user's ranges, rendering
/// does not panic, and the audit report says the list is not carried.
/// The other user's ranges still are.
#[test]
fn malformed_subid_ranges_are_refused() {
    for (what, line) in [
        ("overflow", "bob:18446744073709551615:2"),
        ("past the last id", "bob:4294967295:1"),
        ("zero count", "bob:300000:0"),
        ("not a number", "bob:abc:65536"),
        ("missing count", "bob:300000"),
        ("extra field", "bob:300000:65536:1"),
    ] {
        let subids = format!("alice:100000:65536\n{line}\n");
        let exec = host()
            .with_file("/etc/subuid", &subids)
            .with_file("/etc/subgid", &subids);
        for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
            let snap = scan_with(&exec, UserGroupOptions::default(), delivery);
            let out = [users::render_kickstart(&snap), containerfile(&snap)].join("\n");
            assert!(!out.contains("subgids 0-4294967294 bob"), "{what}: {out}");
            assert!(!out.contains("-subuids 300000"), "{what}: {out}");
            assert!(out.contains("subgids 0-4294967294 alice"), "{what}: {out}");
            let audit = render_audit(&snap, &VerifiedUploads::new());
            assert!(
                audit.contains("The subordinate id list of `bob` on the host is not a value"),
                "{what}: {audit}"
            );
        }
    }
}

/// Requirement 4 for system accounts: `appsvc`, which the image declares,
/// gets the host's ranges in the image under either delivery, whether it
/// is declared as an account the base lacks or, with no base facts, as a
/// carried file's owner; `root`, which the base has, and `containers`,
/// which names no account, are listed as not carried.
#[test]
fn declared_system_account_subids_are_carried() {
    let subids = "appsvc:975000:65536\nroot:300000:65536\ncontainers:2147483647:2147483648\n";
    let exec = host()
        .with_file("/etc/subuid", subids)
        .with_file("/etc/subgid", subids);
    for base_known in [true, false] {
        for delivery in [LocalUserDelivery::Provisioning, LocalUserDelivery::Image] {
            let mut snap = scan_with(&exec, UserGroupOptions::default(), delivery);
            if !base_known {
                snap = carried_file_owner_without_base(snap);
            }
            let cf = containerfile(&snap);
            assert!(
                cf.contains(&format!(
                    "# Give these system accounts the host's subordinate ids.\n\
                     RUN usermod {DROP_EVERY_RANGE} appsvc && \\\n    \
                     usermod --add-subuids 975000-1040535 --add-subgids 975000-1040535 appsvc"
                )),
                "base known {base_known}: {cf}"
            );
            assert!(!cf.contains(" root &&"), "base known {base_known}: {cf}");
            assert!(!users::render_kickstart(&snap).contains("appsvc"));
            let audit = render_audit(&snap, &VerifiedUploads::new());
            assert!(
                audit.contains("The Containerfile gives `appsvc` the host's subordinate"),
                "base known {base_known}: {audit}"
            );
            assert!(
                !audit.contains("The host gives `appsvc` subordinate"),
                "base known {base_known}: {audit}"
            );
            for name in ["root", "containers"] {
                assert!(
                    audit.contains(&format!(
                        "The host gives `{name}` subordinate user or group ids. The export does not create"
                    )),
                    "base known {base_known}, {name}: {audit}"
                );
            }
        }
    }
}

/// Requirement 5: `devs`'s administrators from `/etc/gshadow` are set
/// where the group is created.
#[test]
fn gshadow_administrators_are_carried() {
    let ks = users::render_kickstart(&scan(LocalUserDelivery::Provisioning));
    assert!(ks.contains("gpasswd -A alice devs\n%end"), "{ks}");
    let toml = users::render_blueprint_toml(&scan(LocalUserDelivery::Provisioning));
    assert!(
        toml.contains("# NOTE: a blueprint cannot set the administrators of group devs"),
        "{toml}"
    );
    let image = scan(LocalUserDelivery::Image);
    let cf = containerfile(&image);
    assert!(cf.contains("RUN gpasswd -A alice devs"), "{cf}");
    let audit = render_audit(&image, &VerifiedUploads::new());
    assert!(
        audit.contains("The Containerfile makes `alice` the administrators of group `devs`"),
        "{audit}"
    );
}

/// Requirement 5: a group whose `/etc/gshadow` member list differs from
/// its `/etc/group` list is reported, a system group and a local one; the
/// `/etc/group` list is the one carried.
#[test]
fn gshadow_member_list_that_differs_is_reported() {
    let exec = host().with_file(
        "/etc/gshadow",
        "root:::\nwheel:::alice\ndevs:!:alice:alice\n",
    );
    let snap = scan_with(
        &exec,
        UserGroupOptions::default(),
        LocalUserDelivery::Provisioning,
    );
    let audit = render_audit(&snap, &VerifiedUploads::new());
    for group in ["wheel", "devs"] {
        assert!(
            audit.contains(&format!(
                "Group `{group}` lists other members in /etc/gshadow than in /etc/group"
            )),
            "{group}: {audit}"
        );
    }
    assert!(!audit.contains("Group `root` lists other"), "{audit}");
    assert!(
        containerfile(&snap).contains("RUN usermod -a -G wheel appsvc"),
        "the /etc/group list is carried"
    );
}

/// A host whose account was made by a package the image installs: the
/// package's sysusers.d file is shipped by `nginx`, which the base has.
fn with_package_account(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    let section = snap.ownership.as_mut().expect("an ownership section");
    if let Some(UserLookup::Found(user)) = section.users.get_mut(&name("nginx")) {
        user.declared_by = Some("nginx.conf".into());
    }
    if let Some(GroupLookup::Found(group)) = section.groups.get_mut(&name("nginx")) {
        group.declared_by = Some("nginx.conf".into());
    }
    snap.rpm = Some(RpmSection {
        file_ownership: vec![FileOwnershipEntry {
            package_name: "nginx".into(),
            paths: vec!["/usr/lib/sysusers.d/nginx.conf".into()],
        }],
        ..Default::default()
    });
    snap.baseline.as_mut().expect("base facts").packages.insert(
        "nginx.x86_64".into(),
        BaselinePackageEntry {
            name: "nginx".into(),
            epoch: None,
            version: "1.20".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
        },
    );
    snap
}

/// An account a package in the image creates is the package's: its host
/// id and changed shell are not carried, no `usermod` or declaration
/// names it, and the audit report lists it with the host's id, so an id
/// the package picks differently is visible.
#[test]
fn package_created_account_is_reported_not_compared() {
    let exec = host()
        .with_file(
            "/etc/passwd",
            &format!("{PASSWD}nginx:x:995:995:Nginx:/var/lib/nginx:/bin/bash\n"),
        )
        .with_file("/etc/group", &format!("{GROUP}nginx:x:995:\n"))
        .with_command(
            "getent passwd",
            ok(&format!(
                "{PASSWD}nginx:x:995:995:Nginx:/var/lib/nginx:/bin/bash\n"
            )),
        )
        .with_command("getent group", ok(&format!("{GROUP}nginx:x:995:\n")));
    let snap = with_package_account(scan_with(
        &exec,
        UserGroupOptions::default(),
        LocalUserDelivery::Provisioning,
    ));
    let cf = containerfile(&snap);
    assert!(!cf.contains("nginx"), "{cf}");
    assert!(sysusers_file(&snap, "nginx").is_none());
    let audit = render_audit(&snap, &VerifiedUploads::new());
    for namespace in ["user", "group"] {
        assert!(
            audit.contains(&format!(
                "In the image the package `nginx` creates the {namespace} `nginx`, so the \
                 host's id 995 and its other settings are not compared or carried"
            )),
            "{namespace}: {audit}"
        );
    }
}

/// A declared account whose shell or home no line may write gets the
/// `systemd-sysusers` default for it, one FIXME in the Containerfile and
/// one audit entry, as a base account's refused value does: whether it
/// is declared as an account the base lacks or, with no base facts, as a
/// carried file's owner.
#[test]
fn refused_shell_or_home_of_a_declared_account_is_reported() {
    let shell = ("shell", "The shell of `appsvc` on the host is not a value");
    let home = (
        "home directory",
        "The home directory of `appsvc` on the host is not a value",
    );
    for (line, refused) in [
        (
            "appsvc:x:975:975:appsvc:/var/lib/appsvc:bin/bash",
            &[shell][..],
        ),
        (
            "appsvc:x:975:975:appsvc:var/lib/appsvc:/bin/bash",
            &[home][..],
        ),
        (
            "appsvc:x:975:975:appsvc:var/lib/appsvc:bin/bash",
            &[shell, home][..],
        ),
    ] {
        let passwd = PASSWD.replace("appsvc:x:975:975:appsvc:/var/lib/appsvc:/bin/bash", line);
        let exec = host()
            .with_file("/etc/passwd", &passwd)
            .with_command("getent passwd", ok(&passwd));
        for base_known in [true, false] {
            let mut snap = scan_with(
                &exec,
                UserGroupOptions::default(),
                LocalUserDelivery::Provisioning,
            );
            if !base_known {
                snap = carried_file_owner_without_base(snap);
            }
            let file = sysusers_file(&snap, "appsvc").expect("appsvc is declared");
            assert!(
                !refused.contains(&shell) || !file.contains("bin/bash"),
                "{line}: {file}"
            );
            assert!(!file.contains(" var/lib"), "{line}: {file}");
            let cf = containerfile(&snap);
            let audit = render_audit(&snap, &VerifiedUploads::new());
            for (field, sentence) in refused {
                let fixme = format!(
                    "# FIXME: {field} of appsvc not carried: the host's value is not a plain path"
                );
                assert_eq!(
                    cf.matches(&fixme).count(),
                    1,
                    "{line}, base known {base_known}: {cf}"
                );
                assert_eq!(
                    audit.matches(sentence).count(),
                    1,
                    "{line}, base known {base_known}: {audit}"
                );
            }
        }
    }
}

/// A base account's edit copies its entry into `/etc/passwd` first: the
/// RHEL bases keep every account but root in `/usr/lib/passwd`, where
/// `usermod` cannot find it. A shell or home that differs only by the
/// merged `/usr` is the same file, so no edit is written for it.
#[test]
fn base_account_edits_copy_the_passwd_entry_and_ignore_the_usr_merge() {
    for (host_bin, edited) in [
        ("bin:x:1:1:bin:/bin:/bin/bash", true),
        ("bin:x:1:1:bin:/usr/bin:/usr/sbin/nologin", false),
        // A trailing slash names the same directory.
        ("bin:x:1:1:bin:/bin/:/sbin/nologin", false),
    ] {
        let passwd = PASSWD.replace("bin:x:1:1:bin:/bin:/sbin/nologin", host_bin);
        let exec = host()
            .with_file("/etc/passwd", &passwd)
            .with_command("getent passwd", ok(&passwd));
        let snap = scan_with(
            &exec,
            UserGroupOptions::default(),
            LocalUserDelivery::Provisioning,
        );
        let cf = containerfile(&snap);
        let copy = "RUN grep -q '^bin:' /etc/passwd || getent passwd bin >> /etc/passwd\n\
                    RUN usermod -s '/bin/bash' bin";
        assert_eq!(cf.contains(copy), edited, "{host_bin}: {cf}");
        assert_eq!(cf.contains(" bin"), edited, "{host_bin}: {cf}");
        assert!(
            !cf.contains("'^root:' /etc/passwd"),
            "root is in /etc/passwd: {cf}"
        );
    }
}

/// A fleet compares no system account: the audit report says so once,
/// and no line edits one.
#[test]
fn fleet_reports_system_accounts_not_compared() {
    let mut snap = scan(LocalUserDelivery::Image);
    // As the merge leaves a fleet's users section.
    let ug = snap.users_groups.as_mut().expect("users");
    ug.system_users.clear();
    ug.system_groups.clear();
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "fleet".into(),
        host_count: 2,
        hostnames: vec!["host0".into(), "host1".into()],
        merged_at: "2026-12-07T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: Default::default(),
        hosts: Vec::new(),
    });
    let cf = containerfile(&snap);
    assert!(!cf.contains("usermod"), "{cf}");
    let audit = render_audit(&snap, &VerifiedUploads::new());
    assert_eq!(
        audit
            .matches("This is a fleet, so system accounts, subordinate ids and group administrators were not compared")
            .count(),
        1,
        "{audit}"
    );
}

/// The sysusers.d file `openssh-server` ships on the host, which declares
/// `sshd` with the home openssh uses on RHEL 10.
const SYSUSERS_SSHD: &str = "u sshd 74 \"Privilege-separated SSH\" /usr/share/empty.sshd -\n";
/// The host's `sshd`, as openssh on RHEL 10 creates it.
const SSHD_LINE: &str =
    "sshd:x:74:74:Privilege-separated SSH:/usr/share/empty.sshd:/usr/sbin/nologin\n";

/// A base account a package creates is the package's, as an account the
/// base lacks is: the base holds `sshd` with an older home, the host's
/// `openssh-server` declares it with another, and no line edits it while
/// the image has that package. The audit report says it was not
/// compared. With the package not in the image, the host's home is
/// carried as any base account's change is. `bin`, which no package
/// declares, keeps its edit either way.
#[test]
fn base_account_a_package_in_the_image_creates_is_not_compared() {
    let passwd = format!(
        "{}{SSHD_LINE}",
        PASSWD.replace(
            "bin:x:1:1:bin:/bin:/sbin/nologin",
            "bin:x:1:1:bin:/bin:/bin/bash"
        )
    );
    let group = format!("{GROUP}sshd:x:74:\n");
    let exec = host()
        .with_file("/etc/passwd", &passwd)
        .with_file("/etc/group", &group)
        .with_command("getent passwd", ok(&passwd))
        .with_command("getent group", ok(&group))
        .with_dir("/usr/lib/sysusers.d", vec!["openssh-server.conf"])
        .with_file("/usr/lib/sysusers.d/openssh-server.conf", SYSUSERS_SSHD);
    for package_in_base in [true, false] {
        let mut snap = scan_with(
            &exec,
            UserGroupOptions::default(),
            LocalUserDelivery::Provisioning,
        );
        let sshd = snap
            .users_groups
            .as_ref()
            .and_then(|ug| ug.system_users.iter().find(|u| u.name.as_str() == "sshd"))
            .expect("sshd is a system user");
        assert_eq!(sshd.declared_by.as_deref(), Some("openssh-server.conf"));
        snap.rpm = Some(RpmSection {
            file_ownership: vec![FileOwnershipEntry {
                package_name: "openssh-server".into(),
                paths: vec!["/usr/lib/sysusers.d/openssh-server.conf".into()],
            }],
            ..Default::default()
        });
        let base = snap.baseline.as_mut().expect("base facts");
        base.accounts.users.insert(name("sshd"), 74);
        base.accounts.groups.insert(name("sshd"), 74);
        base.accounts.logins.insert(
            name("sshd"),
            BaseLogin {
                shell: "/usr/sbin/nologin".into(),
                home: "/var/empty/sshd".into(),
            },
        );
        if package_in_base {
            base.packages.insert(
                "openssh-server.x86_64".into(),
                BaselinePackageEntry {
                    name: "openssh-server".into(),
                    epoch: None,
                    version: "9.9p1".into(),
                    release: "1.el10".into(),
                    arch: "x86_64".into(),
                },
            );
        }
        let cf = containerfile(&snap);
        assert!(cf.contains("RUN usermod -s '/bin/bash' bin"), "{cf}");
        let edited = cf.contains("RUN usermod -d '/usr/share/empty.sshd' sshd");
        assert_eq!(
            edited, !package_in_base,
            "package in base {package_in_base}: {cf}"
        );
        assert_eq!(
            cf.contains("getent passwd sshd"),
            !package_in_base,
            "package in base {package_in_base}: {cf}"
        );
        let audit = render_audit(&snap, &VerifiedUploads::new());
        assert_eq!(
            audit.contains(
                "In the image the package `openssh-server` creates the user `sshd`, so the \
                 host's id 74 and its other settings are not compared or carried"
            ),
            package_in_base,
            "package in base {package_in_base}: {audit}"
        );
    }
}
