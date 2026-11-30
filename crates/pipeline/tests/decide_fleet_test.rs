//! `decide_fleet` over the merge's facts: the tallies the merge records,
//! and the merge's former include decisions, which moved here unchanged
//! when the merge stopped deciding.

use inspectah_core::aggregate::{
    Contribution, HostContribution, ItemKey, RowKind, merge_snapshots,
};
use inspectah_core::defaults::reasons::{DefaultReason, NeedsReviewCause};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::{AggregatePrevalence, ReasonHosts};
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::nonrpm::{
    NonRpmItem, NonRpmSoftwareSection, UnmanagedFile, UnmanagedFileSection,
};
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
use inspectah_core::types::selinux::{
    FcontextFileType, FcontextRule, SelinuxContext, SelinuxSection,
};
use inspectah_core::types::units::{
    CarriedUnit, DefaultTarget, PresetDefault, TargetUnit, UnitFragment, UnitName, UnitSection,
    UnitState, UnitStateChange, UnitSubject,
};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use inspectah_pipeline::defaults::decide_fleet;

/// A host snapshot that passes aggregate validation.
fn host(name: &str) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot
        .meta
        .insert("hostname".into(), serde_json::json!(name));
    snapshot.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snapshot
}

/// The aggregate of `hosts`: merged, then decided.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    decide_fleet(facts)
}

/// The aggregate of one host per section, named `names` in order, each
/// section placed on its host by `put`.
fn fleet_of<S>(
    names: &[&str],
    sections: Vec<Option<S>>,
    put: impl Fn(&mut InspectionSnapshot, Option<S>),
) -> InspectionSnapshot {
    assert_eq!(names.len(), sections.len());
    fleet(
        names
            .iter()
            .zip(sections)
            .map(|(name, section)| {
                let mut snapshot = host(name);
                put(&mut snapshot, section);
                snapshot
            })
            .collect(),
    )
}

/// A snapshot written and read back, as a host tarball carries it.
fn written_and_read(snapshot: &InspectionSnapshot) -> InspectionSnapshot {
    let json = snapshot.to_validated_json().expect("the host writes");
    InspectionSnapshot::load(&json).expect("the host reads back")
}

const APP_CONF: &str = "/etc/app/app.conf";

fn app_conf(disposition: Disposition) -> ConfigSection {
    ConfigSection {
        files: vec![ConfigFileEntry {
            path: APP_CONF.into(),
            content: "workers=4\n".into(),
            disposition,
            ..Default::default()
        }],
        withheld: Vec::new(),
    }
}

fn package(name: &str, disposition: Disposition) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        disposition,
        ..Default::default()
    }
}

/// Four hosts, written and read back, that decided one config file and one
/// package differently. The merged rows' prevalence records how many hosts
/// included each (an untouched include and an edited include), how many of
/// those were edits, how many made no decision (an informational row), and
/// the hosts per exclusion reason in host order. An edited exclusion and a
/// context reason record no reason.
#[test]
fn prevalence_tallies_from_serialized_hosts() {
    let leftover = DefaultReason::RemovedPackageLeftover {
        package: "oldapp".into(),
    };
    let needs_review = DefaultReason::NeedsReview {
        cause: NeedsReviewCause::NoBaseline,
    };
    let hosts: Vec<(&str, Disposition, Disposition)> = vec![
        ("host-a", Disposition::included(), Disposition::included()),
        (
            "host-b",
            Disposition::excluded().with_edit(true),
            Disposition::decided(false, Some(DefaultReason::InstallerDefault)),
        ),
        (
            "host-c",
            Disposition::informational(),
            Disposition::decided(false, Some(DefaultReason::InstallerDefault)),
        ),
        (
            "host-d",
            Disposition::decided(false, Some(leftover.clone())),
            Disposition::decided(false, Some(needs_review.clone())),
        ),
        (
            "host-e",
            Disposition::included().with_edit(false),
            Disposition::decided(false, Some(DefaultReason::NotNeeded)),
        ),
    ];
    let hosts: Vec<InspectionSnapshot> = hosts
        .into_iter()
        .map(|(name, config, pkg)| {
            let mut snapshot = host(name);
            snapshot.config = Some(app_conf(config));
            snapshot.rpm = Some(RpmSection {
                packages_added: vec![package("httpd", pkg)],
                ..Default::default()
            });
            written_and_read(&snapshot)
        })
        .collect();

    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let config_key = ItemKey {
        kind: RowKind::ConfigFile,
        key: APP_CONF.into(),
    };
    let by_host = |c: &[HostContribution]| -> Vec<(String, Contribution)> {
        c.iter()
            .map(|c| (c.host.clone(), c.contribution.clone()))
            .collect()
    };
    assert_eq!(
        by_host(facts.contributions(&config_key)),
        vec![
            ("host-a".into(), Contribution::Included),
            ("host-b".into(), Contribution::Edited { include: true }),
            ("host-c".into(), Contribution::NoDecision),
            (
                "host-d".into(),
                Contribution::Excluded {
                    reason: leftover.clone()
                }
            ),
            ("host-e".into(), Contribution::Edited { include: false }),
        ]
    );

    let aggregate = written_and_read(&decide_fleet(facts));
    let config_prevalence = aggregate.config.as_ref().unwrap().files[0]
        .aggregate
        .clone()
        .unwrap();
    assert_eq!(
        tallies(&config_prevalence),
        (2, 1, 1, None, vec![reason_hosts(leftover, &["host-d"])]),
    );
    let package_prevalence = aggregate.rpm.as_ref().unwrap().packages_added[0]
        .aggregate
        .clone()
        .unwrap();
    assert_eq!(
        tallies(&package_prevalence),
        (
            2,
            0,
            0,
            None,
            vec![
                reason_hosts(DefaultReason::InstallerDefault, &["host-b", "host-c"]),
                reason_hosts(needs_review, &["host-d"]),
            ]
        ),
        "`not_needed` is a context reason: host-e contributes an include"
    );
}

/// A prevalence's tallies: included-on, edited-on, no-decision,
/// explicit-on and the hosts per reason.
type Tallies = (u32, u32, u32, Option<u32>, Vec<ReasonHosts>);

fn tallies(p: &AggregatePrevalence) -> Tallies {
    (
        p.included_on,
        p.edited_on,
        p.no_decision,
        p.explicit_on,
        p.reasons.clone(),
    )
}

fn reason_hosts(reason: DefaultReason, hosts: &[&str]) -> ReasonHosts {
    ReasonHosts {
        reason,
        hosts: hosts.iter().map(|h| (*h).to_string()).collect(),
    }
}

/// A locked row and a machine-state row are decided before host agreement:
/// they contribute neither an include nor a reason.
#[test]
fn locked_and_machine_state_rows_are_final() {
    use inspectah_core::defaults::reasons::LockReason;
    assert_eq!(
        Contribution::of(&Disposition::Locked {
            reason: LockReason::IncompatibleService
        }),
        Contribution::Final
    );
    let member = inspectah_core::types::machine_state::CarriableMember::Hostname;
    assert_eq!(
        Contribution::of(&Disposition::Decided {
            include: true,
            reason: Some(DefaultReason::MachineState { member }),
            edited: true,
        }),
        Contribution::Final
    );
}

/// The merge records each host's kernel command line and active tuned
/// profile in host order; a host with no kernel and boot section has none.
#[test]
fn host_kernel_facts_in_host_order() {
    let kernel = |cmdline: &str, tuned: &str| KernelBootSection {
        cmdline: cmdline.into(),
        tuned_active: tuned.into(),
        ..Default::default()
    };
    let mut b = host("host-b");
    b.kernel_boot = Some(kernel("ro quiet", "balanced"));
    let mut a = host("host-a");
    a.kernel_boot = Some(kernel("ro nomodeset", ""));
    let (facts, _) =
        merge_snapshots(vec![b, host("host-c"), a], None, None).expect("the hosts merge");
    assert_eq!(
        facts.host_cmdlines(),
        [
            ("host-a".to_string(), "ro nomodeset".to_string()),
            ("host-b".to_string(), "ro quiet".to_string()),
        ]
    );
    assert_eq!(
        facts.host_tuned_profiles(),
        [
            ("host-a".to_string(), String::new()),
            ("host-b".to_string(), "balanced".to_string()),
        ]
    );
}

// ---------------------------------------------------------------------------
// The merge's former decisions, moved to `decide_fleet` unchanged
// ---------------------------------------------------------------------------

fn put_containers(s: &mut InspectionSnapshot, section: Option<ContainerSection>) {
    s.containers = section;
}

fn quadlet_hosts(on: usize, of: usize) -> Vec<Option<ContainerSection>> {
    (0..of)
        .map(|i| {
            Some(ContainerSection {
                quadlet_units: if i < on {
                    vec![QuadletUnit {
                        name: "myapp.container".into(),
                        ..Default::default()
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            })
        })
        .collect()
}

#[test]
fn non_universal_quadlet_excluded() {
    let merged = fleet_of(
        &["host-a", "host-b", "host-c"],
        quadlet_hosts(2, 3),
        put_containers,
    );
    let q = &merged.containers.unwrap().quadlet_units[0];
    let agg = q.aggregate.as_ref().expect("should have aggregate data");
    assert_eq!((agg.count, agg.total), (2, 3));
    assert!(
        !q.disposition.is_included(),
        "non-universal quadlet must have include=false"
    );
}

#[test]
fn universal_quadlet_included() {
    let merged = fleet_of(
        &["host-a", "host-b", "host-c"],
        quadlet_hosts(3, 3),
        put_containers,
    );
    let q = &merged.containers.unwrap().quadlet_units[0];
    assert!(
        q.disposition.is_included(),
        "universal quadlet must have include=true"
    );
}

fn tuned_fleet(profiles: &[&str]) -> Disposition {
    let names: Vec<String> = (0..profiles.len())
        .map(|i| format!("host-{}", (b'a' + i as u8) as char))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let sections = profiles
        .iter()
        .map(|p| {
            Some(KernelBootSection {
                tuned_active: (*p).into(),
                ..Default::default()
            })
        })
        .collect();
    fleet_of(&names, sections, |s, k| s.kernel_boot = k)
        .kernel_boot
        .unwrap()
        .tuned_disposition
}

#[test]
fn tuned_universal_stock_excluded() {
    assert!(
        !tuned_fleet(&["virtual-guest", "virtual-guest", "virtual-guest"]).is_included(),
        "stock tuned profile must be excluded even when universal"
    );
}

#[test]
fn tuned_universal_custom_included() {
    assert!(
        tuned_fleet(&[
            "my-custom-profile",
            "my-custom-profile",
            "my-custom-profile"
        ])
        .is_included(),
        "custom tuned profile universal across all hosts must be included"
    );
}

#[test]
fn tuned_non_universal_custom_excluded() {
    assert!(
        !tuned_fleet(&[
            "my-custom-profile",
            "my-custom-profile",
            "throughput-performance"
        ])
        .is_included(),
        "non-universal custom tuned profile must be excluded"
    );
}

fn put_rpm(s: &mut InspectionSnapshot, section: Option<RpmSection>) {
    s.rpm = section;
}

fn httpd_hosts(on: usize, of: usize) -> Vec<Option<RpmSection>> {
    (0..of)
        .map(|i| {
            Some(RpmSection {
                packages_added: if i < on {
                    vec![PackageEntry {
                        name: "httpd".into(),
                        arch: "x86_64".into(),
                        ..Default::default()
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            })
        })
        .collect()
}

#[test]
fn narrowing_excludes_a_non_universal_package() {
    let merged = fleet_of(&["host-a", "host-b", "host-c"], httpd_hosts(2, 3), put_rpm);
    let pkg = &merged.rpm.unwrap().packages_added[0];
    assert!(
        !pkg.disposition.is_included(),
        "non-universal package must have include=false after narrowing"
    );
    assert_eq!(pkg.aggregate.as_ref().unwrap().count, 2);
}

#[test]
fn narrowing_keeps_a_universal_package_included() {
    let merged = fleet_of(&["host-a", "host-b"], httpd_hosts(2, 2), put_rpm);
    let pkg = &merged.rpm.unwrap().packages_added[0];
    assert!(pkg.disposition.is_included());
}

fn leaf_section(pkgs: &[&str], leaves: Option<&[&str]>) -> Option<RpmSection> {
    Some(RpmSection {
        packages_added: pkgs
            .iter()
            .map(|name| package(name, Disposition::included()))
            .collect(),
        leaf_packages: leaves.map(|l| l.iter().map(|p| format!("{p}.x86_64")).collect()),
        leaf_dep_tree: serde_json::json!({}),
        ..Default::default()
    })
}

/// Three authoritative hosts: a universal leaf is included, a leaf on two
/// of three is kept and excluded, a package that is a leaf nowhere is
/// filtered out.
#[test]
fn leaf_filter_preserves_partial_packages_with_include_false() {
    let merged = fleet_of(
        &["host-a", "host-b", "host-c"],
        vec![
            leaf_section(&["vim", "htop", "glibc"], Some(&["vim", "htop"])),
            leaf_section(&["vim", "htop", "glibc"], Some(&["vim", "htop"])),
            leaf_section(&["vim", "glibc"], Some(&["vim"])),
        ],
        put_rpm,
    );
    let rpm = merged.rpm.unwrap();
    let find = |name: &str| rpm.packages_added.iter().find(|p| p.name == name);
    let vim = find("vim").expect("vim should survive leaf filter");
    assert!(vim.disposition.is_included(), "universal leaf vim");
    assert_eq!(vim.aggregate.as_ref().unwrap().count, 3);
    let htop = find("htop").expect("partial leaf htop survives the leaf filter");
    assert!(!htop.disposition.is_included(), "partial leaf htop");
    assert_eq!(htop.aggregate.as_ref().unwrap().count, 2);
    assert!(find("glibc").is_none(), "glibc is a leaf nowhere");
}

/// A package absent from one host is not in the leaf intersection, and
/// stays excluded; the intersection leaf is included.
#[test]
fn leaf_intersection_host_absent_package() {
    let merged = fleet_of(
        &["host-a", "host-b"],
        vec![
            leaf_section(&["git", "vim"], Some(&["git", "vim"])),
            leaf_section(&["vim"], Some(&["vim"])),
        ],
        put_rpm,
    );
    let rpm = merged.rpm.unwrap();
    assert_eq!(rpm.leaf_packages, Some(vec!["vim.x86_64".into()]));
    let find = |name: &str| rpm.packages_added.iter().find(|p| p.name == name).unwrap();
    assert!(find("vim").disposition.is_included(), "intersection leaf");
    assert!(!find("git").disposition.is_included(), "partial leaf");
}

/// A host with no leaf data counts toward the total, so the only leaf of
/// the authoritative host is on one of two hosts; it is in the
/// intersection and included all the same.
#[test]
fn leaf_survivor_not_suppressed_by_non_universal_narrowing() {
    let merged = fleet_of(
        &["alpha", "beta"],
        vec![
            leaf_section(&["vim"], Some(&["vim"])),
            leaf_section(&[], None),
        ],
        put_rpm,
    );
    let rpm = merged.rpm.unwrap();
    assert_eq!(rpm.packages_added.len(), 1);
    assert!(
        rpm.packages_added[0].disposition.is_included(),
        "leaf intersection survivor must have include=true despite non-universal narrowing"
    );
}

/// A key is left to the base image in an aggregate only when every host
/// that has it left it there. One host that carries it makes the fleet
/// carry it.
#[test]
fn a_key_is_left_to_the_base_only_when_every_host_does() {
    const KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release";
    let section = |shipped: bool| {
        Some(RpmSection {
            repo_files: vec![RepoFile {
                path: "/etc/yum.repos.d/r.repo".into(),
                content: format!("[r]\nbaseurl=https://example.invalid/r\ngpgkey=file://{KEY}\n"),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            gpg_keys: vec![RepoFile {
                path: KEY.into(),
                content: "-----BEGIN PGP PUBLIC KEY BLOCK-----\nrh\n".into(),
                disposition: Disposition::from_bool(!shipped),
                shipped_by_base: shipped.then(|| "redhat-release".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        })
    };
    let cases = [
        (
            "both hosts leave it",
            [true, true],
            Some("redhat-release"),
            false,
        ),
        ("one host carries it", [true, false], None, true),
        ("both hosts carry it", [false, false], None, true),
    ];
    for (name, shipped, expect_shipped, expect_included) in cases {
        let merged = fleet_of(
            &["a", "b"],
            shipped.iter().map(|&s| section(s)).collect(),
            put_rpm,
        );
        let rpm = merged.rpm.unwrap();
        assert_eq!(rpm.gpg_keys.len(), 1, "{name}");
        let key = &rpm.gpg_keys[0];
        assert_eq!(key.shipped_by_base.as_deref(), expect_shipped, "{name}");
        assert_eq!(key.disposition.is_included(), expect_included, "{name}");
    }
}

fn put_config(s: &mut InspectionSnapshot, section: Option<ConfigSection>) {
    s.config = section;
}

fn conf(content: Option<&str>) -> Option<ConfigSection> {
    let entry = match content {
        Some(content) => ConfigFileEntry {
            path: "/etc/foo.conf".into(),
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        },
        None => ConfigFileEntry {
            path: "/etc/foo.conf".into(),
            disposition: Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "the file could not be read",
                )),
            },
            ..Default::default()
        },
    };
    Some(ConfigSection {
        files: vec![entry],
        withheld: Vec::new(),
    })
}

/// Each variant is on one of two hosts, so every variant is excluded.
#[test]
fn every_non_universal_variant_is_excluded() {
    let merged = fleet_of(
        &["h1", "h2"],
        vec![conf(Some("aaa")), conf(Some("bbb"))],
        put_config,
    );
    let files = merged.config.unwrap().files;
    assert_eq!(files.len(), 2);
    for item in &files {
        assert!(
            !item.disposition.is_included(),
            "non-universal variant (1/2 hosts) must have include=false"
        );
    }
}

/// A host that could not read a file keeps every captured variant from
/// reaching every host, so nothing is included, in either host order.
#[test]
fn an_uncaptured_config_leaves_nothing_included() {
    for names in [
        ["web-01", "web-02", "web-03"],
        ["web-03", "web-02", "web-01"],
    ] {
        let merged = fleet_of(
            &names,
            vec![conf(Some("a=1\n")), conf(Some("a=1\n")), conf(None)],
            put_config,
        );
        let files = merged.config.unwrap().files;
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(
            files.iter().all(|e| !e.disposition.is_included()),
            "no host's copy reached every host: {files:?}"
        );
    }
}

fn put_nonrpm(s: &mut InspectionSnapshot, section: Option<NonRpmSoftwareSection>) {
    s.non_rpm_software = section;
}

fn venv(on: bool) -> Option<NonRpmSoftwareSection> {
    Some(NonRpmSoftwareSection {
        items: if on {
            vec![NonRpmItem {
                name: "myapp-venv".to_string(),
                path: "/opt/myapp/venv".to_string(),
                method: "venv".to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            }]
        } else {
            Vec::new()
        },
        env_files: vec![],
    })
}

#[test]
fn nonrpm_universal_included_partial_excluded() {
    let all = fleet_of(
        &["host-a", "host-b"],
        vec![venv(true), venv(true)],
        put_nonrpm,
    );
    assert!(
        all.non_rpm_software.unwrap().items[0]
            .disposition
            .is_included(),
        "100% prevalence should default to include: true"
    );
    let partial = fleet_of(
        &["host-a", "host-b"],
        vec![venv(true), venv(false)],
        put_nonrpm,
    );
    let item = &partial.non_rpm_software.unwrap().items[0];
    let agg = item.aggregate.as_ref().unwrap();
    assert_eq!((agg.count, agg.total), (1, 2));
    assert!(
        !item.disposition.is_included(),
        "partial prevalence should default to include: false"
    );
}

fn put_unmanaged(s: &mut InspectionSnapshot, section: Option<UnmanagedFileSection>) {
    s.unmanaged_files = section;
}

fn server(hash: Option<&str>) -> Option<UnmanagedFileSection> {
    Some(UnmanagedFileSection {
        items: hash
            .map(|hash| UnmanagedFile {
                path: "/opt/app/server".to_string(),
                size: 10_000,
                content_hash: hash.to_string(),
                disposition: Disposition::included(),
                ..Default::default()
            })
            .into_iter()
            .collect(),
        total_count: usize::from(hash.is_some()),
        ..Default::default()
    })
}

#[test]
fn unmanaged_universal_included_partial_excluded() {
    let all = fleet_of(
        &["host-a", "host-b"],
        vec![server(Some("")), server(Some(""))],
        put_unmanaged,
    );
    assert!(
        all.unmanaged_files.unwrap().items[0]
            .disposition
            .is_included(),
        "100% prevalence should default to include: true"
    );
    let partial = fleet_of(
        &["host-a", "host-b"],
        vec![server(Some("")), server(None)],
        put_unmanaged,
    );
    let file = &partial.unmanaged_files.unwrap().items[0];
    assert_eq!(file.aggregate.as_ref().unwrap().count, 1);
    assert!(
        !file.disposition.is_included(),
        "partial prevalence should default to include: false"
    );
}

/// A host whose row ships no bytes beside one that does: neither entry is
/// on every host, so neither is included, in either host order.
#[test]
fn an_unmanaged_file_without_a_digest_leaves_nothing_included() {
    for hashes in [["aaa111", ""], ["", "aaa111"]] {
        let merged = fleet_of(
            &["host-a", "host-b"],
            hashes.iter().map(|h| server(Some(h))).collect(),
            put_unmanaged,
        );
        let items = merged.unmanaged_files.unwrap().items;
        assert_eq!(items.len(), 2, "{items:#?}");
        assert!(items.iter().all(|f| !f.disposition.is_included()));
    }
}

fn unit_name(name: &str) -> UnitName {
    name.to_owned().try_into().expect("a unit name")
}

fn carried_unit(name: &str) -> CarriedUnit {
    let fragment = UnitFragment::Vendor {
        file: unit_name(name),
        owning_package: None,
    };
    CarriedUnit::try_from(UnitSubject::new(unit_name(name), fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

/// A runtime updater each host excluded comes out excluded with its
/// reason and not locked. Control: an ordinary unit every host excluded
/// merges included, as every universal merged row does.
#[test]
fn a_runtime_updater_excluded_on_every_host_merges_excluded() {
    let make_sc = |unit: &str| {
        let mut change = UnitStateChange::new(
            carried_unit(unit),
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )
        .unwrap();
        change.disposition = Disposition::excluded();
        change
    };
    let section = || {
        Some(UnitSection {
            state_changes: vec![make_sc("dnf-automatic.timer"), make_sc("httpd.service")],
            ..Default::default()
        })
    };
    let merged = fleet_of(&["h1", "h2"], vec![section(), section()], |s, u| {
        s.units = u
    });
    let units = merged.units.unwrap();
    let row = |unit: &str| {
        units
            .state_changes
            .iter()
            .find(|c| c.unit().name().as_str() == unit)
            .unwrap_or_else(|| panic!("no merged row for {unit}"))
    };
    let updater = row("dnf-automatic.timer");
    assert_eq!(
        updater.disposition,
        Disposition::decided(false, Some(DefaultReason::RuntimeUpdater)),
        "{updater:?}"
    );
    assert_eq!(updater.aggregate.as_ref().map(|a| a.count), Some(2));
    assert!(row("httpd.service").disposition.is_included());
}

fn target_section(name: Option<&str>) -> Option<UnitSection> {
    Some(UnitSection {
        default_target: name.map(|name| DefaultTarget {
            target: TargetUnit::try_from(
                UnitSubject::new(
                    unit_name(name),
                    UnitFragment::Vendor {
                        file: unit_name(name),
                        owning_package: Some("systemd".into()),
                    },
                )
                .expect("file is the unit"),
            )
            .expect("a target"),
            disposition: Disposition::included(),
            aggregate: None,
            values: None,
        }),
        ..Default::default()
    })
}

/// The default target is excluded unless every host sets it.
#[test]
fn the_default_target_is_included_only_when_every_host_sets_it() {
    let included = |names: &[Option<&str>]| {
        let hosts: Vec<String> = (1..=names.len()).map(|i| format!("h{i}")).collect();
        let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
        fleet_of(
            &hosts,
            names.iter().map(|n| target_section(*n)).collect(),
            |s, u| s.units = u,
        )
        .units
        .unwrap()
        .default_target
        .map(|t| t.disposition.is_included())
    };
    assert_eq!(
        included(&[
            Some("multi-user.target"),
            Some("graphical.target"),
            Some("graphical.target"),
        ]),
        Some(false)
    );
    assert_eq!(
        included(&[Some("graphical.target"), Some("graphical.target")]),
        Some(true)
    );
    assert_eq!(
        included(&[Some("multi-user.target"), Some("graphical.target")]),
        Some(false)
    );
    assert_eq!(included(&[Some("graphical.target"), None]), Some(false));
    assert_eq!(included(&[None, None]), None);
}

fn label(spec: &str, type_: &str) -> FcontextRule {
    FcontextRule::Label {
        spec: spec.into(),
        file_type: FcontextFileType::All,
        context: SelinuxContext {
            user: "system_u".into(),
            role: "object_r".into(),
            type_: type_.into(),
            level: Some("s0".into()),
        },
        disposition: Disposition::included(),
        aggregate: None,
        values: None,
    }
}

fn fcontext_included(rule: &FcontextRule) -> bool {
    match rule {
        FcontextRule::Label { disposition, .. } | FcontextRule::Unlabel { disposition, .. } => {
            disposition.is_included()
        }
        other => panic!("expected Label or Unlabel, got {other:?}"),
    }
}

fn put_selinux(s: &mut InspectionSnapshot, section: Option<SelinuxSection>) {
    s.selinux = section;
}

/// A file-context rule on one of two hosts is excluded, and so is one
/// every host carries under differing content: an included rule renders
/// as an active `semanage fcontext -a` and would impose one host's label
/// on the other.
#[test]
fn fcontext_rules_are_included_only_when_every_host_has_the_same_rule() {
    let h1_shared = label("/opt/shared", "y1_t");
    let mut h2_shared = label("/opt/shared", "y2_t");
    if let FcontextRule::Label { disposition, .. } = &mut h2_shared {
        *disposition = Disposition::excluded();
    }
    let merged = fleet_of(
        &["h1", "h2"],
        vec![
            Some(SelinuxSection {
                fcontext_rules: vec![label("/opt/a", "httpd_sys_content_t"), h1_shared],
                ..Default::default()
            }),
            Some(SelinuxSection {
                fcontext_rules: vec![h2_shared, label("/opt/c", "httpd_sys_content_t")],
                ..Default::default()
            }),
        ],
        put_selinux,
    );
    let rules = merged.selinux.unwrap().fcontext_rules;
    assert_eq!(rules.len(), 3);
    assert!(rules.iter().all(|r| !fcontext_included(r)), "{rules:#?}");

    // Label and Unlabel of one key are one entry, and disagree.
    let merged = fleet_of(
        &["h1", "h2"],
        vec![
            Some(SelinuxSection {
                fcontext_rules: vec![label("/opt/x", "httpd_sys_content_t")],
                ..Default::default()
            }),
            Some(SelinuxSection {
                fcontext_rules: vec![FcontextRule::Unlabel {
                    spec: "/opt/x".into(),
                    file_type: FcontextFileType::All,
                    disposition: Disposition::included(),
                    aggregate: None,
                    values: None,
                }],
                ..Default::default()
            }),
        ],
        put_selinux,
    );
    let rules = merged.selinux.unwrap().fcontext_rules;
    assert_eq!(rules.len(), 1);
    assert!(!fcontext_included(&rules[0]));

    // Control: the same rule on every host is included.
    let merged = fleet_of(
        &["h1", "h2"],
        vec![
            Some(SelinuxSection {
                fcontext_rules: vec![label("/opt/x", "httpd_sys_content_t")],
                ..Default::default()
            }),
            Some(SelinuxSection {
                fcontext_rules: vec![label("/opt/x", "httpd_sys_content_t")],
                ..Default::default()
            }),
        ],
        put_selinux,
    );
    assert!(fcontext_included(
        &merged.selinux.unwrap().fcontext_rules[0]
    ));
}

/// The default target and a file-context rule are merged outside the
/// generic engine, and their prevalence records the same tallies: three
/// hosts set the same target and the same rule, one untouched, one by an
/// edit and one informational, each written and read back.
#[test]
fn own_merger_tallies_from_serialized_hosts() {
    let dispositions = [
        ("host-a", Disposition::included()),
        ("host-b", Disposition::excluded().with_edit(true)),
        ("host-c", Disposition::informational()),
    ];
    let hosts: Vec<InspectionSnapshot> = dispositions
        .iter()
        .map(|(name, disposition)| {
            let mut snapshot = host(name);
            let mut units = target_section(Some("graphical.target")).unwrap();
            units.default_target.as_mut().unwrap().disposition = disposition.clone();
            snapshot.units = Some(units);
            let mut rule = label("/opt/x", "httpd_sys_content_t");
            if let FcontextRule::Label { disposition: d, .. } = &mut rule {
                *d = disposition.clone();
            }
            snapshot.selinux = Some(SelinuxSection {
                fcontext_rules: vec![rule],
                ..Default::default()
            });
            written_and_read(&snapshot)
        })
        .collect();

    let (facts, _) = merge_snapshots(hosts, None, None).expect("the hosts merge");
    let target_key = ItemKey {
        kind: RowKind::DefaultTarget,
        key: "graphical.target".into(),
    };
    assert_eq!(
        facts
            .contributions(&target_key)
            .iter()
            .map(|c| c.contribution.clone())
            .collect::<Vec<_>>(),
        vec![
            Contribution::Included,
            Contribution::Edited { include: true },
            Contribution::NoDecision,
        ]
    );

    let aggregate = written_and_read(&decide_fleet(facts));
    let target = aggregate.units.unwrap().default_target.unwrap();
    let prevalence = target.aggregate.unwrap();
    assert_eq!(prevalence.count, 3);
    assert_eq!(tallies(&prevalence), (2, 1, 1, None, Vec::new()));
    let rule = &aggregate.selinux.unwrap().fcontext_rules[0];
    let FcontextRule::Label { aggregate, .. } = rule else {
        panic!("expected a Label, got {rule:?}");
    };
    let prevalence = aggregate.clone().unwrap();
    // The rule merger compares whole rules, disposition included, so the
    // three hosts are three contents and `count` is the first host's; the
    // tallies count every host that has the key.
    assert_eq!((prevalence.count, prevalence.aggregate_count), (1, Some(3)));
    assert_eq!(tallies(&prevalence), (2, 1, 1, None, Vec::new()));
}

/// The decided aggregate survives being written and read back: its meta,
/// every package's prevalence and every config variant.
#[test]
fn the_decided_aggregate_round_trips_through_json() {
    let make = |name: &str, packages: &[&str], content: &str| {
        let mut snapshot = host(name);
        snapshot.rpm = Some(RpmSection {
            packages_added: packages
                .iter()
                .map(|p| package(p, Disposition::included()))
                .collect(),
            ..Default::default()
        });
        snapshot.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: "/etc/httpd.conf".into(),
                content: content.into(),
                ..Default::default()
            }],
            withheld: Vec::new(),
        });
        snapshot
    };
    let aggregate = fleet(vec![
        make("host-a", &["httpd", "nginx"], "ServerName host-a\n"),
        make("host-b", &["httpd"], "ServerName host-b\n"),
    ]);
    let parsed = written_and_read(&aggregate);
    assert_eq!(parsed.aggregate_meta, aggregate.aggregate_meta);
    assert_eq!(parsed.rpm, aggregate.rpm);
    assert_eq!(parsed.config, aggregate.config);
    assert_eq!(parsed.config.unwrap().files.len(), 2);
}
