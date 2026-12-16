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

use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::rpm::{FileOwnershipEntry, PackageEntry, RpmSection, RpmVaEntry};
use inspectah_pipeline::defaults::decide_host;
use inspectah_pipeline::render::not_carried::not_carried_packages;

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
        baseline: Some(inspectah_core::baseline::BaselineData {
            image_digest: "sha256:0".into(),
            packages: Default::default(),
            extracted_at: "2026-11-30T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        }),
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
