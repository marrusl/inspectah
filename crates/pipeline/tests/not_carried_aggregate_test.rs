//! The scan's package context defaults never reach an aggregate.
//!
//! `decide_host` excludes the auto packages, one a leaf pulls in and ones
//! nothing included needs, but a fleet reads each host's explicit fact,
//! not its `installed_with` or `not_needed` exclusion (spec § 4.4), and
//! runs the context rules again on the merged data. So a fleet merged
//! from hosts with the defaults applied must match one merged from the
//! same hosts without them.
//!
//! The fleet's not-carried list reads the merged evidence of a changed
//! file, so a change one host recorded names its package however the
//! hosts' records differ.
//!
//! Registration's `proxy_port =-1` in `rhsm.conf` is not a changed file
//! when it is the file's only difference from the package. The rpm and
//! config inspectors collect the facts for those tests, so a host and a
//! fleet are checked against what the collector records, not a row
//! written by hand.

use crate::own_base::merge_snapshots;
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::ExecResult;
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{FileOwnershipEntry, PackageEntry, RpmSection, RpmVaEntry};
use inspectah_core::types::system::SourceSystem;
use inspectah_pipeline::defaults::decide_host;
use inspectah_pipeline::render::not_carried::not_carried_packages;
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

fn pkg(name: &str, arch: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        arch: arch.into(),
        source_repo: "appstream".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// A host with an included leaf, an auto package it pulls in, and auto
/// packages nothing pulls in. `extra_leaf` is a leaf only this host has.
fn host(hostname: &str, extra_leaf: &str) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot {
        rpm: Some(RpmSection {
            packages_added: vec![
                pkg("httpd", "x86_64"),
                pkg(extra_leaf, "x86_64"),
                pkg("apr", "x86_64"),
                pkg("firewalld", "noarch"),
                pkg("python3-firewall", "noarch"),
            ],
            leaf_packages: Some(vec!["httpd.x86_64".into(), format!("{extra_leaf}.x86_64")]),
            auto_packages: Some(vec![
                "apr.x86_64".into(),
                "firewalld.noarch".into(),
                "python3-firewall.noarch".into(),
            ]),
            leaf_dep_tree: serde_json::json!({ "httpd.x86_64": ["apr.x86_64"] }),
            ..Default::default()
        }),
        // A baseline, so the classifier sorts the packages into its Site
        // bucket rather than investigate.
        baseline: inspectah_core::baseline::BaselineData {
            image_digest: "sha256:0".into(),
            packages: Default::default(),
            extracted_at: "2026-11-30T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        },
        ..Default::default()
    };
    snap.meta.insert("hostname".into(), hostname.into());
    snap
}

fn packages_added(snap: &InspectionSnapshot) -> &[PackageEntry] {
    &snap.rpm.as_ref().expect("rpm section").packages_added
}

#[test]
fn aggregate_merge_is_the_same_with_or_without_scan_defaults() {
    let raw = vec![host("web1", "mod_ssl"), host("web2", "tmux")];
    let mut defaulted = raw.clone();
    decide_host(&mut defaulted[0]);
    let excluded: Vec<String> = packages_added(&defaulted[0])
        .iter()
        .filter(|p| !p.disposition.is_included())
        .map(|p| format!("{}.{}", p.name, p.arch))
        .collect();
    assert_eq!(
        excluded,
        ["apr.x86_64", "firewalld.noarch", "python3-firewall.noarch"],
        "precondition: the defaults exclude web1's auto packages"
    );

    let (from_raw, _) = merge_snapshots(raw, Some("fleet"), None).expect("raw hosts merge");
    let from_raw = inspectah_pipeline::defaults::decide_fleet(from_raw);
    let (from_defaulted, _) =
        merge_snapshots(defaulted, Some("fleet"), None).expect("defaulted hosts merge");
    let from_defaulted = inspectah_pipeline::defaults::decide_fleet(from_defaulted);

    assert_eq!(packages_added(&from_defaulted), packages_added(&from_raw));
    let dispositions = |snap: &InspectionSnapshot| -> Vec<(String, Disposition)> {
        packages_added(snap)
            .iter()
            .map(|p| (format!("{}.{}", p.name, p.arch), p.disposition.clone()))
            .collect()
    };
    assert_eq!(dispositions(&from_defaulted), dispositions(&from_raw));
    assert!(
        !dispositions(&from_raw).is_empty(),
        "the merge keeps every package"
    );
}

/// The hosts merged and decided as the aggregate command does.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let (merged, _) = merge_snapshots(hosts, Some("fleet"), None).expect("hosts merge");
    inspectah_pipeline::defaults::decide_fleet(merged)
}

/// The fleet's not-carried row for `name`, as `(notable, changed_files)`.
fn notability(fleet: &InspectionSnapshot, name: &str) -> (bool, bool) {
    let list = not_carried_packages(fleet, &Default::default());
    let row = list
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{name} is not carried in the fleet"));
    (row.notable(), row.changed_files)
}

/// Adds an auto package nothing pulls in that owns `paths`.
fn with_auto(snap: &mut InspectionSnapshot, name: &str, paths: &[&str]) {
    let rpm = snap.rpm.as_mut().expect("rpm section");
    rpm.packages_added.push(pkg(name, "x86_64"));
    rpm.auto_packages
        .as_mut()
        .expect("auto packages")
        .push(format!("{name}.x86_64"));
    rpm.file_ownership.push(FileOwnershipEntry {
        package_name: name.into(),
        paths: paths.iter().map(|p| (*p).to_string()).collect(),
    });
}

/// `rpm -Va` flags with the size and digest changed.
const CONTENT_CHANGED: &str = "S.5....T.";

/// The second host's newer `libfoo` ships a file the first host's does
/// not, and that file is the one changed. The merge keeps every path any
/// host's copy owns, so the change finds its owner and the fleet names
/// `libfoo`, although the `rpm -Va` row names no package.
#[test]
fn a_file_only_a_later_hosts_version_owns_makes_its_package_notable() {
    const OLD: &str = "/usr/lib64/libfoo.so.1";
    const NEW: &str = "/usr/lib64/libfoo-new.so";
    let mut web1 = host("web1", "mod_ssl");
    with_auto(&mut web1, "libfoo", &[OLD]);
    let mut web2 = host("web2", "tmux");
    with_auto(&mut web2, "libfoo", &[OLD, NEW]);
    web2.rpm.as_mut().expect("rpm section").rpm_va = vec![RpmVaEntry {
        path: NEW.into(),
        flags: CONTENT_CHANGED.into(),
        package: None,
    }];

    let fleet = fleet(vec![web1, web2]);
    let owned: Vec<&str> = fleet
        .rpm
        .as_ref()
        .expect("rpm section")
        .file_ownership
        .iter()
        .filter(|e| e.package_name == "libfoo")
        .flat_map(|e| e.paths.iter().map(String::as_str))
        .collect();
    assert_eq!(owned, [OLD, NEW], "one entry, every host's paths");

    assert_eq!(notability(&fleet, "libfoo"), (true, true));
}

/// `/etc/vendor.conf` holds the same bytes on both hosts: unowned on the
/// first, which lacks `vendor-plugin`, and that package's changed
/// `%ghost` config on the second. The merged row is the first host's
/// unowned one, and the ownership join still credits the package.
#[test]
fn an_equal_content_config_unowned_on_the_first_host_still_credits_its_owner() {
    const PATH: &str = "/etc/vendor.conf";
    let config = |kind: ConfigFileKind, package: Option<&str>| ConfigSection {
        files: vec![ConfigFileEntry {
            path: PATH.into(),
            kind,
            content: "mode = fast\n".into(),
            package: package.map(str::to_string),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut web1 = host("web1", "mod_ssl");
    web1.config = Some(config(ConfigFileKind::Unowned, None));
    let mut web2 = host("web2", "tmux");
    with_auto(&mut web2, "vendor-plugin", &[PATH]);
    web2.config = Some(config(
        ConfigFileKind::RpmOwnedModified,
        Some("vendor-plugin"),
    ));

    let fleet = fleet(vec![web1, web2]);
    let rows: Vec<(&ConfigFileKind, Option<&str>)> = fleet
        .config
        .as_ref()
        .expect("config section")
        .files
        .iter()
        .filter(|f| f.path == PATH)
        .map(|f| (&f.kind, f.package.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [(&ConfigFileKind::Unowned, None)],
        "precondition: one variant, the first host's row"
    );

    assert_eq!(notability(&fleet, "vendor-plugin"), (true, true));
}

const RHSM_CONF: &str = "/etc/rhsm/rhsm.conf";

/// The owner of [`RHSM_CONF`], an auto package nothing pulls in here.
const RHSM_OWNER: &str = "subscription-manager";

/// A made-up `rhsm.conf` as the package ships it.
const RHSM_PACKAGED: &str = "[server]\nhostname = subscription.example.test\nproxy_port =\n";

/// [`RHSM_PACKAGED`] after registration, and nothing else.
const RHSM_REWRITE_ONLY: &str = "[server]\nhostname = subscription.example.test\nproxy_port =-1\n";

/// [`RHSM_PACKAGED`] after registration, pointed at a Satellite.
const RHSM_REWRITE_AND_SATELLITE: &str =
    "[server]\nhostname = satellite.example.test\nproxy_port =-1\n";

/// What the bulk file-ownership query reports for [`RHSM_CONF`].
#[derive(Clone, Copy, Debug)]
enum RhsmOwnership {
    /// The query succeeds and lists the file under its owner.
    Listed,
    /// The query fails.
    Failed,
    /// The query succeeds but lists only another file of the owner.
    Omitted,
}

/// How the host's `rhsm.conf` is found and verified.
struct RhsmHost {
    /// What the file holds.
    content: &'static str,
    /// The `rpm -Va` flags reported for it.
    flags: &'static str,
    /// Whether the package digest query succeeds.
    digest_query: bool,
    /// A path outside /etc the file is a link to, holding `content`.
    link_to: Option<&'static str>,
    /// What the file-ownership query reports for it.
    ownership: RhsmOwnership,
}

impl RhsmHost {
    fn rewrite(content: &'static str) -> Self {
        RhsmHost {
            content,
            flags: CONTENT_CHANGED,
            digest_query: true,
            link_to: None,
            ownership: RhsmOwnership::Listed,
        }
    }
}

/// The snapshot the rpm and config inspectors collect from `host`, with
/// the executor so a test can check what was read.
fn collect_rhsm(host: &RhsmHost) -> (InspectionSnapshot, MockExecutor) {
    let digest: String = Sha256::digest(RHSM_PACKAGED.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let ok = |stdout: String, exit_code: i32| ExecResult {
        stdout,
        exit_code,
        ..Default::default()
    };
    let mut exec = MockExecutor::new()
        .with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ok(format!("0:{RHSM_OWNER}-1.29.40-1.el9.x86_64\n"), 0),
        )
        .with_command(
            "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]",
            match host.ownership {
                RhsmOwnership::Listed => ok(format!("@@{RHSM_OWNER}\n{RHSM_CONF}\n"), 0),
                RhsmOwnership::Failed => ok(String::new(), 1),
                RhsmOwnership::Omitted => {
                    ok(format!("@@{RHSM_OWNER}\n/etc/rhsm/logging.conf\n"), 0)
                }
            },
        )
        .with_command("rpm -Va", ok(format!("{}  c {RHSM_CONF}\n", host.flags), 1))
        // The file-flags query, so the config section is not degraded.
        .with_command(
            "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]",
            ok(format!("{RHSM_OWNER} c '{RHSM_CONF}'\n"), 0),
        )
        .with_command("dnf history list --reverse", ok(String::new(), 1))
        // The /etc walk finds the file, so a file the rpm records do not
        // account for would be collected as unowned.
        .with_dir("/etc", vec!["rhsm"])
        .with_dir("/etc/rhsm", vec!["rhsm.conf"]);
    if host.digest_query {
        exec = exec.with_command(
            &format!("rpm -qf --queryformat [%{{FILENAMES}}\\t%{{FILEDIGESTS}}\\n] {RHSM_CONF}"),
            ok(format!("{RHSM_CONF}\t{digest}\n"), 0),
        );
    }
    exec = match host.link_to {
        // The mock's `file_exists` does not follow links, so the link's
        // own path is registered as well, as a real host's existence
        // check through the link would find it. Its kind is still the
        // link's, which is what admission checks.
        Some(target) => exec
            .with_link(RHSM_CONF, target)
            .with_file(RHSM_CONF, host.content)
            .with_file(target, host.content),
        None => exec.with_file(RHSM_CONF, host.content),
    };
    let source = SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.6".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    };
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
    ];
    let collected = inspectah_pipeline::collect::collect(
        &source,
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &inspectah_core::test_support::test_base(),
        &NullProgress,
        &AtomicBool::new(false),
    );
    (collected.state.snapshot, exec)
}

/// [`host`] with [`RHSM_OWNER`] as an auto package, and the `rpm -Va`
/// rows and config rows collected from `rhsm`.
fn rhsm_host(hostname: &str, extra_leaf: &str, rhsm: &RhsmHost) -> InspectionSnapshot {
    let (collected, _) = collect_rhsm(rhsm);
    let collected_rpm = collected.rpm.expect("rpm section collected");
    assert!(collected_rpm.rpm_va_complete, "precondition: rpm -Va ran");
    let mut snap = host(hostname, extra_leaf);
    with_auto(&mut snap, RHSM_OWNER, &[RHSM_CONF]);
    let rpm = snap.rpm.as_mut().expect("rpm section");
    rpm.rpm_va = collected_rpm.rpm_va;
    rpm.rpm_va_complete = true;
    snap.config = collected.config;
    snap
}

/// Whether `snap` records `rhsm.conf` as changed: as an `rpm -Va` row and
/// as a config row. Both or neither, so the two records never disagree.
fn rhsm_recorded(snap: &InspectionSnapshot) -> bool {
    let va = snap
        .rpm
        .iter()
        .flat_map(|rpm| &rpm.rpm_va)
        .any(|va| va.path == RHSM_CONF);
    let config = snap
        .config
        .iter()
        .flat_map(|config| &config.files)
        .any(|f| f.path == RHSM_CONF);
    assert_eq!(va, config, "the rpm -Va row and the config row agree");
    va
}

/// One host's not-carried row for [`RHSM_OWNER`]: whether it is listed
/// as having changed files.
fn host_changed_files(mut snap: InspectionSnapshot) -> bool {
    decide_host(&mut snap);
    not_carried_packages(&snap, &Default::default())
        .iter()
        .find(|p| p.name == RHSM_OWNER)
        .unwrap_or_else(|| panic!("{RHSM_OWNER} is not carried"))
        .changed_files
}

/// On one host, registration's rewrite alone is no changed file; with
/// any other change to the file, a flag the rewrite does not set, or a
/// digest that could not be read, the file is changed as before.
#[test]
fn registration_rewrite_alone_is_no_changed_file_on_a_host() {
    let cases = [
        ("rewrite only", RhsmHost::rewrite(RHSM_REWRITE_ONLY), false),
        (
            "rewrite and a Satellite hostname",
            RhsmHost::rewrite(RHSM_REWRITE_AND_SATELLITE),
            true,
        ),
        (
            "rewrite and an owner change",
            RhsmHost {
                flags: "S.5..U.T.",
                ..RhsmHost::rewrite(RHSM_REWRITE_ONLY)
            },
            true,
        ),
        (
            "digest query fails",
            RhsmHost {
                digest_query: false,
                ..RhsmHost::rewrite(RHSM_REWRITE_ONLY)
            },
            true,
        ),
    ];
    for (name, rhsm, changed) in cases {
        let snap = rhsm_host("web1", "mod_ssl", &rhsm);
        assert_eq!(rhsm_recorded(&snap), changed, "{name}: recorded");
        assert_eq!(host_changed_files(snap), changed, "{name}: listed");
    }
}

/// An `rhsm.conf` that is a link out of /etc is not opened to check the
/// rewrite: its row stays, and the config section warns that the link
/// was not read, as for any other such link.
#[test]
fn a_linked_rhsm_conf_outside_etc_is_not_read() {
    const OUTSIDE: &str = "/opt/rhsm/rhsm.conf";
    let (snap, exec) = collect_rhsm(&RhsmHost {
        link_to: Some(OUTSIDE),
        ..RhsmHost::rewrite(RHSM_REWRITE_ONLY)
    });
    assert!(
        snap.rpm
            .iter()
            .flat_map(|rpm| &rpm.rpm_va)
            .any(|va| va.path == RHSM_CONF),
        "the rpm -Va row stays"
    );
    assert!(
        snap.warnings.iter().any(|w| w
            .message
            .starts_with(&format!("{RHSM_CONF} is a symbolic link to {OUTSIDE}, "))),
        "the link warning stays: {:?}",
        snap.warnings
    );
    assert!(!exec.was_read(RHSM_CONF), "the link is not read");
    assert!(!exec.was_read(OUTSIDE), "its target is not read");
}

/// In a fleet, a host with only the rewrite neither adds a changed file
/// nor hides another host's real change.
#[test]
fn registration_rewrite_alone_is_no_changed_file_in_a_fleet() {
    let rewrite_only = || RhsmHost::rewrite(RHSM_REWRITE_ONLY);

    let mixed = fleet(vec![
        rhsm_host("web1", "mod_ssl", &rewrite_only()),
        rhsm_host(
            "web2",
            "tmux",
            &RhsmHost::rewrite(RHSM_REWRITE_AND_SATELLITE),
        ),
    ]);
    assert!(rhsm_recorded(&mixed), "the real change is kept");
    let contents: Vec<&str> = mixed
        .config
        .iter()
        .flat_map(|config| &config.files)
        .filter(|f| f.path == RHSM_CONF)
        .map(|f| f.content.as_str())
        .collect();
    assert_eq!(contents, [RHSM_REWRITE_AND_SATELLITE]);
    assert_eq!(notability(&mixed, RHSM_OWNER), (true, true));

    let clean = fleet(vec![
        rhsm_host("web1", "mod_ssl", &rewrite_only()),
        rhsm_host("web2", "tmux", &rewrite_only()),
    ]);
    assert!(!rhsm_recorded(&clean), "no host recorded a change");
    assert_eq!(notability(&clean, RHSM_OWNER), (false, false));
}

/// When file ownership does not list `rhsm.conf`, because the query
/// failed or left it out, the /etc walk would collect the file as
/// unowned if its row were dropped. The row stays, so the file stays a
/// modified package file and is not carried as an unowned one.
#[test]
fn an_unlisted_rhsm_conf_keeps_its_row() {
    for ownership in [RhsmOwnership::Failed, RhsmOwnership::Omitted] {
        let (snap, _) = collect_rhsm(&RhsmHost {
            ownership,
            ..RhsmHost::rewrite(RHSM_REWRITE_ONLY)
        });
        assert!(
            snap.rpm
                .iter()
                .flat_map(|rpm| &rpm.rpm_va)
                .any(|va| va.path == RHSM_CONF),
            "{ownership:?}: the rpm -Va row stays"
        );
        let kinds: Vec<&ConfigFileKind> = snap
            .config
            .iter()
            .flat_map(|config| &config.files)
            .filter(|f| f.path == RHSM_CONF)
            .map(|f| &f.kind)
            .collect();
        assert_eq!(
            kinds,
            [&ConfigFileKind::RpmOwnedModified],
            "{ownership:?}: one config row, as a modified package file"
        );
    }
}
