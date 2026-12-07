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
use inspectah_core::baseline::{BaseAccounts, BaseLogin, BaselineData};
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError};
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::completeness::SectionData;
use inspectah_core::types::os::OsRelease;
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

/// Requirement 4 at provisioning: the installer's order is not known, so
/// each local user gets the host's ranges in the kickstart's `%post`; the
/// blueprint says it cannot.
#[test]
fn subids_carried_at_provisioning() {
    let snap = scan(LocalUserDelivery::Provisioning);
    let ks = users::render_kickstart(&snap);
    assert!(
        ks.contains(
            "%post\n\
             usermod --del-subuids 100000-600100000 --del-subgids 100000-600100000 alice\n\
             usermod --add-subuids 100000-165535 --add-subgids 100000-165535 alice\n\
             usermod --del-subuids 100000-600100000 --del-subgids 100000-600100000 bob\n\
             usermod --add-subuids 300000-365535 --add-subgids 300000-365535 bob\n"
        ),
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

/// Requirement 4 in the image: `useradd` runs in a known order, so only
/// `bob`, whose range is not the one it gets, is changed.
#[test]
fn subids_carried_in_the_image_only_where_they_differ() {
    let snap = scan(LocalUserDelivery::Image);
    let cf = containerfile(&snap);
    assert!(
        cf.contains(
            "RUN usermod --del-subuids 100000-600100000 --del-subgids 100000-600100000 bob && \\\n    \
             usermod --add-subuids 300000-365535 --add-subgids 300000-365535 bob"
        ),
        "{cf}"
    );
    assert!(!cf.contains("subgids 100000-600100000 alice"), "{cf}");
    assert!(
        !users::render_kickstart(&snap).contains("%post"),
        "the image sets them"
    );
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
